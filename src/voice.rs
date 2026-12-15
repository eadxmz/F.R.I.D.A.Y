use anyhow::{bail, Context, Result};
use rustfft::{num_complex::Complex, FftPlanner};
use std::f32::consts::PI;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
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
    SpStream, SPEI_END_SR_STREAM, SPEI_RECOGNITION, SPEVENT, SPLO_STATIC, SPRAF_Active,
    SPRAF_TopLevel, SPRS_ACTIVE, SPSTATEHANDLE, SPWT_LEXICAL,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ,
};

use crate::paths::{AppPaths, PiperPaths};
use crate::sys_gov::CREATE_NO_WINDOW;

// SPDFID_WaveFormatEx GUID: {C31ADBAE-527F-4FF5-A230-F62BB61FF70C}
const SPDFID_WAVEFORMATEX_GUID: GUID =
    GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicPermissionStatus {
    Allowed,
    Denied(String),
    NoDevice(String),
}

fn collapse_windows_paths_for_speech(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    let known_exts = [
        ".lnk", ".exe", ".url", ".bat", ".cmd", ".txt", ".md", ".py", ".rs", ".mp4", ".mkv",
        ".mp3", ".wav", ".pdf", ".png", ".jpg", ".json", ".toml", ".docx", ".xlsx", ".pptx",
    ];

    while i < raw.len() {
        let is_drive_start = i + 2 < raw.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());

        if is_drive_start {
            // Find end of this path token (stopping before newline, quotes, next drive letter, or post-extension space)
            let mut j = i + 3;
            let mut last_sep = i + 2;
            let mut ext_end: Option<usize> = None;

            while j < raw.len() {
                let b = bytes[j];
                if b == b'\n' || b == b'\r' || b == b'"' || b == b'\'' || b == b'`' {
                    break;
                }
                if j + 2 < raw.len()
                    && j > i + 3
                    && b.is_ascii_alphabetic()
                    && bytes[j + 1] == b':'
                    && (bytes[j + 2] == b'\\' || bytes[j + 2] == b'/')
                    && bytes[j - 1].is_ascii_whitespace()
                {
                    break;
                }
                if b == b'\\' || b == b'/' {
                    last_sep = j;
                }
                if b.is_ascii_whitespace() {
                    let segment_after_sep = raw[last_sep + 1..j].to_ascii_lowercase();
                    if known_exts.iter().any(|ext| segment_after_sep.ends_with(ext)) {
                        ext_end = Some(j);
                        break;
                    }
                    // If no more separators appear before the next sentence/line break, stop after the filename word
                    let tail = &raw[j..];
                    let next_line = tail.split('\n').next().unwrap_or(tail);
                    if !next_line.contains('\\') && !next_line.contains('/') {
                        break;
                    }
                }
                // Advance to next UTF-8 boundary
                let ch_len = raw[j..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                j += ch_len;
            }

            let path_end = ext_end.unwrap_or(j);
            let slice = raw[i..path_end].trim_end_matches(&['.', ',', ';', '!', '?'][..]);
            let trailing_punct = &raw[i + slice.len()..path_end];

            let stem = Path::new(slice)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("application");
            out.push_str(stem);
            out.push_str(trailing_punct);
            i = path_end;
            continue;
        }

        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

pub fn sanitize_for_speech(raw: &str) -> String {
    let pre = raw
        .replace("(s)", "s")
        .replace("(es)", "es")
        .replace("F.R.I.D.A.Y.", "Friday")
        .replace("F.R.I.D.A.Y", "Friday")
        .replace("ArtCraft", "Art Craft")
        .replace("WordCraft", "Word Craft")
        .replace("DeckCraft", "Deck Craft")
        .replace("FilmCraft", "Film Craft")
        .replace("GridCraft", "Grid Craft")
        .replace("PdfCraft", "PDF Craft")
        .replace("PhotoCraft", "Photo Craft")
        .replace("C++", "C plus plus")
        .replace("->", " to ")
        .replace("=>", " equals ")
        .replace("//", " ")
        .replace(['×'], " times ")
        .replace(['÷'], " divided by ");

    let path_collapsed = collapse_windows_paths_for_speech(&pre);
    let mut cleaned = String::with_capacity(path_collapsed.len());
    for token in path_collapsed.split_whitespace() {
        let stripped = token.trim_matches(&['`', '*', '\'', '"'][..]);
        let no_ext = stripped
            .trim_end_matches(".lnk")
            .trim_end_matches(".LNK")
            .trim_end_matches(".exe")
            .trim_end_matches(".EXE")
            .trim_end_matches(".url");
        cleaned.push_str(no_ext);
        cleaned.push(' ');
    }

    cleaned
        .replace(['`', '*', '#', '|', '\\'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn split_speech_chunks(text: &str) -> Vec<String> {
    let clean = sanitize_for_speech(text);
    if clean.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = clean.chars().collect();
    let mut chunks: Vec<String> = Vec::new();
    let mut start = 0usize;
    let max_chunk_chars = 220usize;

    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        let is_end = match c {
            '?' | '!' => true,
            '.' => {
                let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
                let next_digit = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
                let next_space_or_end = i + 1 >= chars.len() || chars[i + 1].is_whitespace();
                // Keep decimal numbers like 3.14 and domain/dotted identifiers intact
                !(prev_digit && next_digit) && next_space_or_end
            }
            '\n' => true,
            _ => false,
        };

        if is_end {
            let piece: String = chars[start..=i].iter().collect();
            let trimmed = piece.trim();
            if !trimmed.is_empty() {
                // Coalesce tiny consecutive sentences (< 65 chars) when safe
                if let Some(last) = chunks.last_mut() {
                    if last.chars().count() + 1 + trimmed.chars().count() <= max_chunk_chars
                        && trimmed.chars().count() < 55
                    {
                        last.push(' ');
                        last.push_str(trimmed);
                    } else {
                        chunks.push(trimmed.to_string());
                    }
                } else {
                    chunks.push(trimmed.to_string());
                }
            }
            start = i + 1;
        }
        i += 1;
    }

    if start < chars.len() {
        let tail: String = chars[start..].iter().collect();
        let trimmed = tail.trim();
        if !trimmed.is_empty() {
            chunks.push(trimmed.to_string());
        }
    }

    // If a single run-on sentence is huge (> 260 chars), split politely on commas/semicolons
    let mut balanced = Vec::new();
    for ch in chunks {
        if ch.chars().count() <= 260 {
            balanced.push(ch);
            continue;
        }
        let mut cur = String::new();
        for seg in ch.split([',', ';']) {
            let s = seg.trim();
            if s.is_empty() {
                continue;
            }
            if !cur.is_empty() && cur.chars().count() + s.len() > 200 {
                balanced.push(cur.trim().to_string());
                cur.clear();
            }
            if !cur.is_empty() {
                cur.push_str(", ");
            }
            cur.push_str(s);
        }
        if !cur.trim().is_empty() {
            balanced.push(cur.trim().to_string());
        }
    }
    balanced
}

fn word_to_small_number(w: &str) -> Option<i64> {
    Some(match w {
        "zero" | "oh" => 0,
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "seventy" => 70,
        "eighty" => 80,
        "ninety" => 90,
        _ => return None,
    })
}

fn replace_ascii_ci(s: &str, needle: &str, replacement: &str) -> String {
    let sl = s.to_ascii_lowercase();
    if let Some(idx) = sl.find(needle) {
        format!("{}{}{}", &s[..idx], replacement, &s[idx + needle.len()..])
    } else {
        s.to_string()
    }
}

pub fn normalize_spoken_command(raw: &str, known_terms: &[String]) -> String {
    let mut s = raw
        .trim()
        .trim_matches(&['.', '!', '?', ',', ';', ':'][..])
        .to_string();

    // Strip repeated wake words and spoken conversational filler prefixes & suffixes
    // while leaving standalone bare slang ("yo", "bro", "bruh") intact for ChatEngine.
    loop {
        let lower = s.to_ascii_lowercase();
        let mut stripped = false;
        for pat in [
            "hey friday",
            "okay friday",
            "ok friday",
            "hi friday",
            "yo friday",
            "friday",
            "hey bro",
            "please",
            "can you",
            "could you",
            "would you",
            "will you",
            "go ahead and",
            "uh",
            "um",
            "like",
            "kindly",
            "yo",
            "bro",
            "bruh",
            "dude",
            "fam",
            "deadass",
            "no cap",
            "lowkey",
            "highkey",
            "ngl",
            "tbh",
            "finna",
            "tryna",
            "lemme",
            "gimme",
        ] {
            if let Some(after) = lower.strip_prefix(pat) {
                if after.starts_with(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';' | '.')) {
                    let rest = s[pat.len()..]
                        .trim_start_matches(|c: char| {
                            c.is_whitespace() || matches!(c, ',' | ':' | ';' | '.')
                        })
                        .trim()
                        .to_string();
                    if !rest.is_empty() {
                        s = rest;
                        stripped = true;
                        break;
                    }
                }
            }
        }
        if !stripped {
            for suffix in [" please", " thanks", " thank you", " friday", " bro", " bruh", " no cap", " fr"] {
                if lower.ends_with(suffix) && s.len() > suffix.len() {
                    let cut = s.len() - suffix.len();
                    let rest = s[..cut]
                        .trim_end_matches(&['.', '!', '?', ',', ';', ':'][..])
                        .trim()
                        .to_string();
                    if !rest.is_empty() {
                        s = rest;
                        stripped = true;
                        break;
                    }
                }
            }
        }
        if !stripped {
            break;
        }
    }

    let mut work = s
        .replace("art craft", "artcraft")
        .replace("Art Craft", "ArtCraft")
        .replace("word craft", "wordcraft")
        .replace("deck craft", "deckcraft")
        .replace("film craft", "filmcraft")
        .replace("grid craft", "gridcraft")
        .replace("pdf craft", "pdfcraft")
        .replace("photo craft", "photocraft");

    // Strip punctuation glued to tokens (e.g. "Open Zen." -> "Open Zen", while keeping 14:25 or C:\path).
    let clean_tokens: Vec<String> = work
        .split_whitespace()
        .map(|tok| {
            tok.trim_start_matches(&['"', '\'', '(', '['][..])
                .trim_end_matches(&['.', ',', '!', '?', ';', ':', '"', '\'', ')', ']'][..])
                .to_string()
        })
        .filter(|t| !t.is_empty())
        .collect();
    if !clean_tokens.is_empty() {
        work = clean_tokens.join(" ");
    }

    for (from, to) in [
        ("multiplied by", "*"),
        ("divided by", "/"),
        ("stop talking", "stop speaking"),
        ("shut up", "stop speaking"),
        ("be quiet", "stop speaking"),
        ("quiet please", "stop speaking"),
        ("pause speech", "pause talking"),
        ("resume speech", "resume talking"),
        ("next sentence", "next sentence"),
        ("skip sentence", "next sentence"),
        ("skip intro please", "skip intro"),
        ("skip o p", "skip op"),
        ("skip opening theme", "skip op"),
        ("lock in mode", "enable study mode"),
        ("time to lock in", "enable study mode"),
        ("lock in study mode", "enable study mode"),
        ("eye am back", "i am back"),
        ("open then", "open zen"),
        ("open send", "open zen"),
        ("open sun", "open zen"),
        ("open sin", "open zen"),
        ("open when", "open zen"),
        ("study statistics", "study stats"),
    ] {
        work = replace_ascii_ci(&work, from, to);
    }
    if work.eq_ignore_ascii_case("lock in") {
        work = "enable study mode".to_string();
    }
    if work.to_ascii_lowercase().starts_with("a joke") {
        work = "tell me a joke".to_string();
    }

    // Convert number words & math operator words token by token
    let tokens: Vec<&str> = work.split_whitespace().collect();
    let is_media_seek = {
        let low = work.to_ascii_lowercase();
        low.starts_with("go to ") || low.starts_with("jump to ") || low.starts_with("seek to ")
    };

    let mut out_tokens: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let clean_tok = tokens[i].trim_matches(&[',', '.', '!', '?', ';'][..]);
        let tl = clean_tok.to_ascii_lowercase();
        if let Some(n1) = word_to_small_number(&tl) {
            let mut val = n1;
            if i + 1 < tokens.len() {
                let t2 = tokens[i + 1].trim_matches(&[',', '.', '!', '?'][..]).to_ascii_lowercase();
                if n1 >= 20 && n1 < 100 && (1..=9).contains(&word_to_small_number(&t2).unwrap_or(0)) {
                    val += word_to_small_number(&t2).unwrap();
                    i += 1;
                } else if t2 == "hundred" {
                    val *= 100;
                    i += 1;
                    if i + 1 < tokens.len() {
                        let t3 = tokens[i + 1].trim_matches(&[',', '.', '!', '?'][..]).to_ascii_lowercase();
                        if let Some(n3) = word_to_small_number(&t3) {
                            val += n3;
                            i += 1;
                        }
                    }
                }
            }
            out_tokens.push(val.to_string());
        } else {
            let mapped = match tl.as_str() {
                "plus" | "add" if out_tokens.last().map(|p| p.chars().all(|c| c.is_ascii_digit())).unwrap_or(false) => "+",
                "minus" | "subtract" if out_tokens.last().map(|p| p.chars().all(|c| c.is_ascii_digit())).unwrap_or(false) => "-",
                "times" | "into" if out_tokens.last().map(|p| p.chars().all(|c| c.is_ascii_digit())).unwrap_or(false) => "*",
                "over" if out_tokens.last().map(|p| p.chars().all(|c| c.is_ascii_digit())).unwrap_or(false) => "/",
                "squared" => "^2",
                "cubed" => "^3",
                _ => clean_tok,
            };
            if !mapped.is_empty() {
                out_tokens.push(mapped.to_string());
            }
        }
        i += 1;
    }

    // Reconstruct spoken time pairs like "go to 14 25" -> "go to 14:25"
    if is_media_seek && out_tokens.len() == 4 {
        if let (Ok(m), Ok(sec)) = (out_tokens[2].parse::<u64>(), out_tokens[3].parse::<u64>()) {
            if sec < 60 && m <= 99 {
                return format!("{} {} {}:{:02}", out_tokens[0], out_tokens[1], m, sec);
            }
        }
    }

    let joined = out_tokens.join(" ");
    let joined_low = joined.to_ascii_lowercase();

    // Snap misspelled app targets after "open " / "launch " / "start " against known_terms
    if !known_terms.is_empty() {
        for verb in ["open ", "launch ", "start "] {
            if let Some(arg) = joined_low.strip_prefix(verb) {
                let arg_trim = arg.trim();
                if !arg_trim.is_empty()
                    && !arg_trim.contains(' ')
                    && !known_terms.iter().any(|t| t.eq_ignore_ascii_case(arg_trim))
                {
                    let max_d = if arg_trim.len() <= 4 { 1 } else { 2 };
                    let mut best: Option<(usize, &String)> = None;
                    for term in known_terms {
                        let tl = term.to_ascii_lowercase();
                        let d = crate::nlu::damerau_levenshtein(arg_trim, &tl);
                        if d <= max_d && best.map(|(bd, _)| d < bd).unwrap_or(true) {
                            best = Some((d, term));
                        }
                    }
                    if let Some((_, best_term)) = best {
                        return format!("{}{}", verb, best_term.to_ascii_lowercase());
                    }
                }
            }
        }
    }

    // Phonetic / fuzzy snap for short misheard voice commands against grammar terms
    if !known_terms.is_empty() && joined.split_whitespace().count() <= 3 {
        let mut best: Option<(f64, &String)> = None;
        for term in known_terms {
            let s = crate::nlu::fuzzy_match_score(&joined_low, term);
            if s >= 72.0 && best.map(|(bs, _)| s > bs).unwrap_or(true) {
                best = Some((s, term));
            }
        }
        if let Some((score, best_term)) = best {
            if score < 99.0 && crate::nlu::damerau_levenshtein(&joined_low, &best_term.to_ascii_lowercase()) <= 2 {
                return best_term.clone();
            }
        }
    }

    joined
}

pub fn check_microphone_permission() -> MicPermissionStatus {
    // 1. Inspect Windows CapabilityAccessManager ConsentStore registry keys
    if let Some(reason) = read_mic_consent_denied() {
        return MicPermissionStatus::Denied(reason);
    }

    // 2. Probe live WASAPI capture endpoint initialization
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let probe = (|| -> MicPermissionStatus {
            let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return MicPermissionStatus::NoDevice("Audio subsystem unavailable.".into());
            };
            let device = match enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) {
                Ok(d) => d,
                Err(e) => {
                    let hr = e.code().0 as u32;
                    if hr == 0x8007_0005 {
                        return MicPermissionStatus::Denied(
                            "Windows blocked microphone access (E_ACCESSDENIED).".into(),
                        );
                    }
                    return MicPermissionStatus::NoDevice(format!(
                        "No active microphone found (0x{:08X}).",
                        hr
                    ));
                }
            };
            let Ok(client) = device.Activate::<IAudioClient>(CLSCTX_ALL, None) else {
                return MicPermissionStatus::Denied(
                    "Unable to activate microphone capture client.".into(),
                );
            };
            let wfx = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: 16_000,
                nAvgBytesPerSec: 32_000,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            match client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                400_000,
                0,
                &wfx,
                None,
            ) {
                Ok(()) => MicPermissionStatus::Allowed,
                Err(e) => {
                    let hr = e.code().0 as u32;
                    if hr == 0x8007_0005 {
                        MicPermissionStatus::Denied(
                            "Windows Microphone Privacy is set to Deny for desktop apps.".into(),
                        )
                    } else {
                        MicPermissionStatus::NoDevice(format!(
                            "Microphone capture could not start (0x{:08X}).",
                            hr
                        ))
                    }
                }
            }
        })();
        CoUninitialize();
        probe
    }
}

fn read_mic_consent_denied() -> Option<String> {
    let subkeys = [
        (
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone",
            "Windows Microphone access is turned off in Privacy Settings.",
        ),
        (
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged",
            "Let desktop apps access your microphone is turned off in Windows Privacy Settings.",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone",
            "System-wide microphone access is disabled in Windows Privacy Settings.",
        ),
    ];

    for (hive, subkey, msg) in subkeys {
        if let Some(val) = read_reg_string(hive, subkey, "Value") {
            if val.eq_ignore_ascii_case("Deny") {
                return Some(msg.to_string());
            }
        }
    }
    None
}

fn read_reg_string(hive: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let sub_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(hive, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut buf = [0u16; 128];
        let mut bytes = (buf.len() * 2) as u32;
        let status = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut bytes,
        );
        RegCloseKey(hkey);
        if status != 0 || bytes < 2 {
            return None;
        }
        let len = (bytes as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

pub fn open_mic_privacy_settings() -> Result<()> {
    Command::new("cmd")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/c", "start", "", "ms-settings:privacy-microphone"])
        .spawn()
        .context("Failed to open Windows Microphone Privacy Settings")?;
    Ok(())
}

pub fn install_irish_voice_sync(paths: &AppPaths) -> Result<String> {
    if let Some(existing) = paths.resolve_piper() {
        return Ok(format!(
            "Piper Irish female voice already ready ({}).",
            existing.model.display()
        ));
    }

    let target_dir = paths.data_dir.join("models").join("piper");
    std::fs::create_dir_all(&target_dir)?;

    let ps_script = format!(
        r#"$ErrorActionPreference='Stop'; $d='{}';
        $zip=Join-Path $d 'piper.zip';
        if (!(Test-Path (Join-Path $d 'piper.exe'))) {{
            Invoke-WebRequest -Uri 'https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_windows_amd64.zip' -OutFile $zip;
            Expand-Archive -Path $zip -DestinationPath $d -Force;
            if (Test-Path (Join-Path $d 'piper')) {{
                Move-Item -Path (Join-Path $d 'piper\*') -Destination $d -Force;
                Remove-Item -Path (Join-Path $d 'piper') -Recurse -Force;
            }}
            Remove-Item -Path $zip -Force -ErrorAction SilentlyContinue;
        }}
        $onnx=Join-Path $d 'en_GB-jenny_dioco-medium.onnx';
        $json=Join-Path $d 'en_GB-jenny_dioco-medium.onnx.json';
        if (!(Test-Path $onnx)) {{
            Invoke-WebRequest -Uri 'https://huggingface.co/rhasspy/piper-voices/resolve/v1.0.0/en/en_GB/jenny_dioco/medium/en_GB-jenny_dioco-medium.onnx?download=true' -OutFile $onnx;
        }}
        if (!(Test-Path $json)) {{
            Invoke-WebRequest -Uri 'https://huggingface.co/rhasspy/piper-voices/resolve/v1.0.0/en/en_GB/jenny_dioco/medium/en_GB-jenny_dioco-medium.onnx.json?download=true' -OutFile $json;
        }}"#,
        target_dir.to_string_lossy().replace('\'', "''")
    );

    let out = Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &ps_script])
        .output()
        .context("Failed to run Piper installer")?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("Piper download failed: {}", err.trim());
    }

    if let Some(installed) = paths.resolve_piper() {
        Ok(format!(
            "Installed offline Irish female voice ({}).",
            installed.model.display()
        ))
    } else {
        bail!("Piper installer finished but model files were not found.")
    }
}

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
    pub paused: Arc<AtomicBool>,
    pub muted: Arc<AtomicBool>,
    pub piper_healthy: Arc<AtomicBool>,
    skip_requested: Arc<AtomicBool>,
    pub last_error: Arc<Mutex<Option<String>>>,
    actor_done: Arc<AtomicBool>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl LocalTtsEngine {
    /// Verifies at startup that Piper (`en_GB-jenny_dioco-medium.onnx`) is present AND synthesizes valid PCM.
    /// Never silently degrades to Microsoft David / SAPI.
    pub fn startup_piper_self_test(paths: &AppPaths) -> Result<(PathBuf, u32)> {
        let pp = paths.resolve_piper().context(
            "PIPER_REPAIR_NEEDED: Piper neural TTS (piper.exe + en_GB-jenny_dioco-medium.onnx) is missing.",
        )?;
        let sr = pp
            .config
            .as_ref()
            .and_then(|c| read_piper_sample_rate(c))
            .unwrap_or(22_050);
        let pcm = synthesize_piper_raw_pcm(&pp, "Ready.")
            .map_err(|e| anyhow::anyhow!("PIPER_REPAIR_NEEDED: {}", e))?;
        if pcm.len() < 1000 {
            anyhow::bail!(
                "PIPER_REPAIR_NEEDED: Piper returned invalid short PCM buffer ({} bytes).",
                pcm.len()
            );
        }
        Ok((pp.model, sr))
    }

    pub fn new(paths: &AppPaths, is_speaking: Arc<AtomicBool>) -> Result<Self> {
        let active_seq = Arc::new(AtomicU64::new(0));
        let paused = Arc::new(AtomicBool::new(false));
        let muted = Arc::new(AtomicBool::new(false));
        let piper_healthy = Arc::new(AtomicBool::new(paths.resolve_piper().is_some()));
        let skip_requested = Arc::new(AtomicBool::new(false));
        let last_error = Arc::new(Mutex::new(None));
        let actor_done = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<TtsMsg>();

        // Run asynchronous non-blocking startup Piper neural self-test
        {
            let test_paths = paths.clone();
            let test_healthy = piper_healthy.clone();
            let test_err = last_error.clone();
            let _ = thread::Builder::new()
                .name("friday-piper-selftest".into())
                .spawn(move || match Self::startup_piper_self_test(&test_paths) {
                    Ok(_) => {
                        test_healthy.store(true, Ordering::Release);
                    }
                    Err(e) => {
                        test_healthy.store(false, Ordering::Release);
                        if let Ok(mut g) = test_err.lock() {
                            if g.is_none() {
                                *g = Some(e.to_string());
                            }
                        }
                    }
                });
        }

        let worker_paths = paths.clone();
        let worker_seq = active_seq.clone();
        let worker_speaking = is_speaking.clone();
        let worker_paused = paused.clone();
        let worker_muted = muted.clone();
        let worker_healthy = piper_healthy.clone();
        let worker_skip = skip_requested.clone();
        let worker_err = last_error.clone();
        let worker_done = actor_done.clone();

        let handle = thread::Builder::new()
            .name("friday-tts-actor".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }

                while let Ok(msg) = rx.recv() {
                    match msg {
                        TtsMsg::Shutdown => break,
                        TtsMsg::Speak { text, seq } => {
                            if worker_muted.load(Ordering::Relaxed) {
                                worker_speaking.store(false, Ordering::SeqCst);
                                continue;
                            }
                            let chunks = split_speech_chunks(&text);
                            if worker_seq.load(Ordering::SeqCst) != seq || chunks.is_empty() {
                                continue;
                            }
                            worker_paused.store(false, Ordering::SeqCst);
                            worker_skip.store(false, Ordering::SeqCst);
                            worker_speaking.store(true, Ordering::SeqCst);

                            if let Some(pp) = worker_paths.resolve_piper() {
                                let sr = pp
                                    .config
                                    .as_ref()
                                    .and_then(|c| read_piper_sample_rate(c))
                                    .unwrap_or(22_050);

                                // Pipeline pre-synthesis of chunk N+1 while playing chunk N!
                                let mut next_prefetched: Option<thread::JoinHandle<Result<Vec<u8>>>> = None;
                                for idx in 0..chunks.len() {
                                    if worker_seq.load(Ordering::SeqCst) != seq
                                        || worker_muted.load(Ordering::Relaxed)
                                    {
                                        break;
                                    }
                                    while worker_paused.load(Ordering::SeqCst) {
                                        if worker_seq.load(Ordering::SeqCst) != seq
                                            || worker_muted.load(Ordering::Relaxed)
                                        {
                                            break;
                                        }
                                        thread::sleep(Duration::from_millis(30));
                                    }
                                    if worker_seq.load(Ordering::SeqCst) != seq
                                        || worker_muted.load(Ordering::Relaxed)
                                    {
                                        break;
                                    }
                                    worker_skip.store(false, Ordering::SeqCst);

                                    let cur_pcm = if let Some(jh) = next_prefetched.take() {
                                        jh.join().ok().and_then(|r| r.ok())
                                    } else {
                                        synthesize_piper_raw_pcm(&pp, &chunks[idx]).ok()
                                    };

                                    // Kick off background synthesis for next sentence chunk right away
                                    if idx + 1 < chunks.len() && worker_seq.load(Ordering::SeqCst) == seq {
                                        let pp_next = pp.clone();
                                        let next_txt = chunks[idx + 1].clone();
                                        next_prefetched = Some(thread::spawn(move || {
                                            synthesize_piper_raw_pcm(&pp_next, &next_txt)
                                        }));
                                    }

                                    let play_res = if let Some(pcm) = cur_pcm {
                                        play_pcm_wasapi(
                                            &pcm,
                                            sr,
                                            &worker_seq,
                                            seq,
                                            &worker_paused,
                                            &worker_skip,
                                        )
                                    } else {
                                        stream_piper_wasapi(
                                            &pp,
                                            sr,
                                            &chunks[idx],
                                            &worker_seq,
                                            seq,
                                        )
                                    };
                                    match play_res {
                                        Ok(()) => {
                                            worker_healthy.store(true, Ordering::Release);
                                            if let Ok(mut e) = worker_err.lock() {
                                                *e = None;
                                            }
                                        }
                                        Err(err) => {
                                            // Refuse silent fallback to robotic Windows David / SAPI!
                                            worker_healthy.store(false, Ordering::Release);
                                            if let Ok(mut e) = worker_err.lock() {
                                                *e = Some(format!("PIPER_REPAIR_NEEDED: {}", err));
                                            }
                                            break;
                                        }
                                    }
                                }
                            } else {
                                worker_healthy.store(false, Ordering::Release);
                                if let Ok(mut e) = worker_err.lock() {
                                    *e = Some(
                                        "PIPER_REPAIR_NEEDED: Piper neural TTS (en_GB-jenny_dioco-medium.onnx) missing or broken. Click Repair Irish Voice."
                                            .into(),
                                    );
                                }
                            }

                            if worker_seq.load(Ordering::SeqCst) == seq {
                                worker_speaking.store(false, Ordering::SeqCst);
                                worker_paused.store(false, Ordering::SeqCst);
                            }
                        }
                    }
                }

                unsafe {
                    CoUninitialize();
                }
                worker_done.store(true, Ordering::Release);
            })
            .context("Failed to spawn TTS actor thread")?;

        Ok(Self {
            tx,
            active_seq,
            is_speaking,
            paused,
            muted,
            piper_healthy,
            skip_requested,
            last_error,
            actor_done,
            worker: Mutex::new(Some(handle)),
        })
    }

    pub fn speak(&self, text: &str) -> Result<()> {
        if self.muted.load(Ordering::Relaxed) {
            return Ok(());
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        self.paused.store(false, Ordering::SeqCst);
        self.skip_requested.store(false, Ordering::SeqCst);
        let seq = self.active_seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.tx
            .send(TtsMsg::Speak {
                text: trimmed.to_string(),
                seq,
            })
            .context("TTS actor channel closed")?;
        Ok(())
    }

    pub fn set_muted(&self, mute: bool) {
        self.muted.store(mute, Ordering::SeqCst);
        if mute {
            self.stop();
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn is_piper_healthy(&self) -> bool {
        self.piper_healthy.load(Ordering::Acquire)
    }

    pub fn needs_piper_repair(&self) -> Option<String> {
        if self.piper_healthy.load(Ordering::Acquire) {
            return None;
        }
        self.last_error
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .or_else(|| Some("PIPER_REPAIR_NEEDED: Irish voice model check pending or failed.".into()))
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    #[allow(dead_code)]
    pub fn toggle_pause(&self) -> bool {
        let next = !self.paused.load(Ordering::SeqCst);
        self.paused.store(next, Ordering::SeqCst);
        next
    }

    pub fn next_sentence(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.skip_requested.store(true, Ordering::SeqCst);
    }

    pub fn stop(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.skip_requested.store(false, Ordering::SeqCst);
        self.active_seq.fetch_add(1, Ordering::SeqCst);
        self.is_speaking.store(false, Ordering::SeqCst);
    }

    pub fn shutdown(&self) {
        self.stop();
        let _ = self.tx.send(TtsMsg::Shutdown);
        let start = Instant::now();
        while !self.actor_done.load(Ordering::Acquire)
            && start.elapsed() < Duration::from_millis(45)
        {
            thread::sleep(Duration::from_millis(2));
        }
        if self.actor_done.load(Ordering::Acquire) {
            if let Ok(mut w) = self.worker.lock() {
                if let Some(h) = w.take() {
                    let _ = h.join();
                }
            }
        }
    }

    pub fn status_summary(&self, paths: &AppPaths) -> String {
        let piper_str = match paths.resolve_piper() {
            Some(p) => {
                let sr = p
                    .config
                    .as_ref()
                    .and_then(|c| read_piper_sample_rate(c))
                    .unwrap_or(22_050);
                let health = if self.is_piper_healthy() {
                    "HEALTHY"
                } else {
                    "REPAIR NEEDED"
                };
                format!(
                    "Piper Irish Female {} ({}, {} Hz WASAPI stream, muted={})",
                    health,
                    p.model.display(),
                    sr,
                    self.is_muted()
                )
            }
            None => "PIPER_REPAIR_NEEDED: Piper Irish model not installed yet (click Repair Irish Voice or run 'setup voice')".into(),
        };

        let female_voices = list_female_winrt_voices();
        let mic_status = match check_microphone_permission() {
            MicPermissionStatus::Allowed => "Microphone READY (Windows Privacy Allowed)".into(),
            MicPermissionStatus::Denied(r) => format!("Microphone BLOCKED: {}", r),
            MicPermissionStatus::NoDevice(r) => format!("Microphone unavailable: {}", r),
        };
        let err_note = self
            .last_error
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| "None".into());

        format!(
            "TTS: {}\nFemale OneCore voices (reference only): {}\nMic: {}\nLast TTS note: {}",
            piper_str,
            if female_voices.is_empty() {
                "None (Piper Irish neural voice active)".into()
            } else {
                female_voices.join(", ")
            },
            mic_status,
            err_note
        )
    }
}

impl Drop for LocalTtsEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn list_female_winrt_voices() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(voices) = SpeechSynthesizer::AllVoices() {
        let count = voices.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(v) = voices.GetAt(i) {
                let is_female = v.Gender().map(|g| g == VoiceGender::Female).unwrap_or(false);
                if is_female {
                    let lang = v.Language().map(|l| l.to_string()).unwrap_or_default();
                    let name = v.DisplayName().map(|n| n.to_string()).unwrap_or_default();
                    out.push(format!("{} [{}]", name, lang));
                }
            }
        }
    }
    out
}

fn read_piper_sample_rate(cfg: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(cfg).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("audio")
        .and_then(|a| a.get("sample_rate"))
        .and_then(|s| s.as_u64())
        .map(|n| n as u32)
}

fn spawn_piper_raw_child(pp: &PiperPaths) -> Result<std::process::Child> {
    let piper_dir = pp.exe.parent().unwrap_or_else(|| Path::new("."));
    let mut cmd = Command::new(&pp.exe);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .current_dir(piper_dir)
        .args([
            "--model",
            pp.model.to_str().context("Non-UTF8 Piper model path")?,
            "--output-raw",
        ]);
    let espeak_dir = piper_dir.join("espeak-ng-data");
    if espeak_dir.exists() {
        if let Some(es) = espeak_dir.to_str() {
            cmd.args(["--espeak_data", es]);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Failed to spawn Piper TTS")
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn synthesize_piper_raw_pcm(pp: &PiperPaths, text: &str) -> Result<Vec<u8>> {
    let mut child = spawn_piper_raw_child(pp)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() || out.stdout.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("Piper exited {:?}: {}", out.status.code(), err.trim());
    }
    Ok(out.stdout)
}

fn play_pcm_wasapi(
    pcm: &[u8],
    sample_rate: u32,
    active_seq: &Arc<AtomicU64>,
    my_seq: u64,
    paused: &Arc<AtomicBool>,
    skip: &Arc<AtomicBool>,
) -> Result<()> {
    let aligned_total = pcm.len() - (pcm.len() % 2);
    if aligned_total == 0 {
        return Ok(());
    }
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

        let mut offset = 0usize;
        let mut aborted = false;
        while offset < aligned_total {
            if active_seq.load(Ordering::SeqCst) != my_seq || skip.load(Ordering::SeqCst) {
                aborted = true;
                break;
            }
            if paused.load(Ordering::SeqCst) {
                let _ = audio_client.Stop();
                while paused.load(Ordering::SeqCst) {
                    if active_seq.load(Ordering::SeqCst) != my_seq || skip.load(Ordering::SeqCst) {
                        aborted = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                if aborted {
                    break;
                }
                let _ = audio_client.Start();
            }
            let padding = audio_client.GetCurrentPadding().unwrap_or(buf_frames);
            let avail_frames = buf_frames.saturating_sub(padding) as usize;
            if avail_frames == 0 {
                thread::sleep(Duration::from_millis(8));
                continue;
            }
            let rem_frames = (aligned_total - offset) / 2;
            let write_frames = avail_frames.min(rem_frames);
            let dst = render_client.GetBuffer(write_frames as u32)?;
            std::ptr::copy_nonoverlapping(pcm[offset..].as_ptr(), dst, write_frames * 2);
            render_client.ReleaseBuffer(write_frames as u32, 0)?;
            offset += write_frames * 2;
        }

        if aborted {
            let _ = audio_client.Stop();
            let _ = audio_client.Reset();
        } else {
            while audio_client.GetCurrentPadding().unwrap_or(0) > 0 {
                if active_seq.load(Ordering::SeqCst) != my_seq || skip.load(Ordering::SeqCst) {
                    let _ = audio_client.Stop();
                    let _ = audio_client.Reset();
                    break;
                }
                thread::sleep(Duration::from_millis(12));
            }
            let _ = audio_client.Stop();
        }
    }
    Ok(())
}

fn stream_piper_wasapi(
    pp: &PiperPaths,
    sample_rate: u32,
    text: &str,
    active_seq: &Arc<AtomicU64>,
    my_seq: u64,
) -> Result<()> {
    let mut child = spawn_piper_raw_child(pp)?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
        let _ = stdin.write_all(b"\n");
    }

    let mut stdout = child.stdout.take().context("Missing Piper stdout")?;
    let mut stderr = child.stderr.take();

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
        let mut total_bytes = 0usize;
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
            total_bytes += n;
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

        let status = child.wait()?;
        if !interrupted && (!status.success() || total_bytes == 0) {
            let mut err_str = String::new();
            if let Some(ref mut se) = stderr {
                let _ = se.read_to_string(&mut err_str);
            }
            bail!(
                "Piper produced {} bytes (exit {:?}): {}",
                total_bytes,
                status.code(),
                err_str.trim()
            );
        }
    }

    Ok(())
}

pub(crate) fn is_rejected_male_voice(name: &str) -> bool {
    let l = name.to_lowercase();
    l.contains("david")
        || l.contains("mark")
        || l.contains("george")
        || l.contains("richard")
        || l.contains("sean")
}

#[allow(dead_code)]
fn speak_winrt_female_only(
    player: &MediaPlayer,
    text: &str,
    active_seq: &Arc<AtomicU64>,
    my_seq: u64,
    paused: &Arc<AtomicBool>,
    skip: &Arc<AtomicBool>,
) -> Result<()> {
    let synth = SpeechSynthesizer::new().context("SpeechSynthesizer::new failed")?;
    let voices = SpeechSynthesizer::AllVoices().context("Failed to enumerate OneCore voices")?;
    let count = voices.Size().unwrap_or(0);

    let mut chosen = None;

    // Strict Female priority: en-IE Female -> en-GB Female -> en-* Female -> any Female
    for pass in 0..4 {
        for i in 0..count {
            if let Ok(v) = voices.GetAt(i) {
                let is_female = v.Gender().map(|g| g == VoiceGender::Female).unwrap_or(false);
                let name = v.DisplayName().map(|n| n.to_string()).unwrap_or_default();
                if !is_female || is_rejected_male_voice(&name) {
                    continue;
                }
                let lang = v.Language().map(|l| l.to_string()).unwrap_or_default().to_lowercase();
                let matches = match pass {
                    0 => lang == "en-ie",
                    1 => lang == "en-gb",
                    2 => lang.starts_with("en"),
                    _ => true,
                };
                if matches {
                    chosen = Some(v);
                    break;
                }
            }
        }
        if chosen.is_some() {
            break;
        }
    }

    let Some(female_voice) = chosen else {
        bail!("No female Windows voice available; install Piper Irish female voice via 'setup voice'");
    };
    synth.SetVoice(&female_voice)?;

    let stream = synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.get()?;
    let source = MediaSource::CreateFromStream(&stream, &stream.ContentType()?)?;
    player.SetSource(&source)?;
    player.Play()?;

    let start = Instant::now();
    let mut seen_playing = false;
    while start.elapsed() < Duration::from_secs(30) {
        if active_seq.load(Ordering::SeqCst) != my_seq || skip.load(Ordering::SeqCst) {
            let _ = player.Pause();
            break;
        }
        if paused.load(Ordering::SeqCst) {
            let _ = player.Pause();
            while paused.load(Ordering::SeqCst) {
                if active_seq.load(Ordering::SeqCst) != my_seq || skip.load(Ordering::SeqCst) {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(30));
            }
            let _ = player.Play();
        }
        let state = player
            .PlaybackSession()
            .and_then(|s| s.PlaybackState())
            .unwrap_or(MediaPlaybackState::None);
        if state == MediaPlaybackState::Playing {
            seen_playing = true;
        } else if seen_playing
            && (state == MediaPlaybackState::Paused || state == MediaPlaybackState::None)
        {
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

    #[allow(clippy::too_many_arguments)]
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

        let ev =
            unsafe { CreateEventW(None, true, false, None) }.unwrap_or(HANDLE(std::ptr::null_mut()));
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
                on_error(format!("{}", err));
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
            .context("MIC_NO_DEVICE: No microphone capture device found")?;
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

        if let Err(e) = audio_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            1_000_000,
            0,
            &wfx,
            None,
        ) {
            let hr = e.code().0 as u32;
            if hr == 0x8007_0005 {
                bail!("MIC_DENIED: Windows blocked microphone access (E_ACCESSDENIED)");
            }
            bail!("MIC_ERROR: Failed to initialize WASAPI capture (0x{:08X})", hr);
        }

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
        let mut smoothed_rms = 0.0f32;
        let mut pure_zero_packets = 0usize;
        let mut any_nonzero_seen = false;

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
                        if s != 0 {
                            any_nonzero_seen = true;
                        }
                        f32_scratch.push(s as f32 / 32768.0);
                    }
                } else {
                    f32_scratch.resize(num_frames as usize, 0.0);
                }

                if !any_nonzero_seen && (is_silent || packet_i16.iter().all(|&s| s == 0)) {
                    pure_zero_packets += 1;
                    if pure_zero_packets >= 120 {
                        let _ = cap_client.ReleaseBuffer(num_frames);
                        let _ = audio_client.Stop();
                        let _ = CloseHandle(audio_ev);
                        bail!("MIC_DENIED: Microphone stream is all-zeros (blocked by Windows Privacy or hardware mute)");
                    }
                }

                let raw_rms = MfccWakeDetector::compute_rms(&f32_scratch);
                smoothed_rms = smoothed_rms * 0.68 + raw_rms * 0.32;
                let zcr = MfccWakeDetector::compute_zcr(&f32_scratch);
                rms_level.store(smoothed_rms.to_bits(), Ordering::Relaxed);
                if last_rms_push.elapsed() >= Duration::from_millis(33) {
                    on_rms(smoothed_rms);
                    last_rms_push = Instant::now();
                }

                if detector.check_barge_in(&f32_scratch, tts_speaking.load(Ordering::Relaxed)) {
                    on_barge_in();
                }
                let _ = detector.push_frame(&f32_scratch);

                let vad_voiced = raw_rms > 0.018 && (0.015..=0.48).contains(&zcr);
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

    recognize_winrt_fallback(grammar_terms)
        .ok()
        .filter(|s| !s.trim().is_empty())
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

        let istream = CreateStreamOnHGlobal(windows::Win32::Foundation::HGLOBAL(hmem), true)?;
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
            for term in grammar_terms.iter().take(300) {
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
                    SPWT_LEXICAL,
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
                    if result
                        .GetText(0xFFFF_FFFF, 0xFFFF_FFFF, true, &mut ptext, Some(&mut attrs))
                        .is_ok()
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
    fn test_sanitize_for_speech_strips_paths_and_extensions() {
        let s = sanitize_for_speech(
            "Opening C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Zen.lnk",
        );
        assert_eq!(s, "Opening Zen");
        assert!(!s.contains("ProgramData"));
        assert!(!s.contains("lnk"));

        let s2 = sanitize_for_speech(
            "Opening C:\\Program Files (x86)\\Visual Studio Code\\Code.exe now.",
        );
        assert_eq!(s2, "Opening Code now.");

        let s3 = sanitize_for_speech("Discovered 7 ArtCraft app(s).");
        assert!(s3.contains("Art Craft apps"));
        assert!(!s3.contains("app(s)"));
    }

    #[test]
    fn test_spoken_normalizer_and_sentence_chunking() {
        let terms = vec!["zen".into(), "artcraft status".into(), "solve".into()];
        assert_eq!(
            normalize_spoken_command("Hey Friday, please solve six plus seven?", &terms),
            "solve 6 + 7"
        );
        assert_eq!(
            normalize_spoken_command("go ahead and jump to fourteen twenty five please", &terms),
            "jump to 14:25"
        );
        assert_eq!(
            normalize_spoken_command("Friday, open art craft status", &terms),
            "open artcraft status"
        );
        assert_eq!(
            normalize_spoken_command("Open Zen.", &terms),
            "Open Zen"
        );
        assert_eq!(
            normalize_spoken_command("Hey Friday, open then please!", &terms),
            "open zen"
        );
        assert_eq!(
            normalize_spoken_command("yo friday bro lock in please", &terms),
            "enable study mode"
        );
        assert_eq!(
            normalize_spoken_command("eye am back", &terms),
            "i am back"
        );
        assert_eq!(normalize_spoken_command("yo", &terms), "yo");

        let long_txt = "Rust ensures memory safety via ownership rules and borrowing. Each value in Rust has a single owner at any point in time. Data races are prevented at compile time through Send and Sync traits! Would you like more examples?";
        let chunks = split_speech_chunks(long_txt);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|c| !c.is_empty()));
    }

    #[test]
    fn test_piper_irish_female_synthesis() {
        let paths = AppPaths::resolve();
        if let Some(pp) = paths.resolve_piper() {
            let pcm = synthesize_piper_raw_pcm(&pp, "Hello boss, all systems are online.").unwrap();
            println!(
                "Piper Irish female synthesized {} PCM bytes using {}",
                pcm.len(),
                pp.model.display()
            );
            assert!(pcm.len() > 8000, "Expected synthesized Irish female PCM bytes, got {}", pcm.len());
        }
    }

    #[test]
    fn test_vad_rms_and_zcr_and_barge_in() {
        let silent = vec![0.0f32; 400];
        assert!(MfccWakeDetector::compute_rms(&silent) < 1e-6);

        let tone: Vec<f32> = (0..400)
            .map(|i| 0.25 * (2.0 * PI * 300.0 * i as f32 / 16000.0).sin())
            .collect();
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

    #[test]
    fn test_female_voice_filter_and_mic_permission_check() {
        assert!(is_rejected_male_voice("Microsoft David Desktop"));
        assert!(is_rejected_male_voice("Microsoft Mark"));
        assert!(!is_rejected_male_voice("Microsoft Emily Online (Natural)"));
        assert!(!is_rejected_male_voice("Microsoft Sonia"));

        let status = check_microphone_permission();
        println!("Live MicPermissionStatus: {:?}", status);
        match status {
            MicPermissionStatus::Allowed => {}
            MicPermissionStatus::Denied(msg) | MicPermissionStatus::NoDevice(msg) => {
                assert!(!msg.trim().is_empty());
            }
        }
    }

    #[test]
    fn test_piper_startup_self_test_and_mute_control() {
        let paths = AppPaths::resolve();
        let res = LocalTtsEngine::startup_piper_self_test(&paths);
        if paths.resolve_piper().is_some() {
            assert!(res.is_ok(), "Piper self-test should pass when Piper is installed: {:?}", res);
        } else {
            assert!(res.is_err());
        }
        let speaking = Arc::new(AtomicBool::new(false));
        let engine = LocalTtsEngine::new(&paths, speaking).unwrap();
        assert!(!engine.is_muted());
        engine.set_muted(true);
        assert!(engine.is_muted());
        engine.speak("This should not speak while muted").unwrap();
        engine.set_muted(false);
        assert!(!engine.is_muted());
        engine.shutdown();
    }
}
