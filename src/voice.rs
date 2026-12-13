use anyhow::{bail, Context, Result};
use rustfft::{num_complex::Complex, FftPlanner};
use std::f32::consts::PI;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{Interface, GUID, HSTRING, PCWSTR};
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlaybackState, MediaPlayer};
use windows::Media::SpeechRecognition::{
    SpeechRecognitionScenario, SpeechRecognitionTopicConstraint, SpeechRecognizer,
};
use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceGender};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IAudioRenderClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::Speech::{
    ISpRecoContext, ISpRecoGrammar, ISpRecoResult, ISpRecognizer, ISpStream, SpInprocRecognizer,
    SpStream, SPEI_END_SR_STREAM, SPEI_RECOGNITION, SPEVENT, SPLO_STATIC,
    SPRAF_Active, SPRAF_TopLevel, SPRS_ACTIVE, SPSTATEHANDLE,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
};

use crate::paths::{AppPaths, PiperPaths};
use crate::sys_gov::CREATE_NO_WINDOW;

// SPDFID_WaveFormatEx GUID: {C31ADBAE-527F-4FF5-A230-F62BB61FF70C}
const SPDFID_WAVEFORMATEX_GUID: GUID =
    GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);

pub struct MfccWakeDetector {
    frame_len: usize,
    hamming: Vec<f32>,
    mel_filters: Vec<Vec<f32>>,
    reference_frames: Vec<[f32; 13]>,
    ring_buffer: Vec<[f32; 13]>,
    barge_in_frames: usize,
}

impl MfccWakeDetector {
    pub fn new(reference_frames: Vec<[f32; 13]>) -> Self {
        let sample_rate = 16_000;
        let frame_len = 400;
        let hamming = (0..frame_len)
            .map(|n| 0.54 - 0.46 * (2.0 * PI * n as f32 / (frame_len - 1) as f32).cos())
            .collect();
        let mel_filters = Self::build_mel_filterbank(26, 512, sample_rate as f32);

        Self {
            frame_len,
            hamming,
            mel_filters,
            reference_frames,
            ring_buffer: Vec::with_capacity(48),
            barge_in_frames: 0,
        }
    }

    fn build_mel_filterbank(num_filters: usize, fft_size: usize, sr: f32) -> Vec<Vec<f32>> {
        let hz_to_mel = |hz: f32| 2595.0 * (1.0 + hz / 700.0).log10();
        let mel_to_hz = |mel: f32| 700.0 * (10.0_f32.powf(mel / 2595.0) - 1.0);

        let low_mel = hz_to_mel(80.0);
        let high_mel = hz_to_mel(sr / 2.0);
        let mel_points: Vec<f32> = (0..=num_filters + 1)
            .map(|i| low_mel + (high_mel - low_mel) * i as f32 / (num_filters + 1) as f32)
            .collect();

        let bins: Vec<usize> = mel_points
            .into_iter()
            .map(|m| ((fft_size as f32 + 1.0) * mel_to_hz(m) / sr).floor() as usize)
            .collect();

        let mut filters = vec![vec![0.0; fft_size / 2 + 1]; num_filters];
        for m in 1..=num_filters {
            for k in bins[m - 1]..bins[m] {
                if k < filters[m - 1].len() && bins[m] > bins[m - 1] {
                    filters[m - 1][k] = (k - bins[m - 1]) as f32 / (bins[m] - bins[m - 1]) as f32;
                }
            }
            for k in bins[m]..bins[m + 1] {
                if k < filters[m - 1].len() && bins[m + 1] > bins[m] {
                    filters[m - 1][k] = (bins[m + 1] - k) as f32 / (bins[m + 1] - bins[m]) as f32;
                }
            }
        }
        filters
    }

    pub fn compute_rms(pcm: &[f32]) -> f32 {
        if pcm.is_empty() {
            return 0.0;
        }
        let sum: f32 = pcm.iter().map(|s| s * s).sum();
        (sum / pcm.len() as f32).sqrt()
    }

    pub fn compute_zcr(pcm: &[f32]) -> f32 {
        if pcm.len() < 2 {
            return 0.0;
        }
        let crossings = pcm
            .windows(2)
            .filter(|w| (w[0] >= 0.0 && w[1] < 0.0) || (w[0] < 0.0 && w[1] >= 0.0))
            .count();
        crossings as f32 / (pcm.len() - 1) as f32
    }

    pub fn check_barge_in(&mut self, pcm: &[f32], tts_active: bool) -> bool {
        if !tts_active {
            self.barge_in_frames = 0;
            return false;
        }
        if Self::compute_rms(pcm) > 0.045 {
            self.barge_in_frames += 1;
            if self.barge_in_frames >= 5 {
                self.barge_in_frames = 0;
                return true;
            }
        } else {
            self.barge_in_frames = 0;
        }
        false
    }

    pub fn push_frame(&mut self, pcm: &[f32]) -> bool {
        if pcm.len() < self.frame_len || Self::compute_rms(pcm) < 0.02 {
            return false;
        }

        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(512);
        let mut buf = vec![Complex::new(0.0, 0.0); 512];
        for (i, &s) in pcm.iter().take(self.frame_len).enumerate() {
            buf[i].re = s * self.hamming[i];
        }
        fft.process(&mut buf);

        let power_spec: Vec<f32> = buf[..257].iter().map(|c| c.norm_sqr() / 512.0).collect();

        let mut log_mels = [0.0f32; 26];
        for (m, filter) in self.mel_filters.iter().enumerate() {
            let sum: f32 = filter.iter().zip(&power_spec).map(|(f, p)| f * p).sum();
            log_mels[m] = sum.max(1e-10).ln();
        }

        let mut mfcc = [0.0f32; 13];
        for (c, out) in mfcc.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (m, &lm) in log_mels.iter().enumerate() {
                sum += lm * (PI * c as f32 * (m as f32 + 0.5) / 26.0).cos();
            }
            *out = sum;
        }

        if self.ring_buffer.len() >= 40 {
            self.ring_buffer.remove(0);
        }
        self.ring_buffer.push(mfcc);
        self.matches_template()
    }

    fn matches_template(&self) -> bool {
        if self.reference_frames.is_empty()
            || self.ring_buffer.len() < self.reference_frames.len()
        {
            return false;
        }
        let n = self.reference_frames.len();
        let window = &self.ring_buffer[self.ring_buffer.len() - n..];
        let avg_dist: f32 = window
            .iter()
            .zip(&self.reference_frames)
            .map(|(a, b)| {
                a.iter()
                    .zip(b.iter())
                    .skip(1)
                    .map(|(x, y)| (x - y).powi(2))
                    .sum::<f32>()
                    .sqrt()
            })
            .sum::<f32>()
            / n as f32;

        avg_dist < 14.5
    }
}

// ---------------- Dedicated Interruptible Actor TTS Engine ----------------

enum TtsMsg {
    Speak { text: String, seq: u64 },
    Shutdown,
}

pub struct LocalTtsEngine {
    tx: mpsc::Sender<TtsMsg>,
    active_seq: Arc<AtomicU64>,
    pub is_speaking: Arc<AtomicBool>,
    piper: Option<PiperPaths>,
    piper_sample_rate: u32,
}

impl LocalTtsEngine {
    pub fn new(paths: &AppPaths, is_speaking: Arc<AtomicBool>) -> Result<Self> {
        let piper = paths.resolve_piper();
        let piper_sample_rate = piper
            .as_ref()
            .and_then(|p| p.config.as_ref())
            .and_then(|cfg| read_piper_sample_rate(cfg))
            .unwrap_or(22_050);

        let active_seq = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel::<TtsMsg>();

        let worker_piper = piper.clone();
        let worker_seq = active_seq.clone();
        let worker_speaking = is_speaking.clone();
        let worker_sr = piper_sample_rate;

        thread::Builder::new()
            .name("friday-tts-actor".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let player = MediaPlayer::new().ok();

                while let Ok(msg) = rx.recv() {
                    match msg {
                        TtsMsg::Shutdown => break,
                        TtsMsg::Speak { text, seq } => {
                            if worker_seq.load(Ordering::SeqCst) != seq || text.trim().is_empty() {
                                continue;
                            }
                            worker_speaking.store(true, Ordering::SeqCst);

                            let mut spoke = false;
                            if let Some(ref pp) = worker_piper {
                                if stream_piper_wasapi(pp, worker_sr, &text, &worker_seq, seq).is_ok()
                                {
                                    spoke = true;
                                }
                            }
                            if !spoke && worker_seq.load(Ordering::SeqCst) == seq {
                                if let Some(ref mp) = player {
                                    let _ = speak_winrt_fallback(mp, &text, &worker_seq, seq);
                                }
                            }

                            if worker_seq.load(Ordering::SeqCst) == seq {
                                worker_speaking.store(false, Ordering::SeqCst);
                            }
                        }
                    }
                }

                drop(player);
                unsafe {
                    CoUninitialize();
                }
            })
            .context("Failed to spawn TTS actor thread")?;

        Ok(Self {
            tx,
            active_seq,
            is_speaking,
            piper,
            piper_sample_rate,
        })
    }

    pub fn speak(&self, text: &str) -> Result<()> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let seq = self.active_seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.tx
            .send(TtsMsg::Speak {
                text: trimmed.to_string(),
                seq,
            })
            .context("TTS actor channel closed")?;
        Ok(())
    }

    pub fn stop(&self) {
        self.active_seq.fetch_add(1, Ordering::SeqCst);
        self.is_speaking.store(false, Ordering::SeqCst);
    }

    pub fn status_summary(&self, paths: &AppPaths) -> String {
        let piper_str = match &self.piper {
            Some(p) => format!(
                "Piper Jenny Dioco READY ({}, {} Hz raw PCM stream)",
                p.model.display(),
                self.piper_sample_rate
            ),
            None => "Piper Irish model not downloaded (run scripts/download_irish_voice.ps1); using WinRT OneCore fallback".into(),
        };
        let mut onecore_voices = Vec::new();
        if let Ok(voices) = SpeechSynthesizer::AllVoices() {
            let count = voices.Size().unwrap_or(0);
            for i in 0..count {
                if let Ok(v) = voices.GetAt(i) {
                    let lang = v.Language().map(|l| l.to_string()).unwrap_or_default();
                    let name = v.DisplayName().map(|n| n.to_string()).unwrap_or_default();
                    if lang.starts_with("en-IE") || lang.starts_with("en-GB") {
                        onecore_voices.push(format!("{} [{}]", name, lang));
                    }
                }
            }
        }
        let whisper_str = match paths.resolve_whisper_model() {
            Some(w) if cfg!(feature = "local-whisper") => format!("Whisper READY ({})", w.display()),
            Some(w) => format!("Whisper model found at {} (rebuild with --features local-whisper to enable)", w.display()),
            None => "Offline STT: WASAPI 16kHz -> Windows SAPI 5.4 offline grammar + dictation (0 MB)".into(),
        };
        format!(
            "TTS: {}\nOneCore en-IE/en-GB voices: {}\nSTT: {}",
            piper_str,
            if onecore_voices.is_empty() {
                "none found (default OS voice)".into()
            } else {
                onecore_voices.join(", ")
            },
            whisper_str
        )
    }
}

impl Drop for LocalTtsEngine {
    fn drop(&mut self) {
        self.stop();
        let _ = self.tx.send(TtsMsg::Shutdown);
    }
}

fn read_piper_sample_rate(cfg: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(cfg).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("audio")
        .and_then(|a| a.get("sample_rate"))
        .and_then(|s| s.as_u64())
        .map(|n| n as u32)
}

fn stream_piper_wasapi(
    pp: &PiperPaths,
    sample_rate: u32,
    text: &str,
    active_seq: &Arc<AtomicU64>,
    my_seq: u64,
) -> Result<()> {
    let mut child = Command::new(&pp.exe)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "--model",
            pp.model.to_str().context("Non-UTF8 Piper model path")?,
            "--output-raw",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Failed to spawn Piper TTS")?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
        let _ = stdin.write_all(b"\n");
    }

    let mut stdout = child.stdout.take().context("Missing Piper stdout")?;

    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;

        let wfx = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };

        // 200 ms buffer (2_000_000 * 100ns)
        audio_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            2_000_000,
            0,
            &wfx,
            None,
        )?;

        let buf_frames = audio_client.GetBufferSize()?;
        let render_client: IAudioRenderClient = audio_client.GetService()?;
        audio_client.Start()?;

        let mut chunk = vec![0u8; 4096];
        let mut leftover = Vec::<u8>::new();
        let mut interrupted = false;

        loop {
            if active_seq.load(Ordering::SeqCst) != my_seq {
                interrupted = true;
                break;
            }
            let n = stdout.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            leftover.extend_from_slice(&chunk[..n]);
            let aligned = leftover.len() - (leftover.len() % 2);
            if aligned == 0 {
                continue;
            }

            let mut offset = 0usize;
            while offset < aligned {
                if active_seq.load(Ordering::SeqCst) != my_seq {
                    interrupted = true;
                    break;
                }
                let padding = audio_client.GetCurrentPadding().unwrap_or(buf_frames);
                let avail_frames = buf_frames.saturating_sub(padding) as usize;
                if avail_frames == 0 {
                    thread::sleep(Duration::from_millis(8));
                    continue;
                }
                let rem_frames = (aligned - offset) / 2;
                let write_frames = avail_frames.min(rem_frames);
                let dst = render_client.GetBuffer(write_frames as u32)?;
                std::ptr::copy_nonoverlapping(
                    leftover[offset..].as_ptr(),
                    dst,
                    write_frames * 2,
                );
                render_client.ReleaseBuffer(write_frames as u32, 0)?;
                offset += write_frames * 2;
            }
            leftover.drain(..aligned);
            if interrupted {
                break;
            }
        }

        if interrupted {
            let _ = child.kill();
            let _ = audio_client.Stop();
            let _ = audio_client.Reset();
        } else {
            // Drain played samples cleanly, interruptible
            while audio_client.GetCurrentPadding().unwrap_or(0) > 0 {
                if active_seq.load(Ordering::SeqCst) != my_seq {
                    let _ = audio_client.Stop();
                    let _ = audio_client.Reset();
                    break;
                }
                thread::sleep(Duration::from_millis(12));
            }
            let _ = audio_client.Stop();
        }
        let _ = child.wait();
    }

    Ok(())
}

fn speak_winrt_fallback(
    player: &MediaPlayer,
    text: &str,
    active_seq: &Arc<AtomicU64>,
    my_seq: u64,
) -> Result<()> {
    let synth = SpeechSynthesizer::new().context("SpeechSynthesizer::new failed")?;
    if let Ok(voices) = SpeechSynthesizer::AllVoices() {
        let count = voices.Size().unwrap_or(0);
        let mut chosen = None;
        for target_lang in ["en-IE", "en-GB"] {
            for want_female in [true, false] {
                for i in 0..count {
                    if let Ok(v) = voices.GetAt(i) {
                        let lang = v.Language().map(|l| l.to_string()).unwrap_or_default();
                        let is_female = v.Gender().map(|g| g == VoiceGender::Female).unwrap_or(false);
                        if lang.eq_ignore_ascii_case(target_lang) && (!want_female || is_female) {
                            chosen = Some(v);
                            break;
                        }
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }
            if chosen.is_some() {
                break;
            }
        }
        if let Some(voice) = chosen {
            let _ = synth.SetVoice(&voice);
        }
    }

    let stream = synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.get()?;
    let source = MediaSource::CreateFromStream(&stream, &stream.ContentType()?)?;
    player.SetSource(&source)?;
    player.Play()?;

    let start = Instant::now();
    let mut seen_playing = false;
    while start.elapsed() < Duration::from_secs(30) {
        if active_seq.load(Ordering::SeqCst) != my_seq {
            let _ = player.Pause();
            break;
        }
        let state = player
            .PlaybackSession()
            .and_then(|s| s.PlaybackState())
            .unwrap_or(MediaPlaybackState::None);
        if state == MediaPlaybackState::Playing {
            seen_playing = true;
        } else if seen_playing && (state == MediaPlaybackState::Paused || state == MediaPlaybackState::None) {
            break;
        } else if start.elapsed() > Duration::from_millis(600) && state == MediaPlaybackState::None {
            break;
        }
        thread::sleep(Duration::from_millis(40));
    }
    Ok(())
}

// ---------------- Real WASAPI 16kHz Mic Capture + VAD + Offline STT ----------------

pub struct VoiceInputController {
    active: Arc<AtomicBool>,
    stop_event: Arc<Mutex<Option<isize>>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
    grammar_terms: Arc<Mutex<Vec<String>>>,
}

impl VoiceInputController {
    pub fn new(initial_terms: Vec<String>) -> Self {
        Self {
            active: Arc::new(AtomicBool::new(false)),
            stop_event: Arc::new(Mutex::new(None)),
            worker: Mutex::new(None),
            grammar_terms: Arc::new(Mutex::new(initial_terms)),
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    pub fn start(
        &self,
        paths: AppPaths,
        rms_level: Arc<AtomicU32>,
        tts_speaking: Arc<AtomicBool>,
        on_barge_in: Arc<dyn Fn() + Send + Sync>,
        on_rms: Arc<dyn Fn(f32) + Send + Sync>,
        on_transcript: Arc<dyn Fn(String) + Send + Sync>,
        on_error: Arc<dyn Fn(String) + Send + Sync>,
    ) {
        self.stop();

        let ev = unsafe { CreateEventW(None, true, false, None) }.unwrap_or(HANDLE(std::ptr::null_mut()));
        let ev_raw = ev.0 as isize;
        if let Ok(mut g) = self.stop_event.lock() {
            *g = Some(ev_raw);
        }
        self.active.store(true, Ordering::SeqCst);

        let active_flag = self.active.clone();
        let terms_arc = self.grammar_terms.clone();

        if let Ok(handle) = thread::Builder::new().name("friday-wasapi-mic".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let res = run_wasapi_capture_loop(
                ev_raw,
                &active_flag,
                &paths,
                &terms_arc,
                &rms_level,
                &tts_speaking,
                &*on_barge_in,
                &*on_rms,
                &*on_transcript,
            );
            if let Err(err) = res {
                on_error(format!("Mic error: {}", err));
            }
            active_flag.store(false, Ordering::SeqCst);
            rms_level.store(0.0_f32.to_bits(), Ordering::Relaxed);
            on_rms(0.0);
            unsafe {
                if ev_raw != 0 {
                    let _ = CloseHandle(HANDLE(ev_raw as *mut core::ffi::c_void));
                }
                CoUninitialize();
            }
        }) {
            if let Ok(mut w) = self.worker.lock() {
                *w = Some(handle);
            }
        }
    }

    pub fn stop(&self) {
        self.active.store(false, Ordering::SeqCst);
        if let Ok(mut g) = self.stop_event.lock() {
            if let Some(ev_raw) = g.take() {
                if ev_raw != 0 {
                    unsafe {
                        let _ = SetEvent(HANDLE(ev_raw as *mut core::ffi::c_void));
                    }
                }
            }
        }
        if let Ok(mut w) = self.worker.lock() {
            if let Some(h) = w.take() {
                let _ = h.join();
            }
        }
    }
}

impl Drop for VoiceInputController {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_wasapi_capture_loop(
    stop_ev_raw: isize,
    active_flag: &AtomicBool,
    paths: &AppPaths,
    terms_arc: &Mutex<Vec<String>>,
    rms_level: &AtomicU32,
    tts_speaking: &AtomicBool,
    on_barge_in: &(dyn Fn() + Send + Sync),
    on_rms: &(dyn Fn(f32) + Send + Sync),
    on_transcript: &(dyn Fn(String) + Send + Sync),
) -> Result<()> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .context("No microphone capture device available")?;
        let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;

        let wfx = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: 16_000,
            nAvgBytesPerSec: 32_000,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };

        audio_client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                1_000_000, // 100 ms buffer
                0,
                &wfx,
                None,
            )
            .context("Failed to initialize 16kHz WASAPI capture")?;

        let audio_ev = CreateEventW(None, false, false, None)?;
        audio_client.SetEventHandle(audio_ev)?;
        let cap_client: IAudioCaptureClient = audio_client.GetService()?;
        audio_client.Start()?;

        let stop_handle = HANDLE(stop_ev_raw as *mut core::ffi::c_void);
        let handles = [audio_ev, stop_handle];

        let mut detector = MfccWakeDetector::new(Vec::new());
        let mut speech_buf: Vec<i16> = Vec::with_capacity(16_000 * 6);
        let mut f32_scratch: Vec<f32> = Vec::with_capacity(1600);
        let mut in_speech = false;
        let mut last_voice_at = Instant::now();
        let mut last_rms_push = Instant::now();

        while active_flag.load(Ordering::SeqCst) {
            let wait = WaitForMultipleObjects(&handles, false, INFINITE);
            if wait != WAIT_OBJECT_0 || !active_flag.load(Ordering::SeqCst) {
                break;
            }

            loop {
                let pkt_len = cap_client.GetNextPacketSize().unwrap_or(0);
                if pkt_len == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if cap_client
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }

                f32_scratch.clear();
                let is_silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null();
                let mut packet_i16: &[i16] = &[];
                if !is_silent && num_frames > 0 {
                    packet_i16 = std::slice::from_raw_parts(data_ptr as *const i16, num_frames as usize);
                    for &s in packet_i16 {
                        f32_scratch.push(s as f32 / 32768.0);
                    }
                } else {
                    f32_scratch.resize(num_frames as usize, 0.0);
                }

                let rms = MfccWakeDetector::compute_rms(&f32_scratch);
                let zcr = MfccWakeDetector::compute_zcr(&f32_scratch);
                rms_level.store(rms.to_bits(), Ordering::Relaxed);
                if last_rms_push.elapsed() >= Duration::from_millis(33) {
                    on_rms(rms);
                    last_rms_push = Instant::now();
                }

                if detector.check_barge_in(&f32_scratch, tts_speaking.load(Ordering::Relaxed)) {
                    on_barge_in();
                }
                let _ = detector.push_frame(&f32_scratch);

                let vad_voiced = rms > 0.018 && (0.015..=0.48).contains(&zcr);
                if vad_voiced {
                    in_speech = true;
                    last_voice_at = Instant::now();
                }

                if in_speech {
                    if is_silent {
                        speech_buf.resize(speech_buf.len() + num_frames as usize, 0);
                    } else {
                        speech_buf.extend_from_slice(packet_i16);
                    }
                    let silence_elapsed = last_voice_at.elapsed() >= Duration::from_millis(650);
                    let max_len_hit = speech_buf.len() >= 16_000 * 10;
                    if silence_elapsed || max_len_hit {
                        let _ = cap_client.ReleaseBuffer(num_frames);
                        if speech_buf.len() >= 4800 {
                            let terms = terms_arc.lock().map(|g| g.clone()).unwrap_or_default();
                            if let Some(txt) = transcribe_pcm_16k(paths, &speech_buf, &terms) {
                                if !txt.trim().is_empty() {
                                    on_transcript(txt);
                                }
                            }
                        }
                        speech_buf.clear();
                        in_speech = false;
                        break;
                    }
                }

                let _ = cap_client.ReleaseBuffer(num_frames);
            }
        }

        // Flush remaining captured speech if PTT released mid-phrase
        if speech_buf.len() >= 4800 {
            let terms = terms_arc.lock().map(|g| g.clone()).unwrap_or_default();
            if let Some(txt) = transcribe_pcm_16k(paths, &speech_buf, &terms) {
                if !txt.trim().is_empty() {
                    on_transcript(txt);
                }
            }
        }

        let _ = audio_client.Stop();
        let _ = CloseHandle(audio_ev);
    }
    Ok(())
}

fn transcribe_pcm_16k(paths: &AppPaths, pcm_i16: &[i16], grammar_terms: &[String]) -> Option<String> {
    if cfg!(feature = "local-whisper") {
        if let Some(model_path) = paths.resolve_whisper_model() {
            let f32_samples: Vec<f32> = pcm_i16.iter().map(|&s| s as f32 / 32768.0).collect();
            if let Ok(txt) = transcribe_ephemeral_whisper(&model_path, &f32_samples) {
                if !txt.trim().is_empty() {
                    return Some(txt);
                }
            }
        }
    }

    if let Ok(txt) = recognize_pcm_offline_sapi(pcm_i16, grammar_terms) {
        if !txt.trim().is_empty() {
            return Some(txt);
        }
    }

    recognize_winrt_fallback(grammar_terms).ok().filter(|s| !s.trim().is_empty())
}

fn recognize_pcm_offline_sapi(pcm_i16: &[i16], grammar_terms: &[String]) -> Result<String> {
    unsafe {
        let pcm_bytes: &[u8] = std::slice::from_raw_parts(
            pcm_i16.as_ptr() as *const u8,
            std::mem::size_of_val(pcm_i16),
        );

        let hmem = GlobalAlloc(GMEM_MOVEABLE, pcm_bytes.len());
        if hmem.is_null() {
            bail!("GlobalAlloc failed for audio stream");
        }
        let locked = GlobalLock(hmem) as *mut u8;
        if locked.is_null() {
            bail!("GlobalLock failed");
        }
        std::ptr::copy_nonoverlapping(pcm_bytes.as_ptr(), locked, pcm_bytes.len());
        GlobalUnlock(hmem);

        let istream = CreateStreamOnHGlobal(
            windows::Win32::Foundation::HGLOBAL(hmem),
            true,
        )?;
        let sp_stream: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL)?;
        let wfx = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: 16_000,
            nAvgBytesPerSec: 32_000,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        sp_stream.SetBaseStream(&istream, &SPDFID_WAVEFORMATEX_GUID, &wfx)?;

        let recognizer: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_ALL)?;
        recognizer.SetInput(&sp_stream, true)?;
        let ctx: ISpRecoContext = recognizer.CreateRecoContext()?;
        let interest = (1u64 << SPEI_RECOGNITION.0 as u32) | (1u64 << SPEI_END_SR_STREAM.0 as u32);
        ctx.SetInterest(interest, interest)?;
        ctx.SetNotifyWin32Event()?;

        // Load dynamic command grammar + offline dictation grammar
        let grammar: ISpRecoGrammar = ctx.CreateGrammar(1)?;
        let mut rule_handle = SPSTATEHANDLE::default();
        let rule_name: Vec<u16> = "FridayCmd\0".encode_utf16().collect();
        if grammar
            .GetRule(
                PCWSTR(rule_name.as_ptr()),
                1,
                (SPRAF_TopLevel.0 | SPRAF_Active.0) as u32,
                true,
                &mut rule_handle,
            )
            .is_ok()
        {
            for term in grammar_terms.iter().take(120) {
                let clean = term.trim();
                if clean.is_empty() || clean.len() > 48 {
                    continue;
                }
                let w: Vec<u16> = clean.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = grammar.AddWordTransition(
                    rule_handle,
                    SPSTATEHANDLE::default(),
                    PCWSTR(w.as_ptr()),
                    PCWSTR::null(),
                    windows::Win32::Media::Speech::SPWT_LEXICAL,
                    1.0,
                    std::ptr::null(),
                );
            }
            let _ = grammar.Commit(0);
            let _ = grammar.SetRuleState(PCWSTR(rule_name.as_ptr()), std::ptr::null_mut(), SPRS_ACTIVE);
        }

        let dict_grammar: ISpRecoGrammar = ctx.CreateGrammar(2)?;
        if dict_grammar.LoadDictation(PCWSTR::null(), SPLO_STATIC).is_ok() {
            let _ = dict_grammar.SetDictationState(SPRS_ACTIVE);
        }

        let deadline = Instant::now() + Duration::from_millis(2500);
        let mut best_text = String::new();
        while Instant::now() < deadline {
            let _ = ctx.WaitForNotifyEvent(250);
            let mut ev = SPEVENT::default();
            let mut fetched = 0u32;
            while ctx.GetEvents(1, &mut ev, &mut fetched).is_ok() && fetched > 0 {
                let eid = ev._bitfield & 0xFFFF;
                if eid == SPEI_RECOGNITION.0 && ev.lParam.0 != 0 {
                    let result = ISpRecoResult::from_raw(ev.lParam.0 as *mut core::ffi::c_void);
                    let mut ptext = windows::core::PWSTR::null();
                    let mut attrs = 0u8;
                    if result.GetText(0xFFFF_FFFF, 0xFFFF_FFFF, true, &mut ptext, Some(&mut attrs)).is_ok()
                        && !ptext.is_null()
                    {
                        let txt = ptext.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(ptext.0 as *const core::ffi::c_void));
                        if !txt.trim().is_empty() {
                            best_text = txt;
                        }
                    }
                } else if eid == SPEI_END_SR_STREAM.0 {
                    return Ok(best_text);
                }
            }
        }
        Ok(best_text)
    }
}

fn recognize_winrt_fallback(_grammar_terms: &[String]) -> Result<String> {
    let recognizer = SpeechRecognizer::new()?;
    if let Ok(topic) = SpeechRecognitionTopicConstraint::Create(
        SpeechRecognitionScenario::Dictation,
        &HSTRING::from("commands"),
    ) {
        if let Ok(constraints) = recognizer.Constraints() {
            let _ = constraints.Append(&topic);
        }
    }
    let _ = recognizer.CompileConstraintsAsync()?.get()?;
    let res = recognizer.RecognizeAsync()?.get()?;
    Ok(res.Text()?.to_string())
}

#[cfg(feature = "local-whisper")]
pub fn transcribe_ephemeral_whisper(model_path: &Path, pcm_16k: &[f32]) -> Result<String> {
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

    if !model_path.exists() {
        bail!("Whisper GGML model missing at {}", model_path.display());
    }

    let ctx = WhisperContext::new_with_params(
        model_path.to_str().context("Non-UTF8 model path")?,
        WhisperContextParameters::default(),
    )
    .map_err(|e| anyhow::anyhow!("Whisper load error: {:?}", e))?;

    let mut state = ctx
        .create_state()
        .map_err(|e| anyhow::anyhow!("Whisper state error: {:?}", e))?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(4);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);

    state
        .full(params, pcm_16k)
        .map_err(|e| anyhow::anyhow!("Whisper inference failed: {:?}", e))?;

    let num_segments = state
        .full_n_segments()
        .map_err(|e| anyhow::anyhow!("Whisper segment count error: {:?}", e))?;
    let mut transcript = String::new();
    for i in 0..num_segments {
        if let Ok(seg) = state.full_get_segment_text(i) {
            transcript.push_str(&seg);
            transcript.push(' ');
        }
    }

    drop(state);
    drop(ctx);
    crate::sys_gov::trim_working_set();

    Ok(transcript.trim().to_string())
}

#[cfg(not(feature = "local-whisper"))]
pub fn transcribe_ephemeral_whisper(_model_path: &Path, _pcm_16k: &[f32]) -> Result<String> {
    bail!("Whisper STT disabled; rebuild with `--features local-whisper` and run scripts/download_whisper_model.ps1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vad_rms_and_zcr_and_barge_in() {
        let silent = vec![0.0f32; 400];
        assert!(MfccWakeDetector::compute_rms(&silent) < 1e-6);

        let tone: Vec<f32> = (0..400).map(|i| 0.25 * (2.0 * PI * 300.0 * i as f32 / 16000.0).sin()).collect();
        let rms = MfccWakeDetector::compute_rms(&tone);
        let zcr = MfccWakeDetector::compute_zcr(&tone);
        assert!(rms > 0.15);
        assert!(zcr > 0.02 && zcr < 0.2);

        let mut det = MfccWakeDetector::new(Vec::new());
        for _ in 0..4 {
            assert!(!det.check_barge_in(&tone, true));
        }
        assert!(det.check_barge_in(&tone, true));
    }
}
