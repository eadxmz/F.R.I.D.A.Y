#![windows_subsystem = "windows"]

use std::env;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcess, WaitForMultipleObjects, INFINITE,
    PROCESS_SYNCHRONIZE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct WatchdogArgs {
    parent_pid: u32,
    exe_path: PathBuf,
    stop_event_name: String,
    lock_file: PathBuf,
}

fn parse_watchdog_args(args: &[String]) -> WatchdogArgs {
    let mut parent_pid: u32 = 0;
    let mut exe_path = PathBuf::new();
    let mut stop_event_name = String::new();
    let mut lock_file = PathBuf::new();

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--parent-pid" if i + 1 < args.len() => {
                parent_pid = args[i + 1].parse().unwrap_or(0);
                i += 2;
            }
            "--exe" if i + 1 < args.len() => {
                exe_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--stop-event" if i + 1 < args.len() => {
                stop_event_name = args[i + 1].clone();
                i += 2;
            }
            "--lock-file" if i + 1 < args.len() => {
                lock_file = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            _ => i += 1,
        }
    }
    WatchdogArgs {
        parent_pid,
        exe_path,
        stop_event_name,
        lock_file,
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let parsed = parse_watchdog_args(&args);
    let parent_pid = parsed.parent_pid;
    let exe_path = parsed.exe_path;
    let stop_event_name = parsed.stop_event_name;
    let lock_file = parsed.lock_file;

    if parent_pid == 0 || !exe_path.exists() {
        return;
    }

    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
        let parent_handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, parent_pid);
        if parent_handle.is_null() {
            return;
        }

        let ev_name = if stop_event_name.is_empty() {
            format!("Local\\FRIDAY_WD_STOP_{}", parent_pid)
        } else {
            stop_event_name
        };
        let wide_ev: Vec<u16> = ev_name.encode_utf16().chain(std::iter::once(0)).collect();
        let stop_handle = CreateEventW(std::ptr::null(), 1, 0, wide_ev.as_ptr());

        let wait_res = if !stop_handle.is_null() {
            let handles = [parent_handle, stop_handle];
            WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE)
        } else {
            WaitForMultipleObjects(1, &parent_handle, 0, INFINITE)
        };

        let parent_exited = wait_res == WAIT_OBJECT_0;
        let _ = CloseHandle(parent_handle);
        if !stop_handle.is_null() {
            let _ = CloseHandle(stop_handle);
        }

        // Only respawn if parent vanished abnormally without clean-stop signal!
        let lock_still_active = lock_file.as_os_str().is_empty() || lock_file.exists();
        if parent_exited && lock_still_active {
            let _ = Command::new(&exe_path)
                .arg("--restore-study")
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_watchdog_cli_arg_parser() {
        let args: Vec<String> = vec![
            "friday-watchdog.exe".into(),
            "--parent-pid".into(),
            "4242".into(),
            "--exe".into(),
            "C:\\FRIDAY\\friday.exe".into(),
            "--stop-event".into(),
            "Local\\EV".into(),
            "--lock-file".into(),
            "C:\\FRIDAY\\study.lock".into(),
        ];
        let parsed = parse_watchdog_args(&args);
        assert_eq!(parsed.parent_pid, 4242);
        assert_eq!(parsed.exe_path, PathBuf::from("C:\\FRIDAY\\friday.exe"));
        assert_eq!(parsed.stop_event_name, "Local\\EV");
        assert_eq!(parsed.lock_file, PathBuf::from("C:\\FRIDAY\\study.lock"));
    }
}
