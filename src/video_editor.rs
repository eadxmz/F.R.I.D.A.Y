use anyhow::{bail, Context, Result};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::paths::AppPaths;
use crate::sys_gov::CREATE_NO_WINDOW;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AspectTarget {
    Original,
    Landscape16x9,
    Vertical9x16,
    Square1x1,
}

impl AspectTarget {
    pub fn dimensions(self) -> Option<(u32, u32)> {
        match self {
            Self::Original => None,
            Self::Landscape16x9 => Some((1920, 1080)),
            Self::Vertical9x16 => Some((1080, 1920)),
            Self::Square1x1 => Some((1080, 1080)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeInterval {
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaInfo {
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditPlan {
    pub input_video: String,
    pub output_video: String,
    pub music_track: Option<String>,
    pub cut_silence: bool,
    pub beat_sync: bool,
    pub detect_scenes: bool,
    pub aspect: AspectTarget,
    pub blur_fill: bool,
    pub lut_preset: Option<String>,
    pub lut_cube_path: Option<String>,
    pub normalize_audio: bool,
    pub duck_music: bool,
    pub zoom_punch_on_beats: bool,
    pub caption_text: Option<String>,
    pub encoder: String,
    pub keep_intervals: Vec<TimeInterval>,
    pub beat_timestamps: Vec<f64>,
    pub scene_timestamps: Vec<f64>,
    pub estimated_bpm: f64,
    pub filter_complex: String,
    pub cli_preview: String,
}

impl EditPlan {
    pub fn to_pretty_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

// ---------------- Pure-Rust DSP: Silence Removal & Spectral-Flux Beat Detection ----------------

pub fn detect_speech_intervals(
    samples: &[f32],
    sample_rate: u32,
    open_db: f32,
    close_db: f32,
    min_silence_ms: u32,
    pad_ms: u32,
) -> Vec<TimeInterval> {
    if samples.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let hop = ((sample_rate as usize) * 25 / 1000).max(1);
    let total_dur = samples.len() as f64 / sample_rate as f64;

    let mut active_frames = Vec::new();
    let mut is_open = false;
    for chunk in samples.chunks(hop) {
        let rms = (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len().max(1) as f32).sqrt();
        let db = 20.0 * rms.max(1e-6).log10();
        if !is_open && db >= open_db {
            is_open = true;
        } else if is_open && db < close_db {
            is_open = false;
        }
        active_frames.push(is_open);
    }

    let hop_sec = hop as f64 / sample_rate as f64;
    let pad_sec = pad_ms as f64 / 1000.0;
    let min_gap = min_silence_ms as f64 / 1000.0;

    let mut raw_intervals: Vec<TimeInterval> = Vec::new();
    let mut cur_start: Option<f64> = None;
    for (idx, &on) in active_frames.iter().enumerate() {
        let t = idx as f64 * hop_sec;
        if on && cur_start.is_none() {
            cur_start = Some((t - pad_sec).max(0.0));
        } else if !on {
            if let Some(st) = cur_start.take() {
                raw_intervals.push(TimeInterval {
                    start: st,
                    end: (t + pad_sec).min(total_dur),
                });
            }
        }
    }
    if let Some(st) = cur_start {
        raw_intervals.push(TimeInterval {
            start: st,
            end: total_dur,
        });
    }

    // Merge intervals separated by less than min_silence_ms
    let mut merged: Vec<TimeInterval> = Vec::new();
    for iv in raw_intervals {
        if let Some(last) = merged.last_mut() {
            if iv.start - last.end <= min_gap {
                last.end = last.end.max(iv.end);
                continue;
            }
        }
        if iv.end - iv.start >= 0.12 {
            merged.push(iv);
        }
    }
    merged
}

pub fn detect_beat_onsets(samples: &[f32], sample_rate: u32) -> (Vec<f64>, f64) {
    let win = 1024usize;
    let hop = 512usize;
    if samples.len() < win || sample_rate == 0 {
        return (Vec::new(), 0.0);
    }

    let hann: Vec<f32> = (0..win)
        .map(|n| 0.5 * (1.0 - (2.0 * PI * n as f32 / (win - 1) as f32).cos()))
        .collect();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(win);

    // Focus spectral flux on percussion/bass/mid bins (30 Hz .. 4000 Hz)
    let min_bin = ((30.0 * win as f32) / sample_rate as f32).floor() as usize;
    let max_bin = (((4000.0 * win as f32) / sample_rate as f32).ceil() as usize).min(win / 2);

    let mut prev_mag = vec![0.0_f32; max_bin + 1];
    let mut flux_vals = Vec::new();
    let mut buf = vec![Complex::new(0.0, 0.0); win];

    let mut pos = 0usize;
    while pos + win <= samples.len() {
        for i in 0..win {
            buf[i] = Complex::new(samples[pos + i] * hann[i], 0.0);
        }
        fft.process(&mut buf);

        let mut sf = 0.0_f32;
        for k in min_bin..=max_bin {
            let mag = buf[k].norm();
            let diff = mag - prev_mag[k];
            if diff > 0.0 {
                sf += diff;
            }
            prev_mag[k] = mag;
        }
        flux_vals.push(sf);
        pos += hop;
    }

    if flux_vals.len() < 8 {
        return (Vec::new(), 0.0);
    }

    // Adaptive local median + MAD thresholding
    let half_w = 8usize;
    let min_refractory_sec = 0.22_f64;
    let mut beats = Vec::new();
    let mut last_beat_t = -1.0_f64;

    for i in 1..flux_vals.len().saturating_sub(1) {
        let cur = flux_vals[i];
        if cur < flux_vals[i - 1] || cur < flux_vals[i + 1] {
            continue;
        }
        let lo = i.saturating_sub(half_w);
        let hi = (i + half_w + 1).min(flux_vals.len());
        let mut local: Vec<f32> = flux_vals[lo..hi].to_vec();
        local.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let med = local[local.len() / 2];
        let mean = local.iter().sum::<f32>() / local.len() as f32;
        let thresh = med * 1.45 + mean * 0.35;

        let t = (i * hop) as f64 / sample_rate as f64;
        if cur > thresh && cur > 1e-2 && (t - last_beat_t) >= min_refractory_sec {
            beats.push((t * 1000.0).round() / 1000.0);
            last_beat_t = t;
        }
    }

    let bpm = estimate_bpm_from_onsets(&beats);
    (beats, bpm)
}

fn estimate_bpm_from_onsets(onsets: &[f64]) -> f64 {
    if onsets.len() < 3 {
        return 0.0;
    }
    let mut intervals: Vec<f64> = onsets
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&d| (0.28..=1.5).contains(&d))
        .collect();
    if intervals.is_empty() {
        return 0.0;
    }
    intervals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med_dt = intervals[intervals.len() / 2];
    if med_dt > 0.0 {
        (60.0 / med_dt).round()
    } else {
        0.0
    }
}

// ---------------- Natural Edit Request Parser & Declarative Graph Compiler ----------------

pub fn parse_edit_request(raw: &str, paths: &AppPaths) -> Result<EditPlan> {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();

    // Extract quoted or token file paths (video + optional music + optional .cube LUT)
    let tokens = split_shell_aware_tokens(trimmed);
    let mut input_video: Option<String> = None;
    let mut music_track: Option<String> = None;
    let mut lut_cube_path: Option<String> = None;

    for tok in &tokens {
        let t = tok.trim_end_matches(&[',', ':', ';'][..]).trim_matches('"');
        let tl = t.to_lowercase();
        if tl.ends_with(".mp4") || tl.ends_with(".mkv") || tl.ends_with(".mov") || tl.ends_with(".webm") || tl.ends_with(".avi") {
            if input_video.is_none() {
                input_video = Some(t.to_string());
            }
        } else if tl.ends_with(".mp3") || tl.ends_with(".wav") || tl.ends_with(".aac") || tl.ends_with(".flac") || tl.ends_with(".m4a") {
            music_track = Some(t.to_string());
        } else if tl.ends_with(".cube") {
            lut_cube_path = Some(t.to_string());
        }
    }

    let input = input_video.context("Specify an input video file (.mp4/.mov/.mkv/.webm)")?;
    let in_path = Path::new(&input);
    let stem = in_path.file_stem().and_then(|s| s.to_str()).unwrap_or("edited");
    let parent = in_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let output = parent.join(format!("{}_friday_edit.mp4", stem)).to_string_lossy().into_owned();

    let cut_silence = lower.contains("cut silence") || lower.contains("jump cut") || lower.contains("remove silence") || lower.contains("dead air");
    let beat_sync = music_track.is_some() && (lower.contains("sync") || lower.contains("beat") || lower.contains("montage") || lower.contains("phonk"));
    let detect_scenes = lower.contains("scene") || lower.contains("split scenes");
    let zoom_punch_on_beats = beat_sync || lower.contains("zoom") || lower.contains("punch") || lower.contains("phonk");
    let normalize_audio = lower.contains("normalize") || lower.contains("loudnorm") || lower.contains("audio");
    let duck_music = music_track.is_some() && (lower.contains("duck") || lower.contains("voiceover") || lower.contains("voice"));
    let blur_fill = lower.contains("blur") || lower.contains("pillarbox");

    let aspect = if lower.contains("9:16") || lower.contains("vertical") || lower.contains("shorts") || lower.contains("reels") {
        AspectTarget::Vertical9x16
    } else if lower.contains("1:1") || lower.contains("square") {
        AspectTarget::Square1x1
    } else if lower.contains("16:9") || lower.contains("landscape") {
        AspectTarget::Landscape16x9
    } else {
        AspectTarget::Original
    };

    let lut_preset = if lut_cube_path.is_some() {
        None
    } else if lower.contains("teal") || lower.contains("orange") {
        Some("teal-orange".into())
    } else if lower.contains("noir") || lower.contains("bw") || lower.contains("monochrome") {
        Some("noir".into())
    } else if lower.contains("warm") || lower.contains("vintage") {
        Some("warm".into())
    } else if lower.contains("cinematic") || lower.contains("lut") || lower.contains("grade") {
        Some("cinematic".into())
    } else {
        None
    };

    let caption_text = extract_quoted_caption(trimmed);

    let ff = paths.resolve_ffmpeg();
    let encoder = if let Some(ref ff_exe) = ff.ffmpeg {
        probe_best_h264_encoder(ff_exe)
    } else {
        "libx264".to_string()
    };

    let mut keep_intervals = Vec::new();
    let mut beat_timestamps = Vec::new();
    let mut scene_timestamps = Vec::new();
    let mut estimated_bpm = 0.0;

    if let Some(ref ff_exe) = ff.ffmpeg {
        if cut_silence && Path::new(&input).exists() {
            if let Ok(pcm) = decode_audio_mono_f32(ff_exe, Path::new(&input), 16_000) {
                keep_intervals = detect_speech_intervals(&pcm, 16_000, -34.0, -40.0, 350, 90);
            }
        }
        if detect_scenes && Path::new(&input).exists() {
            if let Ok(scenes) = detect_scenes_ffmpeg(ff_exe, Path::new(&input)) {
                scene_timestamps = scenes;
            }
        }
        if beat_sync {
            if let Some(ref mpath) = music_track {
                if Path::new(mpath).exists() {
                    if let Ok(pcm) = decode_audio_mono_f32(ff_exe, Path::new(mpath), 22_050) {
                        let (beats, bpm) = detect_beat_onsets(&pcm, 22_050);
                        beat_timestamps = beats;
                        estimated_bpm = bpm;
                    }
                }
            }
        }
    }

    let mut plan = EditPlan {
        input_video: input,
        output_video: output,
        music_track,
        cut_silence,
        beat_sync,
        detect_scenes,
        aspect,
        blur_fill,
        lut_preset,
        lut_cube_path,
        normalize_audio,
        duck_music,
        zoom_punch_on_beats,
        caption_text,
        encoder,
        keep_intervals,
        beat_timestamps,
        scene_timestamps,
        estimated_bpm,
        filter_complex: String::new(),
        cli_preview: String::new(),
    };

    let args = compile_ffmpeg_args(&plan, None);
    if let Some(fc_idx) = args.iter().position(|a| a == "-filter_complex") {
        if let Some(fc_val) = args.get(fc_idx + 1) {
            plan.filter_complex = fc_val.clone();
        }
    }
    plan.cli_preview = format!("ffmpeg {}", args.join(" "));
    Ok(plan)
}

pub fn compile_ffmpeg_args(plan: &EditPlan, ass_path: Option<&Path>) -> Vec<String> {
    let mut args = vec!["-y".into(), "-hide_banner".into(), "-i".into(), plan.input_video.clone()];
    if let Some(ref m) = plan.music_track {
        args.push("-i".into());
        args.push(m.clone());
    }

    let mut v_filters: Vec<String> = Vec::new();
    let mut a_filters: Vec<String> = Vec::new();
    let mut fc_parts: Vec<String> = Vec::new();

    // 1. Jump-cut keep intervals (concat trim/atrim)
    let mut v_label = "0:v".to_string();
    let mut a_label = "0:a".to_string();
    if plan.cut_silence && !plan.keep_intervals.is_empty() {
        let segs = plan.keep_intervals.iter().take(48).enumerate();
        let mut concat_inputs = String::new();
        let mut count = 0usize;
        for (idx, iv) in segs {
            fc_parts.push(format!(
                "[0:v]trim=start={:.3}:end={:.3},setpts=PTS-STARTPTS[v{}]",
                iv.start, iv.end, idx
            ));
            fc_parts.push(format!(
                "[0:a]atrim=start={:.3}:end={:.3},asetpts=PTS-STARTPTS[a{}]",
                iv.start, iv.end, idx
            ));
            concat_inputs.push_str(&format!("[v{}][a{}]", idx, idx));
            count += 1;
        }
        fc_parts.push(format!("{}concat=n={}:v=1:a=1[vc][ac]", concat_inputs, count));
        v_label = "vc".into();
        a_label = "ac".into();
    }

    // 2. Beat-synced zoom punch keyframes
    if plan.zoom_punch_on_beats && !plan.beat_timestamps.is_empty() {
        let conds: Vec<String> = plan
            .beat_timestamps
            .iter()
            .take(32)
            .map(|t| format!("between(t,{:.3},{:.3})", t, t + 0.14))
            .collect();
        let expr = format!("if({},1.08,1.0)", conds.join("+"));
        v_filters.push(format!("crop=iw/({e}):ih/({e}):(iw-iw/({e}))/2:(ih-ih/({e}))/2", e = expr));
    }

    // 3. Smart Reframing (16:9, 9:16, 1:1)
    if let Some((w, h)) = plan.aspect.dimensions() {
        if plan.blur_fill {
            let fg_bg = format!(
                "[{}]split[fg_r][bg_r];[bg_r]scale={}:{}:force_original_aspect_ratio=increase,crop={}:{},boxblur=20:5[bg_b];[fg_r]scale={}:{}:force_original_aspect_ratio=decrease[fg_s];[bg_b][fg_s]overlay=(W-w)/2:(H-h)/2[vreframed]",
                v_label, w, h, w, h, w, h
            );
            fc_parts.push(fg_bg);
            v_label = "vreframed".into();
        } else {
            v_filters.push(format!(
                "scale={}:{}:force_original_aspect_ratio=increase,crop={}:{}",
                w, h, w, h
            ));
        }
    }

    // 4. Color Grading (.cube LUT or built-in preset)
    if let Some(ref cube) = plan.lut_cube_path {
        let escaped = cube.replace('\\', "/").replace(':', "\\:");
        v_filters.push(format!("lut3d=file='{}'", escaped));
    } else if let Some(ref preset) = plan.lut_preset {
        let grade = match preset.as_str() {
            "teal-orange" => "eq=contrast=1.12:saturation=1.18,colorbalance=rs=-0.06:gs=-0.02:bs=0.08:rh=0.09:gh=0.02:bh=-0.07,unsharp=5:5:0.4",
            "noir" => "hue=s=0,eq=contrast=1.22:brightness=-0.03,unsharp=5:5:0.5",
            "warm" => "eq=contrast=1.06:saturation=1.12,colorbalance=rs=0.07:gs=0.03:bs=-0.06",
            _ => "eq=contrast=1.10:saturation=1.12:brightness=0.01,colorbalance=rs=-0.03:bs=0.05:rh=0.04:bh=-0.04,unsharp=5:5:0.35",
        };
        v_filters.push(grade.to_string());
    }

    // 5. Kinetic .ass captions
    if let Some(ass) = ass_path {
        let escaped = ass.to_string_lossy().replace('\\', "/").replace(':', "\\:");
        v_filters.push(format!("ass='{}'", escaped));
    }

    if !v_filters.is_empty() {
        fc_parts.push(format!("[{}]{}[vout]", v_label, v_filters.join(",")));
        v_label = "vout".into();
    }

    // 6. Audio Mixing, Sidechain Ducking & Loudnorm
    if plan.music_track.is_some() {
        if plan.duck_music {
            fc_parts.push(format!(
                "[1:a]volume=0.45[m_vol];[m_vol][{}]sidechaincompress=threshold=0.03:ratio=6:attack=25:release=250[m_duck];[{}][m_duck]amix=inputs=2:duration=first[amixed]",
                a_label, a_label
            ));
        } else {
            fc_parts.push(format!(
                "[1:a]volume=0.35[m_vol];[{}][m_vol]amix=inputs=2:duration=first[amixed]",
                a_label
            ));
        }
        a_label = "amixed".into();
    }

    if plan.normalize_audio {
        a_filters.push("loudnorm=I=-14:TP=-1.5:LRA=11".into());
    }
    if !a_filters.is_empty() {
        fc_parts.push(format!("[{}]{}[aout]", a_label, a_filters.join(",")));
        a_label = "aout".into();
    }

    if !fc_parts.is_empty() {
        args.push("-filter_complex".into());
        args.push(fc_parts.join(";"));
        args.push("-map".into());
        args.push(if v_label.contains(':') { v_label.clone() } else { format!("[{}]", v_label) });
        args.push("-map".into());
        args.push(if a_label.contains(':') { a_label.clone() } else { format!("[{}]", a_label) });
    }

    args.push("-c:v".into());
    args.push(plan.encoder.clone());
    if plan.encoder == "libx264" {
        args.push("-preset".into());
        args.push("veryfast".into());
        args.push("-crf".into());
        args.push("20".into());
    }
    args.push("-c:a".into());
    args.push("aac".into());
    args.push("-b:a".into());
    args.push("192k".into());
    args.push("-movflags".into());
    args.push("+faststart".into());
    args.push(plan.output_video.clone());
    args
}

pub fn generate_ass_captions(path: &Path, text: &str, total_secs: f64) -> Result<()> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Ok(());
    }
    let chunks: Vec<String> = words.chunks(4).map(|c| c.join(" ")).collect();
    let step = (total_secs / chunks.len().max(1) as f64).max(1.2);

    let mut ass = String::from(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 1080\nPlayResY: 1920\n\n\
         [V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Kinetic,Segoe UI,62,&H00FFFFFF,&H0000D7FF,&H00121212,&H80000000,-1,0,0,0,100,100,0,0,1,4,2,2,40,40,180,1\n\n\
         [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );

    for (i, line) in chunks.iter().enumerate() {
        let t0 = i as f64 * step;
        let t1 = (i + 1) as f64 * step;
        ass.push_str(&format!(
            "Dialogue: 0,{},{},Kinetic,,0,0,0,,{{\\fad(90,90)}}{}\n",
            fmt_ass_time(t0),
            fmt_ass_time(t1),
            line
        ));
    }
    std::fs::write(path, ass)?;
    Ok(())
}

fn fmt_ass_time(secs: f64) -> String {
    let h = (secs / 3600.0).floor() as u32;
    let m = ((secs % 3600.0) / 60.0).floor() as u32;
    let s = secs % 60.0;
    format!("{}:{:02}:{:05.2}", h, m, s)
}

pub fn detect_scenes_ffmpeg(ffmpeg: &Path, input: &Path) -> Result<Vec<f64>> {
    let out = Command::new(ffmpeg)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-v",
            "info",
            "-i",
            input.to_str().context("Non-UTF8 path")?,
            "-vf",
            "scdet=threshold=12:sc_pass=1,showinfo",
            "-f",
            "null",
            "-",
        ])
        .output()
        .context("Failed to run FFmpeg scdet scene detection")?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut times = Vec::new();
    for line in stderr.lines() {
        if let Some(idx) = line.find("pts_time:") {
            let rest = &line[idx + 9..];
            let num_s: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            if let Ok(t) = num_s.parse::<f64>() {
                if times.last().map(|&p: &f64| (t - p).abs() > 0.4).unwrap_or(true) {
                    times.push((t * 1000.0).round() / 1000.0);
                }
            }
        }
    }
    Ok(times)
}

pub fn probe_media(ffprobe: &Path, input: &Path) -> Result<MediaInfo> {
    let out = Command::new(ffprobe)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            input.to_str().context("Invalid path")?,
        ])
        .output()
        .context("Failed to spawn ffprobe")?;

    let v: serde_json::Value = serde_json::from_slice(&out.stdout).context("Invalid ffprobe JSON")?;
    let duration_secs = v
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);

    let mut width = 1920;
    let mut height = 1080;
    let mut fps = 30.0;
    let mut has_audio = false;

    if let Some(streams) = v.get("streams").and_then(|s| s.as_array()) {
        for st in streams {
            let codec_type = st.get("codec_type").and_then(|c| c.as_str()).unwrap_or("");
            if codec_type == "video" {
                width = st.get("width").and_then(|x| x.as_u64()).unwrap_or(1920) as u32;
                height = st.get("height").and_then(|x| x.as_u64()).unwrap_or(1080) as u32;
                if let Some(rate) = st.get("avg_frame_rate").and_then(|x| x.as_str()) {
                    if let Some((n, d)) = rate.split_once('/') {
                        let nn = n.parse::<f64>().unwrap_or(30.0);
                        let dd = d.parse::<f64>().unwrap_or(1.0);
                        if dd > 0.0 && nn > 0.0 {
                            fps = nn / dd;
                        }
                    }
                }
            } else if codec_type == "audio" {
                has_audio = true;
            }
        }
    }

    Ok(MediaInfo {
        duration_secs,
        width,
        height,
        fps,
        has_audio,
    })
}

pub fn probe_best_h264_encoder(ffmpeg: &Path) -> String {
    let Ok(out) = Command::new(ffmpeg)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-hide_banner", "-encoders"])
        .output()
    else {
        return "libx264".into();
    };
    let txt = String::from_utf8_lossy(&out.stdout);
    for hw in ["h264_nvenc", "h264_qsv", "h264_amf"] {
        if txt.contains(hw) {
            return hw.to_string();
        }
    }
    "libx264".into()
}

pub fn decode_audio_mono_f32(ffmpeg: &Path, input: &Path, sample_rate: u32) -> Result<Vec<f32>> {
    let mut child = Command::new(ffmpeg)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-v",
            "error",
            "-i",
            input.to_str().context("Non-UTF8 path")?,
            "-vn",
            "-ac",
            "1",
            "-ar",
            &sample_rate.to_string(),
            "-f",
            "f32le",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;

    let mut raw = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout.read_to_end(&mut raw)?;
    }
    let _ = child.wait();
    let samples: Vec<f32> = raw
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Ok(samples)
}

pub fn execute_edit_plan(
    plan: &EditPlan,
    paths: &AppPaths,
    on_progress: impl Fn(f32, String),
) -> Result<String> {
    let ff = paths.resolve_ffmpeg();
    let ffmpeg = ff
        .ffmpeg
        .context("FFmpeg not found. Run scripts/download_ffmpeg.ps1 or install ffmpeg on PATH.")?;

    let duration = if let Some(ref ffprobe) = ff.ffprobe {
        probe_media(ffprobe, Path::new(&plan.input_video))
            .map(|m| m.duration_secs)
            .unwrap_or(30.0)
    } else {
        30.0
    };

    let ass_tmp = plan.caption_text.as_ref().and_then(|txt| {
        let p = std::env::temp_dir().join("friday_captions.ass");
        generate_ass_captions(&p, txt, duration.max(5.0)).ok()?;
        Some(p)
    });

    let mut args = compile_ffmpeg_args(plan, ass_tmp.as_deref());
    // Insert -progress pipe:1 right after -y
    args.insert(1, "-progress".into());
    args.insert(2, "pipe:1".into());
    args.insert(3, "-nostats".into());

    let mut child = Command::new(&ffmpeg)
        .creation_flags(CREATE_NO_WINDOW)
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Failed to start FFmpeg render")?;

    let started = Instant::now();
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(us_str) = line.strip_prefix("out_time_us=") {
                if let Ok(us) = us_str.trim().parse::<f64>() {
                    let cur_sec = us / 1_000_000.0;
                    let pct = ((cur_sec / duration.max(0.1)) * 100.0).clamp(0.0, 99.5) as f32;
                    let elapsed = started.elapsed().as_secs_f64();
                    let eta = if pct > 1.0 {
                        elapsed * (100.0 - pct as f64) / pct as f64
                    } else {
                        0.0
                    };
                    on_progress(pct, format!("Rendering {:.1}% (ETA {:.0}s)", pct, eta));
                }
            }
        }
    }

    let status = child.wait()?;
    if let Some(p) = ass_tmp {
        let _ = std::fs::remove_file(p);
    }

    if !status.success() {
        let mut err_msg = String::new();
        if let Some(mut se) = child.stderr.take() {
            let _ = se.read_to_string(&mut err_msg);
        }
        bail!("FFmpeg failed: {}", err_msg.lines().last().unwrap_or("unknown error"));
    }

    on_progress(100.0, format!("Rendered -> {}", plan.output_video));
    Ok(format!("Video rendered: {}", plan.output_video))
}

fn split_shell_aware_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for c in s.chars() {
        if c == '"' {
            in_quotes = !in_quotes;
        } else if c.is_whitespace() && !in_quotes {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn extract_quoted_caption(s: &str) -> Option<String> {
    let lower = s.to_lowercase();
    if let Some(idx) = lower.find("caption ") {
        let rest = s[idx + 8..].trim();
        if let Some(stripped) = rest.strip_prefix('"') {
            if let Some(end) = stripped.find('"') {
                return Some(stripped[..end].to_string());
            }
        }
        return Some(rest.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_silence_removal_hysteresis() {
        let sr = 16_000u32;
        let mut pcm = vec![0.0_f32; sr as usize * 3];
        // Active speech from 0.5s to 1.2s and 2.0s to 2.7s
        for i in (sr as usize / 2)..(sr as usize * 12 / 10) {
            pcm[i] = 0.2 * (2.0 * PI * 220.0 * i as f32 / sr as f32).sin();
        }
        for i in (sr as usize * 2)..(sr as usize * 27 / 10) {
            pcm[i] = 0.2 * (2.0 * PI * 220.0 * i as f32 / sr as f32).sin();
        }
        let ivs = detect_speech_intervals(&pcm, sr, -34.0, -40.0, 350, 50);
        assert_eq!(ivs.len(), 2);
        assert!(ivs[0].start < 0.6 && ivs[0].end > 1.15);
        assert!(ivs[1].start < 2.05 && ivs[1].end > 2.65);
    }

    #[test]
    fn test_beat_onset_detection_120bpm() {
        let sr = 22_050u32;
        let mut pcm = vec![0.0_f32; sr as usize * 4];
        // Click impulses every 0.5s (120 BPM)
        for beat in 0..8 {
            let start = (beat as f64 * 0.5 * sr as f64) as usize;
            for k in 0..400 {
                if start + k < pcm.len() {
                    let env = (-((k as f32) / 120.0)).exp();
                    pcm[start + k] = 0.9 * env * (2.0 * PI * 140.0 * k as f32 / sr as f32).sin();
                }
            }
        }
        let (beats, bpm) = detect_beat_onsets(&pcm, sr);
        assert!(beats.len() >= 5, "Expected >= 5 detected beats, got {:?}", beats);
        assert!((110.0..=130.0).contains(&bpm), "Expected ~120 BPM, got {}", bpm);
    }

    #[test]
    fn test_edit_plan_parser_and_filter_compiler() {
        let paths = AppPaths::resolve();
        let mut plan = parse_edit_request(
            "edit clip.mp4: cut silence, sync to track.mp3, vertical 9:16, cinematic lut, normalize audio",
            &paths,
        )
        .unwrap();
        plan.keep_intervals = vec![TimeInterval { start: 0.5, end: 2.0 }, TimeInterval { start: 3.0, end: 5.0 }];
        plan.beat_timestamps = vec![0.5, 1.0, 1.5];
        let args = compile_ffmpeg_args(&plan, None);
        let joined = args.join(" ");
        assert!(joined.contains("trim=start=0.500:end=2.000"));
        assert!(joined.contains("1080:1920"));
        assert!(joined.contains("loudnorm=I=-14"));
        assert!(joined.contains("amix=inputs=2"));
    }
}
