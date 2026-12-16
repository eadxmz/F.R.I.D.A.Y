use anyhow::Result;
use std::ffi::c_void;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND as WIN_HWND, POINT as WIN_POINT, SIZE as WIN_SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory1, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC as WIN_HDC,
};
use windows::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, ScreenToClient, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetWindowLongPtrW, KillTimer, PostMessageW,
    RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, SystemParametersInfoW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST,
    SPI_GETWORKAREA, SWP_SHOWWINDOW, SW_HIDE, WA_INACTIVE, WM_ACTIVATE, WM_CREATE, WM_DESTROY,
    WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONUP, WM_MOUSEMOVE, WM_TIMER, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::hud::{
    CMD_TRAY_DEV_MODE, CMD_TRAY_GAME_LOCK, CMD_TRAY_OPEN_EXPORTS, CMD_TRAY_PALETTE,
    CMD_TRAY_QUIT, CMD_TRAY_REPAIR_VOICE, CMD_TRAY_STUDY_MODE, CMD_TRAY_STUDY_STATS,
    CMD_TRAY_TOGGLE_HUD, CMD_TRAY_TOGGLE_OVERLAY, CMD_TRAY_TOGGLE_RECORDING, CMD_TRAY_TRIM_RAM,
    CMD_TRAY_VOICE_MUTE, CMD_TRAY_VOICE_TEST, WM_APP_TRAY_CMD,
};

const WM_MOUSELEAVE_TRAY: u32 = 0x02A3;
const TIMER_TRAY_FADE_ID: usize = 71;
const MENU_W: f32 = 288.0;

#[derive(Debug, Clone)]
pub struct TrayMenuSnapshot {
    pub status_label: String,
    pub status_accent_kind: u8, // 0=blue, 1=amber, 2=green, 3=purple
    pub subtitle: String,
    pub hud_visible: bool,
    pub overlay_topmost: bool,
    pub capture_recordable: bool,
    pub study_locked: bool,
    pub game_lock: bool,
    pub tts_muted: bool,
    pub voice_repair_needed: bool,
}

#[derive(Debug, Clone)]
enum MenuRowKind {
    Separator,
    Item {
        cmd_id: usize,
        glyph: u8, // 0=bolt, 1=orb, 2=lock, 3=book, 4=speaker, 5=mic, 6=chart, 7=folder, 8=ram, 9=power
        label: String,
        badge: Option<String>,
        badge_accent: u8, // 0=muted, 1=blue, 2=amber, 3=green, 4=red
        enabled: bool,
        disabled_tip: Option<String>,
    },
}

#[derive(Debug, Clone)]
struct RenderedRow {
    rect: D2D_RECT_F,
    cmd_id: Option<usize>,
    enabled: bool,
    disabled_tip: Option<String>,
}

struct TrayMenuCtx {
    _d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    d2d_dc: ID2D1DCRenderTarget,
    mem_dc: WIN_HDC,
    dib_bmp: HBITMAP,
    px_w: u32,
    px_h: u32,
    fmt_brand: IDWriteTextFormat,
    fmt_item: IDWriteTextFormat,
    fmt_sub: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    owner_hwnd: HWND,
    snapshot: TrayMenuSnapshot,
    items: Vec<MenuRowKind>,
    rendered_rows: Vec<RenderedRow>,
    hover_idx: Option<usize>,
    alpha: f32,
    total_h_dips: f32,
    tracking: bool,
}

impl Drop for TrayMenuCtx {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.dib_bmp);
        }
    }
}

pub fn create_tray_menu_window(owner_hwnd: HWND) -> Result<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let class_name = widestring::u16cstr!("FridayDirect2DTrayMenuV1");
        let wc = windows_sys::Win32::UI::WindowsAndMessaging::WNDCLASSEXW {
            cbSize: std::mem::size_of::<windows_sys::Win32::UI::WindowsAndMessaging::WNDCLASSEXW>()
                as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tray_wnd_proc),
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
        RegisterClassExW(&wc);

        let d2d_factory: ID2D1Factory1 =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

        let fmt_brand = mk_fmt(&dwrite_factory, "Cascadia Code", 12.5, true, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_item = mk_fmt(&dwrite_factory, "Cascadia Code", 12.0, false, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_sub = mk_fmt(&dwrite_factory, "Cascadia Code", 10.2, false, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_badge = mk_fmt(&dwrite_factory, "Cascadia Code", 9.8, true, DWRITE_TEXT_ALIGNMENT_CENTER)?;

        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let d2d_dc = d2d_factory.CreateDCRenderTarget(&props)?;
        let (mem_dc, dib_bmp) = create_dib(288, 360)?;

        let default_snap = TrayMenuSnapshot {
            status_label: "READY".into(),
            status_accent_kind: 0,
            subtitle: "Pure local offline engine".into(),
            hud_visible: true,
            overlay_topmost: true,
            capture_recordable: true,
            study_locked: false,
            game_lock: false,
            tts_muted: false,
            voice_repair_needed: false,
        };
        let ctx = Box::new(TrayMenuCtx {
            _d2d_factory: d2d_factory,
            dwrite_factory,
            d2d_dc,
            mem_dc,
            dib_bmp,
            px_w: 288,
            px_h: 360,
            fmt_brand,
            fmt_item,
            fmt_sub,
            fmt_badge,
            owner_hwnd,
            snapshot: default_snap,
            items: Vec::new(),
            rendered_rows: Vec::new(),
            hover_idx: None,
            alpha: 1.0,
            total_h_dips: 360.0,
            tracking: false,
        });

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class_name.as_ptr(),
            widestring::u16cstr!("F.R.I.D.A.Y. Tray Menu").as_ptr(),
            WS_POPUP,
            -2000,
            -2000,
            288,
            360,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            Box::into_raw(ctx) as *mut c_void,
        );
        if hwnd.is_null() {
            anyhow::bail!("CreateWindowExW failed for Tray Menu");
        }
        Ok(hwnd)
    }
}

pub fn show_tray_menu(tray_hwnd: HWND, hud_hwnd: HWND, snap: TrayMenuSnapshot) {
    unsafe {
        let ptr = GetWindowLongPtrW(tray_hwnd, GWLP_USERDATA) as *mut TrayMenuCtx;
        if ptr.is_null() {
            return;
        }
        let ctx = &mut *ptr;
        ctx.owner_hwnd = hud_hwnd;
        ctx.items = build_menu_rows(&snap);
        ctx.snapshot = snap;
        ctx.hover_idx = None;
        ctx.alpha = 0.25;
        ctx.total_h_dips = measure_total_height(&ctx.items);

        let dpi = GetDpiForWindow(hud_hwnd).max(96) as f32;
        let scale = dpi / 96.0;
        let px_w = (MENU_W * scale).round() as i32;
        let px_h = (ctx.total_h_dips * scale).round() as i32;

        // Anchor via Shell_NotifyIconGetRect -> fallback GetCursorPos, strictly clamped to work area
        let (anchor_rect, anchor_pt) = query_tray_anchor(hud_hwnd);
        let work_rect = monitor_work_area_for_point(anchor_pt);
        let (x, y) = compute_popup_pos(px_w, px_h, anchor_rect, anchor_pt, work_rect);

        ensure_dib_size(ctx, px_w.max(64) as u32, px_h.max(64) as u32);
        ctx.d2d_dc.SetDpi(dpi, dpi);

        SetWindowPos(
            tray_hwnd,
            HWND_TOPMOST,
            x,
            y,
            px_w,
            px_h,
            SWP_SHOWWINDOW,
        );
        SetForegroundWindow(tray_hwnd);
        render_tray_menu(tray_hwnd, ctx);
        SetTimer(tray_hwnd, TIMER_TRAY_FADE_ID, 15, None);
    }
}

pub fn hide_tray_menu(tray_hwnd: HWND) {
    unsafe {
        KillTimer(tray_hwnd, TIMER_TRAY_FADE_ID);
        ShowWindow(tray_hwnd, SW_HIDE);
    }
}

fn build_menu_rows(snap: &TrayMenuSnapshot) -> Vec<MenuRowKind> {
    let mut rows = vec![
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_PALETTE,
            glyph: 0,
            label: "Open Command Bar".into(),
            badge: Some("Alt+Space".into()),
            badge_accent: 1,
            enabled: true,
            disabled_tip: None,
        },
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_TOGGLE_HUD,
            glyph: 1,
            label: "Floating Orb Overlay".into(),
            badge: Some(if snap.hud_visible { "ON".into() } else { "OFF".into() }),
            badge_accent: if snap.hud_visible { 3 } else { 0 },
            enabled: true,
            disabled_tip: None,
        },
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_TOGGLE_OVERLAY,
            glyph: 1,
            label: "Always-On-Top Overlay".into(),
            badge: Some(if snap.overlay_topmost { "ON".into() } else { "OFF".into() }),
            badge_accent: if snap.overlay_topmost { 1 } else { 0 },
            enabled: true,
            disabled_tip: None,
        },
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_TOGGLE_RECORDING,
            glyph: 7,
            label: "Recordable UI (Capture)".into(),
            badge: Some(if snap.capture_recordable { "ON".into() } else { "HIDDEN".into() }),
            badge_accent: if snap.capture_recordable { 3 } else { 4 },
            enabled: true,
            disabled_tip: None,
        },
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_GAME_LOCK,
            glyph: 2,
            label: "Gaming Ghost Lock".into(),
            badge: Some(if snap.game_lock { "ON".into() } else { "OFF".into() }),
            badge_accent: if snap.game_lock { 3 } else { 0 },
            enabled: true,
            disabled_tip: None,
        },
        MenuRowKind::Separator,
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_STUDY_MODE,
            glyph: 3,
            label: "NEET Study Mode".into(),
            badge: Some(if snap.study_locked { "LOCKED".into() } else { "START".into() }),
            badge_accent: if snap.study_locked { 2 } else { 1 },
            enabled: true,
            disabled_tip: None,
        },
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_STUDY_STATS,
            glyph: 6,
            label: "Study Stats & Schedule".into(),
            badge: None,
            badge_accent: 0,
            enabled: true,
            disabled_tip: None,
        },
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_DEV_MODE,
            glyph: 0,
            label: "Activate Dev Workspace".into(),
            badge: None,
            badge_accent: 0,
            enabled: true,
            disabled_tip: None,
        },
        MenuRowKind::Separator,
        MenuRowKind::Item {
            cmd_id: CMD_TRAY_VOICE_MUTE,
            glyph: 4,
            label: if snap.tts_muted { "Unmute Voice TTS" } else { "Mute Voice TTS" }.into(),
            badge: Some(if snap.tts_muted { "MUTED".into() } else { "ACTIVE".into() }),
            badge_accent: if snap.tts_muted { 4 } else { 3 },
            enabled: true,
            disabled_tip: None,
        },
    ];

    if snap.voice_repair_needed {
        rows.push(MenuRowKind::Item {
            cmd_id: CMD_TRAY_REPAIR_VOICE,
            glyph: 5,
            label: "Repair Irish Neural Voice".into(),
            badge: Some("FIX".into()),
            badge_accent: 4,
            enabled: true,
            disabled_tip: None,
        });
    } else {
        rows.push(MenuRowKind::Item {
            cmd_id: CMD_TRAY_VOICE_TEST,
            glyph: 5,
            label: "Test Irish Female Voice".into(),
            badge: Some("JENNY".into()),
            badge_accent: 1,
            enabled: true,
            disabled_tip: None,
        });
    }

    rows.push(MenuRowKind::Item {
        cmd_id: CMD_TRAY_OPEN_EXPORTS,
        glyph: 7,
        label: "Open Exports Folder".into(),
        badge: None,
        badge_accent: 0,
        enabled: true,
        disabled_tip: None,
    });
    rows.push(MenuRowKind::Item {
        cmd_id: CMD_TRAY_TRIM_RAM,
        glyph: 8,
        label: "Trim Working Set RAM".into(),
        badge: None,
        badge_accent: 0,
        enabled: true,
        disabled_tip: None,
    });
    rows.push(MenuRowKind::Separator);
    rows.push(MenuRowKind::Item {
        cmd_id: CMD_TRAY_QUIT,
        glyph: 9,
        label: "Quit F.R.I.D.A.Y.".into(),
        badge: Some(if snap.study_locked { "LOCKED".into() } else { "EXIT".into() }),
        badge_accent: if snap.study_locked { 2 } else { 0 },
        enabled: !snap.study_locked,
        disabled_tip: snap.study_locked.then(|| {
            "Locked during active Study Mode — complete block or run emergency override".into()
        }),
    });
    rows
}

fn measure_total_height(rows: &[MenuRowKind]) -> f32 {
    let mut h = 58.0; // header block
    for r in rows {
        match r {
            MenuRowKind::Separator => h += 9.0,
            MenuRowKind::Item { .. } => h += 30.0,
        }
    }
    h + 12.0 // bottom footer/padding
}

pub fn compute_popup_pos(
    menu_px_w: i32,
    menu_px_h: i32,
    icon_rect: Option<RECT>,
    cursor_pt: POINT,
    work_area: RECT,
) -> (i32, i32) {
    let (anchor_cx, anchor_top, anchor_bot) = if let Some(rc) = icon_rect {
        ((rc.left + rc.right) / 2, rc.top, rc.bottom)
    } else {
        (cursor_pt.x, cursor_pt.y, cursor_pt.y)
    };

    let raw_x = anchor_cx - menu_px_w / 2;
    let raw_y = if anchor_top - menu_px_h - 8 >= work_area.top {
        anchor_top - menu_px_h - 8
    } else {
        anchor_bot + 8
    };

    let min_x = work_area.left + 8;
    let max_x = (work_area.right - menu_px_w - 8).max(min_x);
    let min_y = work_area.top + 8;
    let max_y = (work_area.bottom - menu_px_h - 8).max(min_y);

    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

unsafe fn query_tray_anchor(hud_hwnd: HWND) -> (Option<RECT>, POINT) {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let nii = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: WIN_HWND(hud_hwnd as *mut c_void),
        uID: 1,
        guidItem: windows::core::GUID::zeroed(),
    };
    if let Ok(r) = Shell_NotifyIconGetRect(&nii) {
        if r.right > r.left && r.bottom > r.top {
            let center = POINT {
                x: (r.left + r.right) / 2,
                y: (r.top + r.bottom) / 2,
            };
            return (
                Some(RECT {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                }),
                center,
            );
        }
    }
    (None, pt)
}

unsafe fn monitor_work_area_for_point(pt: POINT) -> RECT {
    let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    if !hmon.is_null() {
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            return mi.rcWork;
        }
    }
    let mut work: RECT = std::mem::zeroed();
    if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut _ as *mut c_void, 0) != 0 {
        return work;
    }
    RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    }
}

unsafe extern "system" fn tray_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                hide_tray_menu(hwnd);
            }
            0
        }
        WM_KILLFOCUS => {
            hide_tray_menu(hwnd);
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                hide_tray_menu(hwnd);
            }
            0
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuCtx;
            if !ptr.is_null() {
                let ctx = &mut *ptr;
                if !ctx.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    ctx.tracking = true;
                }
                let (x, y) = client_dips(hwnd);
                let next_hover = hit_row_index(&ctx.rendered_rows, x, y);
                if next_hover != ctx.hover_idx {
                    ctx.hover_idx = next_hover;
                    render_tray_menu(hwnd, ctx);
                }
            }
            0
        }
        WM_MOUSELEAVE_TRAY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuCtx;
            if !ptr.is_null() {
                let ctx = &mut *ptr;
                ctx.tracking = false;
                if ctx.hover_idx.take().is_some() {
                    render_tray_menu(hwnd, ctx);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuCtx;
            if !ptr.is_null() {
                let ctx = &mut *ptr;
                let (x, y) = client_dips(hwnd);
                if let Some(idx) = hit_row_index(&ctx.rendered_rows, x, y) {
                    if let Some(rr) = ctx.rendered_rows.get(idx).cloned() {
                        if rr.enabled {
                            if let Some(cmd_id) = rr.cmd_id {
                                hide_tray_menu(hwnd);
                                PostMessageW(std::ptr::null_mut(), WM_APP_TRAY_CMD, cmd_id, 0);
                            }
                        } else if let Some(tip) = rr.disabled_tip {
                            ctx.snapshot.subtitle = tip;
                            render_tray_menu(hwnd, ctx);
                        }
                    }
                }
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TRAY_FADE_ID {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuCtx;
                if !ptr.is_null() {
                    let ctx = &mut *ptr;
                    ctx.alpha = (ctx.alpha + 0.16).min(1.0);
                    render_tray_menu(hwnd, ctx);
                    if ctx.alpha >= 1.0 {
                        KillTimer(hwnd, TIMER_TRAY_FADE_ID);
                    }
                }
            }
            0
        }
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuCtx;
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn hit_row_index(rows: &[RenderedRow], x: f32, y: f32) -> Option<usize> {
    rows.iter()
        .position(|r| x >= r.rect.left && x <= r.rect.right && y >= r.rect.top && y <= r.rect.bottom)
}

unsafe fn client_dips(hwnd: HWND) -> (f32, f32) {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    ScreenToClient(hwnd, &mut pt);
    let dpi = GetDpiForWindow(hwnd).max(96) as f32;
    let scale = dpi / 96.0;
    (pt.x as f32 / scale, pt.y as f32 / scale)
}

unsafe fn ensure_dib_size(ctx: &mut TrayMenuCtx, w: u32, h: u32) {
    if ctx.px_w == w && ctx.px_h == h {
        return;
    }
    if let Ok((dc, bmp)) = create_dib(w, h) {
        let _ = DeleteObject(ctx.dib_bmp);
        ctx.mem_dc = dc;
        ctx.dib_bmp = bmp;
        ctx.px_w = w;
        ctx.px_h = h;
    }
}

unsafe fn render_tray_menu(hwnd: HWND, ctx: &mut TrayMenuCtx) {
    let rect = windows::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: ctx.px_w as i32,
        bottom: ctx.px_h as i32,
    };
    if ctx.d2d_dc.BindDC(ctx.mem_dc, &rect).is_err() {
        return;
    }
    let rt: ID2D1RenderTarget = match ctx.d2d_dc.cast() {
        Ok(r) => r,
        Err(_) => return,
    };

    rt.BeginDraw();
    rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

    let w = MENU_W;
    let h = ctx.total_h_dips;

    let bg = br(&rt, 0.055, 0.072, 0.105, 0.965);
    let border = br(&rt, 0.22, 0.30, 0.44, 0.62);
    let hdr_bg = br(&rt, 0.095, 0.125, 0.185, 0.92);
    let hover_bg = br(&rt, 0.145, 0.215, 0.33, 0.88);
    let sep_br = br(&rt, 0.24, 0.31, 0.42, 0.40);
    let text_br = br(&rt, 0.92, 0.95, 0.99, 1.0);
    let muted_br = br(&rt, 0.62, 0.70, 0.82, 0.92);
    let dis_br = br(&rt, 0.38, 0.43, 0.52, 0.72);
    let blue_br = br(&rt, 0.32, 0.66, 0.99, 1.0);
    let amber_br = br(&rt, 0.96, 0.68, 0.22, 1.0);
    let green_br = br(&rt, 0.24, 0.82, 0.56, 1.0);
    let red_br = br(&rt, 0.94, 0.36, 0.38, 1.0);
    let purple_br = br(&rt, 0.68, 0.50, 0.98, 1.0);

    let outer = D2D_RECT_F { left: 1.5, top: 1.5, right: w - 1.5, bottom: h - 1.5 };
    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: outer, radiusX: 12.0, radiusY: 12.0 }, &bg);
    rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: outer, radiusX: 12.0, radiusY: 12.0 }, &border, 1.1, None);

    // Header card
    let hdr_r = D2D_RECT_F { left: 8.0, top: 8.0, right: w - 8.0, bottom: 52.0 };
    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: hdr_r, radiusX: 8.0, radiusY: 8.0 }, &hdr_bg);

    let accent_hdr = match ctx.snapshot.status_accent_kind {
        1 => &amber_br,
        2 => &green_br,
        3 => &purple_br,
        _ => &blue_br,
    };
    rt.FillEllipse(
        &D2D1_ELLIPSE { point: D2D_POINT_2F { x: 22.0, y: 22.0 }, radiusX: 4.5, radiusY: 4.5 },
        accent_hdr,
    );
    draw_txt(&rt, &ctx.dwrite_factory, &ctx.fmt_brand, "F.R.I.D.A.Y.", D2D_RECT_F { left: 32.0, top: 11.0, right: 162.0, bottom: 32.0 }, &text_br);

    let badge_w = (ctx.snapshot.status_label.len() as f32 * 6.5 + 16.0).clamp(58.0, 114.0);
    let hdr_pill = D2D_RECT_F { left: w - badge_w - 14.0, top: 13.0, right: w - 14.0, bottom: 30.0 };
    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: hdr_pill, radiusX: 6.0, radiusY: 6.0 }, &hover_bg);
    draw_txt(&rt, &ctx.dwrite_factory, &ctx.fmt_badge, &ctx.snapshot.status_label, hdr_pill, accent_hdr);

    draw_txt(
        &rt,
        &ctx.dwrite_factory,
        &ctx.fmt_sub,
        &ctx.snapshot.subtitle,
        D2D_RECT_F { left: 16.0, top: 31.0, right: w - 16.0, bottom: 49.0 },
        &muted_br,
    );

    ctx.rendered_rows.clear();
    let mut y = 58.0;
    for row in &ctx.items {
        match row {
            MenuRowKind::Separator => {
                rt.DrawLine(
                    D2D_POINT_2F { x: 14.0, y: y + 4.5 },
                    D2D_POINT_2F { x: w - 14.0, y: y + 4.5 },
                    &sep_br,
                    1.0,
                    None,
                );
                y += 9.0;
            }
            MenuRowKind::Item {
                cmd_id,
                glyph,
                label,
                badge,
                badge_accent,
                enabled,
                disabled_tip,
            } => {
                let row_idx = ctx.rendered_rows.len();
                let r = D2D_RECT_F { left: 8.0, top: y, right: w - 8.0, bottom: y + 28.0 };
                let is_hover = ctx.hover_idx == Some(row_idx);
                if is_hover && *enabled {
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 7.0, radiusY: 7.0 }, &hover_bg);
                }

                let fg = if !enabled { &dis_br } else if is_hover { &text_br } else { &muted_br };
                draw_row_glyph(&rt, *glyph, r.left + 12.0, (r.top + r.bottom) * 0.5, if !enabled { &dis_br } else if is_hover { &blue_br } else { &muted_br });

                let right_lim = if badge.is_some() { w - 92.0 } else { w - 14.0 };
                draw_txt(
                    &rt,
                    &ctx.dwrite_factory,
                    &ctx.fmt_item,
                    label,
                    D2D_RECT_F { left: r.left + 26.0, top: r.top, right: right_lim, bottom: r.bottom },
                    if *enabled { &text_br } else { &dis_br },
                );

                if let Some(ref b) = badge {
                    let bw = (b.len() as f32 * 6.3 + 14.0).clamp(44.0, 78.0);
                    let br_rect = D2D_RECT_F { left: r.right - bw - 4.0, top: r.top + 5.0, right: r.right - 4.0, bottom: r.bottom - 5.0 };
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: br_rect, radiusX: 5.0, radiusY: 5.0 }, &hdr_bg);
                    let b_col = match badge_accent {
                        1 => &blue_br,
                        2 => &amber_br,
                        3 => &green_br,
                        4 => &red_br,
                        _ => fg,
                    };
                    draw_txt(&rt, &ctx.dwrite_factory, &ctx.fmt_badge, b, br_rect, b_col);
                }

                ctx.rendered_rows.push(RenderedRow {
                    rect: r,
                    cmd_id: Some(*cmd_id),
                    enabled: *enabled,
                    disabled_tip: disabled_tip.clone(),
                });
                y += 30.0;
            }
        }
    }

    // Check hovered disabled Quit tooltip inline at bottom
    if let Some(hi) = ctx.hover_idx {
        if let Some(rr) = ctx.rendered_rows.get(hi) {
            if !rr.enabled {
                if let Some(ref tip) = rr.disabled_tip {
                    draw_txt(
                        &rt,
                        &ctx.dwrite_factory,
                        &ctx.fmt_sub,
                        tip,
                        D2D_RECT_F { left: 12.0, top: h - 14.0, right: w - 12.0, bottom: h - 2.0 },
                        &amber_br,
                    );
                }
            }
        }
    }

    let _ = rt.EndDraw(None, None);

    let alpha_u8 = (ctx.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let dst_size = WIN_SIZE { cx: ctx.px_w as i32, cy: ctx.px_h as i32 };
    let src_pt = WIN_POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha_u8,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(
        WIN_HWND(hwnd as *mut c_void),
        WIN_HDC(std::ptr::null_mut()),
        None,
        Some(&dst_size),
        ctx.mem_dc,
        Some(&src_pt),
        windows::Win32::Foundation::COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );
}

unsafe fn draw_row_glyph(rt: &ID2D1RenderTarget, kind: u8, cx: f32, cy: f32, brush: &ID2D1SolidColorBrush) {
    match kind {
        1 => {
            rt.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 4.5, radiusY: 4.5 }, brush, 1.4, None);
        }
        2 | 9 => {
            let r = D2D_RECT_F { left: cx - 4.0, top: cy - 1.5, right: cx + 4.0, bottom: cy + 4.5 };
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 1.2, radiusY: 1.2 }, brush, 1.2, None);
            rt.DrawLine(D2D_POINT_2F { x: cx - 2.0, y: cy - 4.0 }, D2D_POINT_2F { x: cx + 2.0, y: cy - 4.0 }, brush, 1.2, None);
        }
        3 => {
            let r = D2D_RECT_F { left: cx - 4.0, top: cy - 4.5, right: cx + 4.0, bottom: cy + 4.5 };
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 1.0, radiusY: 1.0 }, brush, 1.2, None);
        }
        4 | 5 => {
            rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx - 1.5, y: cy }, radiusX: 2.2, radiusY: 2.2 }, brush);
            rt.DrawLine(D2D_POINT_2F { x: cx + 2.5, y: cy - 3.5 }, D2D_POINT_2F { x: cx + 2.5, y: cy + 3.5 }, brush, 1.2, None);
        }
        7 => {
            let r = D2D_RECT_F { left: cx - 4.5, top: cy - 3.0, right: cx + 4.5, bottom: cy + 3.5 };
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 1.0, radiusY: 1.0 }, brush, 1.2, None);
        }
        _ => {
            rt.DrawLine(D2D_POINT_2F { x: cx - 3.5, y: cy }, D2D_POINT_2F { x: cx + 3.5, y: cy }, brush, 1.4, None);
            rt.DrawLine(D2D_POINT_2F { x: cx, y: cy - 3.5 }, D2D_POINT_2F { x: cx, y: cy + 3.5 }, brush, 1.4, None);
        }
    }
}

unsafe fn br(rt: &ID2D1RenderTarget, r: f32, g: f32, b: f32, a: f32) -> ID2D1SolidColorBrush {
    rt.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None).unwrap()
}

unsafe fn draw_txt(
    rt: &ID2D1RenderTarget,
    dw: &IDWriteFactory,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let w16: Vec<u16> = text.encode_utf16().collect();
    let max_w = (rect.right - rect.left).max(1.0);
    let max_h = (rect.bottom - rect.top).max(1.0);
    if let Ok(layout) = dw.CreateTextLayout(&w16, fmt, max_w, max_h) {
        rt.DrawTextLayout(
            D2D_POINT_2F { x: rect.left, y: rect.top },
            &layout,
            brush,
            Default::default(),
        );
    }
}

unsafe fn mk_fmt(
    dw: &IDWriteFactory,
    font: &str,
    size: f32,
    bold: bool,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    let w_font: Vec<u16> = font.encode_utf16().chain(std::iter::once(0)).collect();
    let w_loc: Vec<u16> = "en-us".encode_utf16().chain(std::iter::once(0)).collect();
    let fmt = dw.CreateTextFormat(
        PCWSTR(w_font.as_ptr()),
        None,
        if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL },
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        PCWSTR(w_loc.as_ptr()),
    )?;
    fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    fmt.SetTextAlignment(align)?;
    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    let _ = fmt.SetTrimming(
        &DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        },
        None,
    );
    Ok(fmt)
}

unsafe fn create_dib(w: u32, h: u32) -> Result<(WIN_HDC, HBITMAP)> {
    let dc = CreateCompatibleDC(WIN_HDC(std::ptr::null_mut()));
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
    SelectObject(dc, bmp);
    Ok((dc, bmp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tray_popup_workarea_clamping_and_quit_lock() {
        let work = RECT { left: 0, top: 0, right: 1366, bottom: 720 };
        let icon = Some(RECT { left: 1300, top: 722, right: 1324, bottom: 768 });
        let (x, y) = compute_popup_pos(288, 360, icon, POINT { x: 1312, y: 740 }, work);
        assert!(x >= 8 && x + 288 <= work.right - 8);
        assert!(y >= 8 && y + 360 <= work.bottom - 8);

        // Top taskbar case
        let top_icon = Some(RECT { left: 1200, top: 0, right: 1224, bottom: 40 });
        let (tx, ty) = compute_popup_pos(288, 360, top_icon, POINT { x: 1212, y: 20 }, RECT { left: 0, top: 44, right: 1920, bottom: 1080 });
        assert!(tx >= 8 && ty >= 48);

        // Verify Quit disabled when Study Mode locked & overlay toggles exist cleanly
        let locked_rows = build_menu_rows(&TrayMenuSnapshot {
            status_label: "STUDY LOCKED".into(),
            status_accent_kind: 1,
            subtitle: "Physics | 14m".into(),
            hud_visible: true,
            overlay_topmost: false,
            capture_recordable: true,
            study_locked: true,
            game_lock: false,
            tts_muted: false,
            voice_repair_needed: false,
        });
        let overlay_badge = locked_rows.iter().find_map(|r| match r {
            MenuRowKind::Item { cmd_id, badge, .. } if *cmd_id == CMD_TRAY_TOGGLE_OVERLAY => badge.clone(),
            _ => None,
        });
        assert_eq!(overlay_badge.as_deref(), Some("OFF"));
        let rec_badge = locked_rows.iter().find_map(|r| match r {
            MenuRowKind::Item { cmd_id, badge, .. } if *cmd_id == CMD_TRAY_TOGGLE_RECORDING => badge.clone(),
            _ => None,
        });
        assert_eq!(rec_badge.as_deref(), Some("ON"));
        let quit_row = locked_rows
            .iter()
            .find_map(|r| match r {
                MenuRowKind::Item { cmd_id, enabled, disabled_tip, .. } if *cmd_id == CMD_TRAY_QUIT => Some((*enabled, disabled_tip.clone())),
                _ => None,
            })
            .unwrap();
        assert!(!quit_row.0);
        assert!(quit_row.1.unwrap().contains("Locked during active Study Mode"));
    }
}
