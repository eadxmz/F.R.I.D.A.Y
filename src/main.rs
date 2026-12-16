#![windows_subsystem = "windows"]

mod artcraft;
mod chat;
mod coach;
mod code_assist;
mod desktop_agent;
mod doc_gen;
mod fast_search;
mod gui_auto;
mod hud;
mod image_intel;
mod launcher;
mod media_ctrl;
mod media_fetch;
mod namaz;
mod nlu;
mod observer;
mod ooxml_zip;
mod paths;
mod plugins;
mod private_search;
mod router;
mod solver;
mod study_guard;
mod sys_gov;
mod themes;
mod tray_menu;
mod video_editor;
mod vision_ocr;
mod voice;
mod watchdog;

use anyhow::Result;
use chrono::Local;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, GetMessageW, PostMessageW, SetProcessDPIAware, ShowWindow,
    TranslateMessage, MSG, SW_HIDE, SW_SHOWNOACTIVATE, WM_HOTKEY,
};

enum WorkerJob {
    ExecCommand(String),
    ExecVoice(String),
    RankQuery(String),
    ScreenOcr,
    DiagnoseError,
    ForegroundSwitch(observer::ForegroundSwitchEvent),
    ClipboardUpdated(String),
    PomodoroTick,
    SaveOrbPos(i32, i32),
    Shutdown,
}

#[derive(Default)]
struct UiInbox {
    ranked_matches: Option<Vec<launcher::LaunchMatch>>,
    command_outcome: Option<router::CommandOutcome>,
    voice_error: Option<String>,
    pomo_active: Option<bool>,
}

fn install_crash_hook() {
    let paths = paths::AppPaths::resolve();
    let log_path = paths.data_dir.join("crash.log");
    std::panic::set_hook(Box::new(move |info| {
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        let entry = format!("[{}] PANIC at {}: {}\n", ts, loc, msg);
        let _ = std::fs::create_dir_all(paths.data_dir.as_path());
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = f.write_all(entry.as_bytes());
        }
    }));
}

fn main() {
    install_crash_hook();
    if let Err(err) = run() {
        let msg = format!("F.R.I.D.A.Y. startup error: {:#}\n", err);
        let _ = std::fs::write(std::env::temp_dir().join("friday_startup_error.log"), &msg);
        eprintln!("{}", msg);
        std::process::exit(1);
    }
}

#[inline]
fn post_ui(hwnd_raw: isize, msg: u32) {
    unsafe {
        PostMessageW(hwnd_raw as windows_sys::Win32::Foundation::HWND, msg, 0, 0);
    }
}

fn build_mic_permission_outcome(reason: String) -> router::CommandOutcome {
    router::CommandOutcome::with_drawer(
        "Microphone Access Required",
        reason,
        vec![
            router::DrawerLine {
                tag: "MIC".into(),
                text: "Windows Privacy Settings currently block desktop apps from recording microphone audio."
                    .into(),
                action_cmd: None,
            },
            router::DrawerLine {
                tag: "ACT".into(),
                text: "Enable Microphone (Open Windows Privacy Settings)".into(),
                action_cmd: Some("__open_mic_settings".into()),
            },
            router::DrawerLine {
                tag: "ACT".into(),
                text: "Retry Mic".into(),
                action_cmd: Some("__retry_mic".into()),
            },
        ],
    )
}

fn shutdown_subsystems(
    obs_guard: &mut Option<observer::ForegroundObserver>,
    voice_in: &voice::VoiceInputController,
    tts: &Option<Arc<voice::LocalTtsEngine>>,
    worker_tx: &mpsc::Sender<WorkerJob>,
    worker_handle: &mut Option<thread::JoinHandle<()>>,
    worker_done: &AtomicBool,
) {
    // Drop WinEventHook cleanly first
    drop(obs_guard.take());
    // Signal and stop WASAPI capture thread
    voice_in.stop();
    // Stop active Piper / OneCore TTS actor thread
    if let Some(ref engine) = tts {
        engine.shutdown();
    }
    // Bounded join (< 90 ms) on worker thread so Quit always finishes < 150 ms
    let _ = worker_tx.send(WorkerJob::Shutdown);
    let start = Instant::now();
    while !worker_done.load(Ordering::Acquire) && start.elapsed() < Duration::from_millis(85) {
        thread::sleep(Duration::from_millis(2));
    }
    if worker_done.load(Ordering::Acquire) {
        if let Some(h) = worker_handle.take() {
            let _ = h.join();
        }
    }
}

fn dispatch_study_notification(
    note: study_guard::GuardNotification,
    core: &router::AssistantCore,
    hud_state_w: &hud::HudState,
    tts_w: &Option<Arc<voice::LocalTtsEngine>>,
    inbox_w: &Mutex<UiInbox>,
    hud_hwnd_raw: isize,
) {
    if let Some(ref alert) = note.spoken_alert {
        if let Some(ref engine) = tts_w {
            let _ = engine.speak(alert);
        }
    }
    hud_state_w.set_study_locked(core.study.is_locked());
    hud_state_w.set_live_badges(
        core.study.badge_text(),
        core.study.namaz_countdown_text(),
        tts_w.as_ref().map(|t| t.is_muted()),
    );
    let drawer_lines: Vec<router::DrawerLine> = note
        .drawer_lines
        .into_iter()
        .map(|line| router::DrawerLine {
            tag: "STUDY".into(),
            text: line,
            action_cmd: None,
        })
        .collect();
    let out = if note.return_to_lecture {
        router::CommandOutcome {
            status_line: "__study_collapse_to_lecture".into(),
            spoken_text: None,
            drawer_title: note.drawer_title,
            drawer_lines,
            copy_payload: None,
            workflow_suggestion: None,
        }
    } else if let Some(title) = note.drawer_title {
        router::CommandOutcome::with_drawer(title, note.status_line, drawer_lines)
    } else {
        router::CommandOutcome::simple(note.status_line)
    };
    hud_state_w.set_live_badges(
        core.study.badge_text(),
        core.study.namaz_countdown_text(),
        None,
    );
    let pomo_on = core.pomodoro.is_active() || core.study.active;
    if let Ok(mut box_g) = inbox_w.lock() {
        box_g.command_outcome = Some(out);
        box_g.pomo_active = Some(pomo_on);
    }
    post_ui(hud_hwnd_raw, hud::WM_APP_RESULT_READY);
}

fn run_command_job(
    core: &mut router::AssistantCore,
    cmd_text: &str,
    hud_state_w: &hud::HudState,
    tts_w: &Option<Arc<voice::LocalTtsEngine>>,
    inbox_w: &Mutex<UiInbox>,
    hud_hwnd_raw: isize,
    is_voice: bool,
) {
    if (cmd_text.eq_ignore_ascii_case("quit") || cmd_text.eq_ignore_ascii_case("exit"))
        && !core.study.is_locked()
    {
        unsafe {
            PostMessageW(
                std::ptr::null_mut(),
                hud::WM_APP_TRAY_CMD,
                hud::CMD_TRAY_QUIT,
                0,
            );
        }
        return;
    }
    let effective_cmd = if cmd_text.eq_ignore_ascii_case("quit")
        || cmd_text.eq_ignore_ascii_case("exit")
    {
        "emergency unlock"
    } else {
        cmd_text
    };
    let progress_cb = |pct: f32, msg: String| {
        if let Ok(mut g) = hud_state_w.inner.lock() {
            g.video_progress = Some((pct, msg));
        }
        post_ui(hud_hwnd_raw, hud::WM_APP_VIDEO_PROGRESS);
    };
    let outcome = match core.execute_command(effective_cmd, &progress_cb) {
        Ok(out) => {
            if is_voice && out.status_line == "Chat reply ready" {
                let is_unknown_entity_prompt = out
                    .spoken_text
                    .as_deref()
                    .map(|s| {
                        s.starts_with("Got it on '")
                            || s.starts_with("I don't have a built-in command matching '")
                    })
                    .unwrap_or(false);
                if is_unknown_entity_prompt {
                    voice::log_voice_event(
                        &core.paths,
                        &format!("VOICE_IGNORED_NON_COMMAND (cmd=\"{}\")", effective_cmd),
                    );
                    hud_state_w.set_status(format!(
                        "Didn't catch a command (\"{}\") — Listening...",
                        effective_cmd
                    ));
                    post_ui(hud_hwnd_raw, hud::WM_APP_VOICE_RMS);
                    return;
                }
            }
            if let Some(ref spoken) = out.spoken_text {
                if let Some(ref engine) = tts_w {
                    let _ = engine.speak(spoken);
                }
            }
            out
        }
        Err(err) => router::CommandOutcome::simple(format!("Error: {}", err)),
    };
    hud_state_w.set_study_locked(core.study.is_locked());
    hud_state_w.set_index_status(core.fast_index.index_status_text());
    hud_state_w.set_piper_repair(tts_w.as_ref().and_then(|t| t.needs_piper_repair()));
    hud_state_w.set_live_badges(
        core.study.badge_text(),
        core.study.namaz_countdown_text(),
        tts_w.as_ref().map(|t| t.is_muted()),
    );
    if !core.pomodoro.is_active() {
        hud_state_w.set_timer(core.study.badge_text().unwrap_or_default());
    }
    let pomo_on = core.pomodoro.is_active() || core.study.active;
    if let Ok(mut box_g) = inbox_w.lock() {
        box_g.command_outcome = Some(outcome);
        box_g.pomo_active = Some(pomo_on);
    }
    post_ui(hud_hwnd_raw, hud::WM_APP_RESULT_READY);
    core.fast_index.trim_if_large();
    sys_gov::trim_working_set();
}

fn run() -> Result<()> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };

    // 1. COM Apartment + Per-Monitor DPI v2 awareness + Single-Instance Guard
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_err() {
            SetProcessDPIAware();
        }
    }
    let _instance_guard = sys_gov::SingleInstanceGuard::acquire("Global\\FRIDAY_LOCAL_CORE_V3")?;
    let app_paths = paths::AppPaths::resolve();

    // 2. Open SQLite memory early to restore persisted orb coordinates & discover ArtCraft apps
    let memory = coach::MemoryStore::open(&app_paths.db_path)?;
    let saved_orb_pos = memory.load_orb_position();
    let artcraft = artcraft::ArtCraftSuite::discover();
    let artcraft_entries = artcraft.launch_entries();

    // 3. Initialize Direct2D/DirectComposition HUD, Overlay Grid & Offline Engines
    let hud_state = Arc::new(hud::HudState::default());
    let hud_hwnd = hud::create_hud_window(hud_state.clone(), saved_orb_pos)?;
    let overlay_hwnd = hud::create_numbered_overlay(hud_state.clone())?;

    let fast_index = Arc::new(fast_search::FastFileIndex::new());
    fast_index.warm_user_roots_async();

    let launcher = launcher::UniversalLauncher::new(&artcraft_entries);
    let grammar_terms = launcher.grammar_terms();
    let vault = coach::ZstdKnowledgeVault::load_or_seed(&app_paths.vault_path)?;
    memory.sync_vault_fts(vault.cards());
    let pomodoro = coach::PomodoroEngine::new();
    let restore_study = std::env::args().any(|a| a == "--restore-study")
        || watchdog::lock_file_present(&app_paths);
    let mut study = study_guard::StudyModeEngine::load_from_memory(&memory);
    if restore_study {
        let _ = study.enable(&memory, &app_paths);
        hud_state.set_study_locked(true);
        hud_state.set_live_badges(study.badge_text(), study.namaz_countdown_text(), None);
        hud_state.set_status("Study Mode Restored & Locked");
    }
    let chat = chat::ChatEngine::new();
    let plugins = plugins::PluginManager::load_or_seed(&app_paths);
    let desktop_agent = desktop_agent::DesktopAgentController::new();
    hud_state.set_desktop_abort(desktop_agent.abort_flag.clone());
    let sandbox = sys_gov::SafetySandbox::new(vec![
        app_paths.data_dir.clone(),
        app_paths.exe_dir.clone(),
        std::path::PathBuf::from("."),
    ])?;

    let tts = voice::LocalTtsEngine::new(&app_paths, hud_state.speaking.clone())
        .ok()
        .map(Arc::new);
    let voice_in = voice::VoiceInputController::new(grammar_terms);

    // One-shot non-blocking startup sync of Piper self-test + index warmup status (0 idle polling!)
    {
        let hs = hud_state.clone();
        let tts_chk = tts.clone();
        let idx_chk = fast_index.clone();
        let hwnd_raw = hud_hwnd as isize;
        let _ = thread::Builder::new()
            .name("friday-startup-sync".into())
            .spawn(move || {
                thread::sleep(Duration::from_millis(650));
                hs.set_piper_repair(tts_chk.as_ref().and_then(|t| t.needs_piper_repair()));
                hs.set_index_status(idx_chk.index_status_text());
                post_ui(hwnd_raw, hud::WM_APP_RESULT_READY);
            });
    }

    let (obs_guard_raw, obs_rx) = observer::ForegroundObserver::install(hud_hwnd);
    let mut obs_guard = Some(obs_guard_raw);
    let ui_inbox = Arc::new(Mutex::new(UiInbox::default()));

    // 4. Dedicated Background Worker Thread (keeps UI strictly 60 FPS, zero blocking!)
    let (worker_tx, worker_rx) = mpsc::channel::<WorkerJob>();
    let worker_done = Arc::new(AtomicBool::new(false));
    let mut worker_handle = {
        let hud_state_w = hud_state.clone();
        let inbox_w = ui_inbox.clone();
        let tts_w = tts.clone();
        let done_w = worker_done.clone();
        let hud_hwnd_raw = hud_hwnd as isize;
        let fast_index_w = fast_index.clone();

        let mut core = router::AssistantCore {
            paths: app_paths.clone(),
            launcher,
            artcraft,
            fast_index: fast_index_w,
            vault,
            memory,
            pomodoro,
            study,
            chat,
            plugins,
            desktop_agent,
            sandbox,
            tts: tts_w.clone(),
            searxng_url: None,
            last_failed_query: None,
            active_quiz_card_id: None,
            pending_video_plan: None,
            clipboard_recent: None,
            hud_state: hud_state_w.clone(),
            hud_hwnd_raw,
        };

        Some(
            thread::Builder::new()
                .name("friday-worker".into())
                .spawn(move || {
                    let mut last_fg: Option<(String, i64)> = None;

                    while let Ok(job) = worker_rx.recv() {
                        match job {
                            WorkerJob::Shutdown => {
                                core.study.save_state(&core.memory);
                                core.fast_index.trim_if_large();
                                break;
                            }
                            WorkerJob::RankQuery(q) => {
                                let matches = core.launcher.rank_matches(&q, Some(&core.memory), 6);
                                hud_state_w.set_index_status(core.fast_index.index_status_text());
                                hud_state_w.set_piper_repair(tts_w.as_ref().and_then(|t| t.needs_piper_repair()));
                                if let Ok(mut box_g) = inbox_w.lock() {
                                    box_g.ranked_matches = Some(matches);
                                }
                                post_ui(hud_hwnd_raw, hud::WM_APP_RESULT_READY);
                            }
                            WorkerJob::ExecCommand(cmd_text) => {
                                run_command_job(
                                    &mut core,
                                    &cmd_text,
                                    &hud_state_w,
                                    &tts_w,
                                    &inbox_w,
                                    hud_hwnd_raw,
                                    false,
                                );
                            }
                            WorkerJob::ExecVoice(raw_voice) => {
                                let grammar = core.launcher.grammar_terms();
                                let normalized =
                                    voice::normalize_spoken_command(&raw_voice, &grammar);
                                voice::log_voice_event(
                                    &core.paths,
                                    &format!("EXEC_VOICE (raw=\"{}\" -> cmd=\"{}\")", raw_voice.trim(), normalized),
                                );
                                hud_state_w.set_status(format!(
                                    "Heard: \"{}\" -> {}",
                                    raw_voice.trim(),
                                    normalized
                                ));
                                post_ui(hud_hwnd_raw, hud::WM_APP_VOICE_RMS);
                                run_command_job(
                                    &mut core,
                                    &normalized,
                                    &hud_state_w,
                                    &tts_w,
                                    &inbox_w,
                                    hud_hwnd_raw,
                                    true,
                                );
                                if voice_w_active_hint(&hud_state_w) {
                                    // Preserve any "Didn't catch a command..." notice briefly only overwriting "Heard: ..." on real executions
                                    let cur = hud_state_w
                                        .inner
                                        .lock()
                                        .map(|g| g.status_text.clone())
                                        .unwrap_or_default();
                                    if !cur.starts_with("Didn't catch a command") {
                                        hud_state_w.set_status("LISTENING (WASAPI 16kHz)...");
                                        post_ui(hud_hwnd_raw, hud::WM_APP_VOICE_RMS);
                                    }
                                }
                            }
                            WorkerJob::ScreenOcr => {
                                let outcome = match vision_ocr::read_screen_multilayer(
                                    hud_hwnd_raw,
                                    Some(&hud_state_w),
                                    false,
                                ) {
                                    Ok(rep) if !rep.combined_text.trim().is_empty() => {
                                        let _ = vision_ocr::write_clipboard_text(&rep.combined_text);
                                        let mut lines = Vec::new();
                                        if !rep.window_title.trim().is_empty() {
                                            lines.push(router::DrawerLine {
                                                tag: "WIN".into(),
                                                text: format!(
                                                    "{}{}",
                                                    rep.window_title.trim(),
                                                    if rep.dark_mode_inverted {
                                                        " (dark-mode enhanced)"
                                                    } else {
                                                        ""
                                                    }
                                                ),
                                                action_cmd: None,
                                            });
                                        }
                                        for l in rep.combined_text.lines().take(18) {
                                            lines.push(router::DrawerLine {
                                                tag: "OCR".into(),
                                                text: l.to_string(),
                                                action_cmd: Some(format!("__copy:{}", l.trim())),
                                            });
                                        }
                                        lines.push(router::DrawerLine {
                                            tag: "ACT".into(),
                                            text: "Solve this on-screen question step by step".into(),
                                            action_cmd: Some("solve screen".into()),
                                        });
                                        router::CommandOutcome {
                                            status_line: "Multi-layer screen text copied (HUD excluded)".into(),
                                            spoken_text: Some(
                                                "Screen text extracted and copied cleanly.".into(),
                                            ),
                                            drawer_title: Some(
                                                "Multi-Layer Screen Reader (UIA + DXGI OCR)".into(),
                                            ),
                                            drawer_lines: lines,
                                            copy_payload: Some(rep.combined_text),
                                            workflow_suggestion: None,
                                        }
                                    }
                                    Ok(_) => router::CommandOutcome::simple(
                                        "No readable text detected on screen.",
                                    ),
                                    Err(e) => router::CommandOutcome::simple(format!(
                                        "OCR failed: {}",
                                        e
                                    )),
                                };
                                if let Ok(mut box_g) = inbox_w.lock() {
                                    box_g.command_outcome = Some(outcome);
                                }
                                post_ui(hud_hwnd_raw, hud::WM_APP_RESULT_READY);
                                sys_gov::trim_working_set();
                            }
                            WorkerJob::DiagnoseError => {
                                let clip = vision_ocr::read_clipboard_text().unwrap_or_default();
                                let diag_text = if !clip.trim().is_empty() {
                                    clip
                                } else {
                                    vision_ocr::read_screen_multilayer(
                                        hud_hwnd_raw,
                                        Some(&hud_state_w),
                                        true,
                                    )
                                    .map(|r| r.combined_text)
                                    .unwrap_or_default()
                                };
                                let outcome = if let Some(fix) =
                                    vision_ocr::diagnose_offline_traceback(&diag_text)
                                {
                                    let _ = vision_ocr::write_clipboard_text(fix);
                                    if let Some(ref engine) = tts_w {
                                        let _ = engine.speak(fix);
                                    }
                                    router::CommandOutcome::with_drawer(
                                        "Offline Error Diagnosis",
                                        format!("Fix copied: {}", fix),
                                        vec![router::DrawerLine {
                                            tag: "FIX".into(),
                                            text: fix.to_string(),
                                            action_cmd: Some(format!("__copy:{}", fix)),
                                        }],
                                    )
                                } else {
                                    let rep =
                                        code_assist::analyze_target_or_snippet(None, &diag_text);
                                    let lines: Vec<router::DrawerLine> = if rep.findings.is_empty() {
                                        vec![router::DrawerLine {
                                            tag: "OK".into(),
                                            text: "No AST flaws or known runtime tracebacks matched."
                                                .into(),
                                            action_cmd: None,
                                        }]
                                    } else {
                                        rep.findings
                                            .iter()
                                            .map(|f| router::DrawerLine {
                                                tag: f.severity.tag().into(),
                                                text: format!(
                                                    "L{}:{} [{}] {}",
                                                    f.line, f.col, f.rule, f.message
                                                ),
                                                action_cmd: f
                                                    .diff_patch
                                                    .as_ref()
                                                    .map(|p| format!("__copy:{}", p)),
                                            })
                                            .collect()
                                    };
                                    router::CommandOutcome {
                                        status_line: rep.format_summary(),
                                        spoken_text: Some(rep.format_summary()),
                                        drawer_title: Some(format!(
                                            "AST Code Audit ({})",
                                            rep.language.name()
                                        )),
                                        drawer_lines: lines,
                                        copy_payload: rep.first_patch(),
                                        workflow_suggestion: None,
                                    }
                                };
                                if let Ok(mut box_g) = inbox_w.lock() {
                                    box_g.command_outcome = Some(outcome);
                                }
                                post_ui(hud_hwnd_raw, hud::WM_APP_RESULT_READY);
                                sys_gov::trim_working_set();
                            }
                            WorkerJob::ForegroundSwitch(ev) => {
                                if !ev.is_title_change {
                                    let now_epoch = Local::now().timestamp();
                                    let prev_ref = last_fg.as_ref().map(|(a, ts)| (a.as_str(), *ts));
                                    let _ = core.memory.record_foreground_switch(
                                        prev_ref,
                                        &ev.app_name,
                                        &ev.window_title,
                                    );
                                    last_fg = Some((ev.app_name.clone(), now_epoch));
                                }
                                if let Some(note) = core.study.on_foreground_event(&ev) {
                                    dispatch_study_notification(
                                        note,
                                        &core,
                                        &hud_state_w,
                                        &tts_w,
                                        &inbox_w,
                                        hud_hwnd_raw,
                                    );
                                } else {
                                    hud_state_w.set_live_badges(
                                        core.study.badge_text(),
                                        core.study.namaz_countdown_text(),
                                        None,
                                    );
                                }
                            }
                            WorkerJob::ClipboardUpdated(txt) => {
                                core.clipboard_recent = Some(txt.clone());
                                let _ = core.memory.pin_clip(&txt);
                            }
                            WorkerJob::PomodoroTick => {
                                let (pomo_countdown, nudge) = core.pomodoro.tick();
                                let study_note = core.study.tick(&core.memory);
                                let timer_label = if !pomo_countdown.is_empty() {
                                    pomo_countdown
                                } else {
                                    core.study.badge_text().unwrap_or_default()
                                };
                                hud_state_w.set_timer(timer_label);
                                hud_state_w.set_study_locked(core.study.is_locked());
                                hud_state_w.set_index_status(core.fast_index.index_status_text());
                                hud_state_w.set_piper_repair(tts_w.as_ref().and_then(|t| t.needs_piper_repair()));
                                hud_state_w.set_live_badges(
                                    core.study.badge_text(),
                                    core.study.namaz_countdown_text(),
                                    tts_w.as_ref().map(|t| t.is_muted()),
                                );
                                if let Some(alert) = nudge {
                                    if let Some(ref engine) = tts_w {
                                        let _ = engine.speak(&alert);
                                    }
                                    if let Ok(mut box_g) = inbox_w.lock() {
                                        box_g.command_outcome =
                                            Some(router::CommandOutcome::simple(alert));
                                    }
                                    let pomo_on = core.pomodoro.is_active() || core.study.active;
                                    if let Ok(mut box_g) = inbox_w.lock() {
                                        box_g.pomo_active = Some(pomo_on);
                                    }
                                    post_ui(hud_hwnd_raw, hud::WM_APP_RESULT_READY);
                                } else if let Some(note) = study_note {
                                    dispatch_study_notification(
                                        note,
                                        &core,
                                        &hud_state_w,
                                        &tts_w,
                                        &inbox_w,
                                        hud_hwnd_raw,
                                    );
                                } else {
                                    let pomo_on = core.pomodoro.is_active() || core.study.active;
                                    if let Ok(mut box_g) = inbox_w.lock() {
                                        box_g.pomo_active = Some(pomo_on);
                                    }
                                    post_ui(hud_hwnd_raw, hud::WM_APP_RESULT_READY);
                                }
                            }
                            WorkerJob::SaveOrbPos(x, y) => {
                                core.memory.save_orb_position(x, y);
                            }
                        }
                    }
                    done_w.store(true, Ordering::Release);
                })?,
        )
    };

    let mut overlay_visible = false;
    let mut last_clip = String::new();
    let mut quitting = false;

    // 5. Immediately trim startup working set (< 15-25 MB idle RAM)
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
                        if (cmd_text.eq_ignore_ascii_case("quit")
                            || cmd_text.eq_ignore_ascii_case("exit"))
                            && !hud_state.is_study_locked()
                        {
                            PostMessageW(
                                std::ptr::null_mut(),
                                hud::WM_APP_TRAY_CMD,
                                hud::CMD_TRAY_QUIT,
                                0,
                            );
                        } else if cmd_text.eq_ignore_ascii_case("quit")
                            || cmd_text.eq_ignore_ascii_case("exit")
                        {
                            let _ = worker_tx.send(WorkerJob::ExecCommand("emergency unlock".into()));
                        } else {
                            let _ = worker_tx.send(WorkerJob::ExecCommand(cmd_text));
                        }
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
                        if out.status_line == "__toggle_game_lock" {
                            hud::toggle_game_lock(hud_hwnd, &hud_state);
                        } else if out.status_line == "__overlay_on" {
                            hud::set_overlay_topmost(hud_hwnd, overlay_hwnd, &hud_state, true);
                        } else if out.status_line == "__overlay_off" {
                            hud::set_overlay_topmost(hud_hwnd, overlay_hwnd, &hud_state, false);
                        } else if out.status_line == "__toggle_overlay" {
                            hud::toggle_overlay_topmost(hud_hwnd, overlay_hwnd, &hud_state);
                        } else if out.status_line == "__toggle_recording" {
                            hud::toggle_capture_recordable(hud_hwnd, overlay_hwnd, &hud_state);
                        } else if out.status_line == "__study_collapse_to_lecture" {
                            hud_state.set_status("Returned focus to active study lecture");
                            hud::collapse_to_orb(hud_hwnd, &hud_state);
                        } else {
                            hud_state.apply_outcome(hud_hwnd, out);
                        }
                    }
                    if let Some(ve) = voice_err {
                        hud_state.listening.store(false, Ordering::Relaxed);
                        if ve.starts_with("MIC_DENIED") || ve.starts_with("MIC_NO_DEVICE") {
                            let clean_msg = ve
                                .split_once(':')
                                .map(|(_, r)| r.trim().to_string())
                                .unwrap_or_else(|| ve.clone());
                            hud_state.apply_outcome(
                                hud_hwnd,
                                build_mic_permission_outcome(clean_msg),
                            );
                        } else {
                            hud_state.set_status(ve);
                            hud::start_anim_if_needed(hud_hwnd, &hud_state);
                        }
                    }
                    if let Some(active) = pomo_active {
                        hud::sync_pomo_timer(hud_hwnd, active);
                    }
                }
                hud::WM_APP_ORB_MOVED => {
                    if let Ok(g) = hud_state.inner.lock() {
                        if let Some(ox) = g.orb_x {
                            let _ = worker_tx.send(WorkerJob::SaveOrbPos(ox, g.orb_y));
                        }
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
                    while let Some(txt) = hud_state.pop_voice_transcript() {
                        hud_state.set_status(format!("Heard: \"{}\"", txt));
                        hud::start_anim_if_needed(hud_hwnd, &hud_state);
                        let _ = worker_tx.send(WorkerJob::ExecVoice(txt));
                    }
                }
                hud::WM_APP_TRAY_CMD => match msg.wParam & 0xFFFF {
                    hud::CMD_TRAY_PALETTE => hud::open_command_palette(hud_hwnd, &hud_state),
                    hud::CMD_TRAY_TOGGLE_HUD => hud::toggle_hud_visibility(hud_hwnd, &hud_state),
                    hud::CMD_TRAY_TOGGLE_OVERLAY => {
                        hud::toggle_overlay_topmost(hud_hwnd, overlay_hwnd, &hud_state)
                    }
                    hud::CMD_TRAY_TOGGLE_RECORDING => {
                        hud::toggle_capture_recordable(hud_hwnd, overlay_hwnd, &hud_state)
                    }
                    hud::CMD_TRAY_GAME_LOCK => hud::toggle_game_lock(hud_hwnd, &hud_state),
                    hud::CMD_TRAY_STUDY_MODE => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("toggle study mode".into()));
                    }
                    hud::CMD_TRAY_DEV_MODE => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("dev mode".into()));
                    }
                    hud::CMD_TRAY_VOICE_TEST => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("voice test".into()));
                    }
                    hud::CMD_TRAY_VOICE_MUTE => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("__toggle_tts_mute".into()));
                    }
                    hud::CMD_TRAY_REPAIR_VOICE => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("__install_irish_voice".into()));
                    }
                    hud::CMD_TRAY_STUDY_STATS => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("study stats".into()));
                    }
                    hud::CMD_TRAY_OPEN_EXPORTS => {
                        let _ = worker_tx.send(WorkerJob::ExecCommand("__open_exports_folder".into()));
                    }
                    hud::CMD_TRAY_TRIM_RAM => {
                        sys_gov::trim_working_set();
                        let ws = sys_gov::get_working_set_mb();
                        let out = router::CommandOutcome::with_drawer(
                            "Memory Trim",
                            format!("Working-Set trimmed to {:.2} MB", ws),
                            vec![router::DrawerLine {
                                tag: "RAM".into(),
                                text: format!("Current process working set: {:.2} MB", ws),
                                action_cmd: None,
                            }],
                        );
                        hud_state.apply_outcome(hud_hwnd, out);
                    }
                    hud::CMD_TRAY_QUIT => {
                        if hud_state.is_study_locked() {
                            let _ = worker_tx.send(WorkerJob::ExecCommand("emergency unlock".into()));
                        } else {
                            quitting = true;
                            shutdown_subsystems(
                                &mut obs_guard,
                                &voice_in,
                                &tts,
                                &worker_tx,
                                &mut worker_handle,
                                &worker_done,
                            );
                            hud::remove_system_tray_icon(hud_hwnd);
                            DestroyWindow(overlay_hwnd);
                            DestroyWindow(hud_hwnd);
                        }
                    }
                    _ => {}
                },
                WM_HOTKEY => match msg.wParam as i32 {
                    hud::HOTKEY_PALETTE_ID => {
                        hud::toggle_command_palette(hud_hwnd, &hud_state);
                    }
                    hud::HOTKEY_GAME_LOCK_ID => {
                        hud::toggle_game_lock(hud_hwnd, &hud_state);
                    }
                    hud::HOTKEY_PTT_ID => {
                        if let Some(ref engine) = tts {
                            engine.stop();
                        }
                        if voice_in.is_active() {
                            voice_in.stop();
                            hud_state.listening.store(false, Ordering::Relaxed);
                            hud_state.set_status("F.R.I.D.A.Y. // Ready");
                            hud_state.ensure_voice_visible_bar(hud_hwnd, false);
                            sys_gov::trim_working_set();
                        } else {
                            match voice::check_microphone_permission() {
                                voice::MicPermissionStatus::Denied(reason)
                                | voice::MicPermissionStatus::NoDevice(reason) => {
                                    hud_state.listening.store(false, Ordering::Relaxed);
                                    hud_state.apply_outcome(
                                        hud_hwnd,
                                        build_mic_permission_outcome(reason),
                                    );
                                }
                                voice::MicPermissionStatus::Allowed => {
                                    hud_state.listening.store(true, Ordering::Relaxed);
                                    if !hud_state.visible.load(Ordering::Relaxed) {
                                        hud_state.visible.store(true, Ordering::Relaxed);
                                        ShowWindow(hud_hwnd, SW_SHOWNOACTIVATE);
                                    }
                                    hud_state.set_status("LISTENING (WASAPI 16kHz)...");
                                    hud_state.ensure_voice_visible_bar(hud_hwnd, true);

                                    let hud_hwnd_raw = hud_hwnd as isize;
                                    let tts_clone = tts.clone();
                                    let state_clone = hud_state.clone();
                                    let status_state_clone = hud_state.clone();
                                    let inbox_clone = ui_inbox.clone();

                                    let on_barge = Arc::new(move || {
                                        if let Some(ref engine) = tts_clone {
                                            engine.stop();
                                        }
                                    });
                                    let on_rms = Arc::new(move |_rms: f32| {
                                        post_ui(hud_hwnd_raw, hud::WM_APP_VOICE_RMS);
                                    });
                                    let on_status = Arc::new(move |msg: String| {
                                        status_state_clone.set_status(msg);
                                        post_ui(hud_hwnd_raw, hud::WM_APP_VOICE_RMS);
                                    });
                                    let on_transcript = Arc::new(move |txt: String| {
                                        state_clone.push_voice_transcript(txt);
                                        post_ui(hud_hwnd_raw, hud::WM_APP_VOICE_TEXT);
                                    });
                                    let on_err = Arc::new(move |err: String| {
                                        if let Ok(mut b) = inbox_clone.lock() {
                                            b.voice_error = Some(err);
                                        }
                                        post_ui(hud_hwnd_raw, hud::WM_APP_RESULT_READY);
                                    });

                                    voice_in.start(
                                        app_paths.clone(),
                                        hud_state.rms_level.clone(),
                                        hud_state.speaking.clone(),
                                        on_barge,
                                        on_rms,
                                        on_status,
                                        on_transcript,
                                        on_err,
                                    );
                                }
                            }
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
                            hud_state.set_status("F.R.I.D.A.Y. // Ready");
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

        if !quitting {
            shutdown_subsystems(
                &mut obs_guard,
                &voice_in,
                &tts,
                &worker_tx,
                &mut worker_handle,
                &worker_done,
            );
            hud::remove_system_tray_icon(hud_hwnd);
            DestroyWindow(overlay_hwnd);
        }
        CoUninitialize();
    }

    Ok(())
}

#[inline]
fn voice_w_active_hint(hud_state: &hud::HudState) -> bool {
    hud_state.listening.load(Ordering::Relaxed)
}
