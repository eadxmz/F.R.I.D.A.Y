use anyhow::{bail, Context, Result};
use std::net::UdpSocket;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, SetPriorityClass, TerminateProcess,
    BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, PROCESS_SET_INFORMATION, PROCESS_TERMINATE,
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
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 1, wide.as_ptr());
            if handle.is_null() {
                bail!("Failed to create single-instance mutex");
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

pub fn kill_process_by_name(query: &str) -> Result<String> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        bail!("Specify a process name to kill");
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
                if exe_name.to_lowercase().contains(&needle) && exe_name.to_lowercase() != "friday.exe" {
                    found = Some((entry.th32ProcessID, exe_name));
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);

        if let Some((pid, exe_name)) = found {
            kill_process_with_confirm(pid, &exe_name)
        } else {
            bail!("No running process matched '{}'", query);
        }
    }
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

pub fn set_dns_profile(interface_name: &str, primary: Option<&str>, secondary: Option<&str>) -> Result<String> {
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
