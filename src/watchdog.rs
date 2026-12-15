use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HANDLE as WIN_HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    BuildExplicitAccessWithNameW, GetSecurityInfo, SetEntriesInAclW, SetSecurityInfo,
    DENY_ACCESS, EXPLICIT_ACCESS_W, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    ACE_FLAGS, ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};
use windows::Win32::System::Threading::GetCurrentProcess as WinGetCurrentProcess;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE,
};

use crate::paths::AppPaths;
use crate::sys_gov::CREATE_NO_WINDOW;

const PROCESS_TERMINATE_RIGHT: u32 = 0x0001;

struct SavedDacl {
    orig_sd: isize,
    orig_dacl: isize,
}

static SAVED_DACL: Mutex<Option<SavedDacl>> = Mutex::new(None);

/// Hardens or restores `GetCurrentProcess()` DACL against non-elevated `PROCESS_TERMINATE`
/// (Task Manager End Task / `taskkill`), leaving `SYNCHRONIZE` intact for `friday-watchdog.exe`.
pub fn set_process_terminate_dacl(harden: bool) -> bool {
    unsafe {
        if harden {
            let mut guard = match SAVED_DACL.lock() {
                Ok(g) => g,
                Err(_) => return false,
            };
            if guard.is_some() {
                return true;
            }
            let proc_h: WIN_HANDLE = WinGetCurrentProcess();
            let mut old_dacl: *mut ACL = std::ptr::null_mut();
            let mut orig_sd = PSECURITY_DESCRIPTOR::default();
            let err = GetSecurityInfo(
                proc_h,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut old_dacl),
                None,
                Some(&mut orig_sd),
            );
            if err.0 != 0 {
                return false;
            }

            let cur_user: Vec<u16> = "CURRENT_USER\0".encode_utf16().collect();
            let mut ea = EXPLICIT_ACCESS_W::default();
            BuildExplicitAccessWithNameW(
                &mut ea,
                PCWSTR(cur_user.as_ptr()),
                PROCESS_TERMINATE_RIGHT,
                DENY_ACCESS,
                ACE_FLAGS(0),
            );

            let mut new_dacl: *mut ACL = std::ptr::null_mut();
            let res = SetEntriesInAclW(Some(&[ea]), Some(old_dacl), &mut new_dacl);
            if res.0 != 0 || new_dacl.is_null() {
                if !orig_sd.0.is_null() {
                    let _ = LocalFree(HLOCAL(orig_sd.0 as _));
                }
                return false;
            }

            let set_res = SetSecurityInfo(
                proc_h,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                PSID::default(),
                PSID::default(),
                Some(new_dacl),
                None,
            );
            let _ = LocalFree(HLOCAL(new_dacl as _));
            if set_res.0 != 0 {
                if !orig_sd.0.is_null() {
                    let _ = LocalFree(HLOCAL(orig_sd.0 as _));
                }
                return false;
            }

            *guard = Some(SavedDacl {
                orig_sd: orig_sd.0 as isize,
                orig_dacl: old_dacl as isize,
            });
            true
        } else {
            let saved = match SAVED_DACL.lock() {
                Ok(mut g) => g.take(),
                Err(_) => None,
            };
            if let Some(s) = saved {
                let proc_h: WIN_HANDLE = WinGetCurrentProcess();
                let dacl_ptr = if s.orig_dacl == 0 {
                    None
                } else {
                    Some(s.orig_dacl as *const ACL)
                };
                let _ = SetSecurityInfo(
                    proc_h,
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    PSID::default(),
                    PSID::default(),
                    dacl_ptr,
                    None,
                );
                if s.orig_sd != 0 {
                    let _ = LocalFree(HLOCAL(s.orig_sd as _));
                }
                true
            } else {
                true
            }
        }
    }
}

pub struct StudyWatchdogSupervisor {
    stop_event_raw: Arc<Mutex<isize>>,
    lock_file: PathBuf,
    worker: Option<thread::JoinHandle<()>>,
}

impl StudyWatchdogSupervisor {
    pub fn start(paths: &AppPaths) -> Option<Self> {
        let cur_exe = std::env::current_exe().ok()?;
        let wd_exe = cur_exe.parent()?.join("friday-watchdog.exe");
        let pid = std::process::id();
        let stop_ev_name = format!("Local\\FRIDAY_WD_STOP_{}", pid);
        let lock_file = paths.data_dir.join("study_lock.state");
        let _ = std::fs::write(&lock_file, format!("ACTIVE|{}", pid));

        let _ = set_process_terminate_dacl(true);

        if !wd_exe.exists() {
            return Some(Self {
                stop_event_raw: Arc::new(Mutex::new(0)),
                lock_file,
                worker: None,
            });
        }

        let wide_ev: Vec<u16> = stop_ev_name.encode_utf16().chain(std::iter::once(0)).collect();
        let stop_handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, wide_ev.as_ptr()) };
        if stop_handle.is_null() {
            return None;
        }
        let stop_raw = Arc::new(Mutex::new(stop_handle as isize));
        let stop_clone = stop_raw.clone();
        let lock_clone = lock_file.clone();
        let stop_name_c = stop_ev_name.clone();

        let worker = thread::Builder::new()
            .name("friday-wd-super".into())
            .spawn(move || loop {
                let stop_h = stop_clone.lock().map(|g| *g).unwrap_or(0) as HANDLE;
                if stop_h.is_null() {
                    break;
                }
                let Ok(mut child) = Command::new(&wd_exe)
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "--parent-pid",
                        &pid.to_string(),
                        "--exe",
                        &cur_exe.to_string_lossy(),
                        "--stop-event",
                        &stop_name_c,
                        "--lock-file",
                        &lock_clone.to_string_lossy(),
                    ])
                    .spawn()
                else {
                    break;
                };

                let child_h = child.as_raw_handle() as HANDLE;
                let handles = [child_h, stop_h];
                let res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                if res == WAIT_OBJECT_0 {
                    // Watchdog was force-killed externally while Study Mode is active -> respawn cleanly!
                    let _ = child.wait();
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    continue;
                } else {
                    // Clean shutdown signaled!
                    let _ = child.wait();
                    break;
                }
            })
            .ok();

        Some(Self {
            stop_event_raw: stop_raw,
            lock_file,
            worker,
        })
    }

    pub fn stop_cleanly(&mut self) {
        let _ = set_process_terminate_dacl(false);
        let _ = std::fs::remove_file(&self.lock_file);

        let h_raw = self.stop_event_raw.lock().map(|g| *g).unwrap_or(0);
        if h_raw != 0 {
            unsafe {
                let _ = SetEvent(h_raw as HANDLE);
            }
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        if let Ok(mut g) = self.stop_event_raw.lock() {
            if *g != 0 {
                unsafe {
                    let _ = CloseHandle(*g as HANDLE);
                }
                *g = 0;
            }
        }
    }
}

impl Drop for StudyWatchdogSupervisor {
    fn drop(&mut self) {
        self.stop_cleanly();
    }
}

pub fn lock_file_present(paths: &AppPaths) -> bool {
    paths.data_dir.join("study_lock.state").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_process_dacl_hardening_and_clean_restore() {
        assert!(set_process_terminate_dacl(true));
        // Watchdog SYNCHRONIZE must still succeed while locked
        unsafe {
            let h = windows_sys::Win32::System::Threading::OpenProcess(
                windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                0,
                std::process::id(),
            );
            assert!(!h.is_null(), "SYNCHRONIZE should remain permitted during DACL lock");
            CloseHandle(h);
        }
        assert!(set_process_terminate_dacl(false));
    }
}
