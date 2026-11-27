use anyhow::{bail, Context, Result};
use rustfft::{num_complex::Complex, FftPlanner};
use std::f32::consts::PI;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::HSTRING;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::MediaPlayer;
use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceGender};
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};

use crate::sys_gov::CREATE_NO_WINDOW;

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

pub struct LocalTtsEngine {
    player: MediaPlayer,
    piper_exe: Option<PathBuf>,
    piper_model: Option<PathBuf>,
    pub is_speaking: Arc<AtomicBool>,
}

impl LocalTtsEngine {
    pub fn new(is_speaking: Arc<AtomicBool>) -> Result<Self> {
        let player = MediaPlayer::new().context("Failed to initialize WinRT MediaPlayer")?;

        let candidates = [
            PathBuf::from("models/piper"),
            PathBuf::from("../models/piper"),
        ];
        let mut piper_exe = None;
        let mut piper_model = None;

        for dir in candidates {
            let exe = dir.join("piper.exe");
            let model = dir.join("en_GB-jenny_dioco-medium.onnx");
            if exe.exists() && model.exists() {
                piper_exe = Some(exe);
                piper_model = Some(model);
                break;
            }
        }

        Ok(Self {
            player,
            piper_exe,
            piper_model,
            is_speaking,
        })
    }

    pub fn speak(&self, text: &str) -> Result<()> {
        self.stop();
        if text.trim().is_empty() {
            return Ok(());
        }

        if let (Some(exe), Some(model)) = (&self.piper_exe, &self.piper_model) {
            if self.speak_with_piper(exe, model, text).is_ok() {
                return Ok(());
            }
        }

        let synth =
            SpeechSynthesizer::new().context("Failed to create WinRT SpeechSynthesizer")?;
        if let Ok(voices) = SpeechSynthesizer::AllVoices() {
            let count = voices.Size().unwrap_or(0);
            let mut chosen = None;
            for i in 0..count {
                if let Ok(v) = voices.GetAt(i) {
                    let lang = v.Language().map(|l| l.to_string()).unwrap_or_default();
                    let is_female = v.Gender().map(|g| g == VoiceGender::Female).unwrap_or(false);
                    if lang.eq_ignore_ascii_case("en-IE") && is_female {
                        chosen = Some(v);
                        break;
                    }
                    if chosen.is_none() && lang.eq_ignore_ascii_case("en-IE") {
                        chosen = Some(v);
                    }
                }
            }
            if chosen.is_none() {
                for i in 0..count {
                    if let Ok(v) = voices.GetAt(i) {
                        let lang = v.Language().map(|l| l.to_string()).unwrap_or_default();
                        let is_female = v.Gender().map(|g| g == VoiceGender::Female).unwrap_or(false);
                        if lang.eq_ignore_ascii_case("en-GB") && is_female {
                            chosen = Some(v);
                            break;
                        }
                    }
                }
            }
            if let Some(voice) = chosen {
                let _ = synth.SetVoice(&voice);
            }
        }

        let stream = synth
            .SynthesizeTextToStreamAsync(&HSTRING::from(text))?
            .get()?;
        let source = MediaSource::CreateFromStream(&stream, &stream.ContentType()?)?;
        self.player.SetSource(&source)?;
        self.is_speaking.store(true, Ordering::SeqCst);
        self.player.Play()?;
        Ok(())
    }

    fn speak_with_piper(&self, exe: &Path, model: &Path, text: &str) -> Result<()> {
        let wav_path = std::env::temp_dir().join("friday_irish_tts.wav");
        let mut child = Command::new(exe)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "--model",
                model.to_str().context("Invalid model path")?,
                "--output_file",
                wav_path.to_str().context("Invalid temp wav path")?,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Failed to spawn Piper TTS")?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() || !wav_path.exists() {
            bail!("Piper synthesis failed");
        }

        let wide_path: Vec<u16> = wav_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            PlaySoundW(
                wide_path.as_ptr(),
                std::ptr::null_mut(),
                SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
            );
        }
        self.is_speaking.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.player.Pause();
        unsafe {
            PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
        }
        self.is_speaking.store(false, Ordering::SeqCst);
    }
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
