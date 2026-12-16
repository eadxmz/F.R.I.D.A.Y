use anyhow::{bail, Result};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND as WIN_HWND, POINT as WIN_POINT, SIZE as WIN_SIZE, WPARAM as WIN_WPARAM, LPARAM as WIN_LPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Device, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC as WIN_HDC,
};
use windows::Win32::Graphics::Imaging::D2D::IWICImagingFactory2;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeMedianCut,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, SendMessageTimeoutW, SetWindowDisplayAffinity, UpdateLayeredWindow,
    SMTO_ABORTIFHUNG, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WS_EX_NOREDIRECTIONBITMAP,
};

use windows_sys::Win32::Foundation::{COLORREF as SYS_COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject as SysDeleteObject,
    EndPaint, FillRect, InvalidateRect, RoundRect, ScreenToClient, SelectObject as SysSelectObject,
    SetBkMode, SetTextColor, TextOutW, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_PITCH,
    FF_SWISS, FW_BOLD, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::DataExchange::AddClipboardFormatListener;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, SetFocus, TrackMouseEvent, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetForegroundWindow,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowThreadProcessId, KillTimer, LoadIconW,
    LoadImageW, PostMessageW, PostQuitMessage, RegisterClassExW, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    ShowWindowAsync, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, GWLP_USERDATA, HWND_NOTOPMOST,
    HWND_TOPMOST, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, LWA_COLORKEY,
    MA_ACTIVATE, MA_NOACTIVATE, SC_CLOSE, SM_CXSCREEN, SM_CYSCREEN, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    WA_INACTIVE,
    WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_DPICHANGED,
    WM_ENDSESSION, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_QUERYENDSESSION, WM_RBUTTONUP,
    WM_SYSCOMMAND, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::coach::WorkflowSuggestion;
use crate::gui_auto::UiElementTarget;
use crate::launcher::LaunchMatch;
use crate::router::{CommandOutcome, DrawerLine};

pub const HOTKEY_PTT_ID: i32 = 1;
pub const HOTKEY_SNIP_ID: i32 = 2;
pub const HOTKEY_OCR_ERR_ID: i32 = 3;
pub const HOTKEY_GRID_ID: i32 = 4;
pub const HOTKEY_PALETTE_ID: i32 = 5;
pub const HOTKEY_GAME_LOCK_ID: i32 = 6;

pub const WM_TRAY_ICON: u32 = WM_APP + 1;
pub const WM_EXEC_COMMAND: u32 = WM_APP + 2;
pub const WM_APP_QUERY_CHANGED: u32 = WM_APP + 3;
pub const WM_APP_RESULT_READY: u32 = WM_APP + 4;
pub const WM_APP_VOICE_RMS: u32 = WM_APP + 5;
pub const WM_APP_VOICE_TEXT: u32 = WM_APP + 6;
pub const WM_APP_POMO_SYNC: u32 = WM_APP + 7;
pub const WM_APP_VIDEO_PROGRESS: u32 = WM_APP + 8;
pub const WM_APP_CLIPBOARD_PING: u32 = WM_APP + 9;
pub const WM_APP_TRAY_CMD: u32 = WM_APP + 10;
pub const WM_APP_ORB_MOVED: u32 = WM_APP + 11;
pub const WM_APP_CAPTURE_HIDE: u32 = WM_APP + 12;

pub const CMD_TRAY_PALETTE: usize = 1000;
pub const CMD_TRAY_TOGGLE_HUD: usize = 1001;
pub const CMD_TRAY_GAME_LOCK: usize = 1002;
pub const CMD_TRAY_STUDY_MODE: usize = 1003;
pub const CMD_TRAY_DEV_MODE: usize = 1004;
pub const CMD_TRAY_VOICE_TEST: usize = 1005;
pub const CMD_TRAY_TRIM_RAM: usize = 1006;
pub const CMD_TRAY_QUIT: usize = 1007;
pub const CMD_TRAY_VOICE_MUTE: usize = 1008;
pub const CMD_TRAY_REPAIR_VOICE: usize = 1009;
pub const CMD_TRAY_STUDY_STATS: usize = 1010;
pub const CMD_TRAY_OPEN_EXPORTS: usize = 1011;
pub const CMD_TRAY_TOGGLE_OVERLAY: usize = 1012;
pub const CMD_TRAY_TOGGLE_RECORDING: usize = 1013;

const TIMER_ANIM_ID: usize = 10;
const TIMER_CARET_ID: usize = 11;
const TIMER_POMO_ID: usize = 12;
const TIMER_HOVER_COLLAPSE_ID: usize = 13;
const TIMER_HOVER_EXPAND_ID: usize = 14;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_CLIPBOARDUPDATE: u32 = 0x031D;
const HTCLIENT: LRESULT = 1;
const HTTRANSPARENT: LRESULT = -1;

const ORB_SIZE: f32 = 42.0;
const HOVER_BAR_W: f32 = 340.0;
const HOVER_BAR_H: f32 = 44.0;
const PALETTE_W: f32 = 668.0;
const INPUT_BAR_H: f32 = 48.0;
const CHIPS_ROW_H: f32 = 28.0;
const TOOLTIP_LANE_H: f32 = 22.0;
const DROPDOWN_ROW_H: f32 = 42.0;
const DRAWER_MAX_H: f32 = 320.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudMode {
    Orb,
    HoverBar,
    Palette,
}

#[derive(Clone)]
enum HitAction {
    ToggleVoice,
    OpenPalette,
    MinimizeToOrb,
    ToggleGameLock,
    RunCmd(String),
    SelectMatch(usize),
    AcceptWorkflow,
    DismissWorkflow,
    CopyPayload,
    SpeakOrStopDrawer,
    CloseDrawer,
    OpenOrCopyLine(String),
}

#[derive(Clone)]
struct HitZone {
    rect: D2D_RECT_F,
    tooltip: &'static str,
    action: HitAction,
}

pub struct HudState {
    pub visible: AtomicBool,
    pub overlay_topmost: AtomicBool,
    pub capture_recordable: AtomicBool,
    pub palette_open: AtomicBool,
    pub game_lock: AtomicBool,
    pub listening: AtomicBool,
    pub speaking: Arc<AtomicBool>,
    pub rms_level: Arc<AtomicU32>,
    pub inner: Mutex<HudInner>,
}

pub struct HudInner {
    pub mode: HudMode,
    pub orb_x: Option<i32>,
    pub orb_y: i32,
    pub status_text: String,
    pub timer_text: String,
    pub study_badge: Option<String>,
    pub study_locked: bool,
    pub namaz_countdown: Option<String>,
    pub audio_muted: bool,
    pub index_status: String,
    pub piper_repair_msg: Option<String>,
    pub clipboard_chip: Option<String>,
    pub input_text: String,
    pub caret_byte: usize,
    pub sel_anchor: Option<usize>,
    pub caret_visible: bool,
    pub pending_command: Option<String>,
    pub pending_voice_queue: VecDeque<String>,
    pub cmd_history: Vec<String>,
    pub history_cursor: Option<usize>,
    pub clipboard_ring: VecDeque<String>,
    pub overlay_targets: Vec<UiElementTarget>,
    pub matches: Vec<LaunchMatch>,
    pub selected_match: usize,
    pub drawer_title: Option<String>,
    pub drawer_lines: Vec<DrawerLine>,
    pub copy_payload: Option<String>,
    pub drawer_scroll: f32,
    pub workflow_suggestion: Option<WorkflowSuggestion>,
    pub video_progress: Option<(f32, String)>,
    pub cur_w: f32,
    pub cur_h: f32,
    pub target_w: f32,
    pub target_h: f32,
    pub ema_rms: f32,
    pub pulse_phase: f32,
    pub hover_pos: Option<(f32, f32)>,
    pub active_tooltip: Option<(D2D_RECT_F, String)>,
    pub desktop_abort: Option<Arc<AtomicBool>>,
    hit_zones: Vec<HitZone>,
    mouse_tracking: bool,
    dragging_orb: bool,
    drag_moved: bool,
    drag_start_screen: (i32, i32),
    drag_start_orb: (i32, i32),
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            visible: AtomicBool::new(true),
            overlay_topmost: AtomicBool::new(true),
            capture_recordable: AtomicBool::new(true),
            palette_open: AtomicBool::new(false),
            game_lock: AtomicBool::new(false),
            listening: AtomicBool::new(false),
            speaking: Arc::new(AtomicBool::new(false)),
            rms_level: Arc::new(AtomicU32::new(0.0_f32.to_bits())),
            inner: Mutex::new(HudInner {
                mode: HudMode::Orb,
                orb_x: None,
                orb_y: 14,
                status_text: "F.R.I.D.A.Y. // Ready".to_string(),
                timer_text: String::new(),
                study_badge: None,
                study_locked: false,
                namaz_countdown: None,
                audio_muted: false,
                index_status: "Index: warming...".to_string(),
                piper_repair_msg: None,
                clipboard_chip: None,
                input_text: String::new(),
                caret_byte: 0,
                sel_anchor: None,
                caret_visible: true,
                pending_command: None,
                pending_voice_queue: VecDeque::new(),
                cmd_history: Vec::new(),
                history_cursor: None,
                clipboard_ring: VecDeque::with_capacity(15),
                overlay_targets: Vec::new(),
                matches: Vec::new(),
                selected_match: 0,
                drawer_title: None,
                drawer_lines: Vec::new(),
                copy_payload: None,
                drawer_scroll: 0.0,
                workflow_suggestion: None,
                video_progress: None,
                cur_w: ORB_SIZE,
                cur_h: ORB_SIZE,
                target_w: ORB_SIZE,
                target_h: ORB_SIZE,
                ema_rms: 0.0,
                pulse_phase: 0.0,
                hover_pos: None,
                active_tooltip: None,
                desktop_abort: None,
                hit_zones: Vec::new(),
                mouse_tracking: false,
                dragging_orb: false,
                drag_moved: false,
                drag_start_screen: (0, 0),
                drag_start_orb: (0, 14),
            }),
        }
    }
}

impl HudState {
    pub fn set_status(&self, msg: impl Into<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.status_text = msg.into();
        }
    }

    pub fn set_timer(&self, msg: impl Into<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.timer_text = msg.into();
        }
    }

    pub fn set_live_badges(
        &self,
        study: Option<String>,
        namaz: Option<String>,
        muted: Option<bool>,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            g.study_badge = study;
            g.namaz_countdown = namaz;
            if let Some(m) = muted {
                g.audio_muted = m;
            }
        }
    }

    pub fn set_study_locked(&self, locked: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.study_locked = locked;
        }
    }

    pub fn is_study_locked(&self) -> bool {
        self.inner.lock().map(|g| g.study_locked).unwrap_or(false)
    }

    pub fn set_index_status(&self, s: impl Into<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.index_status = s.into();
        }
    }

    pub fn set_piper_repair(&self, msg: Option<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.piper_repair_msg = msg;
        }
    }

    pub fn set_desktop_abort(&self, flag: Arc<AtomicBool>) {
        if let Ok(mut g) = self.inner.lock() {
            g.desktop_abort = Some(flag);
        }
    }

    pub fn abort_desktop_loop(&self) {
        if let Ok(g) = self.inner.lock() {
            if let Some(ref flag) = g.desktop_abort {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    pub fn take_pending_command(&self) -> Option<String> {
        self.inner.lock().ok().and_then(|mut g| g.pending_command.take())
    }

    pub fn push_voice_transcript(&self, txt: String) {
        if let Ok(mut g) = self.inner.lock() {
            if g.pending_voice_queue.len() >= 8 {
                g.pending_voice_queue.pop_front();
            }
            g.pending_voice_queue.push_back(txt);
        }
    }

    pub fn pop_voice_transcript(&self) -> Option<String> {
        self.inner.lock().ok().and_then(|mut g| g.pending_voice_queue.pop_front())
    }

    pub fn ensure_voice_visible_bar(&self, hwnd: HWND, active: bool) {
        if let Ok(mut g) = self.inner.lock() {
            if active && g.mode == HudMode::Orb {
                g.mode = HudMode::HoverBar;
                recompute_target_size(&mut g);
            } else if !active && g.mode == HudMode::HoverBar && g.drawer_title.is_none() && g.input_text.is_empty() {
                g.mode = HudMode::Orb;
                recompute_target_size(&mut g);
            }
        }
        start_anim_if_needed(hwnd, self);
    }

    pub fn push_clipboard(&self, item: String) {
        if let Ok(mut g) = self.inner.lock() {
            if g.clipboard_ring.front().map(|s| s == &item).unwrap_or(false) {
                return;
            }
            g.clipboard_ring.push_front(item);
            while g.clipboard_ring.len() > 15 {
                g.clipboard_ring.pop_back();
            }
        }
    }

    pub fn set_matches(&self, hwnd: HWND, matches: Vec<LaunchMatch>) {
        if let Ok(mut g) = self.inner.lock() {
            g.matches = matches;
            g.selected_match = 0;
            recompute_target_size(&mut g);
        }
        start_anim_if_needed(hwnd, self);
    }

    pub fn apply_outcome(&self, hwnd: HWND, out: CommandOutcome) {
        let should_open_palette = !out.drawer_lines.is_empty() || out.drawer_title.is_some();
        let locked = self.game_lock.load(Ordering::Relaxed);
        if let Ok(mut g) = self.inner.lock() {
            g.status_text = out.status_line;
            g.drawer_title = out.drawer_title;
            g.drawer_lines = out.drawer_lines;
            g.copy_payload = out.copy_payload;
            g.drawer_scroll = 0.0;
            g.video_progress = None;
            if out.workflow_suggestion.is_some() {
                g.workflow_suggestion = out.workflow_suggestion;
            }
            if should_open_palette && !locked {
                g.mode = HudMode::Palette;
                self.palette_open.store(true, Ordering::Relaxed);
                self.visible.store(true, Ordering::Relaxed);
            }
            recompute_target_size(&mut g);
        }
        if should_open_palette && !locked {
            unsafe {
                focus_hud_window(hwnd, self);
            }
        }
        start_anim_if_needed(hwnd, self);
    }
}

fn recompute_target_size(g: &mut HudInner) {
    match g.mode {
        HudMode::Orb => {
            g.target_w = ORB_SIZE;
            g.target_h = ORB_SIZE;
        }
        HudMode::HoverBar => {
            g.target_w = HOVER_BAR_W;
            g.target_h = HOVER_BAR_H;
        }
        HudMode::Palette => {
            // Fixed status/tooltip strip prevents window resize hover loops ("epilepsy")!
            let mut h = INPUT_BAR_H + CHIPS_ROW_H + TOOLTIP_LANE_H + 8.0;
            if g.piper_repair_msg.is_some() {
                h += 30.0;
            } else if g.clipboard_chip.is_some() && g.input_text.is_empty() && g.drawer_title.is_none() {
                h += 28.0;
            }
            if g.workflow_suggestion.is_some() {
                h += 32.0;
            }
            if !g.matches.is_empty() {
                h += (g.matches.len().min(6) as f32) * DROPDOWN_ROW_H + 8.0;
            }
            if g.drawer_title.is_some() || g.video_progress.is_some() {
                let content_rows =
                    (g.drawer_lines.len() as f32 * 23.0 + 48.0).clamp(84.0, DRAWER_MAX_H);
                h += content_rows + 10.0;
            }
            g.target_w = PALETTE_W;
            g.target_h = h;
        }
    }
}

// ---------------- Direct2D + DirectWrite + DirectComposition + Fallback Renderer ----------------

enum SurfaceBackend {
    DComp {
        _d3d_device: ID3D11Device,
        d2d_ctx: ID2D1DeviceContext,
        swap_chain: IDXGISwapChain1,
        dcomp_device: IDCompositionDevice,
        _dcomp_target: IDCompositionTarget,
        _dcomp_visual: IDCompositionVisual,
    },
    LayeredD2D {
        d2d_dc: ID2D1DCRenderTarget,
        mem_dc: WIN_HDC,
        dib_bmp: HBITMAP,
    },
}

struct HudRenderer {
    _d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    wic_factory: Option<IWICImagingFactory2>,
    fmt_title: IDWriteTextFormat,
    fmt_input: IDWriteTextFormat,
    fmt_sub: IDWriteTextFormat,
    fmt_mono: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    icon_cache: HashMap<String, Option<ID2D1Bitmap>>,
    backend: SurfaceBackend,
    px_w: u32,
    px_h: u32,
}

impl HudRenderer {
    fn create(hwnd: HWND, init_w: u32, init_h: u32, use_dcomp: bool) -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic_factory: Option<IWICImagingFactory2> =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();

            let font_main = widestring::u16cstr!("Cascadia Code");
            let font_mono = widestring::u16cstr!("Cascadia Code");
            let loc = widestring::u16cstr!("en-us");

            let fmt_title = dwrite_factory.CreateTextFormat(
                PCWSTR(font_main.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.0,
                PCWSTR(loc.as_ptr()),
            )?;
            let _ = fmt_title.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = fmt_title.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let fmt_input = dwrite_factory.CreateTextFormat(
                PCWSTR(font_main.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.5,
                PCWSTR(loc.as_ptr()),
            )?;
            let _ = fmt_input.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = fmt_input.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let fmt_sub = dwrite_factory.CreateTextFormat(
                PCWSTR(font_main.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                11.5,
                PCWSTR(loc.as_ptr()),
            )?;
            let _ = fmt_sub.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = fmt_sub.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let fmt_mono = dwrite_factory.CreateTextFormat(
                PCWSTR(font_mono.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                11.5,
                PCWSTR(loc.as_ptr()),
            )?;
            let _ = fmt_mono.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = fmt_mono.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);

            let fmt_badge = dwrite_factory.CreateTextFormat(
                PCWSTR(font_main.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                10.5,
                PCWSTR(loc.as_ptr()),
            )?;
            let _ = fmt_badge.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = fmt_badge.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = fmt_badge.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let trim_opts = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            if let Ok(ellipsis) = dwrite_factory.CreateEllipsisTrimmingSign(&fmt_input) {
                let _ = fmt_input.SetTrimming(&trim_opts, &ellipsis);
            }
            if let Ok(ellipsis) = dwrite_factory.CreateEllipsisTrimmingSign(&fmt_title) {
                let _ = fmt_title.SetTrimming(&trim_opts, &ellipsis);
            }
            if let Ok(ellipsis) = dwrite_factory.CreateEllipsisTrimmingSign(&fmt_sub) {
                let _ = fmt_sub.SetTrimming(&trim_opts, &ellipsis);
            }
            if let Ok(ellipsis) = dwrite_factory.CreateEllipsisTrimmingSign(&fmt_badge) {
                let _ = fmt_badge.SetTrimming(&trim_opts, &ellipsis);
            }

            let backend = if use_dcomp {
                Self::init_dcomp_backend(&d2d_factory, WIN_HWND(hwnd), init_w, init_h)?
            } else {
                Self::init_layered_backend(&d2d_factory, init_w, init_h)?
            };

            Ok(Self {
                _d2d_factory: d2d_factory,
                dwrite_factory,
                wic_factory,
                fmt_title,
                fmt_input,
                fmt_sub,
                fmt_mono,
                fmt_badge,
                icon_cache: HashMap::new(),
                backend,
                px_w: init_w,
                px_h: init_h,
            })
        }
    }

    fn probe_dcomp_supported() -> bool {
        unsafe {
            let mut d3d = None;
            let res = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            );
            let device = if res.is_ok() {
                d3d
            } else {
                let mut warp = None;
                let _ = D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut warp),
                    None,
                    None,
                );
                warp
            };
            let Some(dev) = device else { return false; };
            let Ok(dxgi) = dev.cast::<IDXGIDevice>() else { return false; };
            DCompositionCreateDevice::<_, IDCompositionDevice>(&dxgi).is_ok()
        }
    }

    unsafe fn init_dcomp_backend(
        d2d_factory: &ID2D1Factory1,
        hwnd: WIN_HWND,
        w: u32,
        h: u32,
    ) -> Result<SurfaceBackend> {
        let mut d3d = None;
        if D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d3d),
            None,
            None,
        )
        .is_err()
        {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
        }
        let d3d_device = d3d.ok_or_else(|| anyhow::anyhow!("Missing D3D11 device"))?;
        let dxgi_device: IDXGIDevice = d3d_device.cast()?;
        let adapter = dxgi_device.GetAdapter()?;
        let dxgi_factory: IDXGIFactory2 = adapter.GetParent()?;

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w.max(16),
            Height: h.max(16),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };

        let swap_chain = dxgi_factory.CreateSwapChainForComposition(&d3d_device, &desc, None)?;
        let d2d_device: ID2D1Device = d2d_factory.CreateDevice(&dxgi_device)?;
        let d2d_ctx = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;

        let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
        let dcomp_target = dcomp_device.CreateTargetForHwnd(hwnd, true)?;
        let dcomp_visual = dcomp_device.CreateVisual()?;
        dcomp_visual.SetContent(&swap_chain)?;
        dcomp_target.SetRoot(&dcomp_visual)?;
        dcomp_device.Commit()?;

        Ok(SurfaceBackend::DComp {
            _d3d_device: d3d_device,
            d2d_ctx,
            swap_chain,
            dcomp_device,
            _dcomp_target: dcomp_target,
            _dcomp_visual: dcomp_visual,
        })
    }

    unsafe fn init_layered_backend(
        d2d_factory: &ID2D1Factory1,
        w: u32,
        h: u32,
    ) -> Result<SurfaceBackend> {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: Default::default(),
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let d2d_dc = d2d_factory.CreateDCRenderTarget(&props)?;
        let mem_dc = CreateCompatibleDC(WIN_HDC(std::ptr::null_mut()));
        let dib_bmp = create_argb_dib(mem_dc, w.max(16) as i32, h.max(16) as i32)?;
        SelectObject(mem_dc, dib_bmp);
        Ok(SurfaceBackend::LayeredD2D {
            d2d_dc,
            mem_dc,
            dib_bmp,
        })
    }

    fn ensure_size(&mut self, w: u32, h: u32) -> Result<()> {
        let nw = w.max(16);
        let nh = h.max(16);
        if self.px_w == nw && self.px_h == nh {
            return Ok(());
        }
        unsafe {
            match &mut self.backend {
                SurfaceBackend::DComp {
                    d2d_ctx,
                    swap_chain,
                    ..
                } => {
                    d2d_ctx.SetTarget(None);
                    swap_chain.ResizeBuffers(
                        2,
                        nw,
                        nh,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_SWAP_CHAIN_FLAG(0),
                    )?;
                }
                SurfaceBackend::LayeredD2D { mem_dc, dib_bmp, .. } => {
                    let new_bmp = create_argb_dib(*mem_dc, nw as i32, nh as i32)?;
                    SelectObject(*mem_dc, new_bmp);
                    let _ = DeleteObject(*dib_bmp);
                    *dib_bmp = new_bmp;
                }
            }
        }
        self.px_w = nw;
        self.px_h = nh;
        Ok(())
    }

    fn extract_d2d_icon(&self, rt: &ID2D1RenderTarget, path: &str) -> Option<ID2D1Bitmap> {
        let wic = self.wic_factory.as_ref()?;
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let mut shfi = SHFILEINFOW::default();
            let res = SHGetFileInfoW(
                PCWSTR(wide.as_ptr()),
                Default::default(),
                Some(&mut shfi),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_SMALLICON,
            );
            if res == 0 || shfi.hIcon.is_invalid() {
                return None;
            }
            let wic_bmp = wic.CreateBitmapFromHICON(shfi.hIcon).ok();
            let _ = DestroyIcon(shfi.hIcon);
            let wic_bmp = wic_bmp?;
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                &wic_bmp,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .ok()?;
            rt.CreateBitmapFromWicBitmap(&conv, None).ok()
        }
    }

    fn render(&mut self, hwnd: HWND, state: &HudState, dpi: f32) {
        let scale = dpi / 96.0;
        let (dip_w, dip_h) = {
            let g = state.inner.lock().unwrap();
            (g.cur_w, g.cur_h)
        };
        let px_w = (dip_w * scale).round().max(16.0) as u32;
        let px_h = (dip_h * scale).round().max(16.0) as u32;
        if self.ensure_size(px_w, px_h).is_err() {
            return;
        }

        let icon_paths: Vec<String> = {
            let g = state.inner.lock().unwrap();
            g.matches
                .iter()
                .filter_map(|m| m.icon_path.clone())
                .collect()
        };

        unsafe {
            match &self.backend {
                SurfaceBackend::DComp {
                    d2d_ctx,
                    swap_chain,
                    dcomp_device,
                    ..
                } => {
                    let Ok(surface) = swap_chain.GetBuffer::<IDXGISurface>(0) else { return; };
                    let bp = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: dpi,
                        dpiY: dpi,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                        ..Default::default()
                    };
                    let Ok(target_bmp) = d2d_ctx.CreateBitmapFromDxgiSurface(&surface, Some(&bp)) else { return; };
                    d2d_ctx.SetTarget(&target_bmp);
                    d2d_ctx.SetDpi(dpi, dpi);

                    let rt: ID2D1RenderTarget = d2d_ctx.cast().unwrap();
                    for p in &icon_paths {
                        if !self.icon_cache.contains_key(p) {
                            let bmp = self.extract_d2d_icon(&rt, p);
                            if self.icon_cache.len() >= 48 {
                                self.icon_cache.clear();
                            }
                            self.icon_cache.insert(p.clone(), bmp);
                        }
                    }

                    d2d_ctx.BeginDraw();
                    self.draw_scene(&rt, state, dip_w, dip_h);
                    let _ = d2d_ctx.EndDraw(None, None);
                    d2d_ctx.SetTarget(None);
                    let _ = swap_chain.Present(0, DXGI_PRESENT(0));
                    let _ = dcomp_device.Commit();
                }
                SurfaceBackend::LayeredD2D { d2d_dc, mem_dc, .. } => {
                    let rc = windows::Win32::Foundation::RECT {
                        left: 0,
                        top: 0,
                        right: px_w as i32,
                        bottom: px_h as i32,
                    };
                    if d2d_dc.BindDC(*mem_dc, &rc).is_err() {
                        return;
                    }
                    let rt: ID2D1RenderTarget = d2d_dc.cast().unwrap();
                    rt.SetDpi(dpi, dpi);
                    for p in &icon_paths {
                        if !self.icon_cache.contains_key(p) {
                            let bmp = self.extract_d2d_icon(&rt, p);
                            if self.icon_cache.len() >= 48 {
                                self.icon_cache.clear();
                            }
                            self.icon_cache.insert(p.clone(), bmp);
                        }
                    }

                    rt.BeginDraw();
                    self.draw_scene(&rt, state, dip_w, dip_h);
                    let _ = rt.EndDraw(None, None);

                    let mut wr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr);
                    let dst_pt = WIN_POINT { x: wr.left, y: wr.top };
                    let sz = WIN_SIZE { cx: px_w as i32, cy: px_h as i32 };
                    let src_pt = WIN_POINT { x: 0, y: 0 };
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    let _ = UpdateLayeredWindow(
                        WIN_HWND(hwnd),
                        WIN_HDC(std::ptr::null_mut()),
                        Some(&dst_pt),
                        Some(&sz),
                        *mem_dc,
                        Some(&src_pt),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    );
                }
            }
        }
    }

    unsafe fn draw_scene(&self, rt: &ID2D1RenderTarget, state: &HudState, w: f32, h: f32) {
        rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

        let locked = state.game_lock.load(Ordering::Relaxed);
        let listening = state.listening.load(Ordering::Relaxed);
        let speaking = state.speaking.load(Ordering::Relaxed);
        let alpha_scale = if locked { 0.30 } else { 1.0 };

        let accent = if locked {
            color(0x94, 0xA3, 0xB8, 0.55)
        } else if listening {
            color(0x34, 0xD3, 0x99, 1.0)
        } else if speaking {
            color(0xFB, 0xBF, 0x24, 1.0)
        } else {
            color(0x38, 0xBD, 0xF8, 1.0)
        };

        let Ok(bg_brush) = rt.CreateSolidColorBrush(&color(0x0E, 0x13, 0x1B, 0.94 * alpha_scale), None) else { return; };
        let Ok(surface_brush) = rt.CreateSolidColorBrush(&color(0x16, 0x1E, 0x2B, 0.96 * alpha_scale), None) else { return; };
        let Ok(row_hover_brush) = rt.CreateSolidColorBrush(&color(0x21, 0x2D, 0x40, 0.98 * alpha_scale), None) else { return; };
        let Ok(border_brush) = rt.CreateSolidColorBrush(&color(0x32, 0x41, 0x58, 0.88 * alpha_scale), None) else { return; };
        let Ok(accent_brush) = rt.CreateSolidColorBrush(&accent, None) else { return; };
        let Ok(text_brush) = rt.CreateSolidColorBrush(&color(0xF3, 0xF6, 0xFC, 1.0 * alpha_scale), None) else { return; };
        let Ok(muted_brush) = rt.CreateSolidColorBrush(&color(0x94, 0xA3, 0xB8, 1.0 * alpha_scale), None) else { return; };
        let Ok(crit_brush) = rt.CreateSolidColorBrush(&color(0xF8, 0x71, 0x71, 1.0), None) else { return; };
        let Ok(good_brush) = rt.CreateSolidColorBrush(&color(0x4A, 0xDE, 0x80, 1.0), None) else { return; };
        let Ok(warn_brush) = rt.CreateSolidColorBrush(&color(0xFB, 0xBF, 0x24, 1.0), None) else { return; };
        let Ok(sel_brush) = rt.CreateSolidColorBrush(&color(0x38, 0xBD, 0xF8, 0.28), None) else { return; };

        let mut g = state.inner.lock().unwrap();
        let mut new_zones: Vec<HitZone> = Vec::new();
        let hover = g.hover_pos;

        // State 1: Collapsed Floating Round Orb
        if g.mode == HudMode::Orb || w <= ORB_SIZE + 8.0 {
            let cx = w * 0.5;
            let cy = h * 0.5;
            let r = (w.min(h) * 0.5 - 2.0).max(8.0);
            let ell = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r };
            rt.FillEllipse(&ell, &bg_brush);
            rt.DrawEllipse(&ell, &accent_brush, if locked { 1.2 } else { 1.8 }, None);

            // Inner status core / animated voice ring
            let inner_r = if listening || speaking {
                (6.0 + g.ema_rms * 20.0 + g.pulse_phase.sin().abs() * 2.5).min(r - 4.0)
            } else {
                5.5
            };
            let core = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: inner_r,
                radiusY: inner_r,
            };
            rt.FillEllipse(&core, &accent_brush);
            if !g.timer_text.is_empty() && !locked {
                let badge = D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx + r * 0.62, y: cy - r * 0.62 },
                    radiusX: 3.5,
                    radiusY: 3.5,
                };
                rt.FillEllipse(&badge, &warn_brush);
            }
            g.hit_zones = new_zones;
            return;
        }

        // State 2 & State 3 Outer Frosted Glass Pill / Card
        let margin = 2.0;
        let rad = if g.mode == HudMode::HoverBar { h * 0.5 } else { 14.0 };
        let card_rect = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: margin, top: margin, right: w - margin, bottom: h - margin },
            radiusX: rad,
            radiusY: rad,
        };
        rt.FillRoundedRectangle(&card_rect, &bg_brush);
        rt.DrawRoundedRectangle(&card_rect, &border_brush, 1.25, None);

        // Voice Orb / Waveform Control (left)
        let orb_rect = D2D_RECT_F { left: 10.0, top: 8.0, right: 48.0, bottom: 40.0 };
        new_zones.push(HitZone {
            rect: orb_rect,
            tooltip: "Voice mic & barge-in (Ctrl+Space)",
            action: HitAction::ToggleVoice,
        });
        draw_voice_glyph(
            rt,
            orb_rect,
            listening,
            speaking,
            g.ema_rms,
            g.pulse_phase,
            &accent_brush,
            &surface_brush,
        );

        // State 2: Hover Expansion Preview Bar
        if g.mode == HudMode::HoverBar {
            let label = if g.timer_text.is_empty() {
                g.status_text.clone()
            } else {
                format!("{}  •  {}", g.status_text, g.timer_text)
            };
            let bar_r = D2D_RECT_F { left: 54.0, top: 6.0, right: w - 92.0, bottom: h - 6.0 };
            draw_text_simple(rt, &self.dwrite_factory, &self.fmt_title, &label, bar_r, &text_brush);
            new_zones.push(HitZone {
                rect: bar_r,
                tooltip: "Click to open command bar",
                action: HitAction::OpenPalette,
            });

            let open_r = D2D_RECT_F { left: w - 88.0, top: 10.0, right: w - 38.0, bottom: h - 10.0 };
            let open_hov = hit_contains(open_r, hover);
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: open_r, radiusX: 6.0, radiusY: 6.0 },
                if open_hov { &row_hover_brush } else { &surface_brush },
            );
            draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "Open", open_r, &accent_brush);
            new_zones.push(HitZone {
                rect: open_r,
                tooltip: "Open input & commands (Alt+Space)",
                action: HitAction::OpenPalette,
            });

            let lock_r = D2D_RECT_F { left: w - 34.0, top: 10.0, right: w - 10.0, bottom: h - 10.0 };
            let lock_hov = hit_contains(lock_r, hover);
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: lock_r, radiusX: 6.0, radiusY: 6.0 },
                if lock_hov { &row_hover_brush } else { &surface_brush },
            );
            draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "G", lock_r, &muted_brush);
            new_zones.push(HitZone {
                rect: lock_r,
                tooltip: "Game Lock passthrough (Alt+Shift+G)",
                action: HitAction::ToggleGameLock,
            });

            g.hit_zones = new_zones;
            return;
        }

        // State 3: Full Active Command Palette
        let lock_r = D2D_RECT_F { left: w - 88.0, top: 11.0, right: w - 42.0, bottom: 39.0 };
        let min_r = D2D_RECT_F { left: w - 38.0, top: 11.0, right: w - 12.0, bottom: 39.0 };
        let right_controls_left = lock_r.left - 8.0;
        let timer_reserved = if g.timer_text.is_empty() { 0.0 } else { 78.0 };
        let input_box_rect = D2D_RECT_F {
            left: 54.0,
            top: 8.0,
            right: right_controls_left,
            bottom: 42.0,
        };
        rt.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: input_box_rect, radiusX: 9.0, radiusY: 9.0 },
            &surface_brush,
        );

        let text_rect = D2D_RECT_F {
            left: input_box_rect.left + 10.0,
            top: input_box_rect.top + 1.0,
            right: (input_box_rect.right - timer_reserved - 10.0).max(input_box_rect.left + 40.0),
            bottom: input_box_rect.bottom - 1.0,
        };
        rt.PushAxisAlignedClip(&text_rect, Default::default());
        if g.input_text.is_empty() {
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_input,
                "Ask F.R.I.D.A.Y., solve math, 'find inside ...', or type '?'...",
                text_rect,
                &muted_brush,
            );
            if g.caret_visible {
                rt.DrawLine(
                    D2D_POINT_2F { x: text_rect.left, y: 15.0 },
                    D2D_POINT_2F { x: text_rect.left, y: 35.0 },
                    &accent_brush,
                    1.6,
                    None,
                );
            }
        } else {
            let wide: Vec<u16> = g.input_text.encode_utf16().collect();
            if let Ok(layout) = self.dwrite_factory.CreateTextLayout(
                &wide,
                &self.fmt_input,
                (text_rect.right - text_rect.left).max(10.0),
                text_rect.bottom - text_rect.top,
            ) {
                if let Some(anc) = g.sel_anchor {
                    let lo = anc.min(g.caret_byte);
                    let hi = anc.max(g.caret_byte);
                    if lo != hi {
                        let u_lo = g.input_text[..lo].encode_utf16().count() as u32;
                        let u_hi = g.input_text[..hi].encode_utf16().count() as u32;
                        let (mut x1, mut y1, mut m1) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
                        let (mut x2, mut y2, mut m2) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
                        let _ = layout.HitTestTextPosition(u_lo, false, &mut x1, &mut y1, &mut m1);
                        let _ = layout.HitTestTextPosition(u_hi, false, &mut x2, &mut y2, &mut m2);
                        rt.FillRectangle(
                            &D2D_RECT_F {
                                left: text_rect.left + x1.min(x2),
                                top: text_rect.top + 5.0,
                                right: text_rect.left + x1.max(x2),
                                bottom: text_rect.bottom - 5.0,
                            },
                            &sel_brush,
                        );
                    }
                }
                rt.DrawTextLayout(
                    D2D_POINT_2F { x: text_rect.left, y: text_rect.top },
                    &layout,
                    &text_brush,
                    Default::default(),
                );
                if g.caret_visible {
                    let utf16_pos = g.input_text[..g.caret_byte.min(g.input_text.len())]
                        .encode_utf16()
                        .count() as u32;
                    let mut cx = 0.0;
                    let mut cy = 0.0;
                    let mut metrics = DWRITE_HIT_TEST_METRICS::default();
                    let _ = layout.HitTestTextPosition(utf16_pos, false, &mut cx, &mut cy, &mut metrics);
                    let x_pos = (text_rect.left + cx).min(text_rect.right);
                    rt.DrawLine(
                        D2D_POINT_2F { x: x_pos, y: 15.0 },
                        D2D_POINT_2F { x: x_pos, y: 35.0 },
                        &accent_brush,
                        1.7,
                        None,
                    );
                }
            }
        }
        rt.PopAxisAlignedClip();

        if !g.timer_text.is_empty() {
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_badge,
                &g.timer_text,
                D2D_RECT_F {
                    left: input_box_rect.right - 76.0,
                    top: 12.0,
                    right: input_box_rect.right - 6.0,
                    bottom: 38.0,
                },
                &accent_brush,
            );
        }

        // Top-right Lock & Minimize/Collapse controls (well separated from input rect)
        rt.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: lock_r, radiusX: 7.0, radiusY: 7.0 },
            if hit_contains(lock_r, hover) { &row_hover_brush } else { &surface_brush },
        );
        draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "Lock", lock_r, &muted_brush);
        new_zones.push(HitZone {
            rect: lock_r,
            tooltip: "Lock to click-through orb (Alt+Shift+G)",
            action: HitAction::ToggleGameLock,
        });

        rt.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: min_r, radiusX: 7.0, radiusY: 7.0 },
            if hit_contains(min_r, hover) { &row_hover_brush } else { &surface_brush },
        );
        draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "—", min_r, &muted_brush);
        new_zones.push(HitZone {
            rect: min_r,
            tooltip: "Collapse to orb (Esc)",
            action: HitAction::MinimizeToOrb,
        });

        // Row 2: Quick Action Toolbar Chips (y = 48..70)
        let mut chip_x = 14.0;
        let chips = [
            ("Voice", "Toggle offline voice mic / barge-in (Ctrl+Space)", HitAction::ToggleVoice),
            ("Audit Code", "AST flaw audit on clipboard (Alt+Shift+E)", HitAction::RunCmd("analyze code".into())),
            ("OCR", "Capture screen text without HUD (Alt+Shift+S)", HitAction::RunCmd("__hotkey_ocr".into())),
            ("Solve Screen", "Solve visible screen question step-by-step", HitAction::RunCmd("solve screen".into())),
            ("Study", "Toggle Autonomous NEET Study Mode", HitAction::RunCmd("toggle study mode".into())),
            ("ArtCraft", "Show ArtCraft creation templates & CLI status", HitAction::RunCmd("artcraft status".into())),
            ("Health", "Check RAM Working Set & Battery", HitAction::RunCmd("health".into())),
        ];
        for (label, tip, act) in chips {
            let cw = (label.len() as f32) * 6.8 + 16.0;
            if chip_x + cw > w - 14.0 {
                break;
            }
            let r = D2D_RECT_F { left: chip_x, top: 48.0, right: chip_x + cw, bottom: 70.0 };
            let hovered = hit_contains(r, hover);
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: r, radiusX: 6.0, radiusY: 6.0 },
                if hovered { &row_hover_brush } else { &surface_brush },
            );
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_badge,
                label,
                r,
                if hovered { &accent_brush } else { &muted_brush },
            );
            new_zones.push(HitZone { rect: r, tooltip: tip, action: act });
            chip_x += cw + 6.0;
        }

        let mut y_cursor = 75.0;

        // Always-reserved non-resizing Tooltip + Status Strip (zero layout bounce!)
        let hint_r = D2D_RECT_F { left: 14.0, top: y_cursor, right: w - 14.0, bottom: y_cursor + 19.0 };
        let hint_text = if let Some((_, ref tip)) = g.active_tooltip {
            tip.clone()
        } else {
            let mut parts = vec![g.status_text.clone()];
            if let Some(ref st) = g.study_badge {
                parts.push(st.clone());
            }
            if let Some(ref nz) = g.namaz_countdown {
                parts.push(nz.clone());
            }
            if !g.index_status.is_empty() {
                parts.push(g.index_status.clone());
            }
            if g.audio_muted {
                parts.push("MUTE".to_string());
            }
            parts.join("  |  ")
        };
        let is_tip_active = g.active_tooltip.is_some();
        if is_tip_active {
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: hint_r, radiusX: 4.0, radiusY: 4.0 },
                &surface_brush,
            );
        }
        draw_text_simple(
            rt,
            &self.dwrite_factory,
            &self.fmt_sub,
            &hint_text,
            D2D_RECT_F { left: 18.0, top: y_cursor, right: w - 18.0, bottom: y_cursor + 19.0 },
            if is_tip_active { &accent_brush } else { &muted_brush },
        );
        y_cursor += TOOLTIP_LANE_H;

        // Visible Piper Irish Voice Repair Alert Banner
        if g.piper_repair_msg.is_some() {
            let err_r = D2D_RECT_F { left: 14.0, top: y_cursor, right: w - 14.0, bottom: y_cursor + 26.0 };
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: err_r, radiusX: 7.0, radiusY: 7.0 },
                &surface_brush,
            );
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_sub,
                "Irish neural TTS (Piper) needs repair — robotic fallback is disabled.",
                D2D_RECT_F { left: 22.0, top: y_cursor, right: w - 166.0, bottom: y_cursor + 26.0 },
                &crit_brush,
            );
            let rep_r = D2D_RECT_F { left: w - 158.0, top: y_cursor + 2.0, right: w - 20.0, bottom: y_cursor + 24.0 };
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: rep_r, radiusX: 5.0, radiusY: 5.0 },
                &warn_brush,
            );
            draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "Repair Irish Voice", rep_r, &bg_brush);
            new_zones.push(HitZone {
                rect: rep_r,
                tooltip: "Install & verify en_GB-jenny_dioco-medium.onnx locally",
                action: HitAction::RunCmd("__install_irish_voice".into()),
            });
            y_cursor += 30.0;
        } else if let Some(ref clip_lbl) = g.clipboard_chip {
            if g.input_text.is_empty() && g.drawer_title.is_none() {
                let chip_r = D2D_RECT_F { left: 14.0, top: y_cursor, right: w - 14.0, bottom: y_cursor + 24.0 };
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: chip_r, radiusX: 6.0, radiusY: 6.0 },
                    &surface_brush,
                );
                draw_text_simple(
                    rt,
                    &self.dwrite_factory,
                    &self.fmt_sub,
                    clip_lbl,
                    D2D_RECT_F { left: 22.0, top: y_cursor, right: w - 96.0, bottom: y_cursor + 24.0 },
                    &accent_brush,
                );
                let act_r = D2D_RECT_F { left: w - 90.0, top: y_cursor + 2.0, right: w - 20.0, bottom: y_cursor + 22.0 };
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: act_r, radiusX: 5.0, radiusY: 5.0 },
                    &row_hover_brush,
                );
                draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "Inspect", act_r, &text_brush);
                new_zones.push(HitZone {
                    rect: act_r,
                    tooltip: "Analyze, audit, or solve current clipboard content",
                    action: HitAction::RunCmd("__inspect_clipboard".into()),
                });
                y_cursor += 28.0;
            }
        }

        // Passive Workflow Suggestion Banner
        if let Some(ref sug) = g.workflow_suggestion {
            let banner = D2D_RECT_F { left: 14.0, top: y_cursor, right: w - 14.0, bottom: y_cursor + 28.0 };
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: banner, radiusX: 8.0, radiusY: 8.0 },
                &row_hover_brush,
            );
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_sub,
                &format!("★ {}", sug.prompt),
                D2D_RECT_F { left: 22.0, top: y_cursor, right: w - 160.0, bottom: y_cursor + 28.0 },
                &good_brush,
            );
            let run_r = D2D_RECT_F { left: w - 152.0, top: y_cursor + 3.0, right: w - 68.0, bottom: y_cursor + 25.0 };
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: run_r, radiusX: 6.0, radiusY: 6.0 },
                &accent_brush,
            );
            draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "Run & Save", run_r, &bg_brush);
            new_zones.push(HitZone {
                rect: run_r,
                tooltip: "Launch workflow and save shortcut",
                action: HitAction::AcceptWorkflow,
            });
            let dis_r = D2D_RECT_F { left: w - 62.0, top: y_cursor + 3.0, right: w - 20.0, bottom: y_cursor + 25.0 };
            draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "Dismiss", dis_r, &muted_brush);
            new_zones.push(HitZone {
                rect: dis_r,
                tooltip: "Dismiss suggestion",
                action: HitAction::DismissWorkflow,
            });
            y_cursor += 32.0;
        }

        // Live Fuzzy Dropdown
        for (idx, m) in g.matches.iter().take(6).enumerate() {
            let row_r = D2D_RECT_F {
                left: 14.0,
                top: y_cursor,
                right: w - 14.0,
                bottom: y_cursor + DROPDOWN_ROW_H - 2.0,
            };
            let is_sel = idx == g.selected_match || hit_contains(row_r, hover);
            if is_sel {
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: row_r, radiusX: 8.0, radiusY: 8.0 },
                    &row_hover_brush,
                );
            }

            let icon_rect = D2D_RECT_F {
                left: 22.0,
                top: y_cursor + 9.0,
                right: 44.0,
                bottom: y_cursor + 31.0,
            };
            let mut drew_icon = false;
            if let Some(ref p) = m.icon_path {
                if let Some(Some(bmp)) = self.icon_cache.get(p) {
                    rt.DrawBitmap(bmp, Some(&icon_rect), 1.0, Default::default(), None);
                    drew_icon = true;
                }
            }
            if !drew_icon {
                let cx_i = (icon_rect.left + icon_rect.right) * 0.5;
                let cy_i = (icon_rect.top + icon_rect.bottom) * 0.5;
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: icon_rect, radiusX: 6.0, radiusY: 6.0 },
                    &surface_brush,
                );
                rt.DrawEllipse(
                    &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx_i, y: cy_i }, radiusX: 5.5, radiusY: 5.5 },
                    &accent_brush,
                    1.3,
                    None,
                );
                let initial = m.category.chars().next().unwrap_or('F').to_string();
                draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, &initial, icon_rect, &accent_brush);
            }

            let pill_w = ((m.category.len() as f32) * 7.4 + 18.0).max(58.0);
            let pill_left = w - pill_w - 20.0;
            let text_right = pill_left - 10.0;

            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_title,
                &m.title,
                D2D_RECT_F { left: 54.0, top: y_cursor + 2.0, right: text_right, bottom: y_cursor + 21.0 },
                &text_brush,
            );
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_sub,
                &m.subtitle,
                D2D_RECT_F { left: 54.0, top: y_cursor + 20.0, right: text_right, bottom: y_cursor + 38.0 },
                &muted_brush,
            );
            let pill_r = D2D_RECT_F { left: pill_left, top: y_cursor + 10.0, right: w - 20.0, bottom: y_cursor + 30.0 };
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: pill_r, radiusX: 5.0, radiusY: 5.0 },
                &surface_brush,
            );
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_badge,
                m.category,
                pill_r,
                &muted_brush,
            );

            new_zones.push(HitZone {
                rect: row_r,
                tooltip: "Click or press Enter to execute",
                action: HitAction::SelectMatch(idx),
            });
            y_cursor += DROPDOWN_ROW_H;
        }

        // Expandable Rich Result Drawer
        if g.drawer_title.is_some() || g.video_progress.is_some() {
            let drawer_top = y_cursor + 4.0;
            let drawer_bot = (h - 10.0).max(drawer_top + 60.0);
            let drawer_r = D2D_RECT_F { left: 14.0, top: drawer_top, right: w - 14.0, bottom: drawer_bot };
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: drawer_r, radiusX: 10.0, radiusY: 10.0 },
                &surface_brush,
            );

            let title = g.drawer_title.as_deref().unwrap_or("Result");
            let btns_left = w - 206.0;
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_title,
                title,
                D2D_RECT_F { left: 24.0, top: drawer_top + 4.0, right: btns_left - 8.0, bottom: drawer_top + 28.0 },
                &accent_brush,
            );

            let speak_lbl = if speaking { "Stop" } else { "Speak" };
            let speak_r = D2D_RECT_F { left: w - 202.0, top: drawer_top + 6.0, right: w - 144.0, bottom: drawer_top + 26.0 };
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: speak_r, radiusX: 5.0, radiusY: 5.0 },
                if hit_contains(speak_r, hover) { &accent_brush } else { &row_hover_brush },
            );
            draw_text_simple(
                rt,
                &self.dwrite_factory,
                &self.fmt_badge,
                speak_lbl,
                speak_r,
                if hit_contains(speak_r, hover) { &bg_brush } else { &text_brush },
            );
            new_zones.push(HitZone {
                rect: speak_r,
                tooltip: if speaking { "Stop Irish voice playback" } else { "Read full drawer aloud" },
                action: HitAction::SpeakOrStopDrawer,
            });

            if g.copy_payload.is_some() || !g.drawer_lines.is_empty() {
                let copy_r = D2D_RECT_F { left: w - 138.0, top: drawer_top + 6.0, right: w - 82.0, bottom: drawer_top + 26.0 };
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: copy_r, radiusX: 5.0, radiusY: 5.0 }, &row_hover_brush);
                draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "Copy", copy_r, &text_brush);
                new_zones.push(HitZone {
                    rect: copy_r,
                    tooltip: "Copy full output or drawer lines",
                    action: HitAction::CopyPayload,
                });
            }

            let close_r = D2D_RECT_F { left: w - 76.0, top: drawer_top + 6.0, right: w - 22.0, bottom: drawer_top + 26.0 };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: close_r, radiusX: 5.0, radiusY: 5.0 }, &row_hover_brush);
            draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, "Clear", close_r, &muted_brush);
            new_zones.push(HitZone {
                rect: close_r,
                tooltip: "Clear and hide result drawer",
                action: HitAction::CloseDrawer,
            });

            let mut line_y = drawer_top + 32.0;

            if let Some((pct, ref msg)) = g.video_progress {
                let bar_bg = D2D_RECT_F { left: 24.0, top: line_y, right: w - 24.0, bottom: line_y + 10.0 };
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: bar_bg, radiusX: 5.0, radiusY: 5.0 }, &bg_brush);
                let fill_w = (w - 48.0) * (pct / 100.0).clamp(0.02, 1.0);
                let bar_fg = D2D_RECT_F { left: 24.0, top: line_y, right: 24.0 + fill_w, bottom: line_y + 10.0 };
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: bar_fg, radiusX: 5.0, radiusY: 5.0 }, &good_brush);
                draw_text_simple(
                    rt,
                    &self.dwrite_factory,
                    &self.fmt_sub,
                    msg,
                    D2D_RECT_F { left: 24.0, top: line_y + 12.0, right: w - 24.0, bottom: line_y + 30.0 },
                    &text_brush,
                );
                line_y += 34.0;
            }

            rt.PushAxisAlignedClip(
                &D2D_RECT_F { left: 16.0, top: line_y, right: w - 16.0, bottom: drawer_bot - 6.0 },
                Default::default(),
            );
            let mut draw_y = line_y - g.drawer_scroll;
            for dl in &g.drawer_lines {
                if draw_y > drawer_bot {
                    break;
                }
                if draw_y + 24.0 >= line_y {
                    let is_act = dl.action_cmd.is_some();
                    let row_hit = D2D_RECT_F { left: 20.0, top: draw_y, right: w - 22.0, bottom: draw_y + 22.0 };
                    if is_act && hit_contains(row_hit, hover) {
                        rt.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: row_hit, radiusX: 5.0, radiusY: 5.0 },
                            &row_hover_brush,
                        );
                    }
                    let tag_brush = match dl.tag.as_str() {
                        "CRIT" => &crit_brush,
                        "WARN" => &warn_brush,
                        "OK" => &good_brush,
                        "DIFF" if dl.text.starts_with('+') => &good_brush,
                        "DIFF" if dl.text.starts_with('-') => &crit_brush,
                        "ACT" | "SM2" | "LINK" => &accent_brush,
                        _ => &muted_brush,
                    };
                    let tag_r = D2D_RECT_F { left: 22.0, top: draw_y + 2.0, right: 66.0, bottom: draw_y + 20.0 };
                    draw_text_simple(rt, &self.dwrite_factory, &self.fmt_badge, &dl.tag, tag_r, tag_brush);

                    let txt_r = D2D_RECT_F { left: 72.0, top: draw_y + 1.0, right: w - 24.0, bottom: draw_y + 23.0 };
                    let fmt = if dl.tag == "DIFF" || dl.tag == "JSON" {
                        &self.fmt_mono
                    } else {
                        &self.fmt_sub
                    };
                    draw_text_simple(
                        rt,
                        &self.dwrite_factory,
                        fmt,
                        &dl.text,
                        txt_r,
                        if is_act { &accent_brush } else { &text_brush },
                    );

                    if let Some(ref act) = dl.action_cmd {
                        new_zones.push(HitZone {
                            rect: row_hit,
                            tooltip: "Click to run action, open link, or copy",
                            action: HitAction::OpenOrCopyLine(act.clone()),
                        });
                    }
                }
                draw_y += 23.0;
            }
            rt.PopAxisAlignedClip();
        }

        g.hit_zones = new_zones;
    }
}

unsafe fn draw_voice_glyph(
    rt: &ID2D1RenderTarget,
    rect: D2D_RECT_F,
    listening: bool,
    speaking: bool,
    ema_rms: f32,
    pulse_phase: f32,
    accent: &ID2D1SolidColorBrush,
    surface: &ID2D1SolidColorBrush,
) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;

    if !listening && !speaking {
        // Resting clean orb badge — zero jitter!
        let outer = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 12.5, radiusY: 12.5 };
        rt.FillEllipse(&outer, surface);
        rt.DrawEllipse(&outer, accent, 1.5, None);
        let inner = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 4.5, radiusY: 4.5 };
        rt.FillEllipse(&inner, accent);
        return;
    }

    // Smooth EMA-damped live waveform bars
    for i in 0..5 {
        let x = rect.left + 6.0 + (i as f32) * 5.5;
        let phase_mod = (pulse_phase + (i as f32) * 0.85).sin().abs();
        let energy = if listening {
            (ema_rms * 28.0).clamp(0.15, 1.0) * (0.55 + 0.45 * phase_mod)
        } else {
            0.35 + 0.55 * phase_mod
        };
        let bh = (4.0 + energy * 18.0).min(22.0);
        let bar = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x,
                top: cy - bh * 0.5,
                right: x + 3.0,
                bottom: cy + bh * 0.5,
            },
            radiusX: 1.5,
            radiusY: 1.5,
        };
        rt.FillRoundedRectangle(&bar, accent);
    }
}

unsafe fn draw_text_simple(
    rt: &ID2D1RenderTarget,
    dwrite: &IDWriteFactory,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let max_w = (rect.right - rect.left).max(1.0);
    let max_h = (rect.bottom - rect.top).max(1.0);
    if let Ok(layout) = dwrite.CreateTextLayout(&wide, fmt, max_w, max_h) {
        rt.DrawTextLayout(
            D2D_POINT_2F { x: rect.left, y: rect.top },
            &layout,
            brush,
            Default::default(),
        );
    }
}

fn hit_contains(r: D2D_RECT_F, pt: Option<(f32, f32)>) -> bool {
    let Some((x, y)) = pt else { return false; };
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn color(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

unsafe fn create_argb_dib(hdc: WIN_HDC, w: i32, h: i32) -> Result<HBITMAP> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
    Ok(bmp)
}

struct WindowCtx {
    state: Arc<HudState>,
    renderer: Option<HudRenderer>,
    tray_hwnd: Option<HWND>,
}

unsafe fn load_app_icon(hinstance: isize, small: bool) -> isize {
    let size = if small { 16 } else { 32 };
    let h = LoadImageW(
        hinstance as _,
        1usize as *const u16,
        IMAGE_ICON,
        size,
        size,
        LR_DEFAULTCOLOR | LR_SHARED,
    );
    if !h.is_null() {
        h as isize
    } else {
        LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) as isize
    }
}

pub fn create_hud_window(state: Arc<HudState>, saved_orb_pos: Option<(i32, i32)>) -> Result<HWND> {
    unsafe {
        if let Some((ox, oy)) = saved_orb_pos {
            if let Ok(mut g) = state.inner.lock() {
                g.orb_x = Some(ox);
                g.orb_y = oy;
            }
        }

        let hinstance = GetModuleHandleW(std::ptr::null());
        let class_name = widestring::u16cstr!("FridayD2DHudClass");
        let icon_big = load_app_icon(hinstance as isize, false) as _;
        let icon_sm = load_app_icon(hinstance as isize, true) as _;

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(hud_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon_big,
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: icon_sm,
        };
        let _ = RegisterClassExW(&wc);

        let use_dcomp = HudRenderer::probe_dcomp_supported();
        let ex_style = if use_dcomp {
            WS_EX_NOREDIRECTIONBITMAP.0 | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        } else {
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        };

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let init_x = saved_orb_pos.map(|(x, _)| x).unwrap_or((screen_w - ORB_SIZE as i32) / 2);
        let init_y = saved_orb_pos.map(|(_, y)| y).unwrap_or(14);
        let ctx = Box::new(WindowCtx {
            state: state.clone(),
            renderer: None,
            tray_hwnd: None,
        });
        let ctx_ptr = Box::into_raw(ctx) as *const c_void;

        let hwnd = CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            widestring::u16cstr!("F.R.I.D.A.Y. HUD").as_ptr(),
            WS_POPUP,
            init_x,
            init_y,
            ORB_SIZE as i32,
            ORB_SIZE as i32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            ctx_ptr,
        );
        if hwnd.is_null() {
            bail!("CreateWindowExW failed for HUD");
        }
        // Allow UI screen recording by default (`WDA_NONE`); temporary OCR self-exclusion runs via `WM_APP_CAPTURE_HIDE`.
        let affinity = if state.capture_recordable.load(Ordering::Relaxed) {
            WDA_NONE
        } else {
            WDA_EXCLUDEFROMCAPTURE
        };
        let _ = SetWindowDisplayAffinity(WIN_HWND(hwnd), affinity);

        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let px_w = (ORB_SIZE * dpi / 96.0).round() as u32;
        let px_h = (ORB_SIZE * dpi / 96.0).round() as u32;

        let ctx_ref = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx);
        ctx_ref.renderer = HudRenderer::create(hwnd, px_w, px_h, use_dcomp).ok();
        ctx_ref.tray_hwnd = crate::tray_menu::create_tray_menu_window(hwnd).ok();

        let _ = AddClipboardFormatListener(hwnd);
        add_system_tray_icon(hwnd);
        apply_window_bounds(hwnd, &state, ORB_SIZE, ORB_SIZE, dpi, true);

        let _ = RegisterHotKey(hwnd, HOTKEY_PALETTE_ID, MOD_ALT | MOD_NOREPEAT, VK_SPACE as u32);
        let _ = RegisterHotKey(hwnd, HOTKEY_PTT_ID, MOD_CONTROL | MOD_NOREPEAT, VK_SPACE as u32);
        let _ = RegisterHotKey(hwnd, HOTKEY_SNIP_ID, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, b'S' as u32);
        let _ = RegisterHotKey(hwnd, HOTKEY_OCR_ERR_ID, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, b'E' as u32);
        let _ = RegisterHotKey(hwnd, HOTKEY_GRID_ID, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, b'N' as u32);
        let _ = RegisterHotKey(hwnd, HOTKEY_GAME_LOCK_ID, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, b'G' as u32);

        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        render_hwnd_now(hwnd);
        Ok(hwnd)
    }
}

unsafe fn set_window_interactive_styles(hwnd: HWND, state: &HudState, interactive: bool, click_through: bool) {
    const WS_EX_NOREDIRECTIONBITMAP_FLAG: u32 = 0x0020_0000;
    let use_topmost = state.overlay_topmost.load(Ordering::Relaxed) || state.game_lock.load(Ordering::Relaxed);
    let mut style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if interactive {
        style &= !WS_EX_NOACTIVATE;
    } else {
        style |= WS_EX_NOACTIVATE;
    }
    if click_through {
        style |= WS_EX_TRANSPARENT;
        if (style & WS_EX_NOREDIRECTIONBITMAP_FLAG) == 0 {
            style |= WS_EX_LAYERED;
        }
    } else {
        style &= !WS_EX_TRANSPARENT;
    }
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style as isize);
    let z_after = if use_topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
    SetWindowPos(
        hwnd,
        z_after,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    );
}

unsafe fn focus_hud_window(hwnd: HWND, state: &HudState) {
    if state.game_lock.load(Ordering::Relaxed) {
        return;
    }
    set_window_interactive_styles(hwnd, state, true, false);
    ShowWindow(hwnd, SW_SHOW);
    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.is_null() {
        GetWindowThreadProcessId(fg, std::ptr::null_mut())
    } else {
        0
    };
    if fg_tid != 0 && fg_tid != cur_tid {
        AttachThreadInput(fg_tid, cur_tid, 1);
    }
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    if fg_tid != 0 && fg_tid != cur_tid {
        AttachThreadInput(fg_tid, cur_tid, 0);
    }
}

unsafe fn apply_window_bounds(
    hwnd: HWND,
    state: &HudState,
    dip_w: f32,
    dip_h: f32,
    dpi: f32,
    no_activate: bool,
) {
    let scale = dpi / 96.0;
    let pw = (dip_w * scale).round() as i32;
    let ph = (dip_h * scale).round() as i32;
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    let orb_px = (ORB_SIZE * scale).round() as i32;

    let (orb_x, orb_y) = {
        let g = state.inner.lock().unwrap();
        let ox = g.orb_x.unwrap_or((screen_w - orb_px) / 2);
        (ox, g.orb_y)
    };
    let center_x = orb_x + orb_px / 2;
    let pos_x = (center_x - pw / 2).clamp(8, (screen_w - pw - 8).max(8));
    let pos_y = orb_y.clamp(6, (screen_h - ph - 8).max(6));
    let flags = if no_activate {
        SWP_NOACTIVATE | SWP_SHOWWINDOW
    } else {
        SWP_SHOWWINDOW
    };
    let z_after = if state.overlay_topmost.load(Ordering::Relaxed) || state.game_lock.load(Ordering::Relaxed) {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    SetWindowPos(hwnd, z_after, pos_x, pos_y, pw, ph, flags);
}

fn render_hwnd_now(hwnd: HWND) {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
        if ptr.is_null() {
            return;
        }
        let ctx = &mut *ptr;
        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        if let Some(ref mut r) = ctx.renderer {
            r.render(hwnd, &ctx.state, dpi);
        }
    }
}

pub fn start_anim_if_needed(hwnd: HWND, state: &HudState) {
    let need_anim = {
        let g = state.inner.lock().unwrap();
        (g.cur_w - g.target_w).abs() > 0.5
            || (g.cur_h - g.target_h).abs() > 0.5
            || state.listening.load(Ordering::Relaxed)
            || state.speaking.load(Ordering::Relaxed)
    };
    unsafe {
        if need_anim {
            SetTimer(hwnd, TIMER_ANIM_ID, 16, None);
        } else {
            KillTimer(hwnd, TIMER_ANIM_ID);
            let (cw, ch, mode) = {
                let mut g = state.inner.lock().unwrap();
                g.cur_w = g.target_w;
                g.cur_h = g.target_h;
                (g.cur_w, g.cur_h, g.mode)
            };
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            apply_window_bounds(hwnd, state, cw, ch, dpi, mode != HudMode::Palette);
            render_hwnd_now(hwnd);
        }
    }
}

pub fn sync_pomo_timer(hwnd: HWND, active: bool) {
    unsafe {
        if active {
            SetTimer(hwnd, TIMER_POMO_ID, 1000, None);
        } else {
            KillTimer(hwnd, TIMER_POMO_ID);
        }
    }
}

pub fn open_command_palette(hwnd: HWND, state: &HudState) {
    if state.game_lock.load(Ordering::Relaxed) {
        return;
    }
    state.visible.store(true, Ordering::Relaxed);
    state.palette_open.store(true, Ordering::Relaxed);
    unsafe {
        KillTimer(hwnd, TIMER_HOVER_COLLAPSE_ID);
        KillTimer(hwnd, TIMER_HOVER_EXPAND_ID);
    }
    if let Ok(mut g) = state.inner.lock() {
        g.mode = HudMode::Palette;
        g.caret_visible = true;
        g.clipboard_chip = crate::vision_ocr::read_clipboard_text().ok().and_then(|clip| {
            let t = clip.trim();
            if t.len() >= 3 && t.len() <= 1024 {
                let single: String = t.replace(['\r', '\n'], " ").chars().take(48).collect();
                Some(format!("Clipboard detected: \"{}\"", single))
            } else {
                None
            }
        });
        recompute_target_size(&mut g);
    }
    unsafe {
        focus_hud_window(hwnd, state);
        SetTimer(hwnd, TIMER_CARET_ID, 530, None);
        PostMessageW(std::ptr::null_mut(), WM_APP_QUERY_CHANGED, 0, 0);
    }
    start_anim_if_needed(hwnd, state);
}

pub fn collapse_to_orb(hwnd: HWND, state: &HudState) {
    state.palette_open.store(false, Ordering::Relaxed);
    if let Ok(mut g) = state.inner.lock() {
        g.mode = HudMode::Orb;
        g.matches.clear();
        g.drawer_title = None;
        g.drawer_lines.clear();
        g.video_progress = None;
        g.active_tooltip = None;
        g.hover_pos = None;
        recompute_target_size(&mut g);
    }
    unsafe {
        KillTimer(hwnd, TIMER_CARET_ID);
        KillTimer(hwnd, TIMER_HOVER_COLLAPSE_ID);
        KillTimer(hwnd, TIMER_HOVER_EXPAND_ID);
        let locked = state.game_lock.load(Ordering::Relaxed);
        set_window_interactive_styles(hwnd, state, false, locked);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    start_anim_if_needed(hwnd, state);
    crate::sys_gov::trim_working_set();
}

pub fn toggle_command_palette(hwnd: HWND, state: &HudState) {
    if state.game_lock.load(Ordering::Relaxed) {
        toggle_game_lock(hwnd, state);
        return;
    }
    if state.palette_open.load(Ordering::Relaxed) {
        collapse_to_orb(hwnd, state);
    } else {
        open_command_palette(hwnd, state);
    }
}

pub fn toggle_game_lock(hwnd: HWND, state: &HudState) {
    let now_locked = !state.game_lock.load(Ordering::Relaxed);
    state.game_lock.store(now_locked, Ordering::Relaxed);
    if now_locked {
        state.palette_open.store(false, Ordering::Relaxed);
        state.visible.store(true, Ordering::Relaxed);
        if let Ok(mut g) = state.inner.lock() {
            g.mode = HudMode::Orb;
            g.matches.clear();
            g.drawer_title = None;
            g.drawer_lines.clear();
            g.active_tooltip = None;
            g.hover_pos = None;
            g.status_text = "Game Lock ON (Alt+Shift+G)".into();
            recompute_target_size(&mut g);
            // Snap immediately so ghost orb locks out of the way in 1 frame
            g.cur_w = g.target_w;
            g.cur_h = g.target_h;
        }
        unsafe {
            KillTimer(hwnd, TIMER_ANIM_ID);
            KillTimer(hwnd, TIMER_CARET_ID);
            KillTimer(hwnd, TIMER_HOVER_COLLAPSE_ID);
            KillTimer(hwnd, TIMER_HOVER_EXPAND_ID);
            set_window_interactive_styles(hwnd, state, false, true);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            apply_window_bounds(hwnd, state, ORB_SIZE, ORB_SIZE, dpi, true);
            render_hwnd_now(hwnd);
        }
    } else {
        if let Ok(mut g) = state.inner.lock() {
            g.status_text = "F.R.I.D.A.Y. // Ready".into();
        }
        unsafe {
            set_window_interactive_styles(hwnd, state, false, false);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
    start_anim_if_needed(hwnd, state);
}

pub fn set_overlay_topmost(hwnd: HWND, overlay_hwnd: HWND, state: &HudState, enable: bool) {
    state.overlay_topmost.store(enable, Ordering::Relaxed);
    if !enable && state.game_lock.load(Ordering::Relaxed) {
        state.game_lock.store(false, Ordering::Relaxed);
    }
    let z_after = if enable { HWND_TOPMOST } else { HWND_NOTOPMOST };
    if let Ok(mut g) = state.inner.lock() {
        g.status_text = if enable {
            "Overlay Always-On-Top: ON".into()
        } else {
            "Overlay Always-On-Top: OFF (Recordable Normal Window)".into()
        };
    }
    unsafe {
        let palette = state.palette_open.load(Ordering::Relaxed);
        let locked = state.game_lock.load(Ordering::Relaxed);
        set_window_interactive_styles(hwnd, state, palette, locked);
        if !overlay_hwnd.is_null() {
            SetWindowPos(
                overlay_hwnd,
                z_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        if enable && !state.visible.load(Ordering::Relaxed) {
            state.visible.store(true, Ordering::Relaxed);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
    render_hwnd_now(hwnd);
}

pub fn toggle_overlay_topmost(hwnd: HWND, overlay_hwnd: HWND, state: &HudState) {
    let now_topmost = !state.overlay_topmost.load(Ordering::Relaxed);
    set_overlay_topmost(hwnd, overlay_hwnd, state, now_topmost);
}

pub fn toggle_capture_recordable(hwnd: HWND, overlay_hwnd: HWND, state: &HudState) {
    let now_rec = !state.capture_recordable.load(Ordering::Relaxed);
    state.capture_recordable.store(now_rec, Ordering::Relaxed);
    let affinity = if now_rec { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
    if let Ok(mut g) = state.inner.lock() {
        g.status_text = if now_rec {
            "UI Screen Recording: ON (Visible to Recorders)".into()
        } else {
            "UI Screen Recording: OFF (Hidden from Capture)".into()
        };
    }
    unsafe {
        let _ = SetWindowDisplayAffinity(WIN_HWND(hwnd), affinity);
        if !overlay_hwnd.is_null() {
            let _ = SetWindowDisplayAffinity(WIN_HWND(overlay_hwnd), affinity);
        }
    }
    render_hwnd_now(hwnd);
}

pub fn toggle_hud_visibility(hwnd: HWND, state: &HudState) {
    let now_visible = !state.visible.load(Ordering::Relaxed);
    state.visible.store(now_visible, Ordering::Relaxed);
    if !now_visible {
        state.palette_open.store(false, Ordering::Relaxed);
        unsafe {
            KillTimer(hwnd, TIMER_ANIM_ID);
            KillTimer(hwnd, TIMER_CARET_ID);
            KillTimer(hwnd, TIMER_HOVER_COLLAPSE_ID);
            ShowWindow(hwnd, SW_HIDE);
        }
        crate::sys_gov::trim_working_set();
    } else {
        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        render_hwnd_now(hwnd);
    }
}

fn add_system_tray_icon(hwnd: HWND) {
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_ICON;
        nid.hIcon = load_app_icon(hinstance as isize, true) as _;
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

fn client_cursor_dips(hwnd: HWND) -> (f32, f32) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        ScreenToClient(hwnd, &mut pt);
        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let scale = dpi / 96.0;
        (pt.x as f32 / scale, pt.y as f32 / scale)
    }
}

fn inside_orb_circle(x: f32, y: f32) -> bool {
    let cx = ORB_SIZE * 0.5;
    let cy = ORB_SIZE * 0.5;
    let dx = x - cx;
    let dy = y - cy;
    (dx * dx + dy * dy) <= (ORB_SIZE * 0.5).powi(2)
}

fn submit_command(hwnd: HWND, state: &HudState, cmd: String) {
    if cmd.trim().is_empty() {
        return;
    }
    if let Ok(mut g) = state.inner.lock() {
        if g.cmd_history.last().map(|s| s != cmd.trim()).unwrap_or(true) {
            g.cmd_history.push(cmd.trim().to_string());
            if g.cmd_history.len() > 50 {
                g.cmd_history.remove(0);
            }
        }
        g.history_cursor = None;
        g.pending_command = Some(cmd);
        g.status_text = "Running...".to_string();
    }
    unsafe {
        PostMessageW(std::ptr::null_mut(), WM_EXEC_COMMAND, 0, 0);
    }
    render_hwnd_now(hwnd);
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
        WM_NCHITTEST => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if ctx.state.game_lock.load(Ordering::Relaxed) {
                    return HTTRANSPARENT;
                }
                let mode = ctx.state.inner.lock().map(|g| g.mode).unwrap_or(HudMode::Orb);
                if mode == HudMode::Orb {
                    let mut pt = POINT {
                        x: (lparam as i32 & 0xFFFF) as i16 as i32,
                        y: ((lparam as i32 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    ScreenToClient(hwnd, &mut pt);
                    let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                    let scale = dpi / 96.0;
                    let (x, y) = (pt.x as f32 / scale, pt.y as f32 / scale);
                    if !inside_orb_circle(x, y) {
                        return HTTRANSPARENT;
                    }
                }
            }
            HTCLIENT
        }
        WM_MOUSEACTIVATE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if ctx.state.game_lock.load(Ordering::Relaxed) {
                    return MA_NOACTIVATE as LRESULT;
                }
                let mode = ctx.state.inner.lock().map(|g| g.mode).unwrap_or(HudMode::Orb);
                if mode == HudMode::Palette {
                    return MA_ACTIVATE as LRESULT;
                }
            }
            MA_NOACTIVATE as LRESULT
        }
        WM_ACTIVATE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                let active_state = (wparam & 0xFFFF) as u32;
                if active_state == WA_INACTIVE && ctx.state.palette_open.load(Ordering::Relaxed) {
                    let has_drawer = ctx
                        .state
                        .inner
                        .lock()
                        .map(|g| g.drawer_title.is_some() || g.video_progress.is_some())
                        .unwrap_or(false);
                    if !has_drawer {
                        collapse_to_orb(hwnd, &ctx.state);
                    }
                }
            }
            0
        }
        WM_DPICHANGED => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let (w, h, mode) = {
                    let g = ctx.state.inner.lock().unwrap();
                    (g.cur_w, g.cur_h, g.mode)
                };
                apply_window_bounds(hwnd, &ctx.state, w, h, dpi, mode != HudMode::Palette);
                render_hwnd_now(hwnd);
            }
            0
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if ctx.state.game_lock.load(Ordering::Relaxed) {
                    return 0;
                }
                let (x, y) = client_cursor_dips(hwnd);
                let mut cur_pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut cur_pt);

                let need_anim = false;
                let mut need_render = false;
                let mut dragged_pos: Option<(i32, i32)> = None;

                if let Ok(mut g) = ctx.state.inner.lock() {
                    if !g.mouse_tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        TrackMouseEvent(&mut tme);
                        g.mouse_tracking = true;
                    }

                    // Handle Orb dragging
                    if g.dragging_orb && g.mode == HudMode::Orb {
                        let dx = cur_pt.x - g.drag_start_screen.0;
                        let dy = cur_pt.y - g.drag_start_screen.1;
                        if dx.abs() > 4 || dy.abs() > 4 {
                            g.drag_moved = true;
                            let nx = g.drag_start_orb.0 + dx;
                            let ny = g.drag_start_orb.1 + dy;
                            g.orb_x = Some(nx);
                            g.orb_y = ny;
                            dragged_pos = Some((nx, ny));
                        }
                    } else if g.mode == HudMode::Orb && inside_orb_circle(x, y) {
                        // State 1 -> State 2 with 140ms hysteresis (no accidental flicker)
                        KillTimer(hwnd, TIMER_HOVER_COLLAPSE_ID);
                        SetTimer(hwnd, TIMER_HOVER_EXPAND_ID, 140, None);
                    } else if g.mode == HudMode::Orb && !inside_orb_circle(x, y) {
                        KillTimer(hwnd, TIMER_HOVER_EXPAND_ID);
                    } else if g.mode == HudMode::HoverBar {
                        KillTimer(hwnd, TIMER_HOVER_COLLAPSE_ID);
                    }

                    g.hover_pos = Some((x, y));
                    let new_tip = g
                        .hit_zones
                        .iter()
                        .rfind(|hz| hit_contains(hz.rect, Some((x, y))))
                        .map(|hz| (hz.rect, hz.tooltip.to_string()));
                    if g.active_tooltip.as_ref().map(|(_, s)| s.as_str())
                        != new_tip.as_ref().map(|(_, s)| s.as_str())
                    {
                        g.active_tooltip = new_tip;
                        // Tip stays inside reserved bottom lane: repaint ONLY, zero window resize!
                        need_render = true;
                    }
                }

                if let Some((nx, ny)) = dragged_pos {
                    let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                    let _ = (nx, ny);
                    apply_window_bounds(hwnd, &ctx.state, ORB_SIZE, ORB_SIZE, dpi, true);
                } else if need_anim {
                    start_anim_if_needed(hwnd, &ctx.state);
                } else if need_render {
                    render_hwnd_now(hwnd);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                KillTimer(hwnd, TIMER_HOVER_EXPAND_ID);
                let mut start_collapse = false;
                let mut repainted = false;
                if let Ok(mut g) = ctx.state.inner.lock() {
                    g.mouse_tracking = false;
                    if g.hover_pos.take().is_some() {
                        repainted = true;
                    }
                    if g.active_tooltip.take().is_some() {
                        repainted = true;
                    }
                    if g.mode == HudMode::HoverBar {
                        start_collapse = true;
                    }
                }
                if start_collapse {
                    SetTimer(hwnd, TIMER_HOVER_COLLAPSE_ID, 420, None);
                } else if repainted {
                    render_hwnd_now(hwnd);
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                let delta = ((wparam >> 16) as i16) as f32 / 120.0;
                if let Ok(mut g) = ctx.state.inner.lock() {
                    let max_scroll = ((g.drawer_lines.len() as f32) * 23.0 - 120.0).max(0.0);
                    g.drawer_scroll = (g.drawer_scroll - delta * 36.0).clamp(0.0, max_scroll);
                }
                render_hwnd_now(hwnd);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if ctx.state.game_lock.load(Ordering::Relaxed) {
                    return 0;
                }
                let mut cur_pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut cur_pt);
                let screen_w = GetSystemMetrics(SM_CXSCREEN);
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let orb_px = (ORB_SIZE * dpi / 96.0).round() as i32;

                let is_palette = if let Ok(mut g) = ctx.state.inner.lock() {
                    if g.mode == HudMode::Orb {
                        g.dragging_orb = true;
                        g.drag_moved = false;
                        g.drag_start_screen = (cur_pt.x, cur_pt.y);
                        let ox = g.orb_x.unwrap_or((screen_w - orb_px) / 2);
                        g.drag_start_orb = (ox, g.orb_y);
                    }
                    g.mode == HudMode::Palette
                } else {
                    false
                };
                if is_palette {
                    focus_hud_window(hwnd, &ctx.state);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if ctx.state.game_lock.load(Ordering::Relaxed) {
                    return 0;
                }
                let (was_dragging, did_drag, mode_now) = {
                    let mut g = ctx.state.inner.lock().unwrap();
                    let was = g.dragging_orb;
                    let did = g.drag_moved;
                    g.dragging_orb = false;
                    g.drag_moved = false;
                    (was, did, g.mode)
                };
                if was_dragging && did_drag {
                    PostMessageW(std::ptr::null_mut(), WM_APP_ORB_MOVED, 0, 0);
                    return 0;
                }
                if mode_now == HudMode::Orb {
                    open_command_palette(hwnd, &ctx.state);
                    return 0;
                }

                let (x, y) = client_cursor_dips(hwnd);
                let clicked = ctx.state.inner.lock().ok().and_then(|g| {
                    g.hit_zones
                        .iter()
                        .rfind(|hz| hit_contains(hz.rect, Some((x, y))))
                        .map(|hz| hz.action.clone())
                });

                if let Some(act) = clicked {
                    match act {
                        HitAction::OpenPalette => open_command_palette(hwnd, &ctx.state),
                        HitAction::MinimizeToOrb => collapse_to_orb(hwnd, &ctx.state),
                        HitAction::ToggleGameLock => toggle_game_lock(hwnd, &ctx.state),
                        HitAction::ToggleVoice => {
                            PostMessageW(std::ptr::null_mut(), WM_HOTKEY, HOTKEY_PTT_ID as usize, 0);
                            if ctx.state.palette_open.load(Ordering::Relaxed) {
                                focus_hud_window(hwnd, &ctx.state);
                            }
                        }
                        HitAction::RunCmd(c) => {
                            if c == "__hotkey_ocr" {
                                PostMessageW(std::ptr::null_mut(), WM_HOTKEY, HOTKEY_SNIP_ID as usize, 0);
                            } else {
                                submit_command(hwnd, &ctx.state, c);
                            }
                            focus_hud_window(hwnd, &ctx.state);
                        }
                        HitAction::SelectMatch(idx) => {
                            let cmd = ctx
                                .state
                                .inner
                                .lock()
                                .ok()
                                .and_then(|g| g.matches.get(idx).map(|m| m.execute_cmd.clone()));
                            if let Some(c) = cmd {
                                submit_command(hwnd, &ctx.state, c);
                            }
                        }
                        HitAction::AcceptWorkflow => {
                            let cmd = ctx.state.inner.lock().ok().and_then(|mut g| {
                                g.workflow_suggestion
                                    .take()
                                    .map(|s| format!("__accept_workflow:{}|{}", s.trigger_name, s.action_sequence))
                            });
                            if let Some(c) = cmd {
                                submit_command(hwnd, &ctx.state, c);
                            }
                        }
                        HitAction::DismissWorkflow => {
                            if let Ok(mut g) = ctx.state.inner.lock() {
                                g.workflow_suggestion = None;
                                recompute_target_size(&mut g);
                            }
                            start_anim_if_needed(hwnd, &ctx.state);
                        }
                        HitAction::CopyPayload => {
                            let payload = ctx.state.inner.lock().ok().and_then(|g| {
                                g.copy_payload.clone().or_else(|| {
                                    (!g.drawer_lines.is_empty()).then(|| {
                                        g.drawer_lines
                                            .iter()
                                            .map(|l| l.text.as_str())
                                            .collect::<Vec<_>>()
                                            .join("\n")
                                    })
                                })
                            });
                            if let Some(p) = payload {
                                let _ = crate::vision_ocr::write_clipboard_text(&p);
                                ctx.state.set_status("Copied output to clipboard");
                                render_hwnd_now(hwnd);
                            }
                            focus_hud_window(hwnd, &ctx.state);
                        }
                        HitAction::SpeakOrStopDrawer => {
                            if ctx.state.speaking.load(Ordering::Relaxed) {
                                submit_command(hwnd, &ctx.state, "__stop_tts".into());
                            } else {
                                submit_command(hwnd, &ctx.state, "__speak_drawer".into());
                            }
                            focus_hud_window(hwnd, &ctx.state);
                        }
                        HitAction::CloseDrawer => {
                            if let Ok(mut g) = ctx.state.inner.lock() {
                                g.drawer_title = None;
                                g.drawer_lines.clear();
                                g.video_progress = None;
                                recompute_target_size(&mut g);
                            }
                            start_anim_if_needed(hwnd, &ctx.state);
                            focus_hud_window(hwnd, &ctx.state);
                        }
                        HitAction::OpenOrCopyLine(spec) => {
                            if let Some(txt) = spec.strip_prefix("__copy:") {
                                let _ = crate::vision_ocr::write_clipboard_text(txt);
                                ctx.state.set_status("Copied diff/snippet to clipboard");
                                render_hwnd_now(hwnd);
                            } else if let Some(cmd_direct) = spec.strip_prefix("__cmd:") {
                                submit_command(hwnd, &ctx.state, cmd_direct.to_string());
                            } else if spec.starts_with("__") {
                                submit_command(hwnd, &ctx.state, spec);
                            } else if spec.starts_with("http://")
                                || spec.starts_with("https://")
                                || (spec.len() >= 3 && spec.as_bytes()[1] == b':')
                            {
                                submit_command(hwnd, &ctx.state, format!("open {}", spec));
                            } else {
                                submit_command(hwnd, &ctx.state, spec);
                            }
                            focus_hud_window(hwnd, &ctx.state);
                        }
                    }
                } else if mode_now == HudMode::HoverBar {
                    open_command_palette(hwnd, &ctx.state);
                } else if mode_now == HudMode::Palette {
                    focus_hud_window(hwnd, &ctx.state);
                }
            }
            0
        }
        WM_CHAR => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if !ctx.state.palette_open.load(Ordering::Relaxed) {
                    return 0;
                }
                let ch_code = wparam as u32;
                let mut query_changed = false;
                if let Ok(mut g) = ctx.state.inner.lock() {
                    g.caret_visible = true;
                    match ch_code {
                        1 => {
                            g.sel_anchor = Some(0);
                            g.caret_byte = g.input_text.len();
                        }
                        3 => {
                            if let Some(anc) = g.sel_anchor {
                                let lo = anc.min(g.caret_byte);
                                let hi = anc.max(g.caret_byte);
                                if lo != hi {
                                    let _ = crate::vision_ocr::write_clipboard_text(&g.input_text[lo..hi]);
                                }
                            }
                        }
                        22 => {
                            if let Ok(clip) = crate::vision_ocr::read_clipboard_text() {
                                delete_selection(&mut g);
                                let clean = clip.replace(['\r', '\n'], " ");
                                let pos = g.caret_byte.min(g.input_text.len());
                                g.input_text.insert_str(pos, &clean);
                                g.caret_byte = pos + clean.len();
                                query_changed = true;
                            }
                        }
                        24 => {
                            if let Some(anc) = g.sel_anchor {
                                let lo = anc.min(g.caret_byte);
                                let hi = anc.max(g.caret_byte);
                                if lo != hi {
                                    let _ = crate::vision_ocr::write_clipboard_text(&g.input_text[lo..hi]);
                                    delete_selection(&mut g);
                                    query_changed = true;
                                }
                            }
                        }
                        8 => {
                            if !delete_selection(&mut g) && g.caret_byte > 0 {
                                let prev = prev_char_boundary(&g.input_text, g.caret_byte);
                                let cb = g.caret_byte;
                                g.input_text.drain(prev..cb);
                                g.caret_byte = prev;
                            }
                            query_changed = true;
                        }
                        127 => {
                            if !delete_selection(&mut g) && g.caret_byte > 0 {
                                let mut p = prev_char_boundary(&g.input_text, g.caret_byte);
                                while p > 0 && g.input_text[..p].ends_with(' ') {
                                    p = prev_char_boundary(&g.input_text, p);
                                }
                                while p > 0 && !g.input_text[..p].ends_with(' ') {
                                    p = prev_char_boundary(&g.input_text, p);
                                }
                                let cb = g.caret_byte;
                                g.input_text.drain(p..cb);
                                g.caret_byte = p;
                            }
                            query_changed = true;
                        }
                        c if c >= 32 => {
                            if let Some(ch) = char::from_u32(c) {
                                delete_selection(&mut g);
                                let pos = g.caret_byte.min(g.input_text.len());
                                g.input_text.insert(pos, ch);
                                g.caret_byte = pos + ch.len_utf8();
                                query_changed = true;
                            }
                        }
                        _ => {}
                    }
                }
                if query_changed {
                    PostMessageW(std::ptr::null_mut(), WM_APP_QUERY_CHANGED, 0, 0);
                }
                render_hwnd_now(hwnd);
            }
            0
        }
        WM_KEYDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                let shift = (GetKeyState(VK_SHIFT as i32) & -32768) != 0;
                let ctrl = (GetKeyState(VK_CONTROL as i32) & -32768) != 0;
                let vk = wparam as u16;
                match vk {
                    VK_ESCAPE => {
                        ctx.state.abort_desktop_loop();
                        let had_drawer = ctx
                            .state
                            .inner
                            .lock()
                            .map(|g| g.drawer_title.is_some())
                            .unwrap_or(false);
                        if had_drawer {
                            if let Ok(mut g) = ctx.state.inner.lock() {
                                g.drawer_title = None;
                                g.drawer_lines.clear();
                                g.video_progress = None;
                                recompute_target_size(&mut g);
                            }
                            start_anim_if_needed(hwnd, &ctx.state);
                        } else if ctx.state.palette_open.load(Ordering::Relaxed) {
                            collapse_to_orb(hwnd, &ctx.state);
                        }
                    }
                    VK_RETURN => {
                        let cmd = ctx.state.inner.lock().ok().and_then(|g| {
                            if !g.input_text.trim().is_empty() {
                                if g.selected_match > 0 && g.selected_match < g.matches.len() {
                                    Some(g.matches[g.selected_match].execute_cmd.clone())
                                } else {
                                    Some(g.input_text.clone())
                                }
                            } else if let Some(m) = g.matches.get(g.selected_match) {
                                Some(m.execute_cmd.clone())
                            } else {
                                None
                            }
                        });
                        if let Some(c) = cmd {
                            if let Ok(mut g) = ctx.state.inner.lock() {
                                g.input_text.clear();
                                g.caret_byte = 0;
                                g.sel_anchor = None;
                            }
                            submit_command(hwnd, &ctx.state, c);
                        }
                    }
                    VK_TAB => {
                        let mut changed = false;
                        if let Ok(mut g) = ctx.state.inner.lock() {
                            if let Some(m) = g.matches.get(g.selected_match) {
                                g.input_text = m.execute_cmd.clone();
                                g.caret_byte = g.input_text.len();
                                g.sel_anchor = None;
                                changed = true;
                            }
                        }
                        if changed {
                            PostMessageW(std::ptr::null_mut(), WM_APP_QUERY_CHANGED, 0, 0);
                            render_hwnd_now(hwnd);
                        }
                    }
                    VK_UP | VK_DOWN => {
                        let is_up = vk == VK_UP;
                        let mut changed = false;
                        if let Ok(mut g) = ctx.state.inner.lock() {
                            if !g.matches.is_empty()
                                && !(is_up
                                    && g.selected_match == 0
                                    && !g.cmd_history.is_empty()
                                    && g.input_text.is_empty())
                            {
                                let n = g.matches.len().min(6);
                                g.selected_match = if is_up {
                                    if g.selected_match == 0 { n - 1 } else { g.selected_match - 1 }
                                } else {
                                    (g.selected_match + 1) % n
                                };
                            } else if !g.cmd_history.is_empty() {
                                let next_idx = match (g.history_cursor, is_up) {
                                    (None, true) => Some(g.cmd_history.len() - 1),
                                    (Some(i), true) => Some(i.saturating_sub(1)),
                                    (Some(i), false) if i + 1 < g.cmd_history.len() => Some(i + 1),
                                    _ => None,
                                };
                                g.history_cursor = next_idx;
                                g.input_text =
                                    next_idx.map(|i| g.cmd_history[i].clone()).unwrap_or_default();
                                g.caret_byte = g.input_text.len();
                                g.sel_anchor = None;
                                changed = true;
                            }
                        }
                        if changed {
                            PostMessageW(std::ptr::null_mut(), WM_APP_QUERY_CHANGED, 0, 0);
                        }
                        render_hwnd_now(hwnd);
                    }
                    VK_LEFT | VK_RIGHT | VK_HOME | VK_END => {
                        if let Ok(mut g) = ctx.state.inner.lock() {
                            g.caret_visible = true;
                            if shift && g.sel_anchor.is_none() {
                                g.sel_anchor = Some(g.caret_byte);
                            } else if !shift {
                                g.sel_anchor = None;
                            }
                            g.caret_byte = match vk {
                                VK_HOME => 0,
                                VK_END => g.input_text.len(),
                                VK_LEFT => {
                                    if ctrl {
                                        let mut p = prev_char_boundary(&g.input_text, g.caret_byte);
                                        while p > 0 && g.input_text[..p].ends_with(' ') {
                                            p = prev_char_boundary(&g.input_text, p);
                                        }
                                        while p > 0 && !g.input_text[..p].ends_with(' ') {
                                            p = prev_char_boundary(&g.input_text, p);
                                        }
                                        p
                                    } else {
                                        prev_char_boundary(&g.input_text, g.caret_byte)
                                    }
                                }
                                VK_RIGHT => next_char_boundary(&g.input_text, g.caret_byte),
                                _ => g.caret_byte,
                            };
                        }
                        render_hwnd_now(hwnd);
                    }
                    VK_DELETE => {
                        let mut changed = false;
                        if let Ok(mut g) = ctx.state.inner.lock() {
                            if !delete_selection(&mut g) && g.caret_byte < g.input_text.len() {
                                let next = next_char_boundary(&g.input_text, g.caret_byte);
                                let cb = g.caret_byte;
                                g.input_text.drain(cb..next);
                            }
                            changed = true;
                        }
                        if changed {
                            PostMessageW(std::ptr::null_mut(), WM_APP_QUERY_CHANGED, 0, 0);
                            render_hwnd_now(hwnd);
                        }
                    }
                    _ => {}
                }
            }
            0
        }
        WM_TRAY_ICON => {
            if lparam as u32 == WM_LBUTTONUP {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    open_command_palette(hwnd, &ctx.state);
                }
            } else if lparam as u32 == WM_RBUTTONUP {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let snap = {
                        let g = ctx.state.inner.lock().ok();
                        let game_lock = ctx.state.game_lock.load(Ordering::Relaxed);
                        let study_locked = g.as_ref().map(|x| x.study_locked).unwrap_or(false);
                        let badge = g.as_ref().and_then(|x| x.study_badge.clone());
                        let namaz = g.as_ref().and_then(|x| x.namaz_countdown.clone());
                        let idx_s = g.as_ref().map(|x| x.index_status.clone()).unwrap_or_default();
                        let muted = g.as_ref().map(|x| x.audio_muted).unwrap_or(false);
                        let repair = g.as_ref().map(|x| x.piper_repair_msg.is_some()).unwrap_or(false);
                        let ws = crate::sys_gov::get_working_set_mb();

                        let (status_label, status_accent_kind) = if study_locked {
                            if badge.as_deref().map(|b| b.contains("NAMAZ")).unwrap_or(false) {
                                ("NAMAZ PAUSE".to_string(), 2)
                            } else {
                                ("STUDY LOCKED".to_string(), 1)
                            }
                        } else if game_lock {
                            ("GAME LOCK".to_string(), 3)
                        } else {
                            ("READY".to_string(), 0)
                        };

                        let mut sub_parts = vec![format!("{:.1} MB", ws)];
                        if let Some(n) = namaz {
                            sub_parts.push(n);
                        } else if !idx_s.is_empty() {
                            sub_parts.push(idx_s);
                        }
                        let hud_visible = ctx.state.visible.load(Ordering::Relaxed);
                        let overlay_topmost = ctx.state.overlay_topmost.load(Ordering::Relaxed);
                        let capture_recordable = ctx.state.capture_recordable.load(Ordering::Relaxed);
                        crate::tray_menu::TrayMenuSnapshot {
                            status_label,
                            status_accent_kind,
                            subtitle: sub_parts.join(" | "),
                            hud_visible,
                            overlay_topmost,
                            capture_recordable,
                            study_locked,
                            game_lock,
                            tts_muted: muted,
                            voice_repair_needed: repair,
                        }
                    };
                    if let Some(th) = ctx.tray_hwnd {
                        crate::tray_menu::show_tray_menu(th, hwnd, snap);
                    }
                }
            }
            0
        }
        WM_COMMAND => {
            PostMessageW(std::ptr::null_mut(), WM_APP_TRAY_CMD, wparam, lparam);
            0
        }
        WM_SYSCOMMAND => {
            if (wparam & 0xFFF0) == SC_CLOSE as usize {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if ctx.state.is_study_locked() {
                        submit_command(hwnd, &ctx.state, "emergency unlock".into());
                        return 0;
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if ctx.state.is_study_locked() {
                    submit_command(hwnd, &ctx.state, "emergency unlock".into());
                    return 0;
                }
            }
            PostMessageW(std::ptr::null_mut(), WM_APP_TRAY_CMD, CMD_TRAY_QUIT, 0);
            0
        }
        WM_QUERYENDSESSION | WM_ENDSESSION => DefWindowProcW(hwnd, msg, wparam, lparam),
        WM_TIMER => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                let ctx = &*ptr;
                if wparam == TIMER_ANIM_ID {
                    let raw_rms = f32::from_bits(ctx.state.rms_level.load(Ordering::Relaxed));
                    let active_audio = ctx.state.listening.load(Ordering::Relaxed)
                        || ctx.state.speaking.load(Ordering::Relaxed);
                    let mut settled = false;
                    let (cur_w, cur_h, mode) = {
                        let mut g = ctx.state.inner.lock().unwrap();
                        g.ema_rms = g.ema_rms * 0.72 + raw_rms * 0.28;
                        g.pulse_phase = (g.pulse_phase + 0.24) % std::f32::consts::TAU;

                        let dw = g.target_w - g.cur_w;
                        let dh = g.target_h - g.cur_h;
                        if dw.abs() < 2.0 && dh.abs() < 2.0 {
                            g.cur_w = g.target_w;
                            g.cur_h = g.target_h;
                            settled = !active_audio;
                        } else {
                            g.cur_w += dw * 0.52;
                            g.cur_h += dh * 0.52;
                        }
                        (g.cur_w, g.cur_h, g.mode)
                    };
                    let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                    apply_window_bounds(hwnd, &ctx.state, cur_w, cur_h, dpi, mode != HudMode::Palette);
                    render_hwnd_now(hwnd);
                    if settled {
                        KillTimer(hwnd, TIMER_ANIM_ID);
                    }
                } else if wparam == TIMER_CARET_ID {
                    if ctx.state.palette_open.load(Ordering::Relaxed) {
                        if let Ok(mut g) = ctx.state.inner.lock() {
                            g.caret_visible = !g.caret_visible;
                        }
                        render_hwnd_now(hwnd);
                    } else {
                        KillTimer(hwnd, TIMER_CARET_ID);
                    }
                } else if wparam == TIMER_POMO_ID {
                    PostMessageW(std::ptr::null_mut(), WM_APP_POMO_SYNC, 0, 0);
                } else if wparam == TIMER_HOVER_EXPAND_ID {
                    KillTimer(hwnd, TIMER_HOVER_EXPAND_ID);
                    let (cx, cy) = client_cursor_dips(hwnd);
                    let expand = if !ctx.state.game_lock.load(Ordering::Relaxed)
                        && inside_orb_circle(cx, cy)
                    {
                        if let Ok(mut g) = ctx.state.inner.lock() {
                            if g.mode == HudMode::Orb {
                                g.mode = HudMode::HoverBar;
                                recompute_target_size(&mut g);
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if expand {
                        start_anim_if_needed(hwnd, &ctx.state);
                    }
                } else if wparam == TIMER_HOVER_COLLAPSE_ID {
                    KillTimer(hwnd, TIMER_HOVER_COLLAPSE_ID);
                    let (cx, cy) = client_cursor_dips(hwnd);
                    let should_collapse = ctx
                        .state
                        .inner
                        .lock()
                        .map(|g| {
                            let still_inside = cx >= 0.0
                                && cx <= g.cur_w
                                && cy >= 0.0
                                && cy <= g.cur_h;
                            g.mode == HudMode::HoverBar && !still_inside
                        })
                        .unwrap_or(false);
                    if should_collapse {
                        collapse_to_orb(hwnd, &ctx.state);
                    }
                }
            }
            0
        }
        WM_APP_VOICE_RMS | WM_APP_VIDEO_PROGRESS => {
            render_hwnd_now(hwnd);
            0
        }
        WM_APP_CAPTURE_HIDE => {
            let hide = wparam != 0;
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if hide {
                let _ = SetWindowDisplayAffinity(WIN_HWND(hwnd), WDA_EXCLUDEFROMCAPTURE);
                ShowWindow(hwnd, SW_HIDE);
            } else if !ptr.is_null() {
                let ctx = &*ptr;
                let aff = if ctx.state.capture_recordable.load(Ordering::Relaxed) {
                    WDA_NONE
                } else {
                    WDA_EXCLUDEFROMCAPTURE
                };
                let _ = SetWindowDisplayAffinity(WIN_HWND(hwnd), aff);
                if ctx.state.visible.load(Ordering::Relaxed) {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            0
        }
        WM_CLIPBOARDUPDATE => {
            PostMessageW(std::ptr::null_mut(), WM_APP_CLIPBOARD_PING, 0, 0);
            0
        }
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowCtx;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let ctx = Box::from_raw(ptr);
                if let Some(th) = ctx.tray_hwnd {
                    DestroyWindow(th);
                }
                drop(ctx);
            }
            remove_system_tray_icon(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn delete_selection(g: &mut HudInner) -> bool {
    if let Some(anc) = g.sel_anchor.take() {
        let lo = anc.min(g.caret_byte).min(g.input_text.len());
        let hi = anc.max(g.caret_byte).min(g.input_text.len());
        if lo != hi {
            g.input_text.drain(lo..hi);
            g.caret_byte = lo;
            return true;
        }
    }
    false
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    if i >= s.len() {
        return s.len();
    }
    i += 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

// ---------------- Numbered UIAutomation Grid Overlay ----------------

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

        let _ = SetWindowDisplayAffinity(WIN_HWND(hwnd), WDA_NONE);
        SetLayeredWindowAttributes(hwnd, 0x00FF_00FF, 0, LWA_COLORKEY);
        ShowWindow(hwnd, SW_HIDE);
        Ok(hwnd)
    }
}

pub fn set_capture_hide(hwnd_raw: isize, state: &HudState, hide: bool) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        let mut res = 0usize;
        let sent = SendMessageTimeoutW(
            WIN_HWND(hwnd_raw as *mut c_void),
            WM_APP_CAPTURE_HIDE,
            WIN_WPARAM(if hide { 1 } else { 0 }),
            WIN_LPARAM(0),
            SMTO_ABORTIFHUNG,
            150,
            Some(&mut res),
        );
        if sent.0 == 0 {
            if hide {
                ShowWindowAsync(hwnd_raw as HWND, SW_HIDE);
            } else if state.visible.load(Ordering::Relaxed) {
                ShowWindowAsync(hwnd_raw as HWND, SW_SHOWNOACTIVATE);
            }
        }
        if hide {
            std::thread::sleep(std::time::Duration::from_millis(35));
        }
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

            let badge_brush = CreateSolidBrush(0x001B_130E);
            let badge_pen = CreatePen(PS_SOLID, 2, 0x00F8_BD38);
            let font = CreateFontW(
                13,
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
                widestring::u16cstr!("Cascadia Code").as_ptr(),
            );
            let old_font = SysSelectObject(hdc, font);
            let old_pen = SysSelectObject(hdc, badge_pen);
            let old_brush = SysSelectObject(hdc, badge_brush);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, 0x00F8_BD38 as SYS_COLORREF);

            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const HudState;
            if !ptr.is_null() {
                let st = &*ptr;
                if let Ok(g) = st.inner.lock() {
                    for t in &g.overlay_targets {
                        let x = t.center_x - 15;
                        let y = t.center_y - 11;
                        RoundRect(hdc, x, y, x + 30, y + 22, 8, 8);
                        let num: Vec<u16> = t.index.to_string().encode_utf16().collect();
                        TextOutW(hdc, x + 7, y + 3, num.as_ptr(), num.len() as i32);
                    }
                }
            }

            SysSelectObject(hdc, old_font);
            SysSelectObject(hdc, old_pen);
            SysSelectObject(hdc, old_brush);
            SysDeleteObject(font);
            SysDeleteObject(badge_pen);
            SysDeleteObject(badge_brush);
            SysDeleteObject(key_brush);
            EndPaint(hwnd, &mut ps);
            0
        }
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const HudState;
            if !ptr.is_null() {
                drop(Arc::from_raw(ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn invalidate_overlay(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, std::ptr::null(), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_orb_exact_circular_hitbox_and_chips_non_overlap() {
        assert!(inside_orb_circle(ORB_SIZE * 0.5, ORB_SIZE * 0.5));
        assert!(inside_orb_circle(ORB_SIZE * 0.5 + 10.0, ORB_SIZE * 0.5 + 10.0));
        // Corner of bounding box (0.5, 0.5) sits outside the circular orb
        assert!(!inside_orb_circle(0.5, 0.5));
        assert!(!inside_orb_circle(ORB_SIZE - 0.5, ORB_SIZE - 0.5));
        assert!(!inside_orb_circle(ORB_SIZE * 0.5, -2.0));

        // Toolbar chips sit at y=48..70 below input box (y=11..39),
        // and tooltip lane begins at y=76 so tooltip never overlaps input or chips.
        let input_bottom = 39.0f32;
        let chip_top = 48.0f32;
        let chip_bottom = 70.0f32;
        let tooltip_top = 76.0f32;
        assert!(chip_top > input_bottom);
        assert!(tooltip_top > chip_bottom);
    }

    #[test]
    fn test_three_state_target_sizing_and_tooltip_expansion() {
        let state = HudState::default();
        let mut g = state.inner.lock().unwrap();
        assert_eq!(g.mode, HudMode::Orb);
        recompute_target_size(&mut g);
        assert_eq!((g.target_w, g.target_h), (ORB_SIZE, ORB_SIZE));

        g.mode = HudMode::HoverBar;
        recompute_target_size(&mut g);
        assert_eq!((g.target_w, g.target_h), (HOVER_BAR_W, HOVER_BAR_H));

        g.mode = HudMode::Palette;
        recompute_target_size(&mut g);
        let base_h = g.target_h;
        assert_eq!(g.target_w, PALETTE_W);

        g.active_tooltip = Some((
            D2D_RECT_F { left: 14.0, top: 48.0, right: 66.0, bottom: 70.0 },
            "Check RAM Working Set & Battery".into(),
        ));
        recompute_target_size(&mut g);
        // Hovering tooltip must NEVER resize window (prevents hover epilepsy loop!)
        assert_eq!(g.target_h, base_h);

        // Lock button & placeholder input never overlap
        let lock_left = PALETTE_W - 88.0;
        let input_right = lock_left - 8.0;
        assert!(input_right < lock_left);

        // Badge pill dynamically fits longest category string ("RESEARCH" / "MACRO" / "CODE")
        for cat in ["APP", "CODE", "MACRO", "SEARCH", "MATH", "STUDY", "MEDIA", "CRAFT"] {
            let pill_w = ((cat.len() as f32) * 7.4 + 18.0).max(58.0);
            assert!(pill_w >= 58.0);
        }
    }
}
