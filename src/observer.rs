use std::path::Path;
use std::sync::mpsc;
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Accessibility::{
    SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, PostMessageW,
    GA_ROOT,
};

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_OBJECT_SELECTION: u32 = 0x8006;
const EVENT_OBJECT_NAMECHANGE: u32 = 0x800C;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

#[derive(Debug, Clone)]
pub struct ForegroundSwitchEvent {
    pub hwnd_raw: isize,
    pub app_name: String,
    pub window_title: String,
    pub is_title_change: bool,
}

pub const WM_APP_FOREGROUND_SWITCH: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 12;

static OBS_SENDER: Mutex<Option<(mpsc::Sender<ForegroundSwitchEvent>, isize, String)>> =
    Mutex::new(None);

pub struct ForegroundObserver {
    fg_hook: HWINEVENTHOOK,
    title_hook: HWINEVENTHOOK,
    sel_hook: HWINEVENTHOOK,
}

impl ForegroundObserver {
    pub fn install(notify_hwnd: HWND) -> (Self, mpsc::Receiver<ForegroundSwitchEvent>) {
        let (tx, rx) = mpsc::channel();
        if let Ok(mut guard) = OBS_SENDER.lock() {
            *guard = Some((tx, notify_hwnd as isize, String::new()));
        }

        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let fg_hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                std::ptr::null_mut(),
                Some(win_event_proc),
                0,
                0,
                flags,
            )
        };
        let title_hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_NAMECHANGE,
                EVENT_OBJECT_NAMECHANGE,
                std::ptr::null_mut(),
                Some(win_event_proc),
                0,
                0,
                flags,
            )
        };
        let sel_hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SELECTION,
                EVENT_OBJECT_SELECTION,
                std::ptr::null_mut(),
                Some(win_event_proc),
                0,
                0,
                flags,
            )
        };
        (
            Self {
                fg_hook,
                title_hook,
                sel_hook,
            },
            rx,
        )
    }
}

impl Drop for ForegroundObserver {
    fn drop(&mut self) {
        unsafe {
            if !self.fg_hook.is_null() {
                UnhookWinEvent(self.fg_hook);
            }
            if !self.title_hook.is_null() {
                UnhookWinEvent(self.title_hook);
            }
            if !self.sel_hook.is_null() {
                UnhookWinEvent(self.sel_hook);
            }
        }
        if let Ok(mut guard) = OBS_SENDER.lock() {
            *guard = None;
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hwineventhook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    idobject: i32,
    idchild: i32,
    _ideventthread: u32,
    _dwmseventtime: u32,
) {
    if hwnd.is_null() {
        return;
    }

    let is_title_change = event != EVENT_SYSTEM_FOREGROUND;
    let target_hwnd = if event == EVENT_SYSTEM_FOREGROUND {
        if idobject != 0 || idchild != 0 {
            return;
        }
        hwnd
    } else if event == EVENT_OBJECT_NAMECHANGE {
        // Strictly ignore child/background object name noise; accept only foreground top-level window title
        if idobject != 0 || idchild != 0 {
            return;
        }
        let fg = GetForegroundWindow();
        if hwnd != fg {
            return;
        }
        fg
    } else if event == EVENT_OBJECT_SELECTION {
        // Catch instant browser tab-switch selection inside active foreground window
        let root = GetAncestor(hwnd, GA_ROOT);
        let fg = GetForegroundWindow();
        if root.is_null() || root != fg {
            return;
        }
        root
    } else {
        return;
    };

    let mut pid: u32 = 0;
    GetWindowThreadProcessId(target_hwnd, &mut pid);
    if pid == 0 {
        return;
    }

    let mut title_buf = [0u16; 256];
    let tlen = GetWindowTextW(target_hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
    let title = if tlen > 0 {
        String::from_utf16_lossy(&title_buf[..tlen as usize])
    } else {
        String::new()
    };

    let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if proc_handle.is_null() || proc_handle == INVALID_HANDLE_VALUE {
        return;
    }

    let mut path_buf = [0u16; 520];
    let mut size = path_buf.len() as u32;
    let ok = QueryFullProcessImageNameW(proc_handle, 0, path_buf.as_mut_ptr(), &mut size);
    CloseHandle(proc_handle);

    if ok == 0 || size == 0 {
        return;
    }
    let full_path = String::from_utf16_lossy(&path_buf[..size as usize]);
    let exe = Path::new(&full_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();

    if exe.is_empty()
        || matches!(
            exe.as_str(),
            "friday.exe"
                | "friday-watchdog.exe"
                | "searchhost.exe"
                | "shellexperiencehost.exe"
                | "startmenuexperiencehost.exe"
                | "lockapp.exe"
        )
    {
        return;
    }

    let sig = format!("{}|{}|{}", target_hwnd as isize, exe, title);
    if let Ok(mut guard) = OBS_SENDER.lock() {
        if let Some((ref tx, notify_raw, ref mut last_sig)) = *guard {
            if *last_sig == sig {
                return;
            }
            *last_sig = sig;
            let _ = tx.send(ForegroundSwitchEvent {
                hwnd_raw: target_hwnd as isize,
                app_name: exe,
                window_title: title,
                is_title_change,
            });
            PostMessageW(notify_raw as HWND, WM_APP_FOREGROUND_SWITCH, 0, 0);
        }
    }
}
