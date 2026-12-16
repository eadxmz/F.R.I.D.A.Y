use anyhow::{bail, Context, Result};
use chrono::Local;
use rustfft::{num_complex::Complex, FftPlanner};
use std::collections::VecDeque;
use std::f32::consts::PI;
use std::fs::OpenOptions;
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
    SpStream, SPEI_END_SR_STREAM, SPEI_FALSE_RECOGNITION, SPEI_HYPOTHESIS, SPEI_RECOGNITION,
    SPEI_RESERVED1, SPEI_RESERVED2, SPEVENT, SPLO_STATIC, SPRAF_Active, SPRAF_TopLevel,
    SPRS_ACTIVE, SPRST_ACTIVE, SPSTATEHANDLE, SPWT_LEXICAL,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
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

struct ComApartmentGuard(bool);

impl ComApartmentGuard {
    fn enter_mta() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        Self(ok)
    }
}

impl Drop for ComApartmentGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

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
            if !stripped
                && lower.ends_with(" now")
                && (lower.starts_with("open ")
                    || lower.starts_with("launch ")
                    || lower.starts_with("close ")
                    || lower.starts_with("focus "))
                && s.len() > 4
            {
                let rest = s[..s.len() - 4]
                    .trim_end_matches(&['.', '!', '?', ',', ';', ':'][..])
                    .trim()
                    .to_string();
                if !rest.is_empty() {
                    s = rest;
                    stripped = true;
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
                return best_term.to_ascii_lowercase();
            }
        }
    }

    if joined.contains('\\') || joined.contains('/') {
        joined
    } else {
        joined_low
    }
}

pub fn check_microphone_permission() -> MicPermissionStatus {
    // 1. Inspect Windows CapabilityAccessManager ConsentStore registry keys
    if let Some(reason) = read_mic_consent_denied() {
        return MicPermissionStatus::Denied(reason);
    }

    // 2. Probe live WASAPI capture endpoint initialization (guard ensures no unbalanced CoUninitialize on STA UI thread)
    unsafe {
        let _com_guard = ComApartmentGuard::enter_mta();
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
                let _com_guard = ComApartmentGuard::enter_mta();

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

// ---------------- Structured Telemetry (%LOCALAPPDATA%\FRIDAY\voice_debug.log) ----------------

pub fn voice_debug_log_path(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("voice_debug.log")
}

pub fn log_voice_event(paths: &AppPaths, event: &str) {
    let log_path = voice_debug_log_path(paths);
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::metadata(&log_path) {
        if meta.len() > 1_048_576 {
            let _ = std::fs::write(&log_path, "");
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let _ = writeln!(f, "[{}] {}", ts, event);
    }
}

// ---------------- Native WASAPI Format Inspection & 16 kHz Mono Resampler ----------------

const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioMixSpec {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub block_align: u16,
    pub is_float: bool,
}

impl AudioMixSpec {
    /// Inspects raw WAVEFORMATEX / WAVEFORMATEXTENSIBLE memory returned by `IAudioClient::GetMixFormat`.
    /// # Safety
    /// Caller guarantees `ptr` is valid for `std::mem::size_of::<WAVEFORMATEX>() + cbSize`.
    pub unsafe fn from_mix_format_ptr(ptr: *const WAVEFORMATEX) -> Result<Self> {
        if ptr.is_null() {
            bail!("GetMixFormat returned null WAVEFORMATEX");
        }
        let wfx = &*ptr;
        let is_float = if wfx.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG {
            true
        } else if wfx.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG && wfx.cbSize >= 22 {
            // In WAVEFORMATEXTENSIBLE, SubFormat GUID starts at byte offset 24 (18 + 2 + 4)
            let sub_ptr = (ptr as *const u8).add(24) as *const GUID;
            std::ptr::read_unaligned(sub_ptr) == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            false
        };
        Ok(Self {
            sample_rate: wfx.nSamplesPerSec.max(8_000),
            channels: wfx.nChannels.max(1),
            bits_per_sample: wfx.wBitsPerSample,
            block_align: wfx.nBlockAlign.max((wfx.nChannels.max(1)) * (wfx.wBitsPerSample / 8).max(1)),
            is_float,
        })
    }
}

// Antialiased 7-tap Hamming-windowed low-pass FIR (~7 kHz @ 48 kHz) for clean decimation to 16 kHz.
const LP_TAPS_7: [f32; 7] = [0.015, 0.068, 0.214, 0.406, 0.214, 0.068, 0.015];

#[derive(Debug, Clone)]
pub struct StreamResampler16k {
    src_rate: u32,
    history: Vec<f32>,
    phase: f64,
}

impl StreamResampler16k {
    pub fn new(src_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(8_000),
            history: Vec::with_capacity(4096),
            phase: 0.0,
        }
    }

    pub fn process_packet(&mut self, mono_pkt: &[f32], out_i16: &mut Vec<i16>) {
        out_i16.clear();
        if mono_pkt.is_empty() {
            return;
        }
        if self.src_rate == 16_000 {
            out_i16.reserve(mono_pkt.len());
            for &s in mono_pkt {
                out_i16.push((s.clamp(-1.0, 1.0) * 32767.0).round() as i16);
            }
            return;
        }

        let prev_len = self.history.len();
        self.history.extend_from_slice(mono_pkt);
        let ratio = self.src_rate as f64 / 16_000.0;
        let use_lp = self.src_rate >= 24_000;
        let pad_margin = if use_lp { 3usize } else { 1usize };

        // Leave a tiny right margin for causal symmetric FIR lookahead on the current packet
        if self.history.len() <= pad_margin {
            return;
        }
        let usable_end = self.history.len() - pad_margin;
        let lp_sample = |hist: &[f32], center: usize| -> f32 {
            if !use_lp || center < 3 || center + 3 >= hist.len() {
                return hist[center];
            }
            let mut acc = 0.0f32;
            for (k, &w) in LP_TAPS_7.iter().enumerate() {
                acc += hist[center + k - 3] * w;
            }
            acc
        };

        let mut pos = if prev_len == 0 && use_lp {
            self.phase.max(3.0)
        } else {
            self.phase
        };
        while pos + 1.0 < usable_end as f64 {
            let i0 = pos.floor() as usize;
            let i1 = i0 + 1;
            let frac = (pos - i0 as f64) as f32;
            let s0 = lp_sample(&self.history, i0);
            let s1 = lp_sample(&self.history, i1);
            let interp = s0 * (1.0 - frac) + s1 * frac;
            out_i16.push((interp.clamp(-1.0, 1.0) * 32767.0).round() as i16);
            pos += ratio;
        }

        // Retain just enough overlap (<= 6 samples) before next cursor `pos`
        let consumed = (pos.floor() as usize).saturating_sub(3);
        if consumed > 0 && consumed <= self.history.len() {
            self.history.drain(..consumed);
            self.phase = (pos - consumed as f64).max(3.0);
        } else {
            self.phase = pos;
        }
    }
}

/// Near-field adaptive Voice Activity Detector calibrated against noisy laptop rooms
/// (ignores distant ~50cm speech while preserving close-mic plosives via 250ms pre-roll).
#[derive(Debug, Clone)]
pub struct NearFieldVad {
    pub noise_floor: f32,
    pub onset_streak: u8,
    pub voiced_packets: u32,
}

impl Default for NearFieldVad {
    fn default() -> Self {
        Self::new()
    }
}

impl NearFieldVad {
    pub fn new() -> Self {
        Self {
            noise_floor: 0.012,
            onset_streak: 0,
            voiced_packets: 0,
        }
    }

    pub fn start_threshold(&self) -> f32 {
        (self.noise_floor * 2.6).max(0.028)
    }

    pub fn hold_threshold(&self) -> f32 {
        (self.noise_floor * 1.65).max(0.016)
    }

    pub fn update_ambient_idle(&mut self, packet_rms: f32) {
        if packet_rms <= self.start_threshold() {
            let rate = if packet_rms < self.noise_floor { 0.12 } else { 0.02 };
            self.noise_floor = (self.noise_floor * (1.0 - rate) + packet_rms * rate).clamp(0.006, 0.032);
        }
    }

    /// Evaluates one 10-20ms packet. Returns `(should_start, is_hold_voiced)`.
    pub fn step_packet(&mut self, in_speech: bool, packet_rms: f32, zcr: f32, tts_echo_guard: bool) -> (bool, bool) {
        if tts_echo_guard {
            if !in_speech {
                self.onset_streak = 0;
            }
            return (false, false);
        }
        if !in_speech {
            let zcr_ok = (0.015..=0.48).contains(&zcr);
            if packet_rms > self.start_threshold() && zcr_ok {
                self.onset_streak = self.onset_streak.saturating_add(1);
                if self.onset_streak >= 2 {
                    self.onset_streak = 0;
                    self.voiced_packets = 2;
                    return (true, true);
                }
            } else {
                self.onset_streak = 0;
                self.update_ambient_idle(packet_rms);
            }
            (false, false)
        } else {
            let zcr_ok = (0.01..=0.52).contains(&zcr);
            let voiced = packet_rms > self.hold_threshold() && zcr_ok;
            if voiced {
                self.voiced_packets = self.voiced_packets.saturating_add(1);
            }
            (false, voiced)
        }
    }

    pub fn accept_utterance(&self, pcm_16k: &[i16], post_rms: f32) -> Result<(), String> {
        let peak = pcm_16k.iter().map(|&s| s.saturating_abs()).max().unwrap_or(0);
        let min_rms = (self.noise_floor * 1.75).max(0.019);
        if pcm_16k.len() < 6_400 {
            return Err(format!("too_short (samples={})", pcm_16k.len()));
        }
        if self.voiced_packets < 5 {
            return Err(format!("transient_noise (voiced_pkts={})", self.voiced_packets));
        }
        if post_rms < min_rms || peak < 1_100 {
            return Err(format!(
                "far_field_or_quiet (post_rms={:.4}<{:.4}, peak={}, floor={:.4})",
                post_rms, min_rms, peak, self.noise_floor
            ));
        }
        Ok(())
    }

    pub fn reset_utterance(&mut self) {
        self.onset_streak = 0;
        self.voiced_packets = 0;
    }
}

pub fn decode_packet_to_mono_f32(raw_bytes: &[u8], num_frames: usize, spec: &AudioMixSpec, out_mono: &mut Vec<f32>) {
    out_mono.clear();
    if num_frames == 0 || raw_bytes.is_empty() {
        return;
    }
    let ch = spec.channels.max(1) as usize;
    let frame_stride = (spec.block_align as usize).max(ch * (spec.bits_per_sample as usize / 8).max(1));
    let avail_frames = num_frames.min(raw_bytes.len() / frame_stride);
    out_mono.reserve(avail_frames);

    // Check dual-mic anti-phase arrays (inverted Ch1 would partially cancel speech if averaged!)
    let mut use_ch0_only = false;
    if spec.is_float && spec.bits_per_sample == 32 && ch == 2 && avail_frames >= 16 {
        let mut dot = 0.0f32;
        let mut e0 = 0.0f32;
        let mut e1 = 0.0f32;
        for f in 0..avail_frames.min(128) {
            let base = f * frame_stride;
            if base + 8 <= raw_bytes.len() {
                let l = f32::from_le_bytes([raw_bytes[base], raw_bytes[base + 1], raw_bytes[base + 2], raw_bytes[base + 3]]);
                let r = f32::from_le_bytes([raw_bytes[base + 4], raw_bytes[base + 5], raw_bytes[base + 6], raw_bytes[base + 7]]);
                if l.is_finite() && r.is_finite() {
                    dot += l * r;
                    e0 += l * l;
                    e1 += r * r;
                }
            }
        }
        let geom = (e0 * e1).sqrt();
        if geom > 1e-6 && dot < -0.25 * geom {
            use_ch0_only = true;
        } else if e0 > 1e-6 && e1 < e0 * 0.02 {
            // Single wired left channel in 2ch container -> avoid halving gain by mixing silent Ch1
            use_ch0_only = true;
        }
    }

    for f in 0..avail_frames {
        let base = f * frame_stride;
        let mut sum = 0.0f32;
        if spec.is_float && spec.bits_per_sample == 32 {
            if use_ch0_only && base + 4 <= raw_bytes.len() {
                let v = f32::from_le_bytes([raw_bytes[base], raw_bytes[base + 1], raw_bytes[base + 2], raw_bytes[base + 3]]);
                let val = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
                out_mono.push(val);
                continue;
            }
            for c in 0..ch {
                let off = base + c * 4;
                if off + 4 <= raw_bytes.len() {
                    let v = f32::from_le_bytes([
                        raw_bytes[off],
                        raw_bytes[off + 1],
                        raw_bytes[off + 2],
                        raw_bytes[off + 3],
                    ]);
                    if v.is_finite() {
                        sum += v.clamp(-1.0, 1.0);
                    }
                }
            }
        } else if !spec.is_float && spec.bits_per_sample == 16 {
            for c in 0..ch {
                let off = base + c * 2;
                if off + 2 <= raw_bytes.len() {
                    let s = i16::from_le_bytes([raw_bytes[off], raw_bytes[off + 1]]);
                    sum += s as f32 / 32768.0;
                }
            }
        } else if !spec.is_float && spec.bits_per_sample == 32 {
            for c in 0..ch {
                let off = base + c * 4;
                if off + 4 <= raw_bytes.len() {
                    let s = i32::from_le_bytes([
                        raw_bytes[off],
                        raw_bytes[off + 1],
                        raw_bytes[off + 2],
                        raw_bytes[off + 3],
                    ]);
                    sum += s as f32 / 2_147_483_648.0;
                }
            }
        } else if !spec.is_float && spec.bits_per_sample == 24 {
            for c in 0..ch {
                let off = base + c * 3;
                if off + 3 <= raw_bytes.len() {
                    let b0 = raw_bytes[off] as i32;
                    let b1 = raw_bytes[off + 1] as i32;
                    let b2 = (raw_bytes[off + 2] as i8) as i32;
                    let s = b0 | (b1 << 8) | (b2 << 16);
                    sum += s as f32 / 8_388_608.0;
                }
            }
        }
        out_mono.push((sum / ch as f32).clamp(-1.0, 1.0));
    }
}

/// Converts arbitrary mono f32 audio at `src_rate` Hz into `16,000 Hz` signed 16-bit mono PCM
/// using a 7-tap anti-aliasing low-pass FIR when downsampling from >= 24 kHz.
#[cfg_attr(not(test), allow(dead_code))]
pub fn resample_mono_f32_to_16k_i16(mono_in: &[f32], src_rate: u32, out_i16: &mut Vec<i16>) {
    out_i16.clear();
    if mono_in.is_empty() {
        return;
    }
    if src_rate == 16_000 {
        out_i16.reserve(mono_in.len());
        for &s in mono_in {
            out_i16.push((s.clamp(-1.0, 1.0) * 32767.0).round() as i16);
        }
        return;
    }
    let use_lp = src_rate >= 24_000;
    let lp_sample = |idx: usize| -> f32 {
        if !use_lp || idx < 3 || idx + 3 >= mono_in.len() {
            return mono_in[idx];
        }
        let mut acc = 0.0f32;
        for (k, &w) in LP_TAPS_7.iter().enumerate() {
            acc += mono_in[idx + k - 3] * w;
        }
        acc
    };
    let ratio = src_rate as f64 / 16_000.0;
    let out_len = ((mono_in.len() as f64) / ratio).floor().max(1.0) as usize;
    out_i16.reserve(out_len);
    for idx in 0..out_len {
        let src_pos = idx as f64 * ratio;
        let i0 = (src_pos.floor() as usize).min(mono_in.len() - 1);
        let i1 = (i0 + 1).min(mono_in.len() - 1);
        let frac = (src_pos - i0 as f64) as f32;
        let s0 = lp_sample(i0);
        let s1 = lp_sample(i1);
        let interp = s0 * (1.0 - frac) + s1 * frac;
        out_i16.push((interp.clamp(-1.0, 1.0) * 32767.0).round() as i16);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn convert_wasapi_packet_to_16k_mono(
    raw_bytes: &[u8],
    num_frames: usize,
    spec: &AudioMixSpec,
    mono_scratch: &mut Vec<f32>,
    out_16k_i16: &mut Vec<i16>,
    out_16k_f32: &mut Vec<f32>,
) -> f32 {
    decode_packet_to_mono_f32(raw_bytes, num_frames, spec, mono_scratch);
    resample_mono_f32_to_16k_i16(mono_scratch, spec.sample_rate, out_16k_i16);
    out_16k_f32.clear();
    out_16k_f32.reserve(out_16k_i16.len());
    for &s in out_16k_i16.iter() {
        out_16k_f32.push(s as f32 / 32768.0);
    }
    MfccWakeDetector::compute_rms(out_16k_f32)
}

pub fn compute_rms_i16(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|&s| {
            let f = s as f64 / 32768.0;
            f * f
        })
        .sum();
    (sum / samples.len() as f64).sqrt() as f32
}

// ---------------- Decoupled Timeout-Guarded Voice State Machine ----------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum VoicePipelineState {
    Idle,
    Listening,
    SpeechActive,
    Transcribing,
    Dispatching,
}

#[derive(Debug, Clone)]
pub struct SttOutcome {
    pub raw_text: String,
    pub confidence: f32,
    pub engine: &'static str,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum UtteranceProcessResult {
    Dispatched { raw: String, normalized: String, latency_ms: u128 },
    Empty { reason: String, latency_ms: u128 },
    TimedOut { latency_ms: u128 },
    Error { message: String, latency_ms: u128 },
}

pub struct UtteranceJob {
    pub pcm_16k: Vec<i16>,
    pub post_rms: f32,
    pub duration_ms: u64,
}

pub struct VoiceStateCoordinator {
    pub state: VoicePipelineState,
    pub utterances_handled: u64,
    pub max_stt_timeout: Duration,
}

impl VoiceStateCoordinator {
    pub fn new(max_stt_timeout: Duration) -> Self {
        Self {
            state: VoicePipelineState::Listening,
            utterances_handled: 0,
            max_stt_timeout,
        }
    }

    /// Processes a single captured utterance through `Transcribing` -> (`Dispatching` | empty | timeout | error),
    /// and UNCONDITIONALLY resets state back to `VoicePipelineState::Listening` so subsequent speech never stalls.
    pub fn process_utterance<F>(
        &mut self,
        job: UtteranceJob,
        paths: Option<&AppPaths>,
        known_terms: &[String],
        transcriber: F,
    ) -> UtteranceProcessResult
    where
        F: FnOnce(&[i16]) -> std::result::Result<Option<SttOutcome>, String> + Send + 'static,
    {
        self.state = VoicePipelineState::Transcribing;
        if let Some(p) = paths {
            log_voice_event(
                p,
                &format!(
                    "STT_START (samples_16k={}, duration_ms={}, post_rms={:.4})",
                    job.pcm_16k.len(),
                    job.duration_ms,
                    job.post_rms
                ),
            );
        }

        let started = Instant::now();
        let pcm = job.pcm_16k;
        let (done_tx, done_rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("friday-stt-eval".into())
            .spawn(move || {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| transcriber(&pcm)));
                let _ = done_tx.send(res);
            });

        let outcome = match done_rx.recv_timeout(self.max_stt_timeout) {
            Ok(Ok(Ok(Some(stt)))) if !stt.raw_text.trim().is_empty() => {
                let latency_ms = started.elapsed().as_millis();
                // Always normalize WITHOUT requiring any wake word!
                let normalized = normalize_spoken_command(&stt.raw_text, known_terms);
                if let Some(p) = paths {
                    log_voice_event(
                        p,
                        &format!(
                            "STT_RESULT (engine={}, text=\"{}\", normalized=\"{}\", conf={:.3}, latency_ms={})",
                            stt.engine, stt.raw_text, normalized, stt.confidence, latency_ms
                        ),
                    );
                }
                self.state = VoicePipelineState::Dispatching;
                if let Some(p) = paths {
                    log_voice_event(p, &format!("DISPATCH_SENT (cmd=\"{}\")", normalized));
                }
                UtteranceProcessResult::Dispatched {
                    raw: stt.raw_text,
                    normalized,
                    latency_ms,
                }
            }
            Ok(Ok(Ok(_))) => {
                let latency_ms = started.elapsed().as_millis();
                if let Some(p) = paths {
                    log_voice_event(
                        p,
                        &format!("STT_EMPTY (reason=\"no speech match\", latency_ms={})", latency_ms),
                    );
                }
                UtteranceProcessResult::Empty {
                    reason: "No recognizable words decoded".into(),
                    latency_ms,
                }
            }
            Ok(Ok(Err(err))) => {
                let latency_ms = started.elapsed().as_millis();
                if let Some(p) = paths {
                    log_voice_event(
                        p,
                        &format!("STT_ERROR (err=\"{}\", latency_ms={})", err, latency_ms),
                    );
                }
                UtteranceProcessResult::Error {
                    message: err,
                    latency_ms,
                }
            }
            Ok(Err(_panic)) => {
                let latency_ms = started.elapsed().as_millis();
                let msg = "STT backend panicked cleanly".to_string();
                if let Some(p) = paths {
                    log_voice_event(
                        p,
                        &format!("STT_ERROR (err=\"{}\", latency_ms={})", msg, latency_ms),
                    );
                }
                UtteranceProcessResult::Error { message: msg, latency_ms }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let latency_ms = started.elapsed().as_millis();
                if let Some(p) = paths {
                    log_voice_event(
                        p,
                        &format!("STT_TIMEOUT (limit_ms={}, latency_ms={})", self.max_stt_timeout.as_millis(), latency_ms),
                    );
                }
                UtteranceProcessResult::TimedOut { latency_ms }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let latency_ms = started.elapsed().as_millis();
                let msg = "STT evaluator channel disconnected".to_string();
                if let Some(p) = paths {
                    log_voice_event(p, &format!("STT_ERROR (err=\"{}\", latency_ms={})", msg, latency_ms));
                }
                UtteranceProcessResult::Error { message: msg, latency_ms }
            }
        };

        self.utterances_handled += 1;
        // UNCONDITIONAL reset back to Listening regardless of success / empty / error / timeout!
        self.state = VoicePipelineState::Listening;
        if let Some(p) = paths {
            log_voice_event(p, "STATE_RESET -> LISTENING");
        }
        outcome
    }
}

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
        on_status: Arc<dyn Fn(String) + Send + Sync>,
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
            let _com_guard = ComApartmentGuard::enter_mta();
            let init_terms = terms_arc.lock().map(|g| g.len()).unwrap_or(0);
            log_voice_event(&paths, &format!("LISTENING_START (grammar_terms={})", init_terms));
            let res = run_wasapi_capture_loop(
                ev_raw,
                &active_flag,
                &paths,
                &terms_arc,
                &rms_level,
                &tts_speaking,
                &*on_barge_in,
                &*on_rms,
                &*on_status,
                &*on_transcript,
            );
            if let Err(err) = res {
                log_voice_event(&paths, &format!("CAPTURE_ERROR: {}", err));
                on_error(format!("{}", err));
            }
            log_voice_event(&paths, "LISTENING_STOP");
            active_flag.store(false, Ordering::SeqCst);
            rms_level.store(0.0_f32.to_bits(), Ordering::Relaxed);
            on_rms(0.0);
            unsafe {
                if ev_raw != 0 {
                    let _ = CloseHandle(HANDLE(ev_raw as *mut core::ffi::c_void));
                }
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
    terms_arc: &Arc<Mutex<Vec<String>>>,
    rms_level: &AtomicU32,
    tts_speaking: &AtomicBool,
    on_barge_in: &(dyn Fn() + Send + Sync),
    on_rms: &(dyn Fn(f32) + Send + Sync),
    on_status: &(dyn Fn(String) + Send + Sync),
    on_transcript: &(dyn Fn(String) + Send + Sync),
) -> Result<()> {
    // 1. Spawn decoupled STT worker thread so WASAPI audio capture & RMS waveform NEVER freeze!
    let (utt_tx, utt_rx) = mpsc::sync_channel::<UtteranceJob>(2);
    let stt_paths = paths.clone();
    let stt_terms = terms_arc.clone();
    let stt_active = active_flag;
    // Share callbacks safely using lightweight Arc clones wrapped inside capture/UI notifier closures
    // Wait: we only receive &dyn Fn inside run_wasapi_capture_loop — pass transcripts & status updates back?
    // Even cleaner: spawn worker inside scope or communicate via result channel back? NO — wait:
    // Capture loop can keep running seamlessly while polling result_rx non-blocking (`try_recv()`),
    // OR let `VoiceInputController::start` spawn `friday-stt-worker` directly with Arc callbacks!
    // Look how clean `std::thread::scope` is right here: it borrows `on_status` & `on_transcript`
    // directly with zero extra Arc clones AND joins cleanly when capture ends!!
    let mut capture_result: Result<()> = Ok(());
    std::thread::scope(|scope| {
        let _stt_worker = scope.spawn(move || {
            let mut coordinator = VoiceStateCoordinator::new(Duration::from_millis(3000));
            while let Ok(job) = utt_rx.recv() {
                if !stt_active.load(Ordering::Relaxed) {
                    break;
                }
                on_status("Transcribing speech...".to_string());
                let terms = stt_terms.lock().map(|g| g.clone()).unwrap_or_default();
                let stt_p = stt_paths.clone();
                let stt_t = terms.clone();
                let res = coordinator.process_utterance(job, Some(&stt_paths), &terms, move |pcm| {
                    transcribe_pcm_16k(&stt_p, pcm, &stt_t)
                });
                match res {
                    UtteranceProcessResult::Dispatched {
                        raw,
                        normalized,
                        latency_ms,
                    } => {
                        let shown = if normalized.is_empty() {
                            raw.trim().to_string()
                        } else {
                            normalized
                        };
                        on_status(format!("Heard ({} ms): \"{}\"", latency_ms, shown));
                        on_transcript(raw);
                    }
                    UtteranceProcessResult::Empty { reason, latency_ms } => {
                        let brief = if reason.trim().is_empty() {
                            "no match".to_string()
                        } else {
                            reason.chars().take(28).collect()
                        };
                        on_status(format!(
                            "Didn't catch that ({}, {} ms) — Listening...",
                            brief, latency_ms
                        ));
                    }
                    UtteranceProcessResult::TimedOut { latency_ms } => {
                        on_status(format!(
                            "Speech timed out ({} ms) — Listening...",
                            latency_ms
                        ));
                    }
                    UtteranceProcessResult::Error { message, latency_ms } => {
                        let short: String = message.chars().take(44).collect();
                        on_status(format!(
                            "Voice note ({} ms): {} — Listening...",
                            latency_ms, short
                        ));
                    }
                }
            }
        });

        capture_result = unsafe {
            run_native_wasapi_producer(
                stop_ev_raw,
                active_flag,
                paths,
                &utt_tx,
                rms_level,
                tts_speaking,
                on_barge_in,
                on_rms,
                on_status,
            )
        };
        drop(utt_tx);
    });

    capture_result
}

#[allow(clippy::too_many_arguments)]
unsafe fn run_native_wasapi_producer(
    stop_ev_raw: isize,
    active_flag: &AtomicBool,
    paths: &AppPaths,
    utt_tx: &mpsc::SyncSender<UtteranceJob>,
    rms_level: &AtomicU32,
    tts_speaking: &AtomicBool,
    on_barge_in: &(dyn Fn() + Send + Sync),
    on_rms: &(dyn Fn(f32) + Send + Sync),
    on_status: &(dyn Fn(String) + Send + Sync),
) -> Result<()> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator
        .GetDefaultAudioEndpoint(eCapture, eConsole)
        .context("MIC_NO_DEVICE: No microphone capture device found")?;
    let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;

    // Read native shared-mode WAVEFORMATEX directly (typically 48kHz stereo f32) instead of forcing blind AUTOCONVERTPCM!
    let mix_fmt_ptr = audio_client
        .GetMixFormat()
        .context("MIC_ERROR: IAudioClient::GetMixFormat failed")?;
    let mix_spec = AudioMixSpec::from_mix_format_ptr(mix_fmt_ptr);
    let mix_spec = match mix_spec {
        Ok(s) => s,
        Err(e) => {
            CoTaskMemFree(Some(mix_fmt_ptr as *const core::ffi::c_void));
            return Err(e);
        }
    };

    log_voice_event(
        paths,
        &format!(
            "WASAPI_MIX_FORMAT (rate={}Hz, ch={}, bits={}, float={}, block_align={}) -> TARGET_FORMAT (16000Hz, 1ch, 16-bit PCM)",
            mix_spec.sample_rate,
            mix_spec.channels,
            mix_spec.bits_per_sample,
            mix_spec.is_float,
            mix_spec.block_align
        ),
    );

    let init_res = audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        1_000_000,
        0,
        mix_fmt_ptr,
        None,
    );
    CoTaskMemFree(Some(mix_fmt_ptr as *const core::ffi::c_void));

    if let Err(e) = init_res {
        let hr = e.code().0 as u32;
        if hr == 0x8007_0005 {
            bail!("MIC_DENIED: Windows blocked microphone access (E_ACCESSDENIED)");
        }
        bail!("MIC_ERROR: Failed to initialize native WASAPI capture (0x{:08X})", hr);
    }

    let audio_ev = CreateEventW(None, false, false, None)?;
    audio_client.SetEventHandle(audio_ev)?;
    let cap_client: IAudioCaptureClient = audio_client.GetService()?;
    audio_client.Start()?;

    let stop_handle = HANDLE(stop_ev_raw as *mut core::ffi::c_void);
    let handles = [audio_ev, stop_handle];

    let mut detector = MfccWakeDetector::new(Vec::new());
    let mut vad = NearFieldVad::new();
    let mut stream_resampler = StreamResampler16k::new(mix_spec.sample_rate);
    let mut pre_roll: VecDeque<i16> = VecDeque::with_capacity(4800);
    let pre_roll_cap = 4_000usize; // 250ms @ 16kHz captures initial consonants like "o-" in "open zen"!
    let mut speech_buf: Vec<i16> = Vec::with_capacity(16_000 * 8);
    let mut mono_scratch: Vec<f32> = Vec::with_capacity(4096);
    let mut conv_i16: Vec<i16> = Vec::with_capacity(1600);
    let mut conv_f32: Vec<f32> = Vec::with_capacity(1600);

    let mut in_speech = false;
    let mut speech_started_at = Instant::now();
    let mut last_voice_at = Instant::now();
    let mut last_rms_push = Instant::now();
    let mut smoothed_rms = 0.0f32;
    let mut pure_zero_packets = 0usize;
    let mut any_nonzero_seen = false;

    while active_flag.load(Ordering::SeqCst) {
        let wait = WaitForMultipleObjects(&handles, false, 200);
        if !active_flag.load(Ordering::SeqCst) {
            break;
        }
        if wait != WAIT_OBJECT_0 && wait.0 != 258 {
            // 258 = WAIT_TIMEOUT (clean keepalive check!)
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

            let is_silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null();
            let packet_rms = if !is_silent && num_frames > 0 {
                let byte_len = num_frames as usize * mix_spec.block_align as usize;
                let raw_slice = std::slice::from_raw_parts(data_ptr as *const u8, byte_len);
                decode_packet_to_mono_f32(raw_slice, num_frames as usize, &mix_spec, &mut mono_scratch);
                stream_resampler.process_packet(&mono_scratch, &mut conv_i16);
                conv_f32.clear();
                conv_f32.reserve(conv_i16.len());
                for &s in &conv_i16 {
                    conv_f32.push(s as f32 / 32768.0);
                }
                if conv_i16.iter().any(|&s| s != 0) {
                    any_nonzero_seen = true;
                }
                MfccWakeDetector::compute_rms(&conv_f32)
            } else {
                let n16 = ((num_frames as f64 * 16_000.0) / mix_spec.sample_rate as f64).round().max(1.0) as usize;
                conv_i16.clear();
                conv_i16.resize(n16, 0);
                conv_f32.clear();
                conv_f32.resize(n16, 0.0);
                0.0
            };

            let _ = cap_client.ReleaseBuffer(num_frames);

            if !any_nonzero_seen && (is_silent || packet_rms < 1e-7) {
                pure_zero_packets += 1;
                if pure_zero_packets >= 160 {
                    let _ = audio_client.Stop();
                    let _ = CloseHandle(audio_ev);
                    bail!("MIC_DENIED: Microphone stream is all-zeros (blocked by Windows Privacy or hardware mute)");
                }
            }

            smoothed_rms = smoothed_rms * 0.65 + packet_rms * 0.35;
            let zcr = MfccWakeDetector::compute_zcr(&conv_f32);
            rms_level.store(smoothed_rms.to_bits(), Ordering::Relaxed);
            if last_rms_push.elapsed() >= Duration::from_millis(32) {
                on_rms(smoothed_rms);
                last_rms_push = Instant::now();
            }

            let tts_active = tts_speaking.load(Ordering::Relaxed);
            if detector.check_barge_in(&conv_f32, tts_active) {
                on_barge_in();
            }
            let _ = detector.push_frame(&conv_f32);

            // Prevent self-hearing TTS speaker output + distant 50cm conversation from triggering STT
            let tts_echo_guard = tts_active && packet_rms < 0.065;
            let (vad_start, vad_voiced) = vad.step_packet(in_speech, packet_rms, zcr, tts_echo_guard);

            if !in_speech {
                for &s in &conv_i16 {
                    if pre_roll.len() >= pre_roll_cap {
                        pre_roll.pop_front();
                    }
                    pre_roll.push_back(s);
                }
                if vad_start {
                    in_speech = true;
                    speech_started_at = Instant::now();
                    last_voice_at = Instant::now();
                    speech_buf.clear();
                    speech_buf.extend(pre_roll.drain(..));
                    speech_buf.extend_from_slice(&conv_i16);
                    log_voice_event(
                        paths,
                        &format!(
                            "VAD_SPEECH_START (post_rms={:.4}, zcr={:.3}, floor={:.4}, thresh={:.4})",
                            packet_rms,
                            zcr,
                            vad.noise_floor,
                            vad.start_threshold()
                        ),
                    );
                    on_status("LISTENING (Speech detected)...".to_string());
                }
            } else {
                speech_buf.extend_from_slice(&conv_i16);
                if vad_voiced {
                    last_voice_at = Instant::now();
                }

                let silence_elapsed = last_voice_at.elapsed() >= Duration::from_millis(520);
                let max_len_hit = speech_buf.len() >= 16_000 * 10;
                if silence_elapsed || max_len_hit {
                    let duration_ms = speech_started_at.elapsed().as_millis() as u64;
                    let post_rms = compute_rms_i16(&speech_buf);
                    match vad.accept_utterance(&speech_buf, post_rms) {
                        Ok(()) => {
                            log_voice_event(
                                paths,
                                &format!(
                                    "VAD_SPEECH_END (duration_ms={}, samples_16k={}, post_rms={:.4}, voiced_pkts={})",
                                    duration_ms,
                                    speech_buf.len(),
                                    post_rms,
                                    vad.voiced_packets
                                ),
                            );
                            let job = UtteranceJob {
                                pcm_16k: std::mem::take(&mut speech_buf),
                                post_rms,
                                duration_ms,
                            };
                            let _ = utt_tx.try_send(job);
                        }
                        Err(reason) => {
                            log_voice_event(paths, &format!("VAD_REJECT_FAR_FIELD ({})", reason));
                            speech_buf.clear();
                        }
                    }
                    vad.reset_utterance();
                    in_speech = false;
                    pre_roll.clear();
                }
            }
        }
    }

    if in_speech && speech_buf.len() >= 3520 {
        let post_rms = compute_rms_i16(&speech_buf);
        if post_rms > 0.002 {
            let _ = utt_tx.try_send(UtteranceJob {
                pcm_16k: speech_buf,
                post_rms,
                duration_ms: speech_started_at.elapsed().as_millis() as u64,
            });
        }
    }

    let _ = audio_client.Stop();
    let _ = CloseHandle(audio_ev);
    Ok(())
}

fn transcribe_pcm_16k(
    paths: &AppPaths,
    pcm_i16: &[i16],
    grammar_terms: &[String],
) -> std::result::Result<Option<SttOutcome>, String> {
    if compute_rms_i16(pcm_i16) <= 1e-4 {
        return Ok(None);
    }

    if cfg!(feature = "local-whisper") {
        if let Some(model_path) = paths.resolve_whisper_model() {
            let f32_samples: Vec<f32> = pcm_i16.iter().map(|&s| s as f32 / 32768.0).collect();
            match transcribe_ephemeral_whisper(&model_path, &f32_samples) {
                Ok(txt) if !txt.trim().is_empty() => {
                    return Ok(Some(SttOutcome {
                        raw_text: txt,
                        confidence: 0.90,
                        engine: "whisper-local",
                    }));
                }
                _ => {}
            }
        }
    }

    // Primary zero-MB offline engine: SAPI 5.4 in-memory buffered recognizer (no live-mic contention!)
    match recognize_pcm_offline_sapi(pcm_i16, grammar_terms) {
        Ok(Some(out)) => Ok(Some(out)),
        Ok(None) => Ok(None),
        Err(e) => Err(format!("SAPI error: {}", e)),
    }
}

fn prepare_sapi_padded_pcm(pcm_i16: &[i16]) -> Vec<i16> {
    // 1. Modest AGC leveling (capped at 3.5x — never amplify distant background room whispers +21 dB!)
    let peak = pcm_i16.iter().map(|&s| s.saturating_abs() as i32).max().unwrap_or(0);
    let gain = if peak > 450 && peak < 16_000 {
        (16_000.0 / peak as f32).min(3.5)
    } else {
        1.0
    };

    // 2. Pad with 0.45s leading silence (7200) and 1.25s trailing silence (20000) so SAPI endpointer commits cleanly!
    let lead_zeros = 7_200usize;
    let trail_zeros = 20_000usize;
    let mut padded = Vec::with_capacity(lead_zeros + pcm_i16.len() + trail_zeros);
    padded.resize(lead_zeros, 0);
    for &s in pcm_i16 {
        let scaled = ((s as f32) * gain).round().clamp(-32767.0, 32767.0) as i16;
        padded.push(scaled);
    }
    padded.resize(padded.len() + trail_zeros, 0);
    padded
}

fn add_sapi_phrase(
    grammar: &ISpRecoGrammar,
    from_state: SPSTATEHANDLE,
    to_state: SPSTATEHANDLE,
    phrase: &str,
) {
    let words: Vec<&str> = phrase.split_whitespace().collect();
    if words.is_empty() {
        unsafe {
            let _ = grammar.AddWordTransition(
                from_state,
                to_state,
                PCWSTR::null(),
                PCWSTR::null(),
                SPWT_LEXICAL,
                1.0,
                std::ptr::null(),
            );
        }
        return;
    }
    unsafe {
        let mut cur_state = from_state;
        for (idx, word) in words.iter().enumerate() {
            let w: Vec<u16> = word.encode_utf16().chain(std::iter::once(0)).collect();
            let is_last = idx + 1 == words.len();
            if is_last {
                let _ = grammar.AddWordTransition(
                    cur_state,
                    to_state,
                    PCWSTR(w.as_ptr()),
                    PCWSTR::null(),
                    SPWT_LEXICAL,
                    1.0,
                    std::ptr::null(),
                );
            } else {
                let mut next_state = SPSTATEHANDLE::default();
                if grammar.CreateNewState(cur_state, &mut next_state).is_ok() {
                    if grammar
                        .AddWordTransition(
                            cur_state,
                            next_state,
                            PCWSTR(w.as_ptr()),
                            PCWSTR::null(),
                            SPWT_LEXICAL,
                            1.0,
                            std::ptr::null(),
                        )
                        .is_err()
                    {
                        return;
                    }
                    cur_state = next_state;
                } else {
                    return;
                }
            }
        }
    }
}

pub fn is_known_single_word_voice_cmd(word: &str) -> bool {
    matches!(
        word.trim().to_ascii_lowercase().as_str(),
        "hi" | "hey"
            | "hello"
            | "wassup"
            | "sup"
            | "yo"
            | "thanks"
            | "pause"
            | "unpause"
            | "resume"
            | "play"
            | "mute"
            | "unmute"
            | "skip"
            | "health"
            | "quit"
            | "exit"
            | "lock"
            | "sleep"
            | "clip"
            | "ip"
            | "ocr"
            | "suggest"
    )
}

#[derive(Debug, Clone)]
struct SapiCandidate {
    text: String,
    #[cfg(test)]
    grammar_id: u64,
    rule_conf: i8,
    elem_conf: f32,
    is_final: bool,
}

unsafe fn inspect_sapi_result(result: &ISpRecoResult, is_final: bool) -> Option<SapiCandidate> {
    let mut ptext = windows::core::PWSTR::null();
    let mut attrs = 0u8;
    let text = if result
        .GetText(0xFFFF_FFFF, 0xFFFF_FFFF, true, &mut ptext, Some(&mut attrs))
        .is_ok()
        && !ptext.is_null()
    {
        let txt = ptext.to_string().unwrap_or_default();
        CoTaskMemFree(Some(ptext.0 as *const core::ffi::c_void));
        txt.trim().to_string()
    } else {
        String::new()
    };

    #[cfg(test)]
    let mut grammar_id = 0u64;
    let mut rule_conf = -1i8;
    let mut elem_conf = -1.0f32;
    if let Ok(pphrase) = result.GetPhrase() {
        if !pphrase.is_null() {
            let base = &(*pphrase).Base;
            #[cfg(test)]
            {
                grammar_id = base.ullGrammarID;
            }
            rule_conf = base.Rule.Confidence;
            let n = base.Rule.ulCountOfElements as usize;
            if !base.pElements.is_null() && n > 0 {
                let mut sum = 0.0f32;
                let mut cnt = 0usize;
                for idx in 0..n.min(32) {
                    let elem = &*base.pElements.add(idx);
                    if elem.SREngineConfidence.is_finite() && elem.SREngineConfidence >= 0.0 {
                        sum += elem.SREngineConfidence;
                        cnt += 1;
                    }
                }
                if cnt > 0 {
                    elem_conf = (sum / cnt as f32).clamp(0.0, 1.0);
                }
            }
            if elem_conf < 0.0 && base.Rule.SREngineConfidence.is_finite() && base.Rule.SREngineConfidence >= 0.0 {
                elem_conf = base.Rule.SREngineConfidence.clamp(0.0, 1.0);
            }
            CoTaskMemFree(Some(pphrase as *const core::ffi::c_void));
        }
    }

    if text.is_empty() {
        None
    } else {
        Some(SapiCandidate {
            text,
            #[cfg(test)]
            grammar_id,
            rule_conf,
            elem_conf,
            is_final,
        })
    }
}

fn starts_with_assistant_starter(text: &str) -> bool {
    let first = text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_ascii_lowercase();
    matches!(
        first.as_str(),
        "what" | "who"
            | "where"
            | "when"
            | "why"
            | "how"
            | "explain"
            | "define"
            | "search"
            | "find"
            | "solve"
            | "calculate"
            | "evaluate"
            | "differentiate"
            | "integrate"
            | "factor"
            | "balance"
            | "open"
            | "launch"
            | "close"
            | "focus"
            | "make"
            | "create"
            | "generate"
            | "write"
            | "play"
            | "pause"
            | "unpause"
            | "resume"
            | "skip"
            | "mute"
            | "unmute"
            | "enable"
            | "disable"
            | "lock"
            | "study"
            | "namaz"
            | "tell"
            | "show"
            | "hey"
            | "hi"
            | "hello"
            | "friday"
            | "please"
    )
}

pub fn recognize_pcm_offline_sapi(
    pcm_i16: &[i16],
    grammar_terms: &[String],
) -> Result<Option<SttOutcome>> {
    if pcm_i16.is_empty() || compute_rms_i16(pcm_i16) < 0.008 {
        return Ok(None);
    }
    let padded = prepare_sapi_padded_pcm(pcm_i16);

    unsafe {
        let _com_guard = ComApartmentGuard::enter_mta();

        // Stage 1: Pure Command & Control grammar FIRST (no 60k-word Dictation hijacking "open zen" -> "solve cents"!)
        if let Some(cand) = recognize_sapi_stage(&padded, grammar_terms, false)? {
            let eff_conf = if cand.elem_conf >= 0.0 {
                cand.elem_conf
            } else if cand.rule_conf > 0 {
                0.88
            } else if cand.rule_conf == 0 {
                0.72
            } else {
                0.30
            };
            #[cfg(test)]
            eprintln!(
                "[SAPI-CFG] text={:?} grammar={} rule_conf={} elem_conf={:.3} eff={:.3} final={}",
                cand.text, cand.grammar_id, cand.rule_conf, cand.elem_conf, eff_conf, cand.is_final
            );
            let bare_filler = matches!(
                cand.text.trim().to_ascii_lowercase().as_str(),
                "could you" | "can you" | "would you" | "will you" | "please" | "friday" | "hey friday" | "ok friday" | "okay friday"
            );
            // Accept CFG when SAPI reports SP_NORMAL_CONFIDENCE+ (rule_conf >= 0) and solid acoustic match,
            // while rejecting low-confidence partial hypotheses (`rule_conf == -1` / bare fillers like "could you")!
            let accept_cfg = !bare_filler
                && cand.rule_conf >= 0
                && if cand.is_final {
                    eff_conf >= 0.42
                } else {
                    eff_conf >= 0.45
                };
            if accept_cfg {
                return Ok(Some(SttOutcome {
                    raw_text: cand.text,
                    confidence: eff_conf,
                    engine: "sapi-5.4-cfg",
                }));
            }
        }

        // Stage 2: High-confidence open Dictation ONLY for substantive near-field speech (>= 650ms & good RMS)
        let raw_rms = compute_rms_i16(pcm_i16);
        if pcm_i16.len() < 10_400 || raw_rms < 0.020 {
            return Ok(None);
        }
        if let Some(cand) = recognize_sapi_stage(&padded, grammar_terms, true)? {
            let eff_conf = if cand.elem_conf >= 0.0 {
                cand.elem_conf
            } else if cand.rule_conf > 0 {
                0.85
            } else if cand.rule_conf == 0 {
                0.65
            } else {
                0.25
            };
            let words = cand.text.split_whitespace().count();
            #[cfg(test)]
            eprintln!(
                "[SAPI-DICT] text={:?} grammar={} rule_conf={} elem_conf={:.3} eff={:.3} final={} words={}",
                cand.text, cand.grammar_id, cand.rule_conf, cand.elem_conf, eff_conf, cand.is_final, words
            );
            let single_ok = words > 1
                || is_known_single_word_voice_cmd(&cand.text)
                || normalize_spoken_command(&cand.text, grammar_terms) != cand.text.to_ascii_lowercase();
            let conf_or_intent_ok = eff_conf >= 0.32 || (words >= 2 && starts_with_assistant_starter(&cand.text));
            let accept_dict = cand.is_final
                && cand.rule_conf >= 0
                && single_ok
                && conf_or_intent_ok;
            if accept_dict {
                return Ok(Some(SttOutcome {
                    raw_text: cand.text,
                    confidence: eff_conf,
                    engine: "sapi-5.4-dict",
                }));
            }
        }
        Ok(None)
    }
}

unsafe fn recognize_sapi_stage(
    padded_i16: &[i16],
    grammar_terms: &[String],
    use_dictation: bool,
) -> Result<Option<SapiCandidate>> {
    let pcm_bytes: &[u8] = std::slice::from_raw_parts(
        padded_i16.as_ptr() as *const u8,
        std::mem::size_of_val(padded_i16),
    );

    let hmem = GlobalAlloc(GMEM_MOVEABLE, pcm_bytes.len());
    if hmem.is_null() {
        bail!("GlobalAlloc failed for SAPI audio stream");
    }
    let locked = GlobalLock(hmem) as *mut u8;
    if locked.is_null() {
        bail!("GlobalLock failed for SAPI stream");
    }
    std::ptr::copy_nonoverlapping(pcm_bytes.as_ptr(), locked, pcm_bytes.len());
    GlobalUnlock(hmem);

    let istream = CreateStreamOnHGlobal(windows::Win32::Foundation::HGLOBAL(hmem), true)
        .context("CreateStreamOnHGlobal")?;
    let sp_stream: ISpStream =
        CoCreateInstance(&SpStream, None, CLSCTX_ALL).context("CoCreateInstance SpStream")?;
    let wfx = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: 16_000,
        nAvgBytesPerSec: 32_000,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    sp_stream
        .SetBaseStream(&istream, &SPDFID_WAVEFORMATEX_GUID, &wfx)
        .context("SpStream::SetBaseStream")?;

    let recognizer: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_ALL)
        .context("CoCreateInstance SpInprocRecognizer")?;
    let ctx: ISpRecoContext = recognizer
        .CreateRecoContext()
        .context("ISpRecognizer::CreateRecoContext")?;
    // SAPI 5.4 requires SPFEI_FLAGCHECK = (1<<SPEI_RESERVED1) | (1<<SPEI_RESERVED2) on SetInterest masks!
    let spfei_flagcheck =
        (1u64 << (SPEI_RESERVED1.0 as u32)) | (1u64 << (SPEI_RESERVED2.0 as u32));
    let interest = spfei_flagcheck
        | (1u64 << (SPEI_RECOGNITION.0 as u32))
        | (1u64 << (SPEI_HYPOTHESIS.0 as u32))
        | (1u64 << (SPEI_FALSE_RECOGNITION.0 as u32))
        | (1u64 << (SPEI_END_SR_STREAM.0 as u32));
    ctx.SetInterest(interest, interest)
        .context("ISpRecoContext::SetInterest")?;
    ctx.SetNotifyWin32Event()
        .context("ISpRecoContext::SetNotifyWin32Event")?;

    // Build either strict 3-stage Command-and-Control graph (Stage 1) or isolated Dictation (Stage 2)
    // so 60k Dictation noise never steals short commands like "open zen"!
    let mut cfg_grammar: Option<ISpRecoGrammar> = None;
    let mut dict_grammar: Option<ISpRecoGrammar> = None;

    if !use_dictation {
        let grammar: ISpRecoGrammar = ctx.CreateGrammar(1).context("CreateGrammar(1)")?;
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
            let mut core_start = SPSTATEHANDLE::default();
            let mut core_end = SPSTATEHANDLE::default();
            let graph_ok = grammar.CreateNewState(rule_handle, &mut core_start).is_ok()
                && grammar.CreateNewState(core_start, &mut core_end).is_ok();

            let (cmd_from, cmd_to) = if graph_ok {
                for prefix in [
                    "",
                    "friday",
                    "hey friday",
                    "ok friday",
                    "okay friday",
                    "hi friday",
                    "yo friday",
                    "please",
                    "can you",
                    "could you",
                    "hey",
                ] {
                    add_sapi_phrase(&grammar, rule_handle, core_start, prefix);
                }
                for suffix in ["", "please", "now", "for me", "thanks"] {
                    add_sapi_phrase(&grammar, core_end, SPSTATEHANDLE::default(), suffix);
                }
                (core_start, core_end)
            } else {
                (rule_handle, SPSTATEHANDLE::default())
            };

            let static_cmds = [
                "zen", "open zen", "open zen browser", "launch zen", "close zen", "focus zen", "switch to zen",
                "chrome", "open chrome", "launch chrome", "close chrome", "focus chrome",
                "open edge", "open firefox", "open code", "open vscode",
                "open notepad", "open calculator", "open explorer", "open terminal",
                "open wordcraft", "open deckcraft", "open gridcraft", "open pdfcraft", "open filmcraft",
                "enable study mode", "disable study mode", "study mode", "study stats", "lock in",
                "i am back", "already done", "going now", "namaz times",
                "voice status", "voice test", "stop speaking", "stop talking", "pause talking", "resume talking",
                "pause", "unpause", "resume", "play", "mute", "unmute", "volume up", "volume down",
                "skip intro", "skip op", "next episode", "health", "trim ram",
                "take screenshot", "organize downloads", "dark mode", "light mode",
                "solve screen", "analyze code", "game mode", "list plugins",
                "hey", "hi", "hello", "wassup", "how are you", "what time is it", "tell me a joke",
                "solve six plus seven", "jump to fourteen twenty five",
            ];
            for phrase in static_cmds {
                add_sapi_phrase(&grammar, cmd_from, cmd_to, phrase);
            }

            for term in grammar_terms.iter().take(120) {
                let clean: String = term
                    .trim()
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == ' ')
                    .collect();
                let clean = clean.trim();
                if clean.is_empty() || clean.len() > 28 {
                    continue;
                }
                add_sapi_phrase(&grammar, cmd_from, cmd_to, clean);
                add_sapi_phrase(&grammar, cmd_from, cmd_to, &format!("open {}", clean));
                add_sapi_phrase(&grammar, cmd_from, cmd_to, &format!("launch {}", clean));
                add_sapi_phrase(&grammar, cmd_from, cmd_to, &format!("close {}", clean));
            }
            let _ = grammar.Commit(0);
            let _ = grammar.SetRuleState(PCWSTR(rule_name.as_ptr()), std::ptr::null_mut(), SPRS_ACTIVE);
        }
        cfg_grammar = Some(grammar);
    } else {
        let dg: ISpRecoGrammar = ctx.CreateGrammar(2).context("CreateGrammar(2)")?;
        if dg.LoadDictation(PCWSTR::null(), SPLO_STATIC).is_ok() {
            let _ = dg.SetDictationState(SPRS_ACTIVE);
        }
        dict_grammar = Some(dg);
    }

    recognizer
        .SetInput(&sp_stream, true)
        .context("ISpRecognizer::SetInput")?;
    let _ = recognizer.SetRecoState(SPRST_ACTIVE);

    let deadline = Instant::now() + Duration::from_millis(2400);
    let mut best_final: Option<SapiCandidate> = None;
    let mut best_hypo: Option<SapiCandidate> = None;

    while Instant::now() < deadline {
        let _ = ctx.WaitForNotifyEvent(150);
        let mut ev = SPEVENT::default();
        let mut fetched = 0u32;
        while ctx.GetEvents(1, &mut ev, &mut fetched).is_ok() && fetched > 0 {
            let eid = ev._bitfield & 0xFFFF;
            if (eid == SPEI_RECOGNITION.0 || eid == SPEI_HYPOTHESIS.0) && ev.lParam.0 != 0 {
                let result = ISpRecoResult::from_raw(ev.lParam.0 as *mut core::ffi::c_void);
                let is_final = eid == SPEI_RECOGNITION.0;
                if let Some(cand) = inspect_sapi_result(&result, is_final) {
                    if is_final {
                        best_final = Some(cand);
                    } else if best_hypo.as_ref().map(|h| cand.elem_conf >= h.elem_conf).unwrap_or(true) {
                        best_hypo = Some(cand);
                    }
                }
            } else if eid == SPEI_FALSE_RECOGNITION.0 && ev.lParam.0 != 0 {
                // Release lParam COM ownership cleanly and NEVER promote false recognitions into commands!
                let _result = ISpRecoResult::from_raw(ev.lParam.0 as *mut core::ffi::c_void);
            } else if eid == SPEI_END_SR_STREAM.0 {
                drop(cfg_grammar);
                drop(dict_grammar);
                return Ok(best_final.or(best_hypo));
            }
        }
    }

    drop(cfg_grammar);
    drop(dict_grammar);
    Ok(best_final.or(best_hypo))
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
            "open zen"
        );
        assert_eq!(
            normalize_spoken_command("yo friday open zen", &terms),
            "open zen"
        );
        assert_eq!(
            normalize_spoken_command("Hey Friday, open then please!", &terms),
            "open zen"
        );
        assert_eq!(
            normalize_spoken_command("Open send!", &terms),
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

    #[test]
    fn test_wasapi_48khz_stereo_f32_to_16khz_mono_i16_resampler() {
        // Generate 100 ms (4800 frames) of 48 kHz 32-bit float stereo 440 Hz tone
        let spec = AudioMixSpec {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 32,
            block_align: 8,
            is_float: true,
        };
        let frames = 4800usize;
        let mut raw = Vec::with_capacity(frames * 8);
        for f in 0..frames {
            let s = 0.45 * (2.0 * PI * 440.0 * f as f32 / 48_000.0).sin();
            raw.extend_from_slice(&s.to_le_bytes()); // L
            raw.extend_from_slice(&s.to_le_bytes()); // R
        }

        let mut mono = Vec::new();
        let mut out_16k = Vec::new();
        let mut out_f32 = Vec::new();
        let post_rms = convert_wasapi_packet_to_16k_mono(
            &raw,
            frames,
            &spec,
            &mut mono,
            &mut out_16k,
            &mut out_f32,
        );
        assert_eq!(out_16k.len(), 1600); // Exact 3:1 downsample (100ms @ 16kHz)
        assert!(post_rms > 0.25 && post_rms < 0.40, "Unexpected RMS: {}", post_rms);

        // Also test 16-bit integer PCM 44.1kHz stereo -> 16kHz mono i16
        let spec_i16 = AudioMixSpec {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 16,
            block_align: 4,
            is_float: false,
        };
        let mut raw16 = Vec::new();
        for f in 0..4410usize {
            let s = (0.5 * 32767.0 * (2.0 * PI * 300.0 * f as f32 / 44_100.0).sin()) as i16;
            raw16.extend_from_slice(&s.to_le_bytes());
            raw16.extend_from_slice(&s.to_le_bytes());
        }
        let rms16 = convert_wasapi_packet_to_16k_mono(
            &raw16,
            4410,
            &spec_i16,
            &mut mono,
            &mut out_16k,
            &mut out_f32,
        );
        assert_eq!(out_16k.len(), 1600);
        assert!(rms16 > 0.30);
    }

    #[test]
    fn test_voice_state_machine_five_consecutive_utterances() {
        let tmp = std::env::temp_dir().join("friday_voice_sm_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::create_dir_all(&tmp);
        let paths = AppPaths {
            exe_dir: tmp.clone(),
            data_dir: tmp.clone(),
            db_path: tmp.join("t.db"),
            vault_path: tmp.join("v.zst"),
            notes_dir: tmp.join("notes"),
        };
        let terms = vec!["zen".into(), "chrome".into()];
        let mut sm = VoiceStateCoordinator::new(Duration::from_millis(220));
        assert_eq!(sm.state, VoicePipelineState::Listening);

        // Utterance 1: normal valid command without wake word
        let r1 = sm.process_utterance(
            UtteranceJob { pcm_16k: vec![1000; 8000], post_rms: 0.2, duration_ms: 500 },
            Some(&paths),
            &terms,
            |_| Ok(Some(SttOutcome { raw_text: "Open Zen.".into(), confidence: 0.9, engine: "mock" })),
        );
        assert!(matches!(r1, UtteranceProcessResult::Dispatched { ref normalized, .. } if normalized == "open zen"));
        assert_eq!(sm.state, VoicePipelineState::Listening);

        // Utterance 2: empty/noise audio -> must reset to Listening cleanly!
        let r2 = sm.process_utterance(
            UtteranceJob { pcm_16k: vec![50; 4800], post_rms: 0.02, duration_ms: 300 },
            Some(&paths),
            &terms,
            |_| Ok(None),
        );
        assert!(matches!(r2, UtteranceProcessResult::Empty { .. }));
        assert_eq!(sm.state, VoicePipelineState::Listening);

        // Utterance 3: simulated slow STT timeout -> must enforce timeout and reset to Listening!
        let r3 = sm.process_utterance(
            UtteranceJob { pcm_16k: vec![900; 8000], post_rms: 0.18, duration_ms: 500 },
            Some(&paths),
            &terms,
            |_| {
                thread::sleep(Duration::from_millis(550));
                Ok(None)
            },
        );
        assert!(matches!(r3, UtteranceProcessResult::TimedOut { .. }));
        assert_eq!(sm.state, VoicePipelineState::Listening);

        // Utterance 4: simulated STT error -> must reset to Listening!
        let r4 = sm.process_utterance(
            UtteranceJob { pcm_16k: vec![900; 8000], post_rms: 0.18, duration_ms: 500 },
            Some(&paths),
            &terms,
            |_| Err("transient COM error".into()),
        );
        assert!(matches!(r4, UtteranceProcessResult::Error { .. }));
        assert_eq!(sm.state, VoicePipelineState::Listening);

        // Utterance 5: subsequent command right after error & timeout MUST STILL DISPATCH!
        let r5 = sm.process_utterance(
            UtteranceJob { pcm_16k: vec![1000; 8000], post_rms: 0.21, duration_ms: 500 },
            Some(&paths),
            &terms,
            |_| Ok(Some(SttOutcome { raw_text: "Open then".into(), confidence: 0.85, engine: "mock" })),
        );
        assert!(matches!(r5, UtteranceProcessResult::Dispatched { ref normalized, .. } if normalized == "open zen"));
        assert_eq!(sm.state, VoicePipelineState::Listening);
        assert_eq!(sm.utterances_handled, 5);

        let log_txt = std::fs::read_to_string(voice_debug_log_path(&paths)).unwrap();
        assert!(log_txt.contains("STT_START"));
        assert!(log_txt.contains("STT_RESULT"));
        assert!(log_txt.contains("DISPATCH_SENT"));
        assert!(log_txt.contains("STT_EMPTY"));
        assert!(log_txt.contains("STT_TIMEOUT"));
        assert!(log_txt.contains("STATE_RESET -> LISTENING"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_sapi_offline_end_to_end_with_synthesized_speech() {
        let paths = AppPaths::resolve();
        let Some(pp) = paths.resolve_piper() else {
            return;
        };
        let sr = pp
            .config
            .as_ref()
            .and_then(|c| read_piper_sample_rate(c))
            .unwrap_or(22_050);

        let spec = AudioMixSpec {
            sample_rate: sr,
            channels: 1,
            bits_per_sample: 16,
            block_align: 2,
            is_float: false,
        };
        let terms = vec!["zen".into(), "chrome".into(), "notepad".into()];
        for (spoken, expected) in [
            ("Please open chrome now.", "open chrome"),
            ("Open zen.", "open zen"),
            ("Hey Friday, open zen please.", "open zen"),
        ] {
            let raw_pcm = synthesize_piper_raw_pcm(&pp, spoken).unwrap();
            let frames = raw_pcm.len() / 2;
            let mut mono = Vec::new();
            let mut pcm_16k = Vec::new();
            let mut f32_buf = Vec::new();
            let rms = convert_wasapi_packet_to_16k_mono(
                &raw_pcm,
                frames,
                &spec,
                &mut mono,
                &mut pcm_16k,
                &mut f32_buf,
            );
            assert!(rms > 0.05);

            let res = recognize_pcm_offline_sapi(&pcm_16k, &terms).unwrap();
            println!("Live SAPI 5.4 decoded Piper sample ({}): {:?}", spoken, res);
            let stt = res.expect("SAPI 5.4 should decode synthesized command");
            let norm = normalize_spoken_command(&stt.raw_text, &terms);
            assert_eq!(
                norm, expected,
                "Expected '{}' for spoken '{}', raw={:?}, norm={}",
                expected, spoken, stt.raw_text, norm
            );
        }

        // Unrelated background chatter ("Natasha went outside to get coffee.") must NOT trigger a command!
        let chatter_raw = synthesize_piper_raw_pcm(&pp, "Natasha went outside to get coffee.").unwrap();
        let mut chatter_mono = Vec::new();
        let mut chatter_16k = Vec::new();
        let mut chatter_f32 = Vec::new();
        let _ = convert_wasapi_packet_to_16k_mono(
            &chatter_raw,
            chatter_raw.len() / 2,
            &spec,
            &mut chatter_mono,
            &mut chatter_16k,
            &mut chatter_f32,
        );
        let rejected_chatter = recognize_pcm_offline_sapi(&chatter_16k, &terms).unwrap();
        assert!(
            rejected_chatter.is_none(),
            "Unrelated background speech should NOT trigger command: {:?}",
            rejected_chatter
        );

        // Simulate unrelated quiet tone — must NOT trigger false commands!
        let quiet_chatter = vec![400i16; 16_000];
        let rejected = recognize_pcm_offline_sapi(&quiet_chatter, &terms).unwrap();
        assert!(rejected.is_none(), "Unexpected false trigger on quiet noise: {:?}", rejected);
    }

    #[test]
    fn test_near_field_vad_rejects_50cm_chatter_and_accepts_close_speech() {
        let mut vad = NearFieldVad::new();
        let speech_zcr = 0.06f32;
        // 1) Replay exact far-field 50cm ambient chatter RMS from live log (0.0151 - 0.0231): must NEVER trigger start!
        for pkt_rms in [0.011, 0.0158, 0.0160, 0.0185, 0.0220, 0.0231, 0.0140] {
            let (start, _) = vad.step_packet(false, pkt_rms, speech_zcr, false);
            assert!(!start, "Far-field 50cm packet rms={:.4} should NOT start VAD", pkt_rms);
        }

        // 2) Single transient click > 0.030 must NOT start VAD (requires >= 2 consecutive packets)
        let (s1, _) = vad.step_packet(false, 0.036, speech_zcr, false);
        assert!(!s1);
        // Reset by quiet packet
        let _ = vad.step_packet(false, 0.010, speech_zcr, false);

        // 3) Genuine near-field laptop speech (~0.035..0.060 RMS across consecutive frames) starts cleanly!
        let (s_first, _) = vad.step_packet(false, 0.034, speech_zcr, false);
        assert!(!s_first);
        let (s_second, _) = vad.step_packet(false, 0.048, speech_zcr, false);
        assert!(s_second, "Near-field speech >= 2 frames should start VAD");

        // Maintain hold across frames and verify accept gate
        for _ in 0..8 {
            let (_, hold) = vad.step_packet(true, 0.040, speech_zcr, false);
            assert!(hold);
        }
        let quiet_50cm_pcm = vec![420i16; 16_000]; // post_rms ~ 0.0128 -> rejected!
        assert!(vad.accept_utterance(&quiet_50cm_pcm, 0.0128).is_err());
        let close_pcm = vec![2400i16; 16_000]; // post_rms ~ 0.073 -> accepted!
        assert!(vad.accept_utterance(&close_pcm, 0.035).is_ok());
    }

    #[test]
    fn test_48khz_antialias_stream_resampler_preserves_speech_and_rejects_high_freq_alias() {
        let mut r_voice = StreamResampler16k::new(48_000);
        let mut r_alias = StreamResampler16k::new(48_000);
        let mut voice_out = Vec::new();
        let mut alias_out = Vec::new();
        let mut pkt = Vec::with_capacity(480);

        // Feed multiple 10ms 48kHz packets across boundaries: 1 kHz voice carrier vs 16 kHz alias carrier
        let mut voice_all = Vec::new();
        let mut alias_all = Vec::new();
        for blk in 0..12usize {
            pkt.clear();
            for j in 0..480usize {
                let n = blk * 480 + j;
                pkt.push(0.5 * (2.0 * PI * 1000.0 * n as f32 / 48_000.0).sin());
            }
            r_voice.process_packet(&pkt, &mut voice_out);
            voice_all.extend_from_slice(&voice_out);

            pkt.clear();
            for j in 0..480usize {
                let n = blk * 480 + j;
                pkt.push(0.5 * (2.0 * PI * 16_000.0 * n as f32 / 48_000.0).sin());
            }
            r_alias.process_packet(&pkt, &mut alias_out);
            alias_all.extend_from_slice(&alias_out);
        }
        let voice_rms = compute_rms_i16(&voice_all[160..]);
        let alias_rms = compute_rms_i16(&alias_all[160..]);
        assert!(voice_rms > 0.25, "1kHz voice carrier lost amplitude: {}", voice_rms);
        assert!(
            alias_rms < voice_rms * 0.25,
            "Anti-alias filter failed to attenuate 16kHz foldover: alias={}, voice={}",
            alias_rms,
            voice_rms
        );
    }
}
