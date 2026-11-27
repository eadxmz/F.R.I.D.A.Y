use anyhow::{bail, Result};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    EndPaint, FillRect, InvalidateRect, LineTo, MoveToEx, RoundRect, SelectObject, SetBkColor,
    SetBkMode, SetTextColor, SetWindowRgn, TextOutW, CLEARTYPE_QUALITY, DEFAULT_CHARSET,
    DEFAULT_PITCH, FF_SWISS, FW_BOLD, HBRUSH, HDC, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    RegisterHotKey, SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallWindowProcW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextW, LoadIconW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TrackPopupMenu, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, GWLP_WNDPROC, HMENU,
    HWND_TOPMOST, IDI_APPLICATION, LWA_ALPHA, LWA_COLORKEY, MF_SEPARATOR, MF_STRING, SM_CXSCREEN, SM_CYSCREEN, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOW, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_CREATE,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSEXW, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::gui_auto::UiElementTarget;

pub const HOTKEY_PTT_ID: i32 = 1;
pub const HOTKEY_SNIP_ID: i32 = 2;
pub const HOTKEY_OCR_ERR_ID: i32 = 3;
pub const HOTKEY_GRID_ID: i32 = 4;
pub const HOTKEY_PALETTE_ID: i32 = 5;

pub const WM_TRAY_ICON: u32 = WM_APP + 1;
pub const WM_EXEC_COMMAND: u32 = WM_APP + 2;

pub const CMD_TRAY_PALETTE: usize = 1000;
pub const CMD_TRAY_TOGGLE_HUD: usize = 1001;
pub const CMD_TRAY_STUDY_MODE: usize = 1002;
pub const CMD_TRAY_DEV_MODE: usize = 1003;
pub const CMD_TRAY_TRIM_RAM: usize = 1004;
pub const CMD_TRAY_QUIT: usize = 1005;

const PILL_W: i32 = 440;
const PILL_H: i32 = 50;
const PALETTE_W: i32 = 500;
const PALETTE_H: i32 = 88;
const EDIT_CTRL_ID: usize = 2001;

const EM_SETSEL: u32 = 0x00B1;
const ES_AUTOHSCROLL: u32 = 0x0080;
const WM_SETFONT: u32 = 0x0030;

static ORIG_EDIT_PROC: AtomicIsize = AtomicIsize::new(0);
static EDIT_HWND_GLOBAL: AtomicIsize = AtomicIsize::new(0);
static HUD_HWND_GLOBAL: AtomicIsize = AtomicIsize::new(0);
static EDIT_BRUSH_GLOBAL: AtomicIsize = AtomicIsize::new(0);

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

pub struct HudState {
    pub visible: AtomicBool,
    pub palette_open: AtomicBool,
    pub listening: AtomicBool,
    pub speaking: Arc<AtomicBool>,
    pub rms_level: AtomicU32,
    pub status_text: Mutex<String>,
    pub timer_text: Mutex<String>,
    pub pending_command: Mutex<Option<String>>,
    pub cmd_history: Mutex<Vec<String>>,
    pub history_cursor: Mutex<Option<usize>>,
    pub clipboard_ring: Mutex<VecDeque<String>>,
    pub overlay_targets: Mutex<Vec<UiElementTarget>>,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            visible: AtomicBool::new(true),
            palette_open: AtomicBool::new(false),
            listening: AtomicBool::new(false),
            speaking: Arc::new(AtomicBool::new(false)),
            rms_level: AtomicU32::new(0.15_f32.to_bits()),
            status_text: Mutex::new("F.R.I.D.A.Y. // READY (Alt+Space)".to_string()),
            timer_text: Mutex::new(String::new()),
            pending_command: Mutex::new(None),
            cmd_history: Mutex::new(Vec::new()),
            history_cursor: Mutex::new(None),
            clipboard_ring: Mutex::new(VecDeque::with_capacity(15)),
            overlay_targets: Mutex::new(Vec::new()),
        }
    }
}

impl HudState {
    pub fn set_status(&self, msg: impl Into<String>) {
        if let Ok(mut guard) = self.status_text.lock() {
            *guard = msg.into();
        }
    }

    pub fn set_timer(&self, msg: impl Into<String>) {
        if let Ok(mut guard) = self.timer_text.lock() {
            *guard = msg.into();
        }
    }

    pub fn take_pending_command(&self) -> Option<String> {
        self.pending_command.lock().ok().and_then(|mut g| g.take())
    }

    pub fn push_history(&self, cmd: String) {
        if let Ok(mut hist) = self.cmd_history.lock() {
            if hist.last().map(|s| s != &cmd).unwrap_or(true) {
                hist.push(cmd);
                if hist.len() > 50 {
                    hist.remove(0);
                }
            }
        }
        if let Ok(mut cur) = self.history_cursor.lock() {
            *cur = None;
        }
    }

    pub fn push_clipboard(&self, item: String) {
        if let Ok(mut ring) = self.clipboard_ring.lock() {
            if ring.front().map(|s| s == &item).unwrap_or(false) {
                return;
            }
            ring.push_front(item);
            while ring.len() > 15 {
                ring.pop_back();
            }
        }
    }

    pub fn get_clipboard_item(&self, idx: usize) -> Option<String> {
        self.clipboard_ring.lock().ok().and_then(|r| r.get(idx).cloned())
    }
}

unsafe fn enable_acrylic_blur(hwnd: HWND) {
    let user32 = GetModuleHandleW(widestring::u16cstr!("user32.dll").as_ptr());
    if user32.is_null() {
        return;
    }
    if let Some(func) = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr()) {
        type SetWcaFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;
        let set_wca: SetWcaFn = std::mem::transmute(func);
        let mut policy = AccentPolicy {
            accent_state: 4,
            accent_flags: 2,
            gradient_color: 0xD8170F0B,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attrib: 19,
            pv_data: &mut policy as *mut _ as *mut c_void,
            cb_data: std::mem::size_of::<AccentPolicy>(),
        };
        set_wca(hwnd, &mut data);
    }
}

fn add_system_tray_icon(hwnd: HWND) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_ICON;
        nid.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        let tip: Vec<u16> = "F.R.I.D.A.Y. Local Assistant (Alt+Space)".encode_utf16().collect();
        for (i, &c) in tip.iter().take(127).enumerate() {
            nid.szTip[i] = c;
        }
        Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn remove_system_tray_icon(hwnd: HWND) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

unsafe fn apply_hud_geometry(hwnd: HWND, expanded: bool) {
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let (w, h, radius) = if expanded {
        (PALETTE_W, PALETTE_H, 18)
    } else {
        (PILL_W, PILL_H, PILL_H)
    };
    let pos_x = (screen_w - w) / 2;
    SetWindowPos(hwnd, HWND_TOPMOST, pos_x, 14, w, h, SWP_SHOWWINDOW);

    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    let scaled_w = (w * dpi) / 96;
    let scaled_h = (h * dpi) / 96;
    let scaled_r = (radius * dpi) / 96;
    let rgn = CreateRoundRectRgn(0, 0, scaled_w + 1, scaled_h + 1, scaled_r, scaled_r);
    SetWindowRgn(hwnd, rgn, 1);
}

pub fn open_command_palette(hwnd: HWND, state: &HudState) {
    state.visible.store(true, Ordering::Relaxed);
    state.palette_open.store(true, Ordering::Relaxed);
    unsafe {
        apply_hud_geometry(hwnd, true);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        let edit = EDIT_HWND_GLOBAL.load(Ordering::Relaxed) as HWND;
        if !edit.is_null() {
            ShowWindow(edit, SW_SHOW);
            SetWindowTextW(edit, widestring::u16cstr!("").as_ptr());
            SetFocus(edit);
        }
        InvalidateRect(hwnd, std::ptr::null(), 1);
    }
}

pub fn close_command_palette(hwnd: HWND, state: &HudState) {
    state.palette_open.store(false, Ordering::Relaxed);
    unsafe {
        let edit = EDIT_HWND_GLOBAL.load(Ordering::Relaxed) as HWND;
        if !edit.is_null() {
            ShowWindow(edit, SW_HIDE);
        }
        apply_hud_geometry(hwnd, false);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        InvalidateRect(hwnd, std::ptr::null(), 1);
    }
    crate::sys_gov::trim_working_set();
}

pub fn toggle_command_palette(hwnd: HWND, state: &HudState) {
    if state.palette_open.load(Ordering::Relaxed) {
        close_command_palette(hwnd, state);
    } else {
        open_command_palette(hwnd, state);
    }
}

pub fn toggle_hud_visibility(hwnd: HWND, state: &HudState) {
    let now_visible = !state.visible.load(Ordering::Relaxed);
    state.visible.store(now_visible, Ordering::Relaxed);
    if !now_visible {
        state.palette_open.store(false, Ordering::Relaxed);
    }
    unsafe {
        let edit = EDIT_HWND_GLOBAL.load(Ordering::Relaxed) as HWND;
        if !edit.is_null() && !now_visible {
            ShowWindow(edit, SW_HIDE);
        }
        ShowWindow(hwnd, if now_visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
    if !now_visible {
        crate::sys_gov::trim_working_set();
    }
}

pub fn create_hud_window(state: Arc<HudState>) -> Result<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let class_name = widestring::u16cstr!("FridayAcrylicHudClass");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(hud_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };

        if RegisterClassExW(&wc) == 0 {
            bail!("Failed to register HUD window class");
        }

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let pos_x = (screen_w - PILL_W) / 2;
        let state_ptr = Arc::into_raw(state) as *const c_void;

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            widestring::u16cstr!("F.R.I.D.A.Y. HUD").as_ptr(),
            WS_POPUP,
            pos_x,
            14,
            PILL_W,
            PILL_H,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            state_ptr,
        );

        if hwnd.is_null() {
            bail!("CreateWindowExW failed for HUD pill");
        }

        HUD_HWND_GLOBAL.store(hwnd as isize, Ordering::Relaxed);
        let edit_brush = CreateSolidBrush(0x0024_1812);
        EDIT_BRUSH_GLOBAL.store(edit_brush as isize, Ordering::Relaxed);

        let edit_hwnd = CreateWindowExW(
            0,
            widestring::u16cstr!("EDIT").as_ptr(),
            widestring::u16cstr!("").as_ptr(),
            WS_CHILD | ES_AUTOHSCROLL,
            20,
            46,
            PALETTE_W - 40,
            26,
            hwnd,
            EDIT_CTRL_ID as HMENU,
            hinstance,
            std::ptr::null(),
        );

        if !edit_hwnd.is_null() {
            EDIT_HWND_GLOBAL.store(edit_hwnd as isize, Ordering::Relaxed);
            let edit_font = CreateFontW(
                18,
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                0,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH as u32) | (FF_SWISS as u32),
                widestring::u16cstr!("Segoe UI").as_ptr(),
            );
            SendMessageW(edit_hwnd, WM_SETFONT, edit_font as usize, 1);
            let prev = SetWindowLongPtrW(
                edit_hwnd,
                GWLP_WNDPROC,
                edit_subclass_proc as *const () as usize as isize,
            );
            ORIG_EDIT_PROC.store(prev, Ordering::Relaxed);
        }

        apply_hud_geometry(hwnd, false);
        SetLayeredWindowAttributes(hwnd, 0, 245, LWA_ALPHA);
        enable_acrylic_blur(hwnd);
        add_system_tray_icon(hwnd);

        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_PALETTE_ID,
            MOD_ALT | MOD_NOREPEAT,
            VK_SPACE as u32,
        );
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_PTT_ID,
            MOD_CONTROL | MOD_NOREPEAT,
            VK_SPACE as u32,
        );
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_SNIP_ID,
            MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            b'S' as u32,
        );
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_OCR_ERR_ID,
            MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            b'E' as u32,
        );
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_GRID_ID,
            MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            b'N' as u32,
        );

        SetTimer(hwnd, 1, 250, None);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(hwnd)
    }
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN {
        let hud = HUD_HWND_GLOBAL.load(Ordering::Relaxed) as HWND;
        let state_ptr = if !hud.is_null() {
            GetWindowLongPtrW(hud, GWLP_USERDATA) as *const HudState
        } else {
            std::ptr::null()
        };

        if wparam == VK_RETURN as usize {
            let mut buf = [0u16; 512];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            let text = if len > 0 {
                String::from_utf16_lossy(&buf[..len as usize])
            } else {
                String::new()
            };

            if !state_ptr.is_null() {
                let st = &*state_ptr;
                if !text.trim().is_empty() {
                    st.push_history(text.trim().to_string());
                    if let Ok(mut pending) = st.pending_command.lock() {
                        *pending = Some(text);
                    }
                    PostMessageW(std::ptr::null_mut(), WM_EXEC_COMMAND, 0, 0);
                }
                close_command_palette(hud, st);
            }
            return 0;
        } else if wparam == VK_ESCAPE as usize {
            if !state_ptr.is_null() {
                close_command_palette(hud, &*state_ptr);
            }
            return 0;
        } else if wparam == VK_UP as usize || wparam == VK_DOWN as usize {
            if !state_ptr.is_null() {
                let st = &*state_ptr;
                if let (Ok(hist), Ok(mut cur)) = (st.cmd_history.lock(), st.history_cursor.lock()) {
                    if !hist.is_empty() {
                        let next_idx = match (*cur, wparam == VK_UP as usize) {
                            (None, true) => Some(hist.len() - 1),
                            (Some(i), true) => Some(i.saturating_sub(1)),
                            (Some(i), false) if i + 1 < hist.len() => Some(i + 1),
                            _ => None,
                        };
                        *cur = next_idx;
                        let val = next_idx.map(|i| hist[i].as_str()).unwrap_or("");
                        let wide: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
                        SetWindowTextW(hwnd, wide.as_ptr());
                        SendMessageW(hwnd, EM_SETSEL, wide.len(), wide.len() as isize);
                    }
                }
            }
            return 0;
        }
    }

    type WndProcFn = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
    let orig = ORIG_EDIT_PROC.load(Ordering::Relaxed);
    if orig != 0 {
        let orig_fn: WndProcFn = std::mem::transmute(orig as usize);
        CallWindowProcW(Some(orig_fn), hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

pub fn create_numbered_overlay(state: Arc<HudState>) -> Result<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let class_name = widestring::u16cstr!("FridayNumberedGridOverlay");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        let _ = RegisterClassExW(&wc);

        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        let state_ptr = Arc::into_raw(state) as *const c_void;

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            widestring::u16cstr!("F.R.I.D.A.Y. Grid").as_ptr(),
            WS_POPUP,
            0,
            0,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            state_ptr,
        );

        if hwnd.is_null() {
            bail!("Failed to create numbered overlay window");
        }

        SetLayeredWindowAttributes(hwnd, 0x00FF_00FF, 0, LWA_COLORKEY);
        ShowWindow(hwnd, SW_HIDE);
        Ok(hwnd)
    }
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            0
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const HudState;
            if !ptr.is_null() && !(*ptr).palette_open.load(Ordering::Relaxed) {
                open_command_palette(hwnd, &*ptr);
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, 0x00FF_E666 as COLORREF);
            SetBkColor(hdc, 0x0024_1812 as COLORREF);
            EDIT_BRUSH_GLOBAL.load(Ordering::Relaxed)
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE as usize {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const HudState;
                if !ptr.is_null() {
                    if (*ptr).palette_open.load(Ordering::Relaxed) {
                        close_command_palette(hwnd, &*ptr);
                    } else {
                        (*ptr).visible.store(false, Ordering::Relaxed);
                        ShowWindow(hwnd, SW_HIDE);
                        crate::sys_gov::trim_working_set();
                    }
                }
            }
            0
        }
        WM_TRAY_ICON => {
            if lparam as u32 == WM_RBUTTONUP {
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, CMD_TRAY_PALETTE, widestring::u16cstr!("Open Command Bar (Alt+Space)").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_TRAY_TOGGLE_HUD, widestring::u16cstr!("Show / Hide Pill").as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(menu, MF_STRING, CMD_TRAY_STUDY_MODE, widestring::u16cstr!("Activate Study Mode").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_TRAY_DEV_MODE, widestring::u16cstr!("Activate Dev Mode").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_TRAY_TRIM_RAM, widestring::u16cstr!("Trim Working Set RAM").as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(menu, MF_STRING, CMD_TRAY_QUIT, widestring::u16cstr!("Quit F.R.I.D.A.Y.").as_ptr());

                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                SetForegroundWindow(hwnd);
                TrackPopupMenu(menu, TPM_BOTTOMALIGN | TPM_LEFTALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
                DestroyMenu(menu);
            }
            0
        }
        WM_TIMER => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const HudState;
            if !ptr.is_null() && (*ptr).visible.load(Ordering::Relaxed) {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);

            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const HudState;
            let (expanded, is_listening, rms, status, timer) = if !ptr.is_null() {
                let st = &*ptr;
                let s = st.status_text.lock().map(|g| g.clone()).unwrap_or_default();
                let t = st.timer_text.lock().map(|g| g.clone()).unwrap_or_default();
                (
                    st.palette_open.load(Ordering::Relaxed),
                    st.listening.load(Ordering::Relaxed),
                    f32::from_bits(st.rms_level.load(Ordering::Relaxed)),
                    s,
                    t,
                )
            } else {
                (false, false, 0.1, "F.R.I.D.A.Y.".to_string(), String::new())
            };

            let (w, h, rad) = if expanded {
                (PALETTE_W, PALETTE_H, 18)
            } else {
                (PILL_W, PILL_H, 50)
            };

            let rect = RECT { left: 0, top: 0, right: w, bottom: h };
            let bg_brush = CreateSolidBrush(0x0017_0F0B);
            FillRect(hdc, &rect, bg_brush);

            let accent = if is_listening { 0x005E_C522 } else { 0x00FF_D200 };
            let border_pen = CreatePen(PS_SOLID, 2, accent);
            let old_pen = SelectObject(hdc, border_pen);
            let old_brush = SelectObject(hdc, bg_brush);
            RoundRect(hdc, 1, 1, w - 1, h - 1, rad, rad);

            let wave_pen = CreatePen(PS_SOLID, 2, accent);
            SelectObject(hdc, wave_pen);
            for i in 0..8 {
                let x = 22 + i * 5;
                let base = if is_listening { (rms * 24.0) as i32 } else { 4 };
                let bar_h = (base + ((i * 5) % 9)).clamp(4, 24);
                MoveToEx(hdc, x, 24 - bar_h / 2, std::ptr::null_mut());
                LineTo(hdc, x, 24 + bar_h / 2);
            }

            let font = CreateFontW(
                15,
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                0,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH as u32) | (FF_SWISS as u32),
                widestring::u16cstr!("Segoe UI").as_ptr(),
            );
            let old_font = SelectObject(hdc, font);

            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, 0x00FC_FAF8 as COLORREF);
            let label_str = if expanded {
                "Type app, URL (www.google.com), math, or 'teach <name> -> <cmd>'".to_string()
            } else if timer.is_empty() {
                status
            } else {
                format!("{}  |  {}", status, timer)
            };
            let wide: Vec<u16> = label_str.encode_utf16().collect();
            TextOutW(hdc, 72, 16, wide.as_ptr(), wide.len() as i32);

            if expanded {
                let input_bg = CreateSolidBrush(0x0024_1812);
                let input_rect = RECT {
                    left: 14,
                    top: 41,
                    right: PALETTE_W - 14,
                    bottom: 77,
                };
                FillRect(hdc, &input_rect, input_bg);
                DeleteObject(input_bg);
            }

            SelectObject(hdc, old_font);
            SelectObject(hdc, old_pen);
            SelectObject(hdc, old_brush);
            DeleteObject(font);
            DeleteObject(wave_pen);
            DeleteObject(border_pen);
            DeleteObject(bg_brush);
            EndPaint(hwnd, &ps);
            0
        }
        WM_DESTROY => {
            let brush = EDIT_BRUSH_GLOBAL.swap(0, Ordering::Relaxed) as HBRUSH;
            if !brush.is_null() {
                DeleteObject(brush);
            }
            remove_system_tray_icon(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);

            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            let key_brush = CreateSolidBrush(0x00FF_00FF);
            let full = RECT { left: 0, top: 0, right: w, bottom: h };
            FillRect(hdc, &full, key_brush);

            let badge_brush = CreateSolidBrush(0x0017_0F0B);
            let badge_pen = CreatePen(PS_SOLID, 1, 0x00FF_D200);
            let old_pen = SelectObject(hdc, badge_pen);
            let old_brush = SelectObject(hdc, badge_brush);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, 0x00FF_D200 as COLORREF);

            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const HudState;
            if !ptr.is_null() {
                if let Ok(targets) = (*ptr).overlay_targets.lock() {
                    for t in targets.iter() {
                        let x = t.center_x - 14;
                        let y = t.center_y - 10;
                        RoundRect(hdc, x, y, x + 28, y + 20, 6, 6);
                        let num: Vec<u16> = t.index.to_string().encode_utf16().collect();
                        TextOutW(hdc, x + 6, y + 2, num.as_ptr(), num.len() as i32);
                    }
                }
            }

            SelectObject(hdc, old_pen);
            SelectObject(hdc, old_brush);
            DeleteObject(badge_pen);
            DeleteObject(badge_brush);
            DeleteObject(key_brush);
            EndPaint(hwnd, &ps);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
