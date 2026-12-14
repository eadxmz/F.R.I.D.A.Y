use anyhow::{bail, Context, Result};
use windows::core::Interface;
use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, IUIAutomationRangeValuePattern,
    TreeScope_Descendants, UIA_InvokePatternId, UIA_RangeValuePatternId,
    UIA_SliderControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, GetWindowTextW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_LEFT, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_RIGHT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

use crate::gui_auto;
use crate::sys_gov;
use crate::vision_ocr;

#[derive(Debug, Clone, PartialEq)]
pub enum MediaAction {
    Play,
    Pause,
    TogglePlayPause,
    NextTrack,
    PrevTrack,
    Mute,
    Unmute,
    VolumeUp(f32),
    VolumeDown(f32),
    VolumeSet(f32),
    SeekRelative(i64), // signed seconds
    SeekAbsolute(u64), // seconds from 0
    SkipIntro,
    SkipOutro,
    NextEpisode,
}

pub fn parse_media_command(raw: &str) -> Option<MediaAction> {
    let lower = raw.trim().to_lowercase();
    let clean = lower
        .trim_start_matches("hey friday ")
        .trim_start_matches("friday ")
        .trim_start_matches("please ")
        .trim();

    if matches!(clean, "pause" | "pause video" | "pause media" | "pause playback") {
        return Some(MediaAction::Pause);
    }
    if matches!(clean, "play" | "play video" | "unpause" | "resume" | "resume video" | "resume playback") {
        return Some(MediaAction::Play);
    }
    if matches!(clean, "play pause" | "toggle play" | "toggle playback") {
        return Some(MediaAction::TogglePlayPause);
    }
    if matches!(clean, "next" | "next track" | "next video") {
        return Some(MediaAction::NextTrack);
    }
    if matches!(clean, "prev" | "previous" | "previous track" | "previous video") {
        return Some(MediaAction::PrevTrack);
    }

    if clean == "mute" || clean == "mute audio" || clean == "mute volume" {
        return Some(MediaAction::Mute);
    }
    if clean == "unmute" || clean == "unmute audio" || clean == "unmute volume" {
        return Some(MediaAction::Unmute);
    }
    if clean == "volume up" || clean == "vol up" || clean == "louder" {
        return Some(MediaAction::VolumeUp(10.0));
    }
    if clean == "volume down" || clean == "vol down" || clean == "quieter" {
        return Some(MediaAction::VolumeDown(10.0));
    }
    if let Some(rest) = clean
        .strip_prefix("increase volume by ")
        .or_else(|| clean.strip_prefix("volume up by "))
        .or_else(|| clean.strip_prefix("turn up volume by "))
    {
        if let Some(n) = extract_first_f32(rest) {
            return Some(MediaAction::VolumeUp(n));
        }
    }
    if let Some(rest) = clean
        .strip_prefix("decrease volume by ")
        .or_else(|| clean.strip_prefix("volume down by "))
        .or_else(|| clean.strip_prefix("lower volume by "))
    {
        if let Some(n) = extract_first_f32(rest) {
            return Some(MediaAction::VolumeDown(n));
        }
    }
    if let Some(rest) = clean
        .strip_prefix("set volume to ")
        .or_else(|| clean.strip_prefix("set volume "))
        .or_else(|| clean.strip_prefix("volume to "))
        .or_else(|| clean.strip_prefix("volume "))
    {
        if let Some(n) = extract_first_f32(rest) {
            return Some(MediaAction::VolumeSet(n));
        }
    }

    // Skip intro / outro / next episode
    if matches!(
        clean,
        "skip intro" | "skip opening" | "skip op" | "skip recap"
    ) || clean.starts_with("skip op ")
    {
        return Some(MediaAction::SkipIntro);
    }
    if matches!(clean, "skip outro" | "skip ending" | "skip ed" | "skip credits") {
        return Some(MediaAction::SkipOutro);
    }
    if matches!(clean, "next episode" | "play next episode" | "skip to next episode") {
        return Some(MediaAction::NextEpisode);
    }

    // Relative seeking
    for prefix in [
        "forward ", "skip ahead ", "fast forward ", "skip forward ", "seek forward ", "ahead ",
    ] {
        if let Some(rest) = clean.strip_prefix(prefix) {
            if let Some(secs) = parse_duration_seconds(rest) {
                return Some(MediaAction::SeekRelative(secs as i64));
            }
        }
    }
    for prefix in [
        "rewind ", "go back ", "skip back ", "seek back ", "back ",
    ] {
        if let Some(rest) = clean.strip_prefix(prefix) {
            if let Some(secs) = parse_duration_seconds(rest) {
                return Some(MediaAction::SeekRelative(-(secs as i64)));
            }
        }
    }

    // Exact timestamp seeking
    for prefix in [
        "go to ", "jump to ", "seek to ", "skip to ", "timestamp ",
    ] {
        if let Some(rest) = clean.strip_prefix(prefix) {
            if let Some(secs) = parse_timestamp_seconds(rest) {
                return Some(MediaAction::SeekAbsolute(secs));
            }
        }
    }

    None
}

pub fn parse_timestamp_seconds(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.contains(':') {
        let parts: Vec<&str> = s.split(':').map(str::trim).collect();
        match parts.len() {
            2 => {
                let m = parts[0].parse::<u64>().ok()?;
                let sec = parts[1].parse::<u64>().ok()?;
                if sec < 60 {
                    return Some(m * 60 + sec);
                }
            }
            3 => {
                let h = parts[0].parse::<u64>().ok()?;
                let m = parts[1].parse::<u64>().ok()?;
                let sec = parts[2].parse::<u64>().ok()?;
                if m < 60 && sec < 60 {
                    return Some(h * 3600 + m * 60 + sec);
                }
            }
            _ => {}
        }
        return None;
    }
    parse_duration_seconds(s)
}

pub fn parse_duration_seconds(raw: &str) -> Option<u64> {
    let lower = raw.trim().to_lowercase();
    let cleaned = lower
        .replace("hours", "h")
        .replace("hour", "h")
        .replace("hrs", "h")
        .replace("hr", "h")
        .replace("minutes", "m")
        .replace("minute", "m")
        .replace("mins", "m")
        .replace("min", "m")
        .replace("seconds", "s")
        .replace("second", "s")
        .replace("secs", "s")
        .replace("sec", "s");

    let mut total = 0u64;
    let mut num_buf = String::new();
    let mut matched_any = false;

    for ch in cleaned.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else if matches!(ch, 'h' | 'm' | 's') {
            if let Ok(v) = num_buf.parse::<u64>() {
                total += match ch {
                    'h' => v * 3600,
                    'm' => v * 60,
                    _ => v,
                };
                matched_any = true;
            }
            num_buf.clear();
        } else if !ch.is_whitespace() && !num_buf.is_empty() {
            return None;
        }
    }
    if !num_buf.is_empty() {
        if let Ok(v) = num_buf.parse::<u64>() {
            total += v;
            matched_any = true;
        }
    }
    matched_any.then_some(total)
}

fn extract_first_f32(s: &str) -> Option<f32> {
    s.split_whitespace()
        .find_map(|w| w.trim_end_matches('%').parse::<f32>().ok())
}

pub fn execute_media_action(action: MediaAction) -> Result<String> {
    match action {
        MediaAction::Play => smtc_play_pause("play"),
        MediaAction::Pause => smtc_play_pause("pause"),
        MediaAction::TogglePlayPause => smtc_play_pause("toggle"),
        MediaAction::NextTrack => {
            if smtc_skip_track(true).is_ok() {
                return Ok("Skipped to next track.".into());
            }
            gui_auto::send_shortcut(&[VK_MEDIA_NEXT_TRACK])?;
            Ok("Skipped to next track.".into())
        }
        MediaAction::PrevTrack => {
            if smtc_skip_track(false).is_ok() {
                return Ok("Returned to previous track.".into());
            }
            gui_auto::send_shortcut(&[VK_MEDIA_PREV_TRACK])?;
            Ok("Returned to previous track.".into())
        }
        MediaAction::Mute => sys_gov::control_audio("mute"),
        MediaAction::Unmute => sys_gov::control_audio("unmute"),
        MediaAction::VolumeUp(delta) => sys_gov::adjust_volume_by(delta),
        MediaAction::VolumeDown(delta) => sys_gov::adjust_volume_by(-delta),
        MediaAction::VolumeSet(level) => sys_gov::control_audio(&format!("volume {}", level)),
        MediaAction::SeekRelative(delta_secs) => seek_relative(delta_secs),
        MediaAction::SeekAbsolute(target_secs) => seek_absolute(target_secs),
        MediaAction::SkipIntro => skip_player_segment(&[
            "skip intro", "skip opening", "skip op", "skip recap", "skip",
        ], Some(85)),
        MediaAction::SkipOutro => skip_player_segment(&[
            "skip outro", "skip ending", "skip ed", "skip credits", "next episode",
        ], None),
        MediaAction::NextEpisode => skip_player_segment(&[
            "next episode", "next ep", "play next", "next",
        ], None),
    }
}

fn smtc_play_pause(mode: &str) -> Result<String> {
    let ok = (|| -> Result<bool> {
        let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.get()?;
        let session = mgr.GetCurrentSession().context("No active media session")?;
        let res = match mode {
            "play" => session.TryPlayAsync()?.get()?,
            "pause" => session.TryPauseAsync()?.get()?,
            _ => session.TryTogglePlayPauseAsync()?.get()?,
        };
        Ok(res)
    })();

    if matches!(ok, Ok(true)) {
        return Ok(match mode {
            "play" => "Resumed playback.".into(),
            "pause" => "Paused playback.".into(),
            _ => "Toggled playback.".into(),
        });
    }
    gui_auto::send_shortcut(&[VK_MEDIA_PLAY_PAUSE])?;
    Ok(match mode {
        "play" => "Resumed media playback.".into(),
        "pause" => "Paused media playback.".into(),
        _ => "Toggled media playback.".into(),
    })
}

fn smtc_skip_track(next: bool) -> Result<()> {
    let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.get()?;
    let session = mgr.GetCurrentSession()?;
    if next {
        let _ = session.TrySkipNextAsync()?.get()?;
    } else {
        let _ = session.TrySkipPreviousAsync()?.get()?;
    }
    Ok(())
}

fn seek_relative(delta_secs: i64) -> Result<String> {
    // 1. Try Windows SMTC timeline seek
    if let Ok(pos_msg) = (|| -> Result<String> {
        let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.get()?;
        let session = mgr.GetCurrentSession()?;
        let tl = session.GetTimelineProperties()?;
        let cur_ticks = tl.Position()?.Duration;
        let end_ticks = tl.EndTime()?.Duration;
        let delta_ticks = delta_secs * 10_000_000;
        let target_ticks = (cur_ticks + delta_ticks).clamp(0, end_ticks.max(cur_ticks + delta_ticks.max(0)));
        if session.TryChangePlaybackPositionAsync(target_ticks)?.get()? {
            let secs = (target_ticks / 10_000_000) as u64;
            return Ok(format!(
                "{} {}s (now at {}).",
                if delta_secs >= 0 { "Forwarded" } else { "Rewound" },
                delta_secs.abs(),
                fmt_mmss(secs)
            ));
        }
        bail!("SMTC rejected relative seek")
    })() {
        return Ok(pos_msg);
    }

    // 2. Fallback: player-aware arrow key bursts (5s per Left/Right arrow in YouTube/VLC/browsers)
    let steps = ((delta_secs.abs() + 2) / 5).clamp(1, 24);
    let vk = if delta_secs >= 0 { VK_RIGHT } else { VK_LEFT };
    for _ in 0..steps {
        gui_auto::send_shortcut(&[vk])?;
        std::thread::sleep(std::time::Duration::from_millis(22));
    }
    Ok(format!(
        "{} ~{}s in active player.",
        if delta_secs >= 0 { "Skipped ahead" } else { "Rewound" },
        steps * 5
    ))
}

fn seek_absolute(target_secs: u64) -> Result<String> {
    // Strategy 1: Windows SMTC exact timestamp seek
    if let Ok(msg) = (|| -> Result<String> {
        let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.get()?;
        let session = mgr.GetCurrentSession()?;
        let target_ticks = (target_secs as i64) * 10_000_000;
        if session.TryChangePlaybackPositionAsync(target_ticks)?.get()? {
            return Ok(format!("Jumped to {}.", fmt_mmss(target_secs)));
        }
        bail!("SMTC seek unsupported")
    })() {
        return Ok(msg);
    }

    // Strategy 2: VLC / desktop media player Ctrl+T Go-To-Time dialog
    if let Some(title) = foreground_window_title() {
        let tl = title.to_lowercase();
        if tl.contains("vlc") || tl.contains("mpc") || tl.contains("potplayer") || tl.contains("mpv") {
            gui_auto::send_shortcut(&[VK_CONTROL, b'T' as u16])?;
            std::thread::sleep(std::time::Duration::from_millis(140));
            let formatted = fmt_hhmmss(target_secs);
            gui_auto::type_unicode_text(&formatted)?;
            gui_auto::send_shortcut(&[0x0D])?; // Enter
            return Ok(format!("Jumped to {} via Go-To-Time.", formatted));
        }
    }

    // Strategy 3: UIAutomation RangeValuePattern seek slider on foreground window
    if let Ok(msg) = uia_seek_slider_seconds(target_secs) {
        return Ok(msg);
    }

    bail!("Active player does not expose SMTC timeline or seek slider for exact timestamp {}", fmt_mmss(target_secs))
}

fn uia_seek_slider_seconds(target_secs: u64) -> Result<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<String> {
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let fg = GetForegroundWindow();
            if fg.is_invalid() {
                bail!("No foreground window");
            }
            let root = auto.ElementFromHandle(fg)?;
            let cond = auto.CreateTrueCondition()?;
            let arr = root.FindAll(TreeScope_Descendants, &cond)?;
            let count = arr.Length().unwrap_or(0).min(180);
            for i in 0..count {
                if let Ok(el) = arr.GetElement(i) {
                    if el.CurrentControlType().ok() == Some(UIA_SliderControlTypeId) {
                        if let Ok(pat_unk) = el.GetCurrentPattern(UIA_RangeValuePatternId) {
                            if let Ok(range) = pat_unk.cast::<IUIAutomationRangeValuePattern>() {
                                let min_v = range.CurrentMinimum().unwrap_or(0.0);
                                let max_v = range.CurrentMaximum().unwrap_or(0.0);
                                if max_v > 10.0 && (target_secs as f64) <= max_v {
                                    let clamped = (target_secs as f64).clamp(min_v, max_v);
                                    range.SetValue(clamped)?;
                                    return Ok(format!("Seeked player slider to {}.", fmt_mmss(target_secs)));
                                }
                            }
                        }
                        if let Ok(rect) = el.CurrentBoundingRectangle() {
                            if rect.right - rect.left > 180 {
                                // Best effort percentage if SMTC provides EndTime
                                if let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync().and_then(|op| op.get()) {
                                    if let Ok(sess) = mgr.GetCurrentSession() {
                                        if let Ok(tl) = sess.GetTimelineProperties() {
                                            if let Ok(end) = tl.EndTime() {
                                                let total = (end.Duration / 10_000_000).max(1) as f64;
                                                let ratio = (target_secs as f64 / total).clamp(0.0, 1.0);
                                                let click_x = rect.left + ((rect.right - rect.left) as f64 * ratio) as i32;
                                                let click_y = (rect.top + rect.bottom) / 2;
                                                gui_auto::click_at(click_x, click_y, false, false)?;
                                                return Ok(format!("Clicked timeline at {}.", fmt_mmss(target_secs)));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            bail!("No seek slider found")
        })();
        CoUninitialize();
        res
    }
}

fn skip_player_segment(patterns: &[&str], fallback_jump_secs: Option<i64>) -> Result<String> {
    // 1. UIAutomation accessible button scan + InvokePattern / click
    if let Some((name, cx, cy)) = find_uia_skip_button(patterns) {
        let _ = gui_auto::click_at(cx, cy, false, false);
        return Ok(format!("Clicked '{}'.", name));
    }

    // 2. Fast DXGI foreground capture -> WinRT OCR bounding-box click -> immediate memory trim
    if let Some((matched, cx, cy)) = find_ocr_skip_button(patterns) {
        let _ = gui_auto::click_at(cx, cy, false, false);
        sys_gov::trim_working_set();
        return Ok(format!("Clicked on-screen '{}'.", matched));
    }
    sys_gov::trim_working_set();

    // 3. Tertiary fallback for explicit "skip intro" / "skip op"
    if let Some(secs) = fallback_jump_secs {
        let res = seek_relative(secs)?;
        return Ok(format!("No skip button visible — {}", res));
    }

    bail!("No '{}' button found on screen.", patterns.first().copied().unwrap_or("skip"))
}

fn find_uia_skip_button(patterns: &[&str]) -> Option<(String, i32, i32)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let found = (|| -> Option<(String, i32, i32)> {
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let fg = GetForegroundWindow();
            if fg.is_invalid() {
                return None;
            }
            let root = auto.ElementFromHandle(fg).ok()?;
            let cond = auto.CreateTrueCondition().ok()?;
            let arr = root.FindAll(TreeScope_Descendants, &cond).ok()?;
            let count = arr.Length().unwrap_or(0).min(240);
            for i in 0..count {
                if let Ok(el) = arr.GetElement(i) {
                    let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                    let aid = el.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default();
                    let nl = name.to_lowercase();
                    let al = aid.to_lowercase();
                    if patterns.iter().any(|p| nl.contains(p) || al.contains(p)) {
                        if let Ok(inv_unk) = el.GetCurrentPattern(UIA_InvokePatternId) {
                            if let Ok(inv) = inv_unk.cast::<IUIAutomationInvokePattern>() {
                                if inv.Invoke().is_ok() {
                                    return Some((name, 0, 0));
                                }
                            }
                        }
                        let mut pt = POINT::default();
                        if el.GetClickablePoint(&mut pt).map(|b| b.as_bool()).unwrap_or(false) {
                            return Some((name, pt.x, pt.y));
                        }
                        if let Ok(rect) = el.CurrentBoundingRectangle() {
                            if rect.right > rect.left && rect.bottom > rect.top {
                                return Some((name, (rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2));
                            }
                        }
                    }
                }
            }
            None
        })();
        CoUninitialize();
        found
    }
}

fn find_ocr_skip_button(patterns: &[&str]) -> Option<(String, i32, i32)> {
    unsafe {
        let fg = GetForegroundWindow();
        let mut rect = RECT::default();
        if fg.is_invalid() || GetWindowRect(fg, &mut rect).is_err() {
            rect = RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            };
        }
        let (bgra, w, h) = vision_ocr::capture_dxgi_region(rect).ok()?;
        let lines = vision_ocr::ocr_lines_with_bounds(&bgra, w, h).ok()?;
        match_ocr_phrase_center(&lines, patterns, rect.left, rect.top)
    }
}

fn foreground_window_title() -> Option<String> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(fg, &mut buf);
        (len > 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn fmt_mmss(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

fn fmt_hhmmss(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{:02}:{:02}:{:02}", h, m, s)
}

pub fn match_ocr_phrase_center(
    lines: &[vision_ocr::OcrLineRect],
    patterns: &[&str],
    origin_x: i32,
    origin_y: i32,
) -> Option<(String, i32, i32)> {
    for line in lines {
        let tl = line.text.to_lowercase();
        if patterns.iter().any(|p| tl.contains(p)) {
            return Some((
                line.text.clone(),
                origin_x + (line.x + line.width * 0.5) as i32,
                origin_y + (line.y + line.height * 0.5) as i32,
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_timestamp_and_duration_parsing() {
        assert_eq!(parse_timestamp_seconds("14:25"), Some(14 * 60 + 25));
        assert_eq!(parse_timestamp_seconds("1:02:10"), Some(3730));
        assert_eq!(parse_timestamp_seconds("4 minutes 30 seconds"), Some(270));
        assert_eq!(parse_timestamp_seconds("90 seconds"), Some(90));
        assert_eq!(parse_duration_seconds("15s"), Some(15));
        assert_eq!(parse_duration_seconds("1 minute"), Some(60));
    }

    #[test]
    fn test_media_command_nlu_variants() {
        assert_eq!(parse_media_command("pause"), Some(MediaAction::Pause));
        assert_eq!(parse_media_command("resume"), Some(MediaAction::Play));
        assert_eq!(parse_media_command("forward 10 seconds"), Some(MediaAction::SeekRelative(10)));
        assert_eq!(parse_media_command("rewind 15 seconds"), Some(MediaAction::SeekRelative(-15)));
        assert_eq!(parse_media_command("go to 14:25"), Some(MediaAction::SeekAbsolute(865)));
        assert_eq!(parse_media_command("jump to 1:02:10"), Some(MediaAction::SeekAbsolute(3730)));
        assert_eq!(parse_media_command("seek to 4 minutes 30 seconds"), Some(MediaAction::SeekAbsolute(270)));
        assert_eq!(parse_media_command("skip intro"), Some(MediaAction::SkipIntro));
        assert_eq!(parse_media_command("skip opening"), Some(MediaAction::SkipIntro));
        assert_eq!(parse_media_command("skip outro"), Some(MediaAction::SkipOutro));
        assert_eq!(parse_media_command("next episode"), Some(MediaAction::NextEpisode));
        assert_eq!(parse_media_command("set volume to 40%"), Some(MediaAction::VolumeSet(40.0)));
        assert_eq!(parse_media_command("increase volume by 15"), Some(MediaAction::VolumeUp(15.0)));
    }

    #[test]
    fn test_ocr_skip_button_locator() {
        let lines = vec![
            vision_ocr::OcrLineRect { text: "Episode 12".into(), x: 20.0, y: 20.0, width: 100.0, height: 24.0 },
            vision_ocr::OcrLineRect { text: "Skip Intro".into(), x: 1600.0, y: 880.0, width: 140.0, height: 42.0 },
        ];
        let hit = match_ocr_phrase_center(&lines, &["skip intro", "skip op"], 100, 50).unwrap();
        assert_eq!(hit.0, "Skip Intro");
        assert_eq!(hit.1, 1770);
        assert_eq!(hit.2, 951);
    }
}
