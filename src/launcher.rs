use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use walkdir::WalkDir;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ,
};

use crate::coach::MemoryStore;
use crate::nlu::fuzzy_match_score;
use crate::sys_gov::CREATE_NO_WINDOW;

#[derive(Debug, Clone)]
pub struct LaunchEntry {
    pub name: String,
    pub display_name: String,
    pub target: String,
}

#[derive(Debug, Clone)]
pub struct LaunchMatch {
    pub title: String,
    pub subtitle: String,
    pub category: &'static str,
    pub execute_cmd: String,
    pub icon_path: Option<String>,
    pub score: f64,
}

pub struct UniversalLauncher {
    entries: Vec<LaunchEntry>,
    builtin_uris: HashMap<&'static str, (&'static str, &'static [&'static str])>,
}

impl UniversalLauncher {
    pub fn new(extra_entries: &[LaunchEntry]) -> Self {
        let mut builtin_uris: HashMap<&'static str, (&'static str, &'static [&'static str])> =
            HashMap::new();

        builtin_uris.insert("task manager", ("taskmgr.exe", &[]));
        builtin_uris.insert("taskmgr", ("taskmgr.exe", &[]));
        builtin_uris.insert("device manager", ("mmc.exe", &["devmgmt.msc"]));
        builtin_uris.insert("services", ("mmc.exe", &["services.msc"]));
        builtin_uris.insert("registry editor", ("regedit.exe", &[]));
        builtin_uris.insert("regedit", ("regedit.exe", &[]));
        builtin_uris.insert("disk management", ("mmc.exe", &["diskmgmt.msc"]));
        builtin_uris.insert(
            "environment variables",
            ("rundll32.exe", &["sysdm.cpl,EditEnvironmentVariables"]),
        );
        builtin_uris.insert("sound mixer", ("sndvol.exe", &[]));
        builtin_uris.insert("power options", ("control.exe", &["powercfg.cpl"]));
        builtin_uris.insert("calculator", ("calc.exe", &[]));
        builtin_uris.insert("calc", ("calc.exe", &[]));
        builtin_uris.insert("terminal", ("wt.exe", &[]));
        builtin_uris.insert("cmd", ("cmd.exe", &[]));
        builtin_uris.insert("powershell", ("powershell.exe", &[]));
        builtin_uris.insert("notepad", ("notepad.exe", &[]));
        builtin_uris.insert("explorer", ("explorer.exe", &[]));
        builtin_uris.insert("file explorer", ("explorer.exe", &[]));
        builtin_uris.insert("settings", ("cmd.exe", &["/c", "start", "ms-settings:"]));
        builtin_uris.insert("wifi settings", ("cmd.exe", &["/c", "start", "ms-settings:network-wifi"]));
        builtin_uris.insert("bluetooth", ("cmd.exe", &["/c", "start", "ms-settings:bluetooth"]));
        builtin_uris.insert("display settings", ("cmd.exe", &["/c", "start", "ms-settings:display"]));
        builtin_uris.insert("windows update", ("cmd.exe", &["/c", "start", "ms-settings:windowsupdate"]));
        builtin_uris.insert("apps folder", ("explorer.exe", &["shell:AppsFolder"]));

        let mut launcher = Self {
            entries: Vec::new(),
            builtin_uris,
        };
        launcher.rebuild_index_with_extras(&[], extra_entries);
        launcher
    }

    pub fn indexed_count(&self) -> usize {
        self.entries.len()
    }

    pub fn grammar_terms(&self) -> Vec<String> {
        let mut out = vec![
            "enable study mode".into(),
            "disable study mode".into(),
            "lock in".into(),
            "study stats".into(),
            "emergency unlock study mode".into(),
            "i am back".into(),
            "namaz times".into(),
            "ask ai mode".into(),
            "find inside".into(),
            "create formatted word doc".into(),
            "make presentation".into(),
            "create spreadsheet".into(),
            "dev mode".into(),
            "voice status".into(),
            "voice test".into(),
            "stop speaking".into(),
            "pause talking".into(),
            "resume talking".into(),
            "next sentence".into(),
            "solve screen".into(),
            "trim ram".into(),
            "analyze code".into(),
            "artcraft status".into(),
            "skip intro".into(),
            "skip outro".into(),
            "next episode".into(),
            "health".into(),
            "suggest".into(),
            "mute".into(),
            "unmute".into(),
            "play".into(),
            "pause".into(),
        ];
        for k in self.builtin_uris.keys() {
            out.push(format!("open {}", k));
        }
        for e in self.entries.iter().take(120) {
            out.push(format!("open {}", e.name));
            out.push(e.display_name.clone());
        }
        out
    }

    pub fn rebuild_index_with_extras(
        &mut self,
        extra_portable_dirs: &[PathBuf],
        extra_entries: &[LaunchEntry],
    ) {
        self.entries.clear();
        let mut seen = HashSet::new();

        for extra in extra_entries {
            let key = extra.name.to_lowercase();
            if seen.insert(key) {
                self.entries.push(extra.clone());
            }
        }
        let mut roots: Vec<PathBuf> = Vec::new();

        if let Ok(pd) = std::env::var("ProgramData") {
            roots.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        if let Ok(ad) = std::env::var("APPDATA") {
            roots.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        if let Ok(up) = std::env::var("USERPROFILE") {
            roots.push(PathBuf::from(&up).join("Desktop"));
            roots.push(PathBuf::from(&up).join("scoop\\apps"));
        }
        roots.extend_from_slice(extra_portable_dirs);

        for dir in roots {
            if !dir.exists() {
                continue;
            }
            for entry in WalkDir::new(dir).max_depth(4).into_iter().flatten() {
                let path = entry.path();
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_lowercase());
                if matches!(ext.as_deref(), Some("lnk") | Some("exe") | Some("url")) {
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        let key = stem.to_lowercase();
                        if !key.contains("uninstall") && seen.insert(key.clone()) {
                            self.entries.push(LaunchEntry {
                                name: key,
                                display_name: stem.to_string(),
                                target: path.to_string_lossy().into_owned(),
                            });
                        }
                    }
                }
            }
        }

        self.index_registry_app_paths(HKEY_LOCAL_MACHINE, &mut seen);
        self.index_registry_app_paths(HKEY_CURRENT_USER, &mut seen);
    }

    fn index_registry_app_paths(&mut self, hive: HKEY, seen: &mut HashSet<String>) {
        let subkey = widestring::u16cstr!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths");
        unsafe {
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(hive, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
                return;
            }
            let mut idx = 0u32;
            let mut name_buf = [0u16; 260];
            loop {
                let mut name_len = name_buf.len() as u32;
                let status = RegEnumKeyExW(
                    hkey,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if status != 0 {
                    break;
                }
                idx += 1;
                let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let mut app_key: HKEY = std::ptr::null_mut();
                let sub_wide: Vec<u16> = sub_name.encode_utf16().chain(std::iter::once(0)).collect();
                if RegOpenKeyExW(hkey, sub_wide.as_ptr(), 0, KEY_READ, &mut app_key) == 0 {
                    let mut val_buf = [0u16; 520];
                    let mut val_bytes = (val_buf.len() * 2) as u32;
                    if RegQueryValueExW(
                        app_key,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        val_buf.as_mut_ptr() as *mut u8,
                        &mut val_bytes,
                    ) == 0
                    {
                        let raw_path = String::from_utf16_lossy(
                            &val_buf[..(val_bytes as usize / 2).saturating_sub(1)],
                        )
                        .trim_matches('"')
                        .to_string();
                        if !raw_path.is_empty() {
                            let disp = sub_name
                                .trim_end_matches(".exe")
                                .trim_end_matches(".EXE")
                                .to_string();
                            let stem = disp.to_lowercase();
                            if seen.insert(stem.clone()) {
                                self.entries.push(LaunchEntry {
                                    name: stem,
                                    display_name: disp,
                                    target: raw_path,
                                });
                            }
                        }
                    }
                    RegCloseKey(app_key);
                }
            }
            RegCloseKey(hkey);
        }
    }

    pub fn normalize_url(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.contains(' ') {
            return None;
        }
        let lower = trimmed.to_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return Some(trimmed.to_string());
        }
        if lower.starts_with("localhost:") || lower == "localhost" {
            return Some(format!("http://{}", trimmed));
        }
        if lower.starts_with("www.") {
            return Some(format!("https://{}", trimmed));
        }
        let tlds = [
            ".com", ".org", ".net", ".io", ".dev", ".in", ".edu", ".gov", ".co", ".ai", ".app",
        ];
        if tlds.iter().any(|tld| lower.ends_with(tld) || lower.contains(&format!("{}/", tld))) {
            return Some(format!("https://{}", trimmed));
        }
        None
    }

    pub fn rank_matches(
        &self,
        raw_query: &str,
        memory: Option<&MemoryStore>,
        limit: usize,
    ) -> Vec<LaunchMatch> {
        let q = raw_query.trim();
        let lower = q.to_lowercase();
        let mut results: Vec<LaunchMatch> = Vec::new();

        if q.is_empty() {
            // Show top learned macros + routine / quick hints
            if let Some(mem) = memory {
                for (trig, seq) in mem.list_learned_macros().into_iter().take(3) {
                    results.push(LaunchMatch {
                        title: trig.clone(),
                        subtitle: format!("Workflow: {}", seq),
                        category: "MACRO",
                        execute_cmd: trig,
                        icon_path: None,
                        score: 95.0,
                    });
                }
            }
            for (title, sub, cat, cmd) in [
                ("analyze code", "Tree-sitter AST flaw scan + local clippy/ruff", "CODE", "analyze code"),
                ("search rust memory safety", "Zero-history private DuckDuckGo + Wikipedia search", "SEARCH", "search rust memory safety"),
                ("solve x^2 - 5x + 6 = 0", "Symbolic math, calculus, chemistry & units", "MATH", "solve x^2 - 5x + 6 = 0"),
            ] {
                if results.len() < limit {
                    results.push(LaunchMatch {
                        title: title.into(),
                        subtitle: sub.into(),
                        category: cat,
                        execute_cmd: cmd.into(),
                        icon_path: None,
                        score: 50.0,
                    });
                }
            }
            return results;
        }

        // 1. Live STEM/Math preview
        if let Some(solved) = crate::solver::try_solve(q) {
            results.push(LaunchMatch {
                title: solved.summary.clone(),
                subtitle: "Press Enter for step-by-step derivation (copied)".into(),
                category: "MATH",
                execute_cmd: q.to_string(),
                icon_path: None,
                score: 200.0,
            });
        }

        // 2. Direct URL preview
        if let Some(url) = Self::normalize_url(q) {
            results.push(LaunchMatch {
                title: url.clone(),
                subtitle: "Open URL in default browser".into(),
                category: "URL",
                execute_cmd: url,
                icon_path: None,
                score: 185.0,
            });
        }

        // 3. Learned macros
        if let Some(mem) = memory {
            for (trig, seq) in mem.list_learned_macros() {
                let s = fuzzy_match_score(&lower, &trig);
                if s > 20.0 {
                    results.push(LaunchMatch {
                        title: trig.clone(),
                        subtitle: format!("Learned workflow -> {}", seq),
                        category: "MACRO",
                        execute_cmd: trig,
                        icon_path: None,
                        score: s + 40.0,
                    });
                }
            }
        }

        // 4. Builtin system tools
        for (&name, &(exe, _)) in &self.builtin_uris {
            let s = fuzzy_match_score(&lower, name);
            if s > 28.0 {
                results.push(LaunchMatch {
                    title: name.to_string(),
                    subtitle: format!("Windows system tool ({})", exe),
                    category: "SYS",
                    execute_cmd: name.to_string(),
                    icon_path: None,
                    score: s + 10.0,
                });
            }
        }

        // 5. Indexed applications with frecency & icon path
        let app_q = lower
            .strip_prefix("open ")
            .or_else(|| lower.strip_prefix("launch "))
            .unwrap_or(&lower)
            .trim();
        for e in &self.entries {
            let s = fuzzy_match_score(app_q, &e.name);
            if s > 28.0 {
                let frecency = memory
                    .map(|m| m.get_frecency_score(&e.target))
                    .unwrap_or(0.0);
                results.push(LaunchMatch {
                    title: e.display_name.clone(),
                    subtitle: e.target.clone(),
                    category: "APP",
                    execute_cmd: format!("open {}", e.name),
                    icon_path: Some(e.target.clone()),
                    score: s + frecency * 15.0,
                });
            }
        }

        // 6. Core command completions
        let commands = [
            ("analyze code", "Scan clipboard or file with Tree-sitter AST + linters", "CODE"),
            ("search ", "Zero-history private web + Wikipedia + TextRank search", "SEARCH"),
            ("edit ", "Autonomous DSP silence/beat video editor via FFmpeg", "VIDEO"),
            ("study mode", "Mute distractions + start 50m Pomodoro focus block", "MODE"),
            ("dev mode", "High performance plan + Terminal + VS Code", "MODE"),
            ("voice status", "Inspect Piper Irish TTS & WASAPI offline STT", "VOICE"),
            ("suggest", "Show routine mined from foreground habits", "HABIT"),
            ("health", "Working-set RAM, system memory & battery", "SYS"),
            ("quiz", "SM-2 spaced repetition review card", "VAULT"),
            ("trim ram", "Flush working set pages to minimal RAM", "SYS"),
        ];
        for (cmd, desc, cat) in commands {
            let s = fuzzy_match_score(&lower, cmd);
            if s > 30.0 {
                results.push(LaunchMatch {
                    title: cmd.to_string(),
                    subtitle: desc.to_string(),
                    category: cat,
                    execute_cmd: cmd.to_string(),
                    icon_path: None,
                    score: s + 5.0,
                });
            }
        }

        results.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        let mut dedup = HashSet::new();
        results.retain(|m| dedup.insert(m.title.to_lowercase()));
        results.truncate(limit);
        results
    }

    pub fn launch(&self, raw_query: &str, memory: Option<&MemoryStore>) -> Result<String> {
        let mut query = raw_query.trim().to_lowercase();
        let as_admin = query.ends_with(" as admin");
        if as_admin {
            query = query.trim_end_matches(" as admin").trim().to_string();
        }

        if let Some(mem) = memory {
            if let Some(corrected) = mem.lookup_correction(&query) {
                query = corrected;
            }
        }

        if let Some(url) = Self::normalize_url(&query) {
            let _ = Self::spawn_target(&url, &[], false)?;
            if let Some(mem) = memory {
                let _ = mem.record_launch(&query, &url);
            }
            let domain = url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_start_matches("www.")
                .split('/')
                .next()
                .unwrap_or(&url);
            return Ok(format!("Opening {}.", domain));
        }

        if let Some(&(exe, args)) = self.builtin_uris.get(query.as_str()) {
            let _ = Self::spawn_target(exe, args, as_admin)?;
            if let Some(mem) = memory {
                let _ = mem.record_launch(&query, exe);
            }
            let clean = title_case_app(&query);
            return Ok(if as_admin {
                format!("Opening {} as Administrator.", clean)
            } else {
                format!("Opening {}.", clean)
            });
        }

        let mut candidates: Vec<(&LaunchEntry, f64)> = self
            .entries
            .iter()
            .filter_map(|e| {
                let base_score = fuzzy_match_score(&query, &e.name);
                if base_score < 32.0 {
                    return None;
                }
                let frecency = memory
                    .map(|m| m.get_frecency_score(&e.target))
                    .unwrap_or(0.0);
                Some((e, base_score + frecency * 15.0))
            })
            .collect();

        candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        if let Some((best, _)) = candidates.first() {
            let _ = Self::spawn_target(&best.target, &[], as_admin)?;
            if let Some(mem) = memory {
                let _ = mem.record_launch(&query, &best.target);
            }
            return Ok(format_open_announcement(&best.display_name, as_admin));
        }

        // Only pass known exe/path to cmd start if it actually looks like an executable or path
        if query.ends_with(".exe") || query.contains('\\') || query.contains('/') {
            let _ = Self::spawn_target(&query, &[], as_admin)?;
            if let Some(mem) = memory {
                let _ = mem.record_launch(&query, &query);
            }
            let clean = std::path::Path::new(&query)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(clean_display_name)
                .unwrap_or_else(|| "application".into());
            return Ok(format!("Opening {}.", clean));
        }

        bail!("No indexed app, URL, or command matched '{}'", raw_query.trim())
    }

    fn spawn_target(target: &str, args: &[&str], as_admin: bool) -> Result<String> {
        if as_admin {
            let arg_list = if args.is_empty() {
                String::new()
            } else {
                format!("-ArgumentList '{}'", args.join("','"))
            };
            let ps_cmd = format!("Start-Process '{}' {} -Verb RunAs", target, arg_list);
            Command::new("powershell")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
                .spawn()?;
            Ok(format!("Opened '{}' as Administrator.", target))
        } else {
            Command::new("cmd")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["/c", "start", "", target])
                .args(args)
                .spawn()?;
            Ok(format!("Opened '{}'.", target))
        }
    }

    pub fn activate_workspace(&self, mode: &str, memory: Option<&MemoryStore>) -> Result<String> {
        match mode.to_lowercase().as_str() {
            "study" | "study mode" => {
                for proc in ["Discord.exe", "Steam.exe", "Spotify.exe"] {
                    let _ = Command::new("taskkill")
                        .creation_flags(CREATE_NO_WINDOW)
                        .args(["/IM", proc, "/F"])
                        .output();
                }
                let _ = crate::sys_gov::switch_power_plan("balanced");
                Ok("Study Mode active: distractions muted, 50m Pomodoro ready.".into())
            }
            "dev" | "dev mode" => {
                let _ = crate::sys_gov::switch_power_plan("high");
                let _ = self.launch("terminal", memory);
                let _ = self.launch("visual studio code", memory);
                Ok("Dev Mode active: High Performance plan, Terminal & VS Code opened.".into())
            }
            _ => bail!("Unknown workspace mode: {}", mode),
        }
    }
}

pub fn format_open_announcement(display_name: &str, as_admin: bool) -> String {
    let clean = clean_display_name(display_name);
    if as_admin {
        format!("Opening {} as Administrator.", clean)
    } else {
        format!("Opening {}.", clean)
    }
}

pub fn clean_display_name(raw: &str) -> String {
    let mut base = raw.trim();
    if base.contains('\\') || base.contains('/') {
        if let Some(stem) = std::path::Path::new(base).file_stem().and_then(|s| s.to_str()) {
            base = stem;
        }
    }
    let trimmed = base
        .trim()
        .trim_end_matches(".lnk")
        .trim_end_matches(".LNK")
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .trim_end_matches(".url")
        .trim_end_matches(".URL")
        .trim();
    if trimmed.is_empty() {
        "Application".into()
    } else {
        trimmed.to_string()
    }
}

fn title_case_app(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut chs = w.chars();
            match chs.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chs.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_announcement_strips_paths_and_extensions() {
        assert_eq!(clean_display_name("Zen.lnk"), "Zen");
        assert_eq!(
            clean_display_name(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Zen.lnk"),
            "Zen"
        );
        assert_eq!(
            format_open_announcement(r"C:\Program Files\Zen Browser\zen.exe", false),
            "Opening zen."
        );
        assert_eq!(
            format_open_announcement("Visual Studio Code.lnk", true),
            "Opening Visual Studio Code as Administrator."
        );
    }
}
