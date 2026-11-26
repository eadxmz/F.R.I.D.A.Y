use anyhow::{bail, Result};
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use walkdir::WalkDir;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ,
};

use crate::coach::MemoryStore;
use crate::sys_gov::CREATE_NO_WINDOW;

#[derive(Debug, Clone)]
pub struct LaunchEntry {
    pub name: String,
    pub target: String,
}

pub struct UniversalLauncher {
    entries: Vec<LaunchEntry>,
    builtin_uris: HashMap<&'static str, (&'static str, &'static [&'static str])>,
}

impl UniversalLauncher {
    pub fn new(extra_portable_dirs: &[PathBuf]) -> Self {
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
        launcher.rebuild_index(extra_portable_dirs);
        launcher
    }

    pub fn indexed_count(&self) -> usize {
        self.entries.len()
    }

    pub fn rebuild_index(&mut self, extra_portable_dirs: &[PathBuf]) {
        self.entries.clear();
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
                        self.entries.push(LaunchEntry {
                            name: stem.to_lowercase(),
                            target: path.to_string_lossy().into_owned(),
                        });
                    }
                }
            }
        }

        self.index_registry_app_paths(HKEY_LOCAL_MACHINE);
        self.index_registry_app_paths(HKEY_CURRENT_USER);
    }

    fn index_registry_app_paths(&mut self, hive: HKEY) {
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
                            let stem = sub_name
                                .trim_end_matches(".exe")
                                .trim_end_matches(".EXE")
                                .to_lowercase();
                            self.entries.push(LaunchEntry {
                                name: stem,
                                target: raw_path,
                            });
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
            let res = Self::spawn_target(&url, &[], false)?;
            if let Some(mem) = memory {
                let _ = mem.record_launch(&query, &url);
            }
            return Ok(res);
        }

        if let Some(&(exe, args)) = self.builtin_uris.get(query.as_str()) {
            let res = Self::spawn_target(exe, args, as_admin)?;
            if let Some(mem) = memory {
                let _ = mem.record_launch(&query, exe);
            }
            return Ok(res);
        }

        let mut candidates: Vec<(&LaunchEntry, f64)> = self
            .entries
            .iter()
            .filter_map(|e| {
                let base_score = if e.name == query {
                    100.0
                } else if e.name.starts_with(&query) {
                    60.0
                } else if e.name.contains(&query) {
                    30.0
                } else {
                    return None;
                };
                let frecency = memory
                    .map(|m| m.get_frecency_score(&e.target))
                    .unwrap_or(0.0);
                Some((e, base_score + frecency * 15.0))
            })
            .collect();

        candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        if let Some((best, _)) = candidates.first() {
            let res = Self::spawn_target(&best.target, &[], as_admin)?;
            if let Some(mem) = memory {
                let _ = mem.record_launch(&query, &best.target);
            }
            return Ok(res);
        }

        let res = Self::spawn_target(&query, &[], as_admin)?;
        if let Some(mem) = memory {
            let _ = mem.record_launch(&query, &query);
        }
        Ok(res)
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
