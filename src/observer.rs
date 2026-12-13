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

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowTextW, GetWindowThreadProcessId, PostMessageW,
};

#[derive(Debug, Clone)]
pub struct ForegroundSwitchEvent {
    pub app_name: String,
    pub window_title: String,
}

pub const WM_APP_FOREGROUND_SWITCH: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 12;

static OBS_SENDER: Mutex<Option<(mpsc::Sender<ForegroundSwitchEvent>, isize)>> = Mutex::new(None);

pub struct ForegroundObserver {
    hook: HWINEVENTHOOK,
}

impl ForegroundObserver {
    pub fn install(notify_hwnd: HWND) -> (Self, mpsc::Receiver<ForegroundSwitchEvent>) {
        let (tx, rx) = mpsc::channel();
        if let Ok(mut guard) = OBS_SENDER.lock() {
            *guard = Some((tx, notify_hwnd as isize));
        }

        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                std::ptr::null_mut(),
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        (Self { hook }, rx)
    }
}

impl Drop for ForegroundObserver {
    fn drop(&mut self) {
        unsafe {
            if !self.hook.is_null() {
                UnhookWinEvent(self.hook);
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
    _idchild: i32,
    _ideventthread: u32,
    _dwmseventtime: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND || idobject != 0 || hwnd.is_null() {
        return;
    }

    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return;
    }

    let mut title_buf = [0u16; 160];
    let tlen = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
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
                | "searchhost.exe"
                | "shellexperiencehost.exe"
                | "startmenuexperiencehost.exe"
                | "lockapp.exe"
                | "taskhostw.exe"
        )
    {
        return;
    }

    if let Ok(guard) = OBS_SENDER.try_lock() {
        if let Some((ref tx, hwnd_raw)) = *guard {
            if tx
                .send(ForegroundSwitchEvent {
                    app_name: exe,
                    window_title: title,
                })
                .is_ok()
                && hwnd_raw != 0
            {
                PostMessageW(hwnd_raw as HWND, WM_APP_FOREGROUND_SWITCH, 0, 0);
            }
        }
    }
}
