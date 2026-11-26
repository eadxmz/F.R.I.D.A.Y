#![windows_subsystem = "windows"]

mod coach;
mod gui_auto;
mod hud;
mod launcher;
mod router;
mod sys_gov;
mod vision_ocr;
mod voice;

use anyhow::Result;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use windows::Win32::Foundation::RECT as WIN_RECT;
use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
use windows_sys::Win32::UI::HiDpi::SetProcessDPIAware;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, GetSystemMetrics, PostQuitMessage, ShowWindow,
    TranslateMessage, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, WM_COMMAND,
    WM_HOTKEY, WM_TIMER,
};

fn main() -> Result<()> {
    // 1. DPI awareness + Single-Instance Guard
    unsafe {
        SetProcessDPIAware();
    }
    let _instance_guard = sys_gov::SingleInstanceGuard::acquire("Global\\FRIDAY_LOCAL_CORE_V3")?;

    // 2. Initialize Acrylic HUD Command Bar, Numbered Overlay Grid & Offline Engines
    let hud_state = Arc::new(hud::HudState::default());
    let hud_hwnd = hud::create_hud_window(hud_state.clone())?;
    let overlay_hwnd = hud::create_numbered_overlay(hud_state.clone())?;

    let mut launcher = launcher::UniversalLauncher::new(&[]);
    let memory = coach::MemoryStore::open(&PathBuf::from("friday_memory.db"))?;
    let vault = coach::ZstdKnowledgeVault::load_or_seed(&PathBuf::from("assets/vault.zst"))?;
    let mut pomodoro = coach::PomodoroEngine::new();
    let _sandbox = sys_gov::SafetySandbox::new(vec![PathBuf::from(".")])?;

    let tts = voice::LocalTtsEngine::new(hud_state.speaking.clone()).ok();
    let mut overlay_visible = false;
    let mut last_clip = String::new();

    // 3. Flush startup allocations immediately -> target < 10 MB idle working set
    sys_gov::trim_working_set();

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe {
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            match msg.message {
                WM_TIMER => {
                    let (countdown, nudge) = pomodoro.tick();
                    hud_state.set_timer(countdown);
                    if let Some(alert) = nudge {
                        hud_state.set_status(&alert);
                        if let Some(ref engine) = tts {
                            let _ = engine.speak(&alert);
                        }
                    }

                    // Lightweight clipboard ring sampler (text < 4 KB only)
                    if let Ok(clip) = vision_ocr::read_clipboard_text() {
                        let trimmed = clip.trim();
                        if !trimmed.is_empty() && trimmed.len() <= 4096 && trimmed != last_clip {
                            last_clip = trimmed.to_string();
                            hud_state.push_clipboard(trimmed.to_string());
                        }
                    }
                }
                hud::WM_EXEC_COMMAND => {
                    if let Some(cmd_text) = hud_state.take_pending_command() {
                        if !cmd_text.trim().is_empty() {
                            let mut ctx = router::CommandContext {
                                launcher: &mut launcher,
                                vault: &vault,
                                memory: &memory,
                                pomodoro: &mut pomodoro,
                                hud_state: &hud_state,
                                tts: tts.as_ref(),
                            };
                            match router::execute_command(&cmd_text, &mut ctx) {
                                Ok(res) => {
                                    hud_state.set_status(&res);
                                    if let Some(ref engine) = tts {
                                        if res.len() <= 140 {
                                            let _ = engine.speak(&res);
                                        }
                                    }
                                }
                                Err(err) => {
                                    hud_state.set_status(format!("Error: {}", err));
                                }
                            }
                            sys_gov::trim_working_set();
                        }
                    }
                }
                WM_COMMAND => match msg.wParam & 0xFFFF {
                    hud::CMD_TRAY_PALETTE => hud::open_command_palette(hud_hwnd, &hud_state),
                    hud::CMD_TRAY_TOGGLE_HUD => hud::toggle_hud_visibility(hud_hwnd, &hud_state),
                    hud::CMD_TRAY_STUDY_MODE => {
                        let mut ctx = router::CommandContext {
                            launcher: &mut launcher,
                            vault: &vault,
                            memory: &memory,
                            pomodoro: &mut pomodoro,
                            hud_state: &hud_state,
                            tts: tts.as_ref(),
                        };
                        if let Ok(res) = router::execute_command("study mode", &mut ctx) {
                            hud_state.set_status(&res);
                            if let Some(ref engine) = tts {
                                let _ = engine.speak(&res);
                            }
                        }
                        sys_gov::trim_working_set();
                    }
                    hud::CMD_TRAY_DEV_MODE => {
                        let mut ctx = router::CommandContext {
                            launcher: &mut launcher,
                            vault: &vault,
                            memory: &memory,
                            pomodoro: &mut pomodoro,
                            hud_state: &hud_state,
                            tts: tts.as_ref(),
                        };
                        if let Ok(res) = router::execute_command("dev mode", &mut ctx) {
                            hud_state.set_status(&res);
                        }
                        sys_gov::trim_working_set();
                    }
                    hud::CMD_TRAY_TRIM_RAM => {
                        sys_gov::trim_working_set();
                        hud_state.set_status("RAM Working-Set Trimmed");
                    }
                    hud::CMD_TRAY_QUIT => {
                        hud::remove_system_tray_icon(hud_hwnd);
                        PostQuitMessage(0);
                    }
                    _ => {}
                },
                WM_HOTKEY => match msg.wParam as i32 {
                    hud::HOTKEY_PALETTE_ID => {
                        // Alt+Space -> Toggle interactive Command Palette bar
                        hud::toggle_command_palette(hud_hwnd, &hud_state);
                    }
                    hud::HOTKEY_PTT_ID => {
                        // Ctrl+Space -> Barge-in stop active TTS + toggle listening state
                        if let Some(ref engine) = tts {
                            engine.stop();
                        }
                        let now_listening = !hud_state.listening.load(Ordering::Relaxed);
                        hud_state.listening.store(now_listening, Ordering::Relaxed);
                        hud_state.visible.store(true, Ordering::Relaxed);
                        ShowWindow(hud_hwnd, SW_SHOWNOACTIVATE);
                        hud_state.set_status(if now_listening {
                            "LISTENING (LOCAL)..."
                        } else {
                            "F.R.I.D.A.Y. // READY (Alt+Space)"
                        });
                        if !now_listening {
                            sys_gov::trim_working_set();
                        }
                    }
                    hud::HOTKEY_SNIP_ID => {
                        // Alt+Shift+S -> Zero-copy DXGI capture -> offline WinRT OCR -> clipboard
                        let w = GetSystemMetrics(SM_CXSCREEN);
                        let h = GetSystemMetrics(SM_CYSCREEN);
                        let rect = WIN_RECT {
                            left: 0,
                            top: 0,
                            right: w,
                            bottom: h,
                        };
                        if let Ok((bgra, cw, ch)) = vision_ocr::capture_dxgi_region(rect) {
                            if let Ok(text) = vision_ocr::ocr_bgra_buffer(&bgra, cw, ch) {
                                let _ = vision_ocr::write_clipboard_text(&text);
                                hud_state.set_status("Screen OCR copied to clipboard");
                            }
                        }
                        sys_gov::trim_working_set();
                    }
                    hud::HOTKEY_OCR_ERR_ID => {
                        // Alt+Shift+E -> Diagnose clipboard or DXGI screen traceback offline
                        let clip = vision_ocr::read_clipboard_text().unwrap_or_default();
                        let diag_text = if !clip.trim().is_empty() {
                            clip
                        } else {
                            let rect = WIN_RECT {
                                left: 0,
                                top: 0,
                                right: GetSystemMetrics(SM_CXSCREEN),
                                bottom: GetSystemMetrics(SM_CYSCREEN),
                            };
                            vision_ocr::capture_dxgi_region(rect)
                                .and_then(|(b, w, h)| vision_ocr::ocr_bgra_buffer(&b, w, h))
                                .unwrap_or_default()
                        };

                        if let Some(fix) = vision_ocr::diagnose_offline_traceback(&diag_text) {
                            let _ = vision_ocr::write_clipboard_text(fix);
                            hud_state.set_status("Fix copied to clipboard");
                            if let Some(ref engine) = tts {
                                let _ = engine.speak(fix);
                            }
                        } else {
                            hud_state.set_status("No known error matched");
                        }
                        sys_gov::trim_working_set();
                    }
                    hud::HOTKEY_GRID_ID => {
                        // Alt+Shift+N -> Toggle numbered UIAutomation element overlay
                        overlay_visible = !overlay_visible;
                        if overlay_visible {
                            if let Ok(targets) = gui_auto::find_uia_targets("") {
                                if let Ok(mut guard) = hud_state.overlay_targets.lock() {
                                    *guard = targets;
                                }
                            }
                            ShowWindow(overlay_hwnd, SW_SHOWNOACTIVATE);
                            InvalidateRect(overlay_hwnd, std::ptr::null(), 1);
                            hud_state.set_status("Grid active: type 'click <N>'");
                        } else {
                            ShowWindow(overlay_hwnd, SW_HIDE);
                            if let Ok(mut guard) = hud_state.overlay_targets.lock() {
                                guard.clear();
                            }
                            hud_state.set_status("F.R.I.D.A.Y. // READY (Alt+Space)");
                            sys_gov::trim_working_set();
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    Ok(())
}
