use anyhow::{bail, Context, Result};
use windows::Win32::Foundation::{BOOL, HWND as WIN_HWND, LPARAM as WIN_LPARAM, POINT, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowTextW, IsWindowVisible, PostMessageW,
    SetForegroundWindow, SetWindowPos, ShowWindow, SystemParametersInfoW, HWND_TOP,
    SPI_GETWORKAREA, SWP_SHOWWINDOW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CLOSE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
};

#[derive(Debug, Clone)]
pub struct UiElementTarget {
    pub index: usize,
    pub name: String,
    pub center_x: i32,
    pub center_y: i32,
}

fn norm_coords(x: i32, y: i32) -> (i32, i32) {
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1);
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1);
    let nx = ((x as i64 * 65535) / screen_w as i64) as i32;
    let ny = ((y as i64 * 65535) / screen_h as i64) as i32;
    (nx, ny)
}

fn mouse_event(dx: i32, dy: i32, mouse_data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub fn click_at(x: i32, y: i32, right_click: bool, double_click: bool) -> Result<()> {
    let (nx, ny) = norm_coords(x, y);
    let (down, up) = if right_click {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };

    let mut events = vec![
        mouse_event(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE),
        mouse_event(0, 0, 0, down),
        mouse_event(0, 0, 0, up),
    ];
    if double_click {
        events.push(mouse_event(0, 0, 0, down));
        events.push(mouse_event(0, 0, 0, up));
    }

    let sent = unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent != events.len() as u32 {
        bail!("SendInput mouse click partially blocked (UIPI)");
    }
    Ok(())
}

pub fn drag_and_drop(from_x: i32, from_y: i32, to_x: i32, to_y: i32) -> Result<()> {
    let (nx1, ny1) = norm_coords(from_x, from_y);
    let (nx2, ny2) = norm_coords(to_x, to_y);
    let events = [
        mouse_event(nx1, ny1, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE),
        mouse_event(0, 0, 0, MOUSEEVENTF_LEFTDOWN),
        mouse_event(nx2, ny2, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE),
        mouse_event(0, 0, 0, MOUSEEVENTF_LEFTUP),
    ];
    unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
    Ok(())
}

pub fn scroll_vertical(notches: i32) -> Result<()> {
    let delta = (notches * 120) as u32;
    let ev = mouse_event(0, 0, delta, MOUSEEVENTF_WHEEL);
    unsafe {
        SendInput(1, &ev, std::mem::size_of::<INPUT>() as i32);
    }
    Ok(())
}

pub fn type_unicode_text(text: &str) -> Result<()> {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let mut inputs = Vec::with_capacity(utf16.len() * 2);

    for code in utf16 {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: code,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: code,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }

    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent != inputs.len() as u32 {
        bail!("SendInput Unicode typing failed");
    }
    Ok(())
}

pub fn send_shortcut(vk_codes: &[u16]) -> Result<()> {
    let mut inputs = Vec::with_capacity(vk_codes.len() * 2);
    for &vk in vk_codes {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    for &vk in vk_codes.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
    Ok(())
}

pub fn find_uia_targets(query: &str) -> Result<Vec<UiElementTarget>> {
    let query_lower = query.trim().to_lowercase();
    let mut results = Vec::new();

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .context("Failed to instantiate IUIAutomation COM interface")?;

        let fg = GetForegroundWindow();
        if !fg.is_invalid() {
            if let Ok(root) = automation.ElementFromHandle(fg) {
                if let Ok(cond) = automation.CreateTrueCondition() {
                    if let Ok(array) = root.FindAll(TreeScope_Descendants, &cond) {
                        let count = array.Length().unwrap_or(0).min(200);
                        for i in 0..count {
                            if let Ok(el) = array.GetElement(i) {
                                let name = el
                                    .CurrentName()
                                    .map(|b| b.to_string())
                                    .unwrap_or_default();
                                if name.is_empty() {
                                    continue;
                                }
                                if query_lower.is_empty()
                                    || name.to_lowercase().contains(&query_lower)
                                {
                                    let mut pt = POINT::default();
                                    if let Ok(got_pt) = el.GetClickablePoint(&mut pt) {
                                        if got_pt.as_bool() {
                                            results.push(UiElementTarget {
                                                index: results.len() + 1,
                                                name,
                                                center_x: pt.x,
                                                center_y: pt.y,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        CoUninitialize();
    }

    Ok(results)
}

pub fn manage_window_by_title(partial_title: &str, action: &str) -> Result<String> {
    let target_lower = partial_title.to_lowercase();
    let mut found_hwnd: Option<WIN_HWND> = None;

    struct SearchCtx<'a> {
        needle: &'a str,
        found: &'a mut Option<WIN_HWND>,
    }

    unsafe extern "system" fn enum_cb(hwnd: WIN_HWND, lparam: WIN_LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut SearchCtx);
        if IsWindowVisible(hwnd).as_bool() {
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
                if title.contains(ctx.needle) && !title.contains("f.r.i.d.a.y.") {
                    *ctx.found = Some(hwnd);
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }

    let mut ctx = SearchCtx {
        needle: &target_lower,
        found: &mut found_hwnd,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), WIN_LPARAM(&mut ctx as *mut _ as isize));
    }

    let hwnd = found_hwnd
        .with_context(|| format!("No visible window matching '{}'", partial_title))?;

    let mut work = RECT::default();
    unsafe {
        let ok = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if ok.is_err() {
            work.right = GetSystemMetrics(SM_CXSCREEN);
            work.bottom = GetSystemMetrics(SM_CYSCREEN) - 44;
        }
    }
    let work_w = work.right - work.left;
    let work_h = work.bottom - work.top;

    unsafe {
        match action {
            "focus" => {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            "minimize" => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            "maximize" => {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
            "snap_left" => {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetWindowPos(hwnd, HWND_TOP, work.left, work.top, work_w / 2, work_h, SWP_SHOWWINDOW);
            }
            "snap_right" => {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    work.left + work_w / 2,
                    work.top,
                    work_w / 2,
                    work_h,
                    SWP_SHOWWINDOW,
                );
            }
            "close" => {
                let _ = PostMessageW(hwnd, WM_CLOSE, windows::Win32::Foundation::WPARAM(0), WIN_LPARAM(0));
            }
            _ => bail!("Unknown window action: {}", action),
        }
    }

    Ok(format!("Window '{}' -> {}", partial_title, action))
}
