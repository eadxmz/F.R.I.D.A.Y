#![windows_subsystem = "windows"]

mod coach;
mod code_assist;
mod gui_auto;
mod hud;
mod launcher;
mod nlu;
mod observer;
mod paths;
mod private_search;
mod router;
mod solver;
mod sys_gov;
mod video_editor;
mod vision_ocr;
mod voice;

use anyhow::Result;
use chrono::Local;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use windows::Win32::Foundation::RECT as WIN_RECT;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, GetSystemMetrics, PostMessageW, PostQuitMessage,
    SetProcessDPIAware, ShowWindow, TranslateMessage, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_COMMAND, WM_HOTKEY,
};

enum WorkerJob {
    ExecCommand(String),
    RankQuery(String),
    ScreenOcr,
    DiagnoseError,
    ForegroundSwitch(observer::ForegroundSwitchEvent),
    ClipboardUpdated(String),
    PomodoroTick,
    Shutdown,
}

#[derive(Default)]
struct UiInbox {
    ranked_matches: Option<Vec<launcher::LaunchMatch>>,
    command_outcome: Option<router::CommandOutcome>,
    voice_error: Option<String>,
    pomo_active: Option<bool>,
}

fn main() {
    if let Err(err) = run() {
        let msg = format!("F.R.I.D.A.Y. startup error: {:#}\n", err);
        let _ = std::fs::write(std::env::temp_dir().join("friday_startup_error.log"), &msg);
        eprintln!("{}", msg);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    // 1. COM Apartment + Per-Monitor DPI v2 awareness + Single-Instance Guard
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_err() {
            SetProcessDPIAware();
        }
    }
    let _instance_guard = sys_gov::SingleInstanceGuard::acquire("Global\\FRIDAY_LOCAL_CORE_V3")?;
    let app_paths = paths::AppPaths::resolve();

    // 2. Initialize Direct2D/DirectComposition HUD, Overlay Grid & Offline Engines
    let hud_state = Arc::new(hud::HudState::default());
    let hud_hwnd = hud::create_hud_window(hud_state.clone())?;
    let overlay_hwnd = hud::create_numbered_overlay(hud_state.clone())?;

    let launcher = launcher::UniversalLauncher::new(&[]);
    let grammar_terms = launcher.grammar_terms();
    let memory = coach::MemoryStore::open(&app_paths.db_path)?;
    let vault = coach::ZstdKnowledgeVault::load_or_seed(&app_paths.vault_path)?;
    memory.sync_vault_fts(vault.cards());
    let pomodoro = coach::PomodoroEngine::new();
    let sandbox = sys_gov::SafetySandbox::new(vec![
        app_paths.data_dir.clone(),
        app_paths.exe_dir.clone(),
        std::path::PathBuf::from("."),
    ])?;

    let tts = voice::LocalTtsEngine::new(&app_paths, hud_state.speaking.clone())
        .ok()
        .map(Arc::new);
    let voice_in = voice::VoiceInputController::new(grammar_terms);

    let (_obs_guard, obs_rx) = observer::ForegroundObserver::install(hud_hwnd);
    let ui_inbox = Arc::new(Mutex::new(UiInbox::default()));

    // 3. Dedicated Background Worker Thread (keeps UI strictly 60 FPS, zero blocking!)
    let (worker_tx, worker_rx) = mpsc::channel::<WorkerJob>();
    {
        let hud_state_w = hud_state.clone();
        let inbox_w = ui_inbox.clone();
        let tts_w = tts.clone();
        let hud_hwnd_raw = hud_hwnd as isize;

        let mut core = router::AssistantCore {
            paths: app_paths.clone(),
            launcher,
            vault,
            memory,
            pomodoro,
            sandbox,
            tts: tts_w.clone(),
            searxng_url: None,
            last_failed_query: None,
            active_quiz_card_id: None,
            pending_video_plan: None,
            clipboard_recent: None,
            hud_state: hud_state_w.clone(),
        };

        thread::Builder::new()
            .name("friday-worker".into())
            .spawn(move || {
                let mut last_fg: Option<(String, i64)> = None;

                while let Ok(job) = worker_rx.recv() {
                    match job {
                        WorkerJob::Shutdown => break,
                        WorkerJob::RankQuery(q) => {
                            let matches = core.launcher.rank_matches(&q, Some(&core.memory), 6);
                            if let Ok(mut box_g) = inbox_w.lock() {
                                box_g.ranked_matches = Some(matches);
                            }
                            unsafe {
                                PostMessageW(std::ptr::null_mut(), hud::WM_APP_RESULT_READY, 0, 0);
                            }
                        }
                        WorkerJob::ExecCommand(cmd_text) => {
                            let progress_cb = |pct: f32, msg: String| {
                                if let Ok(mut g) = hud_state_w.inner.lock() {
                                    g.video_progress = Some((pct, msg));
                                }
                                unsafe {
                                    PostMessageW(
                                        hud_hwnd_raw as windows_sys::Win32::Foundation::HWND,
                                        hud::WM_APP_VIDEO_PROGRESS,
                                        0,
                                        0,
                                    );
                                }
                            };
                            let outcome = match core.execute_command(&cmd_text, &progress_cb) {
                                Ok(out) => {
                                    if let Some(ref spoken) = out.spoken_text {
                                        if let Some(ref engine) = tts_w {
                                            let _ = engine.speak(spoken);
                                        }
                                    }
                                    out
                                }
                                Err(err) => {
                                    router::CommandOutcome::simple(format!("Error: {}", err))
                                }
                            };
                            let pomo_on = core.pomodoro.is_active();
                            if let Ok(mut box_g) = inbox_w.lock() {
                                box_g.command_outcome = Some(outcome);
                                box_g.pomo_active = Some(pomo_on);
                            }
                            unsafe {
                                PostMessageW(std::ptr::null_mut(), hud::WM_APP_RESULT_READY, 0, 0);
                            }
                            sys_gov::trim_working_set();
                        }
                        WorkerJob::ScreenOcr => {
                            let outcome = unsafe {
                                let rect = WIN_RECT {
                                    left: 0,
                                    top: 0,
                                    right: GetSystemMetrics(SM_CXSCREEN),
                                    bottom: GetSystemMetrics(SM_CYSCREEN),
                                };
                                match vision_ocr::capture_dxgi_region(rect)
                                    .and_then(|(b, w, h)| vision_ocr::ocr_bgra_buffer(&b, w, h))
                                {
                                    Ok(text) if !text.trim().is_empty() => {
                                        let _ = vision_ocr::write_clipboard_text(&text);
                                        let lines = text
                                            .lines()
                                            .take(14)
                                            .map(|l| router::DrawerLine {
                                                tag: "OCR".into(),
                                                text: l.to_string(),
                                                action_cmd: None,
                                            })
                                            .collect();
                                        router::CommandOutcome {
                                            status_line: "Screen OCR copied to clipboard".into(),
                                            spoken_text: Some("Screen text copied.".into()),
                                            drawer_title: Some("Offline DXGI + WinRT OCR".into()),
                                            drawer_lines: lines,
                                            copy_payload: Some(text),
                                            workflow_suggestion: None,
                                        }
                                    }
                                    Ok(_) => router::CommandOutcome::simple("No text detected on screen."),
                                    Err(e) => router::CommandOutcome::simple(format!("OCR failed: {}", e)),
                                }
                            };
                            if let Ok(mut box_g) = inbox_w.lock() {
                                box_g.command_outcome = Some(outcome);
                            }
                            unsafe {
                                PostMessageW(std::ptr::null_mut(), hud::WM_APP_RESULT_READY, 0, 0);
                            }
                            sys_gov::trim_working_set();
                        }
                        WorkerJob::DiagnoseError => {
                            let clip = vision_ocr::read_clipboard_text().unwrap_or_default();
                            let diag_text = if !clip.trim().is_empty() {
                                clip
                            } else {
                                unsafe {
                                    let rect = WIN_RECT {
                                        left: 0,
                                        top: 0,
                                        right: GetSystemMetrics(SM_CXSCREEN),
                                        bottom: GetSystemMetrics(SM_CYSCREEN),
                                    };
                                    vision_ocr::capture_dxgi_region(rect)
                                        .and_then(|(b, w, h)| vision_ocr::ocr_bgra_buffer(&b, w, h))
                                        .unwrap_or_default()
                                }
                            };
                            let outcome = if let Some(fix) = vision_ocr::diagnose_offline_traceback(&diag_text) {
                                let _ = vision_ocr::write_clipboard_text(fix);
                                if let Some(ref engine) = tts_w {
                                    let _ = engine.speak(fix);
                                }
                                router::CommandOutcome::simple(format!("Fix copied: {}", fix))
                            } else {
                                let rep = code_assist::analyze_target_or_snippet(None, &diag_text);
                                if !rep.findings.is_empty() {
                                    let lines = rep
                                        .findings
                                        .iter()
                                        .map(|f| router::DrawerLine {
                                            tag: f.severity.tag().into(),
                                            text: format!("L{}:{} [{}] {}", f.line, f.col, f.rule, f.message),
                                            action_cmd: f.diff_patch.clone(),
                                        })
                                        .collect();
                                    router::CommandOutcome {
                                        status_line: rep.format_summary(),
                                        spoken_text: Some(rep.format_summary()),
                                        drawer_title: Some(format!("AST Code Audit ({})", rep.language.name())),
                                        drawer_lines: lines,
                                        copy_payload: rep.first_patch(),
                                        workflow_suggestion: None,
                                    }
                                } else {
                                    router::CommandOutcome::simple("No known error or AST flaw matched")
                                }
                            };
                            if let Ok(mut box_g) = inbox_w.lock() {
                                box_g.command_outcome = Some(outcome);
                            }
                            unsafe {
                                PostMessageW(std::ptr::null_mut(), hud::WM_APP_RESULT_READY, 0, 0);
                            }
                            sys_gov::trim_working_set();
                        }
                        WorkerJob::ForegroundSwitch(ev) => {
                            let now_epoch = Local::now().timestamp();
                            let prev_ref = last_fg.as_ref().map(|(a, ts)| (a.as_str(), *ts));
                            let _ = core.memory.record_foreground_switch(
                                prev_ref,
                                &ev.app_name,
                                &ev.window_title,
                            );
                            last_fg = Some((ev.app_name, now_epoch));
                        }
                        WorkerJob::ClipboardUpdated(txt) => {
                            core.clipboard_recent = Some(txt.clone());
                            let _ = core.memory.pin_clip(&txt);
                        }
                        WorkerJob::PomodoroTick => {
                            let (countdown, nudge) = core.pomodoro.tick();
                            hud_state_w.set_timer(countdown);
                            if let Some(alert) = nudge {
                                if let Some(ref engine) = tts_w {
                                    let _ = engine.speak(&alert);
                                }
                                if let Ok(mut box_g) = inbox_w.lock() {
                                    box_g.command_outcome = Some(router::CommandOutcome::simple(alert));
                                }
                            }
                            let pomo_on = core.pomodoro.is_active();
                            if let Ok(mut box_g) = inbox_w.lock() {
                                box_g.pomo_active = Some(pomo_on);
                            }
                            unsafe {
                                PostMessageW(std::ptr::null_mut(), hud::WM_APP_RESULT_READY, 0, 0);
                            }
                        }
                    }
                }
            })?;
    }

    let mut overlay_visible = false;
    let mut last_clip = String::new();

    // 4. Immediately trim startup working set (< 15-25 MB idle RAM)
    sys_gov::trim_working_set();

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe {
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            match msg.message {
                hud::WM_APP_QUERY_CHANGED => {
                    let q = hud_state
                        .inner
                        .lock()
                        .map(|g| g.input_text.clone())
                        .unwrap_or_default();
                    let _ = worker_tx.send(WorkerJob::RankQuery(q));
                }
                hud::WM_EXEC_COMMAND => {
                    if let Some(cmd_text) = hud_state.take_pending_command() {
                        let _ = worker_tx.send(WorkerJob::ExecCommand(cmd_text));
                    }
                }
                hud::WM_APP_RESULT_READY => {
                    let (matches, outcome, voice_err, pomo_active) = {
                        let mut g = ui_inbox.lock().unwrap();
                        (
                            g.ranked_matches.take(),
                            g.command_outcome.take(),
                            g.voice_error.take(),
                            g.pomo_active.take(),
                        )
                    };
                    if let Some(m) = matches {
                        hud_state.set_matches(hud_hwnd, m);
                    }
                    if let Some(out) = outcome {
                        hud_state.apply_outcome(hud_hwnd, out);
                    }
                    if let Some(ve) = voice_err {
                        hud_state.listening.store(false, Ordering::Relaxed);
                        hud_state.set_status(ve);
                        hud::start_anim_if_needed(hud_hwnd, &hud_state);
                    }
                    if let Some(active) = pomo_active {
                        hud::sync_pomo_timer(hud_hwnd, active);
                    }
                }
                hud::WM_APP_POMO_SYNC => {
                    let _ = worker_tx.send(WorkerJob::PomodoroTick);
                }
                hud::WM_APP_CLIPBOARD_PING => {
                    if let Ok(clip) = vision_ocr::read_clipboard_text() {
                        let trimmed = clip.trim();
                        if !trimmed.is_empty() && trimmed.len() <= 8192 && trimmed != last_clip {
                            last_clip = trimmed.to_string();
                            hud_state.push_clipboard(last_clip.clone());
                            let _ = worker_tx.send(WorkerJob::ClipboardUpdated(last_clip.clone()));
                        }
                    }
                }
                observer::WM_APP_FOREGROUND_SWITCH => {
                    while let Ok(ev) = obs_rx.try_recv() {
                        let _ = worker_tx.send(WorkerJob::ForegroundSwitch(ev));
                    }
                }
                hud::WM_APP_VOICE_TEXT => {
                    let spoken = hud_state
                        .inner
                        .lock()
                        .ok()
                        .and_then(|mut g| g.pending_voice_text.take());
                    if let Some(txt) = spoken {
                        hud_state.set_status(format!("Heard: {}", txt));
                        let _ = worker_tx.send(WorkerJob::ExecCommand(txt));
                    }
                }
                WM_COMMAND => match msg.wParam & 0xFFFF {
                    hud::CMD_TRAY_PALETTE => hud::open_command_palette(hud_hwnd, &hud_state),
                    hud::CMD_TRAY_TOGGLE_HUD => hud::toggle_hud_visibility(hud_hwnd, &hud_state),
                    hud::CMD_TRAY_STUDY_MODE => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("study mode".into()));
                    }
                    hud::CMD_TRAY_DEV_MODE => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("dev mode".into()));
                    }
                    hud::CMD_TRAY_VOICE_TEST => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("voice test".into()));
                    }
                    hud::CMD_TRAY_TRIM_RAM => {
                        sys_gov::trim_working_set();
                        let ws = sys_gov::get_working_set_mb();
                        hud_state.set_status(format!("Working-Set Trimmed ({:.2} MB)", ws));
                        hud::start_anim_if_needed(hud_hwnd, &hud_state);
                    }
                    hud::CMD_TRAY_QUIT => {
                        voice_in.stop();
                        let _ = worker_tx.send(WorkerJob::Shutdown);
                        hud::remove_system_tray_icon(hud_hwnd);
                        PostQuitMessage(0);
                    }
                    _ => {}
                },
                WM_HOTKEY => match msg.wParam as i32 {
                    hud::HOTKEY_PALETTE_ID => {
                        hud::toggle_command_palette(hud_hwnd, &hud_state);
                    }
                    hud::HOTKEY_PTT_ID => {
                        if let Some(ref engine) = tts {
                            engine.stop();
                        }
                        if voice_in.is_active() {
                            voice_in.stop();
                            hud_state.listening.store(false, Ordering::Relaxed);
                            hud_state.set_status("F.R.I.D.A.Y. // READY (Alt+Space)");
                            hud::start_anim_if_needed(hud_hwnd, &hud_state);
                            sys_gov::trim_working_set();
                        } else {
                            hud_state.listening.store(true, Ordering::Relaxed);
                            hud_state.visible.store(true, Ordering::Relaxed);
                            ShowWindow(hud_hwnd, SW_SHOWNOACTIVATE);
                            hud_state.set_status("LISTENING (WASAPI 16kHz)...");
                            hud::start_anim_if_needed(hud_hwnd, &hud_state);

                            let hud_hwnd_raw = hud_hwnd as isize;
                            let tts_clone = tts.clone();
                            let state_clone = hud_state.clone();
                            let inbox_clone = ui_inbox.clone();

                            let on_barge = Arc::new(move || {
                                if let Some(ref engine) = tts_clone {
                                    engine.stop();
                                }
                            });
                            let on_rms = Arc::new(move |_rms: f32| {
                                PostMessageW(
                                    hud_hwnd_raw as windows_sys::Win32::Foundation::HWND,
                                    hud::WM_APP_VOICE_RMS,
                                    0,
                                    0,
                                );
                            });
                            let on_transcript = Arc::new(move |txt: String| {
                                if let Ok(mut g) = state_clone.inner.lock() {
                                    g.pending_voice_text = Some(txt);
                                }
                                PostMessageW(std::ptr::null_mut(), hud::WM_APP_VOICE_TEXT, 0, 0);
                            });
                            let on_err = Arc::new(move |err: String| {
                                if let Ok(mut b) = inbox_clone.lock() {
                                    b.voice_error = Some(err);
                                }
                                PostMessageW(std::ptr::null_mut(), hud::WM_APP_RESULT_READY, 0, 0);
                            });

                            voice_in.start(
                                app_paths.clone(),
                                hud_state.rms_level.clone(),
                                hud_state.speaking.clone(),
                                on_barge,
                                on_rms,
                                on_transcript,
                                on_err,
                            );
                        }
                    }
                    hud::HOTKEY_SNIP_ID => {
                        let _ = worker_tx.send(WorkerJob::ScreenOcr);
                    }
                    hud::HOTKEY_OCR_ERR_ID => {
                        let _ = worker_tx.send(WorkerJob::DiagnoseError);
                    }
                    hud::HOTKEY_GRID_ID => {
                        overlay_visible = !overlay_visible;
                        if overlay_visible {
                            if let Ok(targets) = gui_auto::find_uia_targets("") {
                                if let Ok(mut g) = hud_state.inner.lock() {
                                    g.overlay_targets = targets;
                                }
                            }
                            ShowWindow(overlay_hwnd, SW_SHOWNOACTIVATE);
                            hud::invalidate_overlay(overlay_hwnd);
                            hud_state.set_status("Grid active: type 'click <N>'");
                        } else {
                            ShowWindow(overlay_hwnd, SW_HIDE);
                            if let Ok(mut g) = hud_state.inner.lock() {
                                g.overlay_targets.clear();
                            }
                            hud_state.set_status("F.R.I.D.A.Y. // READY (Alt+Space)");
                            sys_gov::trim_working_set();
                        }
                        hud::start_anim_if_needed(hud_hwnd, &hud_state);
                    }
                    _ => {}
                },
                _ => {}
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        CoUninitialize();
    }

    Ok(())
}
