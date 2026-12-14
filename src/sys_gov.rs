use anyhow::{bail, Context, Result};
use chrono::Local;
use std::net::UdpSocket;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eRender, eConsole, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, SetPriorityClass, TerminateProcess,
    BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, PROCESS_SET_INFORMATION, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
};
use windows_sys::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_TOPMOST, MB_YESNO,
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    pub fn acquire(name: &str) -> Result<Self> {
        match Self::try_acquire(name) {
            Ok(guard) => Ok(guard),
            Err(e) if name.starts_with("Global\\") && !e.to_string().contains("already running") => {
                let local_name = name.replacen("Global\\", "Local\\", 1);
                Self::try_acquire(&local_name)
            }
            Err(e) => Err(e),
        }
    }

    fn try_acquire(name: &str) -> Result<Self> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 1, wide.as_ptr());
            if handle.is_null() {
                bail!("Failed to create single-instance mutex '{}'", name);
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                bail!("Another instance of F.R.I.D.A.Y. is already running");
            }
            Ok(Self { handle })
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

pub fn trim_working_set() {
    unsafe {
        let proc = GetCurrentProcess();
        let _ = K32EmptyWorkingSet(proc);
    }
}

pub fn get_working_set_mb() -> f64 {
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
            return pmc.WorkingSetSize as f64 / (1024.0 * 1024.0);
        }
    }
    0.0
}

pub fn get_system_health() -> String {
    let ws = get_working_set_mb();
    let mut ram_info = String::new();
    unsafe {
        let mut mem: MEMORYSTATUSEX = std::mem::zeroed();
        mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut mem) != 0 {
            let avail_gb = mem.ullAvailPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let total_gb = mem.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            ram_info = format!(
                "System RAM: {}% used ({:.1}/{:.1} GB free)",
                mem.dwMemoryLoad, avail_gb, total_gb
            );
        }
    }

    let mut power_info = String::new();
    unsafe {
        let mut sps: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut sps) != 0 {
            let ac = if sps.ACLineStatus == 1 { "AC" } else { "Battery" };
            let pct = if sps.BatteryLifePercent <= 100 {
                format!("{}%", sps.BatteryLifePercent)
            } else {
                "N/A".to_string()
            };
            power_info = format!("Power: {} ({})", ac, pct);
        }
    }

    format!(
        "F.R.I.D.A.Y. Working Set: {:.2} MB | {} | {}",
        ws, ram_info, power_info
    )
}

pub struct SafetySandbox {
    allowed_roots: Vec<PathBuf>,
}

impl SafetySandbox {
    pub fn new(roots: Vec<PathBuf>) -> Result<Self> {
        let mut canonical = Vec::with_capacity(roots.len());
        for root in roots {
            if root.exists() {
                canonical.push(
                    root.canonicalize()
                        .with_context(|| format!("Cannot canonicalize root: {}", root.display()))?,
                );
            }
        }
        Ok(Self {
            allowed_roots: canonical,
        })
    }

    pub fn validate_path(&self, target: &Path) -> Result<PathBuf> {
        let resolved = target
            .canonicalize()
            .with_context(|| format!("Target path does not exist: {}", target.display()))?;

        if self.allowed_roots.iter().any(|r| resolved.starts_with(r)) {
            Ok(resolved)
        } else {
            bail!(
                "Sandbox blocked access outside permitted roots: {}",
                resolved.display()
            );
        }
    }

    pub fn validate_new_file(&self, target: &Path) -> Result<PathBuf> {
        let parent = target.parent().context("Path has no parent directory")?;
        if !parent.exists() {
            std::fs::create_dir_all(parent)?;
        }
        let canon_parent = parent.canonicalize()?;
        if self.allowed_roots.iter().any(|r| canon_parent.starts_with(r)) {
            let name = target.file_name().context("Missing filename")?;
            Ok(canon_parent.join(name))
        } else {
            bail!(
                "Sandbox blocked write outside permitted roots: {}",
                canon_parent.display()
            );
        }
    }
}

#[derive(Debug, Clone)]
pub enum DestructiveAction {
    DeleteFile(PathBuf),
    KillProcess { pid: u32, name: String },
    EditRegistry { hive: String, subkey: String, value: String },
}

impl DestructiveAction {
    pub fn prompt_summary(&self) -> String {
        match self {
            Self::DeleteFile(p) => format!("Permanently delete file?\n\n{}", p.display()),
            Self::KillProcess { pid, name } => {
                format!("Force-terminate process '{}' (PID {})?", name, pid)
            }
            Self::EditRegistry {
                hive,
                subkey,
                value,
            } => format!("Modify Windows Registry key?\n\n{}\\{}\\{}", hive, subkey, value),
        }
    }
}

pub fn confirm_destructive_action(action: &DestructiveAction) -> bool {
    let body: Vec<u16> = action
        .prompt_summary()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let title: Vec<u16> = "F.R.I.D.A.Y. Safety Sandbox"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let choice = MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST,
        );
        choice == IDYES
    }
}

pub fn safe_delete_file(sandbox: &SafetySandbox, target: &Path) -> Result<String> {
    let valid = sandbox.validate_path(target)?;
    let action = DestructiveAction::DeleteFile(valid.clone());
    if !confirm_destructive_action(&action) {
        bail!("Deletion cancelled by user");
    }
    std::fs::remove_file(&valid)
        .with_context(|| format!("Failed to delete {}", valid.display()))?;
    Ok(format!("Deleted {}", valid.display()))
}

pub fn set_process_priority_by_name(query: &str, high: bool) -> Result<String> {
    let (pid, exe) = find_process_by_name(query)?;
    set_process_priority(pid, high)?;
    Ok(format!(
        "Priority for '{}' (PID {}) set to {}",
        exe,
        pid,
        if high { "High" } else { "Below Normal" }
    ))
}

pub fn set_process_priority(pid: u32, high: bool) -> Result<()> {
    unsafe {
        let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            bail!("Failed to open PID {} for priority change", pid);
        }
        let class = if high {
            HIGH_PRIORITY_CLASS
        } else {
            BELOW_NORMAL_PRIORITY_CLASS
        };
        let ok = SetPriorityClass(handle, class);
        CloseHandle(handle);
        if ok == 0 {
            bail!("SetPriorityClass failed for PID {}", pid);
        }
        Ok(())
    }
}

pub fn kill_process_with_confirm(pid: u32, name: &str) -> Result<String> {
    let action = DestructiveAction::KillProcess {
        pid,
        name: name.to_string(),
    };
    if !confirm_destructive_action(&action) {
        bail!("Process termination cancelled by user");
    }
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            bail!("Unable to open PID {} for termination", pid);
        }
        let ok = TerminateProcess(handle, 1);
        CloseHandle(handle);
        if ok == 0 {
            bail!("TerminateProcess failed for PID {}", pid);
        }
    }
    Ok(format!("Terminated '{}' (PID {})", name, pid))
}

fn find_process_by_name(query: &str) -> Result<(u32, String)> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        bail!("Specify a process name");
    }
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            bail!("CreateToolhelp32Snapshot failed");
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        let mut found: Option<(u32, String)> = None;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if exe_name.to_lowercase().contains(&needle)
                    && exe_name.to_lowercase() != "friday.exe"
                {
                    found = Some((entry.th32ProcessID, exe_name));
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found.with_context(|| format!("No running process matched '{}'", query))
    }
}

pub fn kill_process_by_name(query: &str) -> Result<String> {
    let (pid, exe_name) = find_process_by_name(query)?;
    kill_process_with_confirm(pid, &exe_name)
}

pub fn empty_recycle_bin() -> Result<String> {
    unsafe {
        let hr = SHEmptyRecycleBinW(
            std::ptr::null_mut(),
            std::ptr::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        );
        if hr != 0 {
            bail!("Recycle Bin already empty or inaccessible");
        }
    }
    Ok("Recycle Bin emptied.".into())
}

pub fn get_local_ipv4() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

pub fn switch_power_plan(plan: &str) -> Result<String> {
    let guid = match plan.to_lowercase().as_str() {
        "high" | "performance" => "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
        "saver" | "eco" | "battery" => "a1841308-3541-4fab-bc81-f71556f20b4a",
        _ => "381b4222-f694-41f0-9685-ff5bb260df2e",
    };

    let status = Command::new("powercfg")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/setactive", guid])
        .status()
        .context("Failed to execute powercfg")?;

    if !status.success() {
        bail!("powercfg failed for plan '{}'", plan);
    }
    Ok(format!("Power plan switched to '{}'.", plan))
}

pub fn set_dns_profile(
    interface_name: &str,
    primary: Option<&str>,
    secondary: Option<&str>,
) -> Result<String> {
    if let Some(p) = primary {
        let _ = Command::new("netsh")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "interface",
                "ip",
                "set",
                "dns",
                &format!("name={}", interface_name),
                "static",
                p,
            ])
            .status();
        if let Some(s) = secondary {
            let _ = Command::new("netsh")
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "interface",
                    "ip",
                    "add",
                    "dns",
                    &format!("name={}", interface_name),
                    s,
                    "index=2",
                ])
                .status();
        }
        Ok(format!("DNS updated on '{}'.", interface_name))
    } else {
        let _ = Command::new("netsh")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "interface",
                "ip",
                "set",
                "dns",
                &format!("name={}", interface_name),
                "dhcp",
            ])
            .status();
        Ok(format!("DNS reset to DHCP on '{}'.", interface_name))
    }
}

pub fn system_power_action(action: &str) -> Result<String> {
    match action.to_lowercase().as_str() {
        "lock" => {
            Command::new("rundll32.exe")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["user32.dll,LockWorkStation"])
                .spawn()?;
            Ok("Workstation locked.".into())
        }
        "sleep" => {
            Command::new("rundll32.exe")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                .spawn()?;
            Ok("Entering sleep mode.".into())
        }
        "restart" => {
            let act = DestructiveAction::EditRegistry {
                hive: "SYSTEM".into(),
                subkey: "Power".into(),
                value: "Restart Workstation".into(),
            };
            if !confirm_destructive_action(&act) {
                bail!("Restart cancelled");
            }
            Command::new("shutdown")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["/r", "/t", "5"])
                .spawn()?;
            Ok("Restarting in 5 seconds.".into())
        }
        _ => bail!("Unknown power action: {}", action),
    }
}

pub fn control_audio(action: &str) -> Result<String> {
    let lower = action.trim().to_lowercase();
    match lower.as_str() {
        "play" | "pause" | "play pause" => {
            crate::gui_auto::send_shortcut(&[VK_MEDIA_PLAY_PAUSE])?;
            return Ok("Toggled media playback.".into());
        }
        "next" | "next track" => {
            crate::gui_auto::send_shortcut(&[VK_MEDIA_NEXT_TRACK])?;
            return Ok("Skipped to next track.".into());
        }
        "prev" | "previous" | "previous track" => {
            crate::gui_auto::send_shortcut(&[VK_MEDIA_PREV_TRACK])?;
            return Ok("Returned to previous track.".into());
        }
        _ => {}
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<String> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let ep_vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;

            if lower == "mute" {
                ep_vol.SetMute(true, std::ptr::null())?;
                return Ok("Audio muted.".into());
            }
            if lower == "unmute" {
                ep_vol.SetMute(false, std::ptr::null())?;
                return Ok("Audio unmuted.".into());
            }
            let cur = ep_vol.GetMasterVolumeLevelScalar()?;
            let target = if lower.contains("up") {
                (cur + 0.1).min(1.0)
            } else if lower.contains("down") {
                (cur - 0.1).max(0.0)
            } else if let Some(num) = lower
                .split_whitespace()
                .find_map(|w| w.trim_end_matches('%').parse::<f32>().ok())
            {
                (num / 100.0).clamp(0.0, 1.0)
            } else {
                bail!("Specify volume level (0-100), mute, unmute, up, or down");
            };
            ep_vol.SetMute(false, std::ptr::null())?;
            ep_vol.SetMasterVolumeLevelScalar(target, std::ptr::null())?;
            Ok(format!("Volume set to {}%.", (target * 100.0).round() as i32))
        })();
        CoUninitialize();
        res
    }
}

pub fn adjust_volume_by(delta_percent: f32) -> Result<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<String> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let ep_vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
            let cur = ep_vol.GetMasterVolumeLevelScalar()?;
            let target = (cur + delta_percent / 100.0).clamp(0.0, 1.0);
            ep_vol.SetMute(false, std::ptr::null())?;
            ep_vol.SetMasterVolumeLevelScalar(target, std::ptr::null())?;
            Ok(format!("Volume set to {}%.", (target * 100.0).round() as i32))
        })();
        CoUninitialize();
        res
    }
}

#[derive(Debug, Clone)]
pub struct FoundFile {
    pub name: String,
    pub path: String,
    pub size_kb: u64,
}

pub fn find_local_files(query: &str, max_results: usize) -> Vec<FoundFile> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut roots = Vec::new();
    if let Ok(up) = std::env::var("USERPROFILE") {
        let base = PathBuf::from(up);
        for sub in ["Desktop", "Documents", "Downloads", "Videos", "Music", "Projects", "Code"] {
            let p = base.join(sub);
            if p.exists() {
                roots.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for root in roots {
        let walker = WalkDir::new(root)
            .max_depth(5)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy().to_lowercase();
                !matches!(name.as_str(), "target" | "node_modules" | ".git" | ".venv" | "__pycache__")
            });
        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let fname = entry.file_name().to_string_lossy();
            if fname.to_lowercase().contains(&q) {
                let size_kb = entry.metadata().map(|m| m.len() / 1024).unwrap_or(0);
                out.push(FoundFile {
                    name: fname.into_owned(),
                    path: entry.path().to_string_lossy().into_owned(),
                    size_kb,
                });
                if out.len() >= max_results {
                    return out;
                }
            }
        }
    }
    out
}

pub fn save_quick_note(notes_dir: &Path, sandbox: &SafetySandbox, body: &str) -> Result<String> {
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let raw_path = notes_dir.join(format!("note_{}.md", stamp));
    let safe_path = sandbox.validate_new_file(&raw_path)?;
    let content = format!("# Note ({})\n\n{}\n", Local::now().format("%Y-%m-%d %H:%M"), body.trim());
    std::fs::write(&safe_path, content)?;
    Ok(format!("Saved note to {}", safe_path.display()))
}

pub fn search_notes(notes_dir: &Path, query: &str) -> Vec<(String, String)> {
    let q = query.trim().to_lowercase();
    let mut out = Vec::new();
    for entry in WalkDir::new(notes_dir).max_depth(2).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        if let Ok(txt) = std::fs::read_to_string(entry.path()) {
            if q.is_empty() || txt.to_lowercase().contains(&q) {
                let name = entry.file_name().to_string_lossy().into_owned();
                let preview = txt
                    .lines()
                    .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
                    .collect::<Vec<_>>()
                    .join(" ");
                out.push((name, preview));
                if out.len() >= 10 {
                    break;
                }
            }
        }
    }
    out
}
