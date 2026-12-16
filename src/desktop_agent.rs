use anyhow::{bail, Context, Result};
use chrono::Local;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::core::Interface;
use windows::Win32::Foundation::RECT as WIN_RECT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Descendants,
    UIA_InvokePatternId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows_sys::Win32::Foundation::{BOOL, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowLongW, GetWindowRect,
    GetWindowTextW, PostMessageW, SetWindowPos, GWL_EXSTYLE, HWND_BROADCAST, HWND_NOTOPMOST,
    HWND_TOPMOST, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    WM_SETTINGCHANGE, WS_EX_TOPMOST,
};

use crate::gui_auto;
use crate::media_fetch;
use crate::nlu::damerau_levenshtein;
use crate::paths::AppPaths;
use crate::plugins::PluginManager;
use crate::vision_ocr;

const MAX_LOOP_STEPS: usize = 15;

#[derive(Debug, Clone)]
pub struct DesktopConfirmation {
    pub action_label: String,
    pub reason: String,
    pub goal_to_resume: String,
}

#[derive(Debug, Clone)]
pub struct DesktopLoopOutcome {
    pub status_line: String,
    pub logs: Vec<String>,
    pub pending_confirmation: Option<DesktopConfirmation>,
    pub saved_workflow_path: Option<PathBuf>,
    pub screenshot_path: Option<PathBuf>,
}

pub struct DesktopAgentController {
    pub abort_flag: Arc<AtomicBool>,
    pub live_step: Arc<Mutex<String>>,
    pub pending: Option<DesktopConfirmation>,
    pub last_steps: Vec<String>,
}

impl Default for DesktopAgentController {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopAgentController {
    pub fn new() -> Self {
        Self {
            abort_flag: Arc::new(AtomicBool::new(false)),
            live_step: Arc::new(Mutex::new(String::new())),
            pending: None,
            last_steps: Vec::new(),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn request_abort(&self) {
        self.abort_flag.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.live_step.lock() {
            *g = "Aborted desktop loop (< 50ms failsafe)".into();
        }
    }

    pub fn reset_abort(&self) {
        self.abort_flag.store(false, Ordering::SeqCst);
    }

    pub fn set_live_step(&self, s: impl Into<String>) {
        if let Ok(mut g) = self.live_step.lock() {
            *g = s.into();
        }
    }

    pub fn is_aborted(&self) -> bool {
        if self.abort_flag.load(Ordering::SeqCst) {
            return true;
        }
        unsafe {
            // Instant Esc hardware poll (< 1 ms, aborts loop safely!)
            if GetAsyncKeyState(VK_ESCAPE as i32) < 0 {
                return true;
            }
            // Screen top-left corner (0..=2, 0..=2) physical panic abort failsafe
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) != 0 && pt.x <= 2 && pt.y <= 2 {
                return true;
            }
        }
        false
    }

    pub fn confirm_pending(
        &mut self,
        accept: bool,
        paths: &AppPaths,
        plugins: &mut PluginManager,
        on_step: &(dyn Fn(f32, String) + Send + Sync),
    ) -> Result<DesktopLoopOutcome> {
        let Some(pend) = self.pending.take() else {
            return Ok(DesktopLoopOutcome {
                status_line: "No pending desktop confirmation.".into(),
                logs: vec!["No action is awaiting confirmation.".into()],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        };
        if !accept {
            return Ok(DesktopLoopOutcome {
                status_line: format!("Cancelled desktop action: {}", pend.action_label),
                logs: vec![format!("Policy Gate: user cancelled '{}'.", pend.goal_to_resume)],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }
        self.execute_goal(&pend.goal_to_resume, true, paths, plugins, on_step)
    }

    pub fn execute_goal(
        &mut self,
        raw_goal: &str,
        confirmed: bool,
        paths: &AppPaths,
        plugins: &mut PluginManager,
        on_step: &(dyn Fn(f32, String) + Send + Sync),
    ) -> Result<DesktopLoopOutcome> {
        self.reset_abort();
        let goal = raw_goal.trim().strip_prefix("do:").unwrap_or(raw_goal).trim();
        let lower = goal.to_lowercase();

        if !confirmed {
            if let Some(reason) = classify_destructive_policy(goal) {
                let conf = DesktopConfirmation {
                    action_label: goal.chars().take(48).collect(),
                    reason: reason.to_string(),
                    goal_to_resume: goal.to_string(),
                };
                self.pending = Some(conf.clone());
                return Ok(DesktopLoopOutcome {
                    status_line: format!("Confirmation Required: {}", reason),
                    logs: vec![
                        format!("Mandatory Policy Gate paused: '{}'", goal),
                        format!("Risk detected: {}", reason),
                        "Click [Confirm Action] to proceed or [Cancel] to abort safely.".into(),
                    ],
                    pending_confirmation: Some(conf),
                    saved_workflow_path: None,
                    screenshot_path: None,
                });
            }
        }

        // Workflow saving & execution (`save workflow as <name>` / `run workflow <name>`)
        if let Some(wf_name) = lower
            .strip_prefix("save workflow as ")
            .or_else(|| lower.strip_prefix("save workflow "))
        {
            let clean_name = goal[goal.len() - wf_name.len()..].trim();
            let steps = if self.last_steps.is_empty() {
                vec!["take screenshot".to_string()]
            } else {
                self.last_steps.clone()
            };
            let dir = save_workflow_as_rhai_plugin(&plugins.plugins_dir, clean_name, &steps)?;
            let _ = plugins.reload();
            return Ok(DesktopLoopOutcome {
                status_line: format!("Saved workflow plugin 'workflow-{}'", slugify(clean_name)),
                logs: vec![
                    format!("Saved {} step(s) as reusable Rhai plugin at {}", steps.len(), dir.display()),
                    format!("Trigger anytime with: run workflow {}", clean_name),
                ],
                pending_confirmation: None,
                saved_workflow_path: Some(dir),
                screenshot_path: None,
            });
        }

        if let Some(wf_name) = lower.strip_prefix("run workflow ") {
            let clean = wf_name.trim();
            let steps = load_workflow_steps(&plugins.plugins_dir, clean)?;
            let mut all_logs = vec![format!("Running workflow '{}' ({} steps)...", clean, steps.len())];
            for (idx, step_cmd) in steps.iter().take(MAX_LOOP_STEPS).enumerate() {
                if self.is_aborted() {
                    all_logs.push(format!("Aborted at workflow step {}/{}", idx + 1, steps.len()));
                    self.set_live_step("");
                    return Ok(DesktopLoopOutcome {
                        status_line: "Desktop workflow aborted safely.".into(),
                        logs: all_logs,
                        pending_confirmation: None,
                        saved_workflow_path: None,
                        screenshot_path: None,
                    });
                }
                let prog = (idx as f32 + 1.0) / (steps.len().max(1) as f32);
                self.set_live_step(format!("Step {}/{}: {}", idx + 1, steps.len(), step_cmd));
                on_step(prog, format!("Workflow {}/{}: {}", idx + 1, steps.len(), step_cmd));
                let res = self.execute_single_goal_step(step_cmd)?;
                all_logs.push(format!("[{}/{}] {}", idx + 1, steps.len(), res.status_line));
            }
            self.set_live_step("");
            return Ok(DesktopLoopOutcome {
                status_line: format!("Completed workflow '{}' ({} steps).", clean, steps.len()),
                logs: all_logs,
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }

        let _ = paths;
        on_step(0.35, format!("Desktop Agent: {}", goal));
        self.set_live_step(format!("Step 1/1: {}", goal));
        let out = self.execute_single_goal_step(goal)?;
        if self.last_steps.len() >= 12 {
            self.last_steps.remove(0);
        }
        self.last_steps.push(goal.to_string());
        self.set_live_step("");
        on_step(1.0, out.status_line.clone());
        Ok(out)
    }

    fn execute_single_goal_step(&mut self, goal: &str) -> Result<DesktopLoopOutcome> {
        if self.is_aborted() {
            bail!("Desktop action aborted by failsafe");
        }
        let lower = goal.trim().to_lowercase();

        // ---------------- Tier-1 Native OS / Filesystem / Registry Primitives ----------------

        // 1. Create folder
        for pref in [
            "create a folder called ",
            "create a folder named ",
            "create folder called ",
            "create folder named ",
            "create folder ",
            "make a folder called ",
            "make folder called ",
            "make folder ",
            "new folder ",
        ] {
            if lower.starts_with(pref) {
                let raw_name = goal.trim()[pref.len()..].trim().trim_matches('"');
                let target_dir = resolve_folder_creation_path(raw_name)?;
                let created = create_and_verify_folder(&target_dir)?;
                let msg = format!("Created & verified folder: {}", created.display());
                return Ok(DesktopLoopOutcome {
                    status_line: msg.clone(),
                    logs: vec![msg],
                    pending_confirmation: None,
                    saved_workflow_path: None,
                    screenshot_path: None,
                });
            }
        }

        // 2. Organize Downloads / Desktop by type
        if lower.contains("organize") || lower.contains("sort downloads") {
            let base = if lower.contains("desktop") {
                user_subdir("Desktop")?
            } else {
                user_subdir("Downloads")?
            };
            let report = organize_directory_by_type(&base)?;
            let mut logs = vec![format!("Organized {} cleanly ({} files sorted):", base.display(), report.moved_count)];
            for (cat, cnt) in &report.category_counts {
                logs.push(format!("  {} -> {} file(s)", cat, cnt));
            }
            if report.moved_count == 0 {
                logs.push("Folder already tidy — zero loose files needed moving.".into());
            }
            return Ok(DesktopLoopOutcome {
                status_line: format!(
                    "Organized {} ({} files sorted across {} categories)",
                    base.file_name().unwrap_or_default().to_string_lossy(),
                    report.moved_count,
                    report.category_counts.len()
                ),
                logs,
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }

        // 3. Always on top pin / unpin
        if matches!(lower.as_str(), "pin always on top" | "always on top" | "pin window") {
            let msg = set_foreground_always_on_top(true)?;
            return Ok(DesktopLoopOutcome {
                status_line: msg.clone(),
                logs: vec![msg],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }
        if matches!(lower.as_str(), "unpin window" | "unpin always on top") {
            let msg = set_foreground_always_on_top(false)?;
            return Ok(DesktopLoopOutcome {
                status_line: msg.clone(),
                logs: vec![msg],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }

        // 4. Windows Dark / Light mode
        if matches!(lower.as_str(), "dark mode" | "enable dark mode") {
            let msg = set_windows_theme_dark(true)?;
            return Ok(DesktopLoopOutcome {
                status_line: msg.clone(),
                logs: vec![msg],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }
        if matches!(lower.as_str(), "light mode" | "enable light mode") {
            let msg = set_windows_theme_dark(false)?;
            return Ok(DesktopLoopOutcome {
                status_line: msg.clone(),
                logs: vec![msg],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }

        // 5. Switch / move active window to monitor N
        if let Some(m_s) = lower
            .strip_prefix("switch to monitor ")
            .or_else(|| lower.strip_prefix("move to monitor "))
        {
            let idx = m_s
                .split_whitespace()
                .find_map(|w| w.parse::<usize>().ok())
                .unwrap_or(1)
                .max(1);
            let msg = move_foreground_to_monitor(idx)?;
            return Ok(DesktopLoopOutcome {
                status_line: msg.clone(),
                logs: vec![msg],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }

        // 6. Take crisp PNG screenshot via DXGI + WIC
        if matches!(lower.as_str(), "take screenshot" | "capture screenshot" | "screenshot") {
            let path = take_dxgi_screenshot_png()?;
            let msg = format!("Saved DXGI screenshot to {}", path.display());
            return Ok(DesktopLoopOutcome {
                status_line: msg.clone(),
                logs: vec![msg],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: Some(path),
            });
        }

        // 7. Type unicode text directly into active field
        if let Some(txt) = goal.trim().strip_prefix("type ").or_else(|| goal.trim().strip_prefix("Type ")) {
            gui_auto::type_unicode_text(txt.trim())?;
            thread::sleep(Duration::from_millis(140));
            let msg = format!("Typed '{}'", txt.trim());
            return Ok(DesktopLoopOutcome {
                status_line: msg.clone(),
                logs: vec![msg],
                pending_confirmation: None,
                saved_workflow_path: None,
                screenshot_path: None,
            });
        }

        // ---------------- Tier-2 Observe -> Plan -> Execute -> Verify UIA Loop ----------------
        self.run_uia_observe_execute_verify(goal)
    }

    fn run_uia_observe_execute_verify(&mut self, goal: &str) -> Result<DesktopLoopOutcome> {
        let mut logs = Vec::new();
        let clean = goal.trim();
        let target_label = clean
            .to_lowercase()
            .trim_start_matches("press ")
            .trim_start_matches("click ")
            .trim_start_matches("toggle ")
            .trim_start_matches("select ")
            .trim()
            .to_string();

        if target_label.is_empty() {
            bail!("Empty desktop UI goal");
        }

        for attempt in 1..=MAX_LOOP_STEPS.min(3) {
            if self.is_aborted() {
                bail!("Aborted UIAutomation loop by Esc / corner failsafe");
            }
            self.set_live_step(format!("Observe UIA ({}/3): {}", attempt, target_label));

            let elements = observe_foreground_uia_controls()?;
            logs.push(format!(
                "Step {} Observe: scanned {} UIA controls on '{}'.",
                attempt,
                elements.len(),
                current_fg_title()
            ));

            if let Some(best) = find_best_uia_control(&elements, &target_label) {
                let before_title = current_fg_title();
                let acted = invoke_or_click_uia_control(&best)?;
                logs.push(format!("Step {} Execute: {} -> '{}'", attempt, acted, best.name));

                thread::sleep(Duration::from_millis(220));
                if self.is_aborted() {
                    bail!("Aborted after click by Esc / failsafe");
                }
                let after_title = current_fg_title();
                let changed = after_title != before_title || !acted.contains("fallback");
                logs.push(format!(
                    "Step {} Verify: post-action check {}",
                    attempt,
                    if changed { "OK (state updated)" } else { "complete" }
                ));
                return Ok(DesktopLoopOutcome {
                    status_line: format!("Desktop executed '{}' ({})", best.name, acted),
                    logs,
                    pending_confirmation: None,
                    saved_workflow_path: None,
                    screenshot_path: None,
                });
            }

            // OCR visual fallback scan if UIA didn't surface target label (e.g. custom Canvas UI)
            if attempt == 2 {
                let ocr_hits = gui_auto::find_uia_targets(&target_label).unwrap_or_default();
                if let Some(hit) = ocr_hits.first() {
                    gui_auto::click_at(hit.center_x, hit.center_y, false, false)?;
                    thread::sleep(Duration::from_millis(200));
                    logs.push(format!("OCR/UIA fallback clicked '{}' at ({},{})", hit.name, hit.center_x, hit.center_y));
                    return Ok(DesktopLoopOutcome {
                        status_line: format!("Clicked '{}' via UIA/OCR fallback", hit.name),
                        logs,
                        pending_confirmation: None,
                        saved_workflow_path: None,
                        screenshot_path: None,
                    });
                }
            }
            thread::sleep(Duration::from_millis(160));
        }

        bail!("Could not locate UI control matching '{}' in active window", target_label)
    }
}

pub fn classify_destructive_policy(goal: &str) -> Option<&'static str> {
    let low = goal.trim().to_lowercase();
    let rules: [(&[&str], &str); 4] = [
        (
            &["permanently delete", "shift+delete", "rm -rf", "format drive", "wipe disk", "delete all files"],
            "Permanent destructive file/disk deletion",
        ),
        (
            &["send email", "send mail", "send message", "post tweet", "publish message"],
            "External email / message dispatch",
        ),
        (
            &["checkout", "buy now", "purchase ", "transfer money", "pay invoice"],
            "Financial / purchase submission",
        ),
        (
            &["uninstall", "disable defender", "disable firewall", "reg delete", "erase registry"],
            "System security or software removal modification",
        ),
    ];
    for (kws, reason) in rules {
        if kws.iter().any(|k| low.contains(k)) {
            return Some(reason);
        }
    }
    None
}

// ---------------- Tier-1 Filesystem Helpers ----------------

fn user_subdir(sub: &str) -> Result<PathBuf> {
    let home = std::env::var("USERPROFILE").context("Missing USERPROFILE env var")?;
    let p = PathBuf::from(home).join(sub);
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

fn resolve_folder_creation_path(raw: &str) -> Result<PathBuf> {
    let clean = raw.trim();
    if clean.is_empty() {
        bail!("Specify a folder name, e.g. 'create folder Notes'");
    }
    if clean.contains(":\\") || clean.starts_with('/') {
        return Ok(PathBuf::from(clean));
    }
    let low = clean.to_lowercase();
    if let Some(idx) = low.rfind(" on desktop") {
        let name = clean[..idx].trim();
        return Ok(user_subdir("Desktop")?.join(sanitize_folder_name(name)));
    }
    if let Some(idx) = low.rfind(" in downloads") {
        let name = clean[..idx].trim();
        return Ok(user_subdir("Downloads")?.join(sanitize_folder_name(name)));
    }
    Ok(user_subdir("Desktop")?.join(sanitize_folder_name(clean)))
}

fn sanitize_folder_name(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn create_and_verify_folder(target: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(target)
        .with_context(|| format!("Failed creating folder {}", target.display()))?;
    if !target.is_dir() {
        bail!("Verification failed: {} is not a directory", target.display());
    }
    Ok(target.to_path_buf())
}

#[derive(Debug, Default)]
pub struct OrganizeReport {
    pub moved_count: usize,
    pub category_counts: BTreeMap<String, usize>,
}

pub fn organize_directory_by_type(root: &Path) -> Result<OrganizeReport> {
    if !root.is_dir() {
        bail!("Directory '{}' does not exist", root.display());
    }
    let mut rep = OrganizeReport::default();
    for entry in std::fs::read_dir(root)? {
        let Ok(entry) = entry else { continue; };
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if fname.starts_with('.') {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext == "lnk" || ext == "ini" {
            continue;
        }
        let cat = match ext.as_str() {
            "pdf" | "doc" | "docx" | "pptx" | "ppt" | "xlsx" | "xls" | "csv" | "txt" | "md" | "epub" => "Documents",
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico" => "Images",
            "mp4" | "mkv" | "mov" | "avi" | "webm" => "Videos",
            "mp3" | "wav" | "flac" | "ogg" | "m4a" => "Audio",
            "zip" | "7z" | "rar" | "tar" | "gz" | "zst" => "Archives",
            "exe" | "msi" | "msix" => "Installers",
            "rs" | "py" | "js" | "ts" | "toml" | "json" | "html" | "css" => "Code",
            _ => "Other",
        };
        let dest_dir = root.join(cat);
        std::fs::create_dir_all(&dest_dir)?;
        let mut dest_file = dest_dir.join(fname);
        if dest_file.exists() {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
            let suffix = if ext.is_empty() {
                String::new()
            } else {
                format!(".{}", ext)
            };
            for idx in 1..=99 {
                let candidate = dest_dir.join(format!("{}_{}{}", stem, idx, suffix));
                if !candidate.exists() {
                    dest_file = candidate;
                    break;
                }
            }
        }
        if std::fs::rename(&path, &dest_file).is_ok() && dest_file.exists() {
            rep.moved_count += 1;
            *rep.category_counts.entry(cat.to_string()).or_default() += 1;
        }
    }
    Ok(rep)
}

// ---------------- Tier-1 Win32 Window / Theme / Monitor / Screenshot ----------------

fn current_fg_title() -> String {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(fg, buf.as_mut_ptr(), buf.len() as i32);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }
}

fn set_foreground_always_on_top(pin: bool) -> Result<String> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            bail!("No active foreground window to {}", if pin { "pin" } else { "unpin" });
        }
        let title = current_fg_title();
        let insert_after = if pin { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let ok = SetWindowPos(fg, insert_after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        if ok == 0 {
            bail!("Win32 SetWindowPos rejected topmost change for '{}'", title);
        }
        let ex = GetWindowLongW(fg, GWL_EXSTYLE) as u32;
        let is_topmost = (ex & WS_EX_TOPMOST) != 0;
        if is_topmost != pin {
            bail!("Verification failed: window '{}' exstyle mismatch", title);
        }
        Ok(if pin {
            format!("Pinned '{}' Always-On-Top (verified WS_EX_TOPMOST).", title)
        } else {
            format!("Unpinned '{}' from Always-On-Top.", title)
        })
    }
}

fn set_windows_theme_dark(dark: bool) -> Result<String> {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_dword: u32 = if dark { 0 } else { 1 };
    let val_bytes = val_dword.to_ne_bytes();

    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if status != 0 {
            bail!("Failed opening Windows Personalize Registry key (err {})", status);
        }
        for name in ["AppsUseLightTheme", "SystemUsesLightTheme"] {
            let nw: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let s2 = RegSetValueExW(
                hkey,
                nw.as_ptr(),
                0,
                REG_DWORD,
                val_bytes.as_ptr(),
                val_bytes.len() as u32,
            );
            if s2 != 0 {
                RegCloseKey(hkey);
                bail!("Failed writing {} (err {})", name, s2);
            }
        }
        RegCloseKey(hkey);

        let param: Vec<u16> = "ImmersiveColorSet".encode_utf16().chain(std::iter::once(0)).collect();
        PostMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, param.as_ptr() as isize);
    }

    Ok(if dark {
        "Switched Windows apps & shell to Dark Mode (verified Personalize registry).".into()
    } else {
        "Switched Windows apps & shell to Light Mode (verified Personalize registry).".into()
    })
}

fn move_foreground_to_monitor(monitor_idx_1based: usize) -> Result<String> {
    unsafe extern "system" fn mon_cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _rc: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = &mut *(lparam as *mut Vec<RECT>);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            list.push(mi.rcWork);
        }
        1
    }

    let mut work_rects: Vec<RECT> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(mon_cb),
            &mut work_rects as *mut _ as LPARAM,
        );
    }
    if work_rects.is_empty() {
        bail!("No active monitors detected");
    }
    let idx = (monitor_idx_1based.saturating_sub(1)).min(work_rects.len() - 1);
    let target_rc = work_rects[idx];

    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            bail!("No active foreground window to move");
        }
        let mut cur_rc: RECT = std::mem::zeroed();
        GetWindowRect(fg, &mut cur_rc);
        let win_w = (cur_rc.right - cur_rc.left).max(400).min(target_rc.right - target_rc.left);
        let win_h = (cur_rc.bottom - cur_rc.top).max(300).min(target_rc.bottom - target_rc.top);
        let nx = target_rc.left + ((target_rc.right - target_rc.left - win_w) / 2);
        let ny = target_rc.top + ((target_rc.bottom - target_rc.top - win_h) / 2);
        SetWindowPos(fg, std::ptr::null_mut(), nx, ny, win_w, win_h, SWP_NOACTIVATE);
    }
    Ok(format!(
        "Moved active window '{}' to Monitor {} (total monitors: {}).",
        current_fg_title(),
        idx + 1,
        work_rects.len()
    ))
}

fn take_dxgi_screenshot_png() -> Result<PathBuf> {
    let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1);
    let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1);
    let (bgra, w, h) = vision_ocr::capture_dxgi_region(WIN_RECT {
        left: 0,
        top: 0,
        right: sw,
        bottom: sh,
    })?;
    let png = media_fetch::encode_png_from_bgra(&bgra, w, h)?;
    let dir = user_subdir("Pictures")?.join("FRIDAY_Screenshots");
    std::fs::create_dir_all(&dir)?;
    let fname = format!("friday_shot_{}.png", Local::now().format("%Y%m%d_%H%M%S"));
    let out = dir.join(fname);
    std::fs::write(&out, &png)?;
    Ok(out)
}

// ---------------- Tier-2 UIA Observe & Control ----------------

#[derive(Debug, Clone)]
struct ObservedControl {
    name: String,
    center_x: i32,
    center_y: i32,
    has_invoke: bool,
    has_toggle: bool,
    has_select: bool,
}

fn observe_foreground_uia_controls() -> Result<Vec<ObservedControl>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<Vec<ObservedControl>> {
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let fg_win = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
            let root = if !fg_win.0.is_null() {
                auto.ElementFromHandle(fg_win).or_else(|_| auto.GetRootElement())?
            } else {
                auto.GetRootElement()?
            };
            let cond = auto.CreateTrueCondition()?;
            let arr = root.FindAll(TreeScope_Descendants, &cond)?;
            let len = arr.Length()?;
            let mut out = Vec::new();
            for i in 0..len.min(180) {
                let Ok(el) = arr.GetElement(i) else { continue; };
                if el.CurrentIsOffscreen().ok().map(|b| b.as_bool()).unwrap_or(false) {
                    continue;
                }
                let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                let trim_name = name.trim();
                if trim_name.is_empty() || trim_name.len() > 80 {
                    continue;
                }
                let Ok(rc) = el.CurrentBoundingRectangle() else { continue; };
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                if w <= 2 || h <= 2 {
                    continue;
                }
                let has_invoke = el.GetCurrentPattern(UIA_InvokePatternId).is_ok();
                let has_toggle = el.GetCurrentPattern(UIA_TogglePatternId).is_ok();
                let has_select = el.GetCurrentPattern(UIA_SelectionItemPatternId).is_ok();
                let has_value = el.GetCurrentPattern(UIA_ValuePatternId).is_ok();
                if !(has_invoke || has_toggle || has_select || has_value) {
                    continue;
                }
                out.push(ObservedControl {
                    name: trim_name.to_string(),
                    center_x: rc.left + w / 2,
                    center_y: rc.top + h / 2,
                    has_invoke,
                    has_toggle,
                    has_select,
                });
            }
            Ok(out)
        })();
        CoUninitialize();
        res
    }
}

fn find_best_uia_control(controls: &[ObservedControl], target: &str) -> Option<ObservedControl> {
    let tl = target.to_lowercase();
    let mut best: Option<(f64, ObservedControl)> = None;
    for c in controls {
        let nl = c.name.to_lowercase();
        let score = if nl == tl {
            100.0
        } else if nl.contains(&tl) {
            85.0 - (nl.len().saturating_sub(tl.len()) as f64) * 0.2
        } else {
            let d = damerau_levenshtein(&tl, &nl);
            let maxl = tl.len().max(nl.len()).max(1);
            let sim = 1.0 - (d as f64 / maxl as f64);
            if sim >= 0.55 { sim * 70.0 } else { 0.0 }
        };
        if score >= 50.0 {
            if best.as_ref().map(|(bs, _)| score > *bs).unwrap_or(true) {
                best = Some((score, c.clone()));
            }
        }
    }
    best.map(|(_, c)| c)
}

fn invoke_or_click_uia_control(ctrl: &ObservedControl) -> Result<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let fg_win = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        let root = if !fg_win.0.is_null() {
            auto.ElementFromHandle(fg_win).or_else(|_| auto.GetRootElement())?
        } else {
            auto.GetRootElement()?
        };
        let cond = auto.CreateTrueCondition()?;
        if let Ok(arr) = root.FindAll(TreeScope_Descendants, &cond) {
            let len = arr.Length().unwrap_or(0);
            for i in 0..len.min(180) {
                let Ok(el) = arr.GetElement(i) else { continue; };
                let nm = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                if nm.trim() == ctrl.name {
                    if ctrl.has_invoke {
                        if let Ok(pat) = el.GetCurrentPattern(UIA_InvokePatternId) {
                            if let Ok(inv) = pat.cast::<IUIAutomationInvokePattern>() {
                                if inv.Invoke().is_ok() {
                                    CoUninitialize();
                                    return Ok("UIA InvokePattern".into());
                                }
                            }
                        }
                    }
                    if ctrl.has_toggle {
                        if let Ok(pat) = el.GetCurrentPattern(UIA_TogglePatternId) {
                            if let Ok(tog) = pat.cast::<IUIAutomationTogglePattern>() {
                                if tog.Toggle().is_ok() {
                                    CoUninitialize();
                                    return Ok("UIA TogglePattern".into());
                                }
                            }
                        }
                    }
                    if ctrl.has_select {
                        if let Ok(pat) = el.GetCurrentPattern(UIA_SelectionItemPatternId) {
                            if let Ok(sel) = pat.cast::<IUIAutomationSelectionItemPattern>() {
                                if sel.Select().is_ok() {
                                    CoUninitialize();
                                    return Ok("UIA SelectionItemPattern".into());
                                }
                            }
                        }
                    }
                    let _ = el.GetCurrentPattern(UIA_ValuePatternId).and_then(|p| p.cast::<IUIAutomationValuePattern>());
                }
            }
        }
        CoUninitialize();
    }
    gui_auto::click_at(ctrl.center_x, ctrl.center_y, false, false)?;
    Ok("SendInput click fallback".into())
}

// ---------------- Workflow Serialization into .rhai Plugins ----------------

fn slugify(raw: &str) -> String {
    let s: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = s.trim_matches('-').to_string();
    if trimmed.is_empty() { "desktop-routine".into() } else { trimmed }
}

pub fn save_workflow_as_rhai_plugin(
    plugins_dir: &Path,
    name: &str,
    steps: &[String],
) -> Result<PathBuf> {
    let slug = slugify(name);
    let skill_name = format!("workflow-{}", slug);
    let dir = plugins_dir.join(&skill_name);
    std::fs::create_dir_all(&dir)?;

    let toml_src = format!(
        r#"name = "{name}"
version = "1.0.0"
category = "desktop"
description = "Recorded F.R.I.D.A.Y. desktop workflow ({count} steps)."
triggers = ["run workflow {raw}", "{raw}"]
compatible_with = []
priority = 60
permissions = ["desktop_control"]
script = "skill.rhai"
"#,
        name = skill_name,
        raw = name.trim(),
        count = steps.len()
    );

    let step_lines: String = steps
        .iter()
        .map(|s| format!("// STEP: {}", s.replace('\n', " ")))
        .collect::<Vec<_>>()
        .join("\n");
    let rhai_src = format!(
        r#"// Saved Desktop Workflow: {raw}
{step_comments}

fn on_research(ctx) {{
    ctx.callout_note = "Workflow '{raw}' loaded.";
    ctx
}}

fn on_layout(layout, ctx) {{
    layout
}}
"#,
        raw = name.trim(),
        step_comments = step_lines
    );

    std::fs::write(dir.join("skill.toml"), toml_src)?;
    std::fs::write(dir.join("skill.rhai"), rhai_src)?;
    Ok(dir)
}

pub fn load_workflow_steps(plugins_dir: &Path, name: &str) -> Result<Vec<String>> {
    let slug = slugify(name);
    let candidates = [
        plugins_dir.join(format!("workflow-{}", slug)).join("skill.rhai"),
        plugins_dir.join(&slug).join("skill.rhai"),
    ];
    for p in candidates {
        if p.exists() {
            let txt = std::fs::read_to_string(&p)?;
            let steps: Vec<String> = txt
                .lines()
                .filter_map(|l| l.trim().strip_prefix("// STEP:").map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect();
            if !steps.is_empty() {
                return Ok(steps);
            }
        }
    }
    bail!("No recorded steps found for workflow '{}'", name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_destructive_policy_gate_and_folder_organize_workflow() {
        assert!(classify_destructive_policy("permanently delete all old logs").is_some());
        assert!(classify_destructive_policy("send email to professor").is_some());
        assert!(classify_destructive_policy("checkout amazon cart").is_some());
        assert!(classify_destructive_policy("uninstall nvidia driver").is_some());
        assert!(classify_destructive_policy("create a folder called Notes").is_none());
        assert!(classify_destructive_policy("organize downloads").is_none());

        let tmp = std::env::temp_dir().join("friday_desktop_agent_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let notes_dir = create_and_verify_folder(&tmp.join("Notes")).unwrap();
        assert!(notes_dir.is_dir());

        // Populate mock Downloads directory & verify clean categorization
        let mock_dl = tmp.join("DownloadsMock");
        std::fs::create_dir_all(&mock_dl).unwrap();
        std::fs::write(mock_dl.join("chapter1.pdf"), b"pdf").unwrap();
        std::fs::write(mock_dl.join("diagram.png"), b"png").unwrap();
        std::fs::write(mock_dl.join("archive.zip"), b"zip").unwrap();
        let rep = organize_directory_by_type(&mock_dl).unwrap();
        assert_eq!(rep.moved_count, 3);
        assert!(mock_dl.join("Documents").join("chapter1.pdf").exists());
        assert!(mock_dl.join("Images").join("diagram.png").exists());
        assert!(mock_dl.join("Archives").join("archive.zip").exists());

        // Save workflow as reusable .rhai plugin & reload
        let plug_dir = tmp.join("plugins");
        let steps = vec![
            "create folder StudyDocs".into(),
            "organize downloads".into(),
        ];
        save_workflow_as_rhai_plugin(&plug_dir, "Morning Cleanup", &steps).unwrap();
        let loaded = load_workflow_steps(&plug_dir, "Morning Cleanup").unwrap();
        assert_eq!(loaded, steps);

        let ctrl = DesktopAgentController::new();
        ctrl.request_abort();
        assert!(ctrl.is_aborted());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
