use anyhow::Result;
use chrono::Local;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::artcraft::{ArtCraftSuite, CraftKind};
use crate::chat::{ChatContext, ChatEngine};
use crate::coach::{MemoryStore, PomodoroEngine, WorkflowSuggestion, ZstdKnowledgeVault};
use crate::code_assist;
use crate::desktop_agent::{self, DesktopAgentController};
use crate::doc_gen;
use crate::fast_search::{self, FastFileIndex};
use crate::gui_auto;
use crate::hud::HudState;
use crate::image_intel;
use crate::launcher::UniversalLauncher;
use crate::media_ctrl;
use crate::namaz;
use crate::nlu::{parse_intent_plan, Intent};
use crate::paths::AppPaths;
use crate::plugins::PluginManager;
use crate::private_search;
use crate::solver;
use crate::study_guard::StudyModeEngine;
use crate::sys_gov::{self, SafetySandbox};
use crate::video_editor;
use crate::vision_ocr;
use crate::voice::{self, LocalTtsEngine, MicPermissionStatus};

#[derive(Debug, Clone)]
pub struct DrawerLine {
    pub tag: String,
    pub text: String,
    pub action_cmd: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CommandOutcome {
    pub status_line: String,
    pub spoken_text: Option<String>,
    pub drawer_title: Option<String>,
    pub drawer_lines: Vec<DrawerLine>,
    pub copy_payload: Option<String>,
    pub workflow_suggestion: Option<WorkflowSuggestion>,
}

impl CommandOutcome {
    pub fn simple(msg: impl Into<String>) -> Self {
        let s = msg.into();
        Self {
            status_line: s.clone(),
            spoken_text: (s.len() <= 140).then_some(s),
            drawer_title: None,
            drawer_lines: Vec::new(),
            copy_payload: None,
            workflow_suggestion: None,
        }
    }

    pub fn with_drawer(title: impl Into<String>, status: impl Into<String>, lines: Vec<DrawerLine>) -> Self {
        let s = status.into();
        Self {
            status_line: s.clone(),
            spoken_text: (s.len() <= 140).then_some(s),
            drawer_title: Some(title.into()),
            drawer_lines: lines,
            copy_payload: None,
            workflow_suggestion: None,
        }
    }
}

pub struct AssistantCore {
    pub paths: AppPaths,
    pub launcher: UniversalLauncher,
    pub artcraft: ArtCraftSuite,
    pub fast_index: Arc<FastFileIndex>,
    pub vault: ZstdKnowledgeVault,
    pub memory: MemoryStore,
    pub pomodoro: PomodoroEngine,
    pub study: StudyModeEngine,
    pub chat: ChatEngine,
    pub plugins: PluginManager,
    pub desktop_agent: DesktopAgentController,
    pub sandbox: SafetySandbox,
    pub tts: Option<Arc<LocalTtsEngine>>,
    pub searxng_url: Option<String>,
    pub last_failed_query: Option<(String, Instant)>,
    pub active_quiz_card_id: Option<String>,
    pub pending_video_plan: Option<video_editor::EditPlan>,
    pub clipboard_recent: Option<String>,
    pub hud_state: Arc<HudState>,
    pub hud_hwnd_raw: isize,
}

impl AssistantCore {
    pub fn execute_command(
        &mut self,
        raw: &str,
        on_video_progress: &(dyn Fn(f32, String) + Send + Sync),
    ) -> Result<CommandOutcome> {
        let cmd = raw.trim();
        if cmd.is_empty() {
            return Ok(CommandOutcome::simple("Ready."));
        }
        let lower = cmd.to_lowercase();

        match lower.as_str() {
            "overlay on" | "turn on overlay" | "enable overlay" | "always on top" => {
                return Ok(CommandOutcome::simple("__overlay_on"));
            }
            "overlay off" | "turn off overlay" | "disable overlay" | "unpin overlay" => {
                return Ok(CommandOutcome::simple("__overlay_off"));
            }
            "toggle overlay" => {
                return Ok(CommandOutcome::simple("__toggle_overlay"));
            }
            "toggle screen recording" | "toggle recording visibility" | "allow screen recording" => {
                return Ok(CommandOutcome::simple("__toggle_recording"));
            }
            _ => {}
        }

        // Special internal UI button actions
        if let Some(rest) = cmd.strip_prefix("__accept_workflow:") {
            if let Some((trig, acts)) = rest.split_once('|') {
                self.memory.teach_macro(trig, acts)?;
                let out = self.execute_sequence(acts, on_video_progress)?;
                return Ok(CommandOutcome {
                    status_line: format!("Saved & ran '{}' ({})", trig, out.status_line),
                    ..out
                });
            }
        }
        if let Some(rest) = cmd.strip_prefix("__rate_sm2:") {
            if let Some((id, q_s)) = rest.split_once(':') {
                if let Ok(q) = q_s.parse::<u8>() {
                    if let Some(card) = self.vault.cards().iter().find(|c| c.id == id).cloned() {
                        let msg = self.memory.review_sm2_card(&card, q)?;
                        return Ok(CommandOutcome::simple(msg));
                    }
                }
            }
        }
        if cmd == "__render_pending_video" {
            if let Some(plan) = self.pending_video_plan.take() {
                let res = video_editor::execute_edit_plan(&plan, &self.paths, on_video_progress)?;
                return Ok(CommandOutcome::simple(res));
            }
        }
        if cmd == "__open_mic_settings" {
            voice::open_mic_privacy_settings()?;
            return Ok(CommandOutcome::with_drawer(
                "Microphone Access",
                "Opened Windows Microphone Privacy Settings",
                vec![
                    DrawerLine {
                        tag: "INFO".into(),
                        text: "Turn ON 'Microphone access' and 'Let desktop apps access your microphone'.".into(),
                        action_cmd: None,
                    },
                    DrawerLine {
                        tag: "ACT".into(),
                        text: "Retry Microphone Check Now".into(),
                        action_cmd: Some("__retry_mic".into()),
                    },
                ],
            ));
        }
        if cmd == "__retry_mic" {
            return Ok(match voice::check_microphone_permission() {
                MicPermissionStatus::Allowed => CommandOutcome::with_drawer(
                    "Microphone Ready",
                    "Microphone verified and ready (Ctrl+Space)",
                    vec![DrawerLine {
                        tag: "OK".into(),
                        text: "WASAPI 16 kHz capture permission granted. Press Ctrl+Space or click the mic orb to talk.".into(),
                        action_cmd: None,
                    }],
                ),
                MicPermissionStatus::Denied(reason) | MicPermissionStatus::NoDevice(reason) => {
                    CommandOutcome::with_drawer(
                        "Microphone Access Required",
                        "Microphone still blocked in Windows Settings",
                        vec![
                            DrawerLine { tag: "WARN".into(), text: reason, action_cmd: None },
                            DrawerLine {
                                tag: "ACT".into(),
                                text: "Enable Microphone (Open Windows Privacy Settings)".into(),
                                action_cmd: Some("__open_mic_settings".into()),
                            },
                            DrawerLine {
                                tag: "ACT".into(),
                                text: "Retry Mic".into(),
                                action_cmd: Some("__retry_mic".into()),
                            },
                        ],
                    )
                }
            });
        }
        if cmd == "__stop_tts" {
            if let Some(ref engine) = self.tts {
                engine.stop();
            }
            return Ok(CommandOutcome::simple("Stopped voice playback."));
        }
        if cmd == "__speak_drawer" {
            let txt = self
                .hud_state
                .inner
                .lock()
                .ok()
                .and_then(|g| {
                    g.copy_payload.clone().or_else(|| {
                        (!g.drawer_lines.is_empty()).then(|| {
                            g.drawer_lines
                                .iter()
                                .map(|l| l.text.as_str())
                                .collect::<Vec<_>>()
                                .join(". ")
                        })
                    })
                })
                .unwrap_or_default();
            if !txt.trim().is_empty() {
                if let Some(ref engine) = self.tts {
                    engine.speak(&txt)?;
                }
            }
            return Ok(CommandOutcome {
                status_line: "Reading output aloud...".into(),
                spoken_text: None,
                drawer_title: None,
                drawer_lines: Vec::new(),
                copy_payload: None,
                workflow_suggestion: None,
            });
        }
        if cmd == "__install_irish_voice" {
            let msg = voice::install_irish_voice_sync(&self.paths)?;
            return Ok(CommandOutcome::with_drawer(
                "Irish Female Neural Voice",
                msg.clone(),
                vec![DrawerLine {
                    tag: "OK".into(),
                    text: msg,
                    action_cmd: Some("voice test".into()),
                }],
            ));
        }
        if let Some(raw_p) = cmd.strip_prefix("__open_path:") {
            let p = Path::new(raw_p.trim());
            if CraftKind::from_file_ext(p).is_some() {
                if let Ok(msg) = self.artcraft.open_file_in_app(None, Some(raw_p.trim())) {
                    return Ok(CommandOutcome::simple(msg));
                }
            }
            let msg = self.launcher.launch(raw_p.trim(), Some(&self.memory))?;
            return Ok(CommandOutcome::simple(msg));
        }
        if let Some(dir_p) = cmd.strip_prefix("__open_folder:") {
            let _ = std::fs::create_dir_all(dir_p.trim());
            let _ = std::process::Command::new("explorer.exe")
                .arg(dir_p.trim())
                .spawn();
            return Ok(CommandOutcome::simple(format!("Opened folder {}", dir_p.trim())));
        }
        if cmd == "__open_exports_folder" {
            let dir = doc_gen::exports_root_dir(&self.paths);
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new("explorer.exe")
                .arg(&dir)
                .spawn();
            return Ok(CommandOutcome::simple(format!(
                "Opened exports folder {}",
                dir.display()
            )));
        }
        if cmd == "__toggle_tts_mute" {
            if let Some(ref engine) = self.tts {
                let next = !engine.is_muted();
                engine.set_muted(next);
                self.hud_state.set_live_badges(
                    self.study.badge_text(),
                    self.study.namaz_countdown_text(),
                    Some(next),
                );
                return Ok(CommandOutcome::simple(if next {
                    "Voice TTS muted."
                } else {
                    "Voice TTS unmuted."
                }));
            }
            return Ok(CommandOutcome::simple("TTS engine unavailable."));
        }
        if cmd == "__inspect_clipboard" {
            let clip = vision_ocr::read_clipboard_text().unwrap_or_default();
            let t = clip.trim();
            if t.is_empty() {
                return Ok(CommandOutcome::simple("Clipboard is empty."));
            }
            if let Some(res) = solver::try_solve(t) {
                return Ok(CommandOutcome {
                    status_line: format!("Clipboard Math: {}", res.summary),
                    spoken_text: Some(res.summary.clone()),
                    drawer_title: Some("Clipboard Math / STEM Solver".into()),
                    drawer_lines: res
                        .steps
                        .into_iter()
                        .map(|s| DrawerLine { tag: "STEP".into(), text: s, action_cmd: None })
                        .collect(),
                    copy_payload: Some(res.answer),
                    workflow_suggestion: None,
                });
            }
            if vision_ocr::diagnose_offline_traceback(t).is_some()
                || t.contains("fn ")
                || t.contains("def ")
                || t.contains("class ")
                || (t.contains('{') && t.contains('}'))
            {
                return self.execute_intent(Intent::AnalyzeCode { target: None }, on_video_progress);
            }
            let preview: String = t.chars().take(120).collect();
            return Ok(CommandOutcome::with_drawer(
                "Clipboard Actions",
                format!("Clipboard ({} chars): {}", t.len(), preview),
                vec![
                    DrawerLine {
                        tag: "ACT".into(),
                        text: "Solve / Analyze Clipboard as STEM Question".into(),
                        action_cmd: Some(format!("solve {}", preview)),
                    },
                    DrawerLine {
                        tag: "ACT".into(),
                        text: "Research Clipboard Topic Privately".into(),
                        action_cmd: Some(format!("private search {}", preview)),
                    },
                    DrawerLine {
                        tag: "ACT".into(),
                        text: "Ask Google AI Mode (udm=50) about Clipboard".into(),
                        action_cmd: Some(format!("ask ai mode {}", preview)),
                    },
                ],
            ));
        }
        if cmd == "__read_ai_mode_answer" {
            let rep = vision_ocr::read_screen_multilayer(
                self.hud_hwnd_raw,
                Some(&self.hud_state),
                false,
            )?;
            let mut answer_lines: Vec<String> = rep
                .combined_text
                .lines()
                .map(str::trim)
                .filter(|l| {
                    let ll = l.to_lowercase();
                    l.len() >= 14
                        && !ll.starts_with("skip to main")
                        && !ll.starts_with("accessibility links")
                        && !ll.starts_with("sign in")
                        && !ll.starts_with("all images videos")
                        && !ll.starts_with("ai overview")
                        && !ll.contains("http://")
                        && !ll.contains("https://")
                })
                .take(18)
                .map(str::to_string)
                .collect();
            if answer_lines.is_empty() {
                answer_lines = rep
                    .combined_text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .take(14)
                    .map(str::to_string)
                    .collect();
            }
            let full_ans = answer_lines.join(" ");
            let lines: Vec<DrawerLine> = answer_lines
                .into_iter()
                .map(|l| DrawerLine { tag: "AI".into(), text: l, action_cmd: None })
                .collect();
            return Ok(CommandOutcome {
                status_line: "Extracted Google AI Mode response to drawer.".into(),
                spoken_text: (!full_ans.is_empty()).then_some(full_ans.clone()),
                drawer_title: Some("Google AI Mode Answer (Screen Read)".into()),
                drawer_lines: lines,
                copy_payload: Some(full_ans),
                workflow_suggestion: None,
            });
        }

        // Exact learned macro
        if let Some(sequence) = self.memory.lookup_exact_macro(&lower) {
            return self.execute_sequence(&sequence, on_video_progress);
        }

        // Learned alias correction
        let effective = if let Some(corrected) = self.memory.lookup_correction(&lower) {
            corrected
        } else {
            cmd.to_string()
        };

        let plan = parse_intent_plan(&effective);
        if plan.is_empty() {
            return Ok(CommandOutcome::simple("Ready."));
        }

        let mut last_outcome = CommandOutcome::simple("Done.");
        let mut any_error: Option<anyhow::Error> = None;

        for intent in plan {
            match self.execute_intent(intent, on_video_progress) {
                Ok(out) => last_outcome = out,
                Err(e) => {
                    any_error = Some(e);
                    break;
                }
            }
        }

        if let Some(err) = any_error {
            self.last_failed_query = Some((cmd.to_string(), Instant::now()));
            return Err(err);
        }

        let mut auto_note = None;
        if let Some((prev, when)) = self.last_failed_query.take() {
            if when.elapsed().as_secs() <= 10 && prev.to_lowercase() != lower {
                auto_note = self.memory.record_auto_alias_candidate(&prev, cmd);
            }
        }
        if let Some(note) = auto_note {
            last_outcome.status_line = format!("{} ({})", last_outcome.status_line, note);
        }

        if last_outcome.workflow_suggestion.is_none() {
            last_outcome.workflow_suggestion = self.memory.discover_workflow_suggestion();
        }
        self.hud_state.set_live_badges(
            self.study.badge_text(),
            self.study.namaz_countdown_text(),
            None,
        );

        Ok(last_outcome)
    }

    fn execute_sequence(
        &mut self,
        sequence: &str,
        on_video_progress: &(dyn Fn(f32, String) + Send + Sync),
    ) -> Result<CommandOutcome> {
        let mut last = CommandOutcome::simple("Executed workflow.");
        for step in sequence.split(';') {
            let s = step.trim();
            if !s.is_empty() {
                for intent in parse_intent_plan(s) {
                    last = self.execute_intent(intent, on_video_progress)?;
                }
            }
        }
        Ok(last)
    }

    fn execute_intent(
        &mut self,
        intent: Intent,
        on_video_progress: &(dyn Fn(f32, String) + Send + Sync),
    ) -> Result<CommandOutcome> {
        match intent {
            Intent::TeachMacro { trigger, actions } => {
                self.memory.teach_macro(&trigger, &actions)?;
                Ok(CommandOutcome::simple(format!(
                    "Learned workflow '{}'.",
                    trigger
                )))
            }
            Intent::LearnAlias { typo, canonical } => {
                self.memory.learn_correction(&typo, &canonical)?;
                Ok(CommandOutcome::simple(format!(
                    "Mapped '{}' to '{}'.",
                    typo, canonical
                )))
            }
            Intent::ForgetMacro { trigger } => {
                let removed = self.memory.forget_macro(&trigger)?;
                Ok(CommandOutcome::simple(if removed {
                    format!("Forgot '{}'.", trigger)
                } else {
                    format!("No learned rule named '{}'.", trigger)
                }))
            }
            Intent::ListLearned => {
                let items = self.memory.list_learned_macros();
                if items.is_empty() {
                    return Ok(CommandOutcome::with_drawer(
                        "Learned Workflows",
                        "No taught workflows yet.",
                        vec![DrawerLine {
                            tag: "TIP".into(),
                            text: "Try: 'whenever I say morning, open chrome and spotify'".into(),
                            action_cmd: None,
                        }],
                    ));
                }
                let lines = items
                    .iter()
                    .map(|(k, v)| DrawerLine {
                        tag: "MACRO".into(),
                        text: format!("{} -> {}", k, v),
                        action_cmd: Some(k.clone()),
                    })
                    .collect();
                Ok(CommandOutcome {
                    status_line: format!("{} learned workflow(s)", items.len()),
                    spoken_text: Some(format!("You have {} learned workflows.", items.len())),
                    drawer_title: Some("Learned Workflows & Routines".into()),
                    drawer_lines: lines,
                    copy_payload: None,
                    workflow_suggestion: None,
                })
            }
            Intent::SuggestRoutine => {
                let routine = self.memory.suggest_current_routine();
                let sug = self.memory.discover_workflow_suggestion();
                let msg = if let Some(ref s) = sug {
                    s.prompt.clone()
                } else if !routine.is_empty() {
                    format!("Usual for this hour: {}", routine.join(", "))
                } else {
                    "Still observing foreground habits—keep working normally.".into()
                };
                let mut lines: Vec<DrawerLine> = routine
                    .into_iter()
                    .map(|r| DrawerLine {
                        tag: "HABIT".into(),
                        text: r.clone(),
                        action_cmd: Some(format!("open {}", r.trim_end_matches(".exe"))),
                    })
                    .collect();
                if lines.is_empty() {
                    lines.push(DrawerLine {
                        tag: "INFO".into(),
                        text: "Switch between apps normally; F.R.I.D.A.Y. mines recurring clusters automatically via SetWinEventHook (0% CPU).".into(),
                        action_cmd: None,
                    });
                }
                Ok(CommandOutcome {
                    status_line: msg.clone(),
                    spoken_text: Some(msg),
                    drawer_title: Some("Habit & Workflow Suggestions".into()),
                    drawer_lines: lines,
                    copy_payload: None,
                    workflow_suggestion: sug,
                })
            }
            Intent::CheatSheet => {
                let lines = vec![
                    DrawerLine { tag: "DOC".into(), text: "create formatted word doc about <topic>  -> Researched .docx in WordCraft".into(), action_cmd: Some("create formatted word doc about the values of log".into()) },
                    DrawerLine { tag: "PPT".into(), text: "make a presentation on <topic>         -> Visual 16:9 .pptx in DeckCraft".into(), action_cmd: Some("make a presentation on photosynthesis".into()) },
                    DrawerLine { tag: "XLS".into(), text: "create a spreadsheet on <topic>        -> Formula-backed .xlsx in GridCraft".into(), action_cmd: Some("create a spreadsheet on the values of log".into()) },
                    DrawerLine { tag: "FIND".into(), text: "find <word|excel|pdf> <query>          -> Millisecond whole-PC file search".into(), action_cmd: Some("find pdf ".into()) },
                    DrawerLine { tag: "TEXT".into(), text: "find inside <keyword>                  -> Full-text search inside docx/xlsx/pptx/pdf".into(), action_cmd: None },
                    DrawerLine { tag: "STEM".into(), text: "solve <expr/eq> | solve screen         -> Tier-1 Local -> Tier-2 Web -> Tier-3 AI Mode".into(), action_cmd: Some("solve screen".into()) },
                    DrawerLine { tag: "AI".into(), text: "ask ai mode <question> | <q> --ai      -> Launch Google AI Mode (udm=50) + Study whitelisted".into(), action_cmd: None },
                    DrawerLine { tag: "STDY".into(), text: "enable study mode | study stats | namaz times | emergency unlock".into(), action_cmd: Some("study stats".into()) },
                    DrawerLine { tag: "VOIC".into(), text: "voice status | voice test | setup voice | Ctrl+Space PTT".into(), action_cmd: Some("voice status".into()) },
                    DrawerLine { tag: "LOCK".into(), text: "game mode (Alt+Shift+G) | tray click menu | trim ram | health".into(), action_cmd: Some("health".into()) },
                ];
                Ok(CommandOutcome {
                    status_line: "Interactive Command Reference (? / help)".into(),
                    spoken_text: Some("Showing F.R.I.D.A.Y. interactive command cheat sheet.".into()),
                    drawer_title: Some("F.R.I.D.A.Y. Interactive Cheat-Sheet (Pure Local Rust)".into()),
                    drawer_lines: lines,
                    copy_payload: None,
                    workflow_suggestion: None,
                })
            }
            Intent::ArtCraft { command } => {
                let (summary, lines_raw, artifact_path) = self.artcraft.handle_command(
                    &command,
                    &self.fast_index,
                    Some(&self.vault),
                    &self.paths,
                    Some(&self.plugins),
                    on_video_progress,
                )?;
                let mut lines: Vec<DrawerLine> = lines_raw
                    .into_iter()
                    .map(|t| {
                        let tag = if t.starts_with("Try:") {
                            "TIP"
                        } else if t.starts_with("Style:") || t.starts_with("Context:") {
                            "STYL"
                        } else if t.starts_with("Applied Skills:") {
                            "SKIL"
                        } else if t.starts_with("File:") || t.starts_with("Saved:") || t.starts_with("Path:") || t.starts_with("Project:") || t.starts_with("Opened:") {
                            "PATH"
                        } else if t.starts_with("Content:") || t.starts_with("Sections:") {
                            "INFO"
                        } else {
                            "CRAFT"
                        };
                        DrawerLine {
                            tag: tag.into(),
                            text: t,
                            action_cmd: None,
                        }
                    })
                    .collect();
                let mut copy_path = None;
                if let Some(ref art_p) = artifact_path {
                    let ps = art_p.to_string_lossy().into_owned();
                    copy_path = Some(ps.clone());
                    lines.push(DrawerLine {
                        tag: "ACT".into(),
                        text: format!("Open Generated File ({})", art_p.file_name().unwrap_or_default().to_string_lossy()),
                        action_cmd: Some(format!("__open_path:{}", ps)),
                    });
                    if let Some(parent) = art_p.parent() {
                        lines.push(DrawerLine {
                            tag: "ACT".into(),
                            text: format!("Open Containing Folder ({})", parent.display()),
                            action_cmd: Some(format!("__open_folder:{}", parent.display())),
                        });
                    }
                }
                Ok(CommandOutcome {
                    status_line: summary.clone(),
                    spoken_text: Some(summary),
                    drawer_title: Some("ArtCraft Suite & Research Doc Engine".into()),
                    drawer_lines: lines,
                    copy_payload: copy_path,
                    workflow_suggestion: None,
                })
            }
            Intent::AskAiMode { query } => {
                self.escalate_to_google_ai_mode(&query)
            }
            Intent::MediaControl { action } => {
                let msg = media_ctrl::execute_media_action(action)?;
                Ok(CommandOutcome {
                    status_line: msg.clone(),
                    spoken_text: None, // Don't talk over the user's video/music!
                    drawer_title: Some("Media Playback".into()),
                    drawer_lines: vec![DrawerLine {
                        tag: "MEDIA".into(),
                        text: msg,
                        action_cmd: None,
                    }],
                    copy_payload: None,
                    workflow_suggestion: None,
                })
            }
            Intent::SolveScreen => {
                let rep = vision_ocr::read_screen_multilayer(
                    self.hud_hwnd_raw,
                    Some(&self.hud_state),
                    false,
                )?;
                if rep.combined_text.trim().is_empty() {
                    anyhow::bail!("No readable question or text found on screen");
                }
                if let Some(res) = solver::solve_question_block(&rep.combined_text, Some(&self.vault))
                {
                    let _ = vision_ocr::write_clipboard_text(&res.answer);
                    let mut lines = vec![DrawerLine {
                        tag: "READ".into(),
                        text: format!(
                            "[{}] {}",
                            rep.window_title,
                            rep.combined_text
                                .lines()
                                .take(2)
                                .collect::<Vec<_>>()
                                .join(" ")
                        ),
                        action_cmd: None,
                    }];
                    for s in &res.steps {
                        lines.push(DrawerLine {
                            tag: "STEP".into(),
                            text: s.clone(),
                            action_cmd: None,
                        });
                    }
                    let full_spoken = format!("{}. {}", res.answer, res.steps.join(". "));
                    return Ok(CommandOutcome {
                        status_line: format!("{} (copied)", res.summary),
                        spoken_text: Some(full_spoken),
                        drawer_title: Some("Screen Question Solver (Pure Local)".into()),
                        drawer_lines: lines,
                        copy_payload: Some(res.answer),
                        workflow_suggestion: None,
                    });
                }

                // Tier 2 -> Tier 3 fallback: Private Research first, then Google AI Mode (udm=50)
                let query = solver::extract_question_search_query(&rep.combined_text);
                if let Ok(search) =
                    private_search::search_ephemeral(&query, self.searxng_url.as_deref())
                {
                    if !search.hits.is_empty() && search.summary.trim().len() >= 45 {
                        let mut lines: Vec<DrawerLine> = search
                            .key_points
                            .iter()
                            .map(|p| DrawerLine {
                                tag: "SOL".into(),
                                text: p.clone(),
                                action_cmd: None,
                            })
                            .collect();
                        for hit in &search.hits {
                            lines.push(DrawerLine {
                                tag: "LINK".into(),
                                text: format!("{} — {}", hit.title, hit.url),
                                action_cmd: Some(hit.url.clone()),
                            });
                        }
                        lines.push(DrawerLine {
                            tag: "AI".into(),
                            text: "Need a worked step-by-step walkthrough? Escalate to Google AI Mode (udm=50)".into(),
                            action_cmd: Some(format!("ask ai mode {} step by step solution", query)),
                        });
                        return Ok(CommandOutcome {
                            status_line: search.summary.chars().take(110).collect(),
                            spoken_text: Some(search.summary.clone()),
                            drawer_title: Some("Screen Solver -> Tier 2 Private Research".into()),
                            drawer_lines: lines,
                            copy_payload: Some(search.summary.clone()),
                            workflow_suggestion: None,
                        });
                    }
                }

                // Tier 3 Auto-Escalation when Tier 1 & Tier 2 could not answer thoroughly
                self.escalate_to_google_ai_mode(&format!("{} step by step solution", query))
            }
            Intent::AnalyzeImage { target, reverse_web } => {
                let rep = if let Some(ref raw_p) = target {
                    let direct = Path::new(raw_p);
                    let resolved = if direct.exists() {
                        direct.to_path_buf()
                    } else if let Ok((hits, _)) = self.fast_index.search_natural(raw_p, 1) {
                        hits.first()
                            .map(|h| h.full_path.clone())
                            .unwrap_or_else(|| direct.to_path_buf())
                    } else {
                        direct.to_path_buf()
                    };
                    image_intel::analyze_image_file(&resolved, reverse_web)?
                } else {
                    image_intel::analyze_clipboard_or_screen(
                        reverse_web && target.is_none(),
                        self.hud_hwnd_raw,
                        Some(&self.hud_state),
                    )?
                };
                let mut lines = vec![
                    DrawerLine {
                        tag: "IMG".into(),
                        text: format!(
                            "{}: {}x{} ({}) | dHash: {} | Luma: {:.0} | Sharpness: {:.1}",
                            rep.source_label,
                            rep.width,
                            rep.height,
                            rep.aspect_ratio,
                            rep.dhash_hex,
                            rep.mean_luma,
                            rep.sharpness_score
                        ),
                        action_cmd: Some(format!("__copy:{}", rep.dhash_hex)),
                    },
                    DrawerLine {
                        tag: "COL".into(),
                        text: rep
                            .palette
                            .iter()
                            .map(|c| format!("{} {} ({:.0}%)", c.hex, c.label, c.coverage_pct))
                            .collect::<Vec<_>>()
                            .join(" | "),
                        action_cmd: None,
                    },
                ];
                if !rep.exif_hints.is_empty() {
                    lines.push(DrawerLine {
                        tag: "EXIF".into(),
                        text: rep.exif_hints.join(" | "),
                        action_cmd: None,
                    });
                }
                if !rep.ocr_text.is_empty() {
                    lines.push(DrawerLine {
                        tag: "OCR".into(),
                        text: rep.ocr_text.chars().take(240).collect(),
                        action_cmd: Some(format!("__copy:{}", rep.ocr_text)),
                    });
                }
                if let Some(ref web_sum) = rep.web_context_summary {
                    lines.push(DrawerLine {
                        tag: "WEB".into(),
                        text: web_sum.clone(),
                        action_cmd: None,
                    });
                }
                for (lbl, link) in &rep.reverse_lookup_links {
                    lines.push(DrawerLine {
                        tag: "LINK".into(),
                        text: format!("{} — {}", lbl, link),
                        action_cmd: Some(link.clone()),
                    });
                }
                let summary = format!(
                    "Analyzed {} ({}x{}, {} dominant colors).",
                    rep.source_label,
                    rep.width,
                    rep.height,
                    rep.palette.len()
                );
                Ok(CommandOutcome {
                    status_line: summary.clone(),
                    spoken_text: Some(summary),
                    drawer_title: Some("Local Image Intelligence & Web Lookup".into()),
                    drawer_lines: lines,
                    copy_payload: Some(format!("dHash: {}", rep.dhash_hex)),
                    workflow_suggestion: None,
                })
            }
            Intent::SolveStem { query } => {
                if let Some(res) = solver::try_solve(&query) {
                    let _ = vision_ocr::write_clipboard_text(&res.answer);
                    let steps_spoken = res.steps.join(". ");
                    let lines = res
                        .steps
                        .into_iter()
                        .map(|s| DrawerLine {
                            tag: "STEP".into(),
                            text: s,
                            action_cmd: None,
                        })
                        .collect();
                    return Ok(CommandOutcome {
                        status_line: format!("{} (copied)", res.summary),
                        spoken_text: Some(format!("{}. {}", res.summary, steps_spoken)),
                        drawer_title: Some("Symbolic STEM Solver (Tier 1 Local)".into()),
                        drawer_lines: lines,
                        copy_payload: Some(res.answer),
                        workflow_suggestion: None,
                    });
                }
                if let Ok(search) =
                    private_search::search_ephemeral(&query, self.searxng_url.as_deref())
                {
                    if !search.hits.is_empty() {
                        let mut lines: Vec<DrawerLine> = search
                            .key_points
                            .iter()
                            .map(|p| DrawerLine { tag: "SOL".into(), text: p.clone(), action_cmd: None })
                            .collect();
                        lines.push(DrawerLine {
                            tag: "AI".into(),
                            text: "Need deeper breakdown? Open Google AI Mode (udm=50)".into(),
                            action_cmd: Some(format!("ask ai mode {} step by step", query)),
                        });
                        return Ok(CommandOutcome {
                            status_line: search.summary.chars().take(110).collect(),
                            spoken_text: Some(search.summary.clone()),
                            drawer_title: Some("Tier 2 STEM Web Lookup".into()),
                            drawer_lines: lines,
                            copy_payload: Some(search.summary.clone()),
                            workflow_suggestion: None,
                        });
                    }
                }
                self.escalate_to_google_ai_mode(&format!("{} step by step solution", query))
            }
            Intent::PrivateSearch { query, searxng_set } => {
                if let Some(url) = searxng_set {
                    self.searxng_url = (!url.is_empty() && url != "off").then_some(url.clone());
                    return Ok(CommandOutcome::simple(match &self.searxng_url {
                        Some(u) => format!("Ephemeral SearXNG set to {}", u),
                        None => "Cleared SearXNG endpoint".into(),
                    }));
                }
                if let Ok(report) =
                    private_search::search_ephemeral(&query, self.searxng_url.as_deref())
                {
                    let mut lines: Vec<DrawerLine> = Vec::new();
                    if !report.summary.trim().is_empty() {
                        lines.push(DrawerLine {
                            tag: "ANS".into(),
                            text: format!("Direct Answer: {}", report.summary),
                            action_cmd: Some(format!("__copy:{}", report.summary)),
                        });
                    }
                    for p in &report.key_points {
                        lines.push(DrawerLine {
                            tag: "FACT".into(),
                            text: p.clone(),
                            action_cmd: None,
                        });
                    }
                    for hit in &report.hits {
                        lines.push(DrawerLine {
                            tag: "SRC".into(),
                            text: private_search::format_source_card_line(hit),
                            action_cmd: (!hit.url.is_empty()).then(|| hit.url.clone()),
                        });
                    }
                    lines.push(DrawerLine {
                        tag: "AI".into(),
                        text: "Want a deeper conversational synthesis? Escalate to Google AI Mode (udm=50)".into(),
                        action_cmd: Some(format!("ask ai mode {}", query)),
                    });
                    lines.push(DrawerLine {
                        tag: "PRIV".into(),
                        text: report.source_note.clone(),
                        action_cmd: None,
                    });
                    let status_preview: String = report.summary.chars().take(125).collect();
                    let full_answer = report.summary.clone();
                    return Ok(CommandOutcome {
                        status_line: status_preview,
                        spoken_text: Some(full_answer.clone()),
                        drawer_title: Some("Private Research (Zero History + BM25)".into()),
                        drawer_lines: lines,
                        copy_payload: Some(full_answer),
                        workflow_suggestion: None,
                    });
                }

                // Graceful Offline Fallback for PrivateSearch: check Zstd Vault first, then ChatEngine (zero dead errors!)
                let v_hits = self.vault.lookup(&query);
                if let Some(top) = v_hits.first() {
                    let ans = format!("{}: {}", top.topic, top.answer);
                    return Ok(CommandOutcome {
                        status_line: ans.clone(),
                        spoken_text: Some(ans.clone()),
                        drawer_title: Some("Offline Knowledge Vault (Search Fallback)".into()),
                        drawer_lines: vec![
                            DrawerLine { tag: "ANS".into(), text: ans.clone(), action_cmd: Some(format!("__copy:{}", ans)) },
                            DrawerLine { tag: "AI".into(), text: "Open in Google AI Mode (udm=50) when online".into(), action_cmd: Some(format!("ask ai mode {}", query)) },
                        ],
                        copy_payload: Some(ans),
                        workflow_suggestion: None,
                    });
                }

                let ctx = ChatContext {
                    study_mode_active: self.study.active,
                    study_block_note: self.study.badge_text(),
                    next_namaz_note: self.study.namaz_countdown_text(),
                    working_set_mb: sys_gov::get_working_set_mb(),
                    recent_command: None,
                };
                let reply = self.chat.respond_open_ended(&query, &ctx);
                let mut lines = vec![DrawerLine { tag: "OFFL".into(), text: reply.text.clone(), action_cmd: None }];
                for fu in reply.follow_ups {
                    let tag = if fu.starts_with("ask ai mode") { "AI" } else { "SUG" };
                    lines.push(DrawerLine { tag: tag.into(), text: fu.clone(), action_cmd: Some(fu) });
                }
                Ok(CommandOutcome {
                    status_line: reply.text.clone(),
                    spoken_text: Some(reply.text.clone()),
                    drawer_title: Some("Offline Contextual Fallback".into()),
                    drawer_lines: lines,
                    copy_payload: Some(reply.text),
                    workflow_suggestion: None,
                })
            }
            Intent::AnalyzeCode { target } => {
                let clip = vision_ocr::read_clipboard_text().unwrap_or_default();
                let mut report = code_assist::analyze_target_or_snippet(target.as_deref(), &clip);
                let tb = vision_ocr::diagnose_offline_traceback(&clip);
                let mut lines = Vec::new();
                if let Some(fix) = tb {
                    lines.push(DrawerLine {
                        tag: "CRIT".into(),
                        text: fix.to_string(),
                        action_cmd: None,
                    });
                }
                for f in &report.findings {
                    lines.push(DrawerLine {
                        tag: f.severity.tag().into(),
                        text: format!("L{}:{} [{}] {}", f.line, f.col, f.rule, f.message),
                        action_cmd: f.diff_patch.clone(),
                    });
                    if let Some(ref patch) = f.diff_patch {
                        for pl in patch.lines() {
                            lines.push(DrawerLine {
                                tag: "DIFF".into(),
                                text: pl.to_string(),
                                action_cmd: Some(format!("__copy:{}", patch)),
                            });
                        }
                    }
                }
                for note in report.external_notes.drain(..) {
                    lines.push(DrawerLine {
                        tag: "LINT".into(),
                        text: note,
                        action_cmd: None,
                    });
                }
                if lines.is_empty() {
                    lines.push(DrawerLine {
                        tag: "OK".into(),
                        text: if clip.trim().is_empty() {
                            "Clipboard is empty. Copy code or pass a file path (e.g. 'analyze code src/main.rs').".into()
                        } else {
                            format!(
                                "No AST flaws found in {} snippet (max complexity {} = {}).",
                                report.language.name(),
                                report.max_complexity.0,
                                report.max_complexity.1
                            )
                        },
                        action_cmd: None,
                    });
                }
                let patch_copy = report.first_patch().or_else(|| tb.map(str::to_string));
                let summary = report.format_summary();
                Ok(CommandOutcome {
                    status_line: summary.clone(),
                    spoken_text: Some(summary),
                    drawer_title: Some(format!("AST Code Audit ({})", report.language.name())),
                    drawer_lines: lines,
                    copy_payload: patch_copy,
                    workflow_suggestion: None,
                })
            }
            Intent::VideoEdit { instruction } => {
                let is_preview_only = instruction.to_lowercase().starts_with("plan edit ");
                let plan = video_editor::parse_edit_request(&instruction, &self.paths)?;
                let json_preview = plan.to_pretty_json();
                let mut lines: Vec<DrawerLine> = Vec::new();
                lines.push(DrawerLine {
                    tag: "PLAN".into(),
                    text: format!(
                        "Input: {} -> Output: {} (Encoder: {})",
                        plan.input_video, plan.output_video, plan.encoder
                    ),
                    action_cmd: None,
                });
                if !plan.keep_intervals.is_empty() {
                    lines.push(DrawerLine {
                        tag: "DSP".into(),
                        text: format!("Silence cuts: {} speech segments kept", plan.keep_intervals.len()),
                        action_cmd: None,
                    });
                }
                if !plan.beat_timestamps.is_empty() {
                    lines.push(DrawerLine {
                        tag: "BEAT".into(),
                        text: format!(
                            "Detected {} beat onsets (~{:.0} BPM)",
                            plan.beat_timestamps.len(),
                            plan.estimated_bpm
                        ),
                        action_cmd: None,
                    });
                }
                for jl in json_preview.lines().take(18) {
                    lines.push(DrawerLine {
                        tag: "JSON".into(),
                        text: jl.to_string(),
                        action_cmd: None,
                    });
                }

                if is_preview_only {
                    self.pending_video_plan = Some(plan.clone());
                    lines.push(DrawerLine {
                        tag: "ACT".into(),
                        text: "Click to Render This Edit Plan Now".into(),
                        action_cmd: Some("__render_pending_video".into()),
                    });
                    return Ok(CommandOutcome {
                        status_line: "Edit plan ready — inspect JSON or click Render".into(),
                        spoken_text: Some("Video edit plan compiled.".into()),
                        drawer_title: Some("Video Edit Plan Preview".into()),
                        drawer_lines: lines,
                        copy_payload: Some(plan.cli_preview),
                        workflow_suggestion: None,
                    });
                }

                let res = video_editor::execute_edit_plan(&plan, &self.paths, on_video_progress)?;
                lines.push(DrawerLine {
                    tag: "DONE".into(),
                    text: res.clone(),
                    action_cmd: Some(plan.output_video.clone()),
                });
                Ok(CommandOutcome {
                    status_line: res.clone(),
                    spoken_text: Some(res),
                    drawer_title: Some("Autonomous Video Render".into()),
                    drawer_lines: lines,
                    copy_payload: Some(plan.cli_preview),
                    workflow_suggestion: None,
                })
            }
            Intent::VoiceControl { action } => {
                if action == "stop speaking" || action == "stop talking" {
                    if let Some(ref engine) = self.tts {
                        engine.stop();
                    }
                    return Ok(CommandOutcome {
                        status_line: "Voice playback stopped.".into(),
                        spoken_text: None,
                        drawer_title: None,
                        drawer_lines: Vec::new(),
                        copy_payload: None,
                        workflow_suggestion: None,
                    });
                }
                if action == "pause talking" {
                    if let Some(ref engine) = self.tts {
                        engine.pause();
                    }
                    return Ok(CommandOutcome::simple("Paused voice playback."));
                }
                if action == "resume talking" {
                    if let Some(ref engine) = self.tts {
                        engine.resume();
                    }
                    return Ok(CommandOutcome::simple("Resumed voice playback."));
                }
                if action == "next sentence" {
                    if let Some(ref engine) = self.tts {
                        engine.next_sentence();
                    }
                    return Ok(CommandOutcome::simple("Skipped to next sentence."));
                }
                if let Some(phrase) = action.strip_prefix("say:") {
                    if let Some(ref engine) = self.tts {
                        engine.speak(phrase)?;
                        return Ok(CommandOutcome::with_drawer(
                            "Offline Irish TTS",
                            format!("Speaking: {}", phrase),
                            vec![DrawerLine {
                                tag: "TTS".into(),
                                text: phrase.to_string(),
                                action_cmd: None,
                            }],
                        ));
                    }
                    return Ok(CommandOutcome::simple("Offline TTS engine unavailable."));
                }
                if matches!(action.as_str(), "setup voice" | "install voice" | "install irish voice") {
                    let msg = voice::install_irish_voice_sync(&self.paths)?;
                    return Ok(CommandOutcome::with_drawer(
                        "Irish Female Voice Setup",
                        msg.clone(),
                        vec![DrawerLine {
                            tag: "OK".into(),
                            text: msg,
                            action_cmd: Some("voice test".into()),
                        }],
                    ));
                }
                if action == "voice test" || action == "test voice" {
                    let msg = "Hello boss, all systems are online.";
                    if let Some(ref engine) = self.tts {
                        engine.speak(msg)?;
                    }
                    let status = self
                        .tts
                        .as_ref()
                        .map(|e| e.status_summary(&self.paths))
                        .unwrap_or_default();
                    let mut lines: Vec<DrawerLine> = status
                        .lines()
                        .map(|l| DrawerLine {
                            tag: "VOICE".into(),
                            text: l.to_string(),
                            action_cmd: None,
                        })
                        .collect();
                    if self.paths.resolve_piper().is_none() {
                        lines.push(DrawerLine {
                            tag: "ACT".into(),
                            text: "Install Offline Irish Female Voice (~84 MB)".into(),
                            action_cmd: Some("__install_irish_voice".into()),
                        });
                    }
                    return Ok(CommandOutcome {
                        status_line: "Speaking Irish female voice test...".into(),
                        spoken_text: None,
                        drawer_title: Some("Voice Test & Diagnostics".into()),
                        drawer_lines: lines,
                        copy_payload: Some(status),
                        workflow_suggestion: None,
                    });
                }
                let report = if let Some(ref engine) = self.tts {
                    engine.status_summary(&self.paths)
                } else {
                    "TTS engine failed to initialize".into()
                };
                let mut lines: Vec<DrawerLine> = report
                    .lines()
                    .map(|l| DrawerLine {
                        tag: "VOICE".into(),
                        text: l.to_string(),
                        action_cmd: None,
                    })
                    .collect();
                if self.paths.resolve_piper().is_none() {
                    lines.push(DrawerLine {
                        tag: "ACT".into(),
                        text: "Install Offline Irish Female Voice (~84 MB)".into(),
                        action_cmd: Some("__install_irish_voice".into()),
                    });
                }
                if !matches!(voice::check_microphone_permission(), MicPermissionStatus::Allowed) {
                    lines.push(DrawerLine {
                        tag: "ACT".into(),
                        text: "Enable Microphone (Open Windows Privacy Settings)".into(),
                        action_cmd: Some("__open_mic_settings".into()),
                    });
                }
                Ok(CommandOutcome {
                    status_line: "Voice pipeline diagnostics".into(),
                    spoken_text: None,
                    drawer_title: Some("Offline Voice Diagnostics".into()),
                    drawer_lines: lines,
                    copy_payload: Some(report),
                    workflow_suggestion: None,
                })
            }
            Intent::SetReminder { minutes, message } => {
                let msg = self.pomodoro.add_reminder(minutes, message);
                Ok(CommandOutcome::simple(msg))
            }
            Intent::AudioControl { action } => {
                let msg = sys_gov::control_audio(&action)?;
                Ok(CommandOutcome::simple(msg))
            }
            Intent::NoteCommand { action, text } => {
                if action == "save" {
                    let msg = sys_gov::save_quick_note(&self.paths.notes_dir, &self.sandbox, &text)?;
                    Ok(CommandOutcome::simple(msg))
                } else {
                    let found = sys_gov::search_notes(&self.paths.notes_dir, &text);
                    if found.is_empty() {
                        return Ok(CommandOutcome::simple("No matching local notes found."));
                    }
                    let lines = found
                        .iter()
                        .map(|(f, prev)| DrawerLine {
                            tag: "NOTE".into(),
                            text: format!("{}: {}", f, prev),
                            action_cmd: Some(self.paths.notes_dir.join(f).to_string_lossy().into_owned()),
                        })
                        .collect();
                    Ok(CommandOutcome {
                        status_line: format!("Found {} note(s)", found.len()),
                        spoken_text: None,
                        drawer_title: Some("Local Markdown Notes".into()),
                        drawer_lines: lines,
                        copy_payload: None,
                        workflow_suggestion: None,
                    })
                }
            }
            Intent::StudyControl { action, arg } => {
                match action.as_str() {
                    "enable" => {
                        let _ = self.launcher.activate_workspace("study", Some(&self.memory));
                        let lines_raw = self.study.enable(&self.memory, &self.paths);
                        self.hud_state.set_live_badges(
                            self.study.badge_text(),
                            self.study.namaz_countdown_text(),
                            None,
                        );
                        let lines = lines_raw
                            .into_iter()
                            .map(|l| DrawerLine { tag: "STUDY".into(), text: l, action_cmd: None })
                            .collect();
                        let msg = "Autonomous NEET Study Mode activated. Lecture context anchored, Watchdog locked, hydration timer, and Jafari Namaz auto-pause online.";
                        return Ok(CommandOutcome {
                            status_line: "NEET Study Mode LOCKED & ACTIVE".into(),
                            spoken_text: Some(msg.into()),
                            drawer_title: Some("Autonomous NEET Study Mode (Tamper-Proof)".into()),
                            drawer_lines: lines,
                            copy_payload: None,
                            workflow_suggestion: None,
                        });
                    }
                    "disable" | "toggle" if self.study.is_locked() => {
                        let (msg, challenge_lines) = self.study.begin_emergency_unlock();
                        let confirm_cmd = self
                            .study
                            .pending_unlock
                            .as_ref()
                            .map(|c| format!("emergency unlock confirm {}", c.phrase));
                        let mut lines: Vec<DrawerLine> = challenge_lines
                            .into_iter()
                            .map(|l| DrawerLine { tag: "LOCK".into(), text: l, action_cmd: None })
                            .collect();
                        if let Some(ref ccmd) = confirm_cmd {
                            lines.push(DrawerLine {
                                tag: "ACT".into(),
                                text: "Click after 45s to Confirm Emergency Unlock".into(),
                                action_cmd: Some(ccmd.clone()),
                            });
                        }
                        return Ok(CommandOutcome {
                            status_line: "Study Mode Locked — 45s emergency override required".into(),
                            spoken_text: Some(msg),
                            drawer_title: Some("Study Mode Tamper-Proof Lock".into()),
                            drawer_lines: lines,
                            copy_payload: confirm_cmd,
                            workflow_suggestion: None,
                        });
                    }
                    "disable" => {
                        self.study.disable_legitimately(&self.memory);
                        return Ok(CommandOutcome::simple("Study Mode is not active."));
                    }
                    "toggle" => {
                        let _ = self.launcher.activate_workspace("study", Some(&self.memory));
                        let lines_raw = self.study.enable(&self.memory, &self.paths);
                        self.hud_state.set_live_badges(
                            self.study.badge_text(),
                            self.study.namaz_countdown_text(),
                            None,
                        );
                        let lines = lines_raw
                            .into_iter()
                            .map(|l| DrawerLine { tag: "STUDY".into(), text: l, action_cmd: None })
                            .collect();
                        return Ok(CommandOutcome {
                            status_line: "NEET Study Mode LOCKED & ACTIVE".into(),
                            spoken_text: Some("Autonomous NEET Study Mode activated.".into()),
                            drawer_title: Some("Autonomous NEET Study Mode (Tamper-Proof)".into()),
                            drawer_lines: lines,
                            copy_payload: None,
                            workflow_suggestion: None,
                        });
                    }
                    "emergency_begin" => {
                        let (msg, challenge_lines) = self.study.begin_emergency_unlock();
                        let confirm_cmd = self
                            .study
                            .pending_unlock
                            .as_ref()
                            .map(|c| format!("emergency unlock confirm {}", c.phrase));
                        let mut lines: Vec<DrawerLine> = challenge_lines
                            .into_iter()
                            .map(|l| DrawerLine { tag: "LOCK".into(), text: l, action_cmd: None })
                            .collect();
                        if let Some(ref ccmd) = confirm_cmd {
                            lines.push(DrawerLine {
                                tag: "ACT".into(),
                                text: "Confirm Emergency Unlock (valid after 45s wait)".into(),
                                action_cmd: Some(ccmd.clone()),
                            });
                        }
                        return Ok(CommandOutcome {
                            status_line: msg.clone(),
                            spoken_text: Some(msg),
                            drawer_title: Some("Emergency Study Unlock Challenge".into()),
                            drawer_lines: lines,
                            copy_payload: confirm_cmd,
                            workflow_suggestion: None,
                        });
                    }
                    "emergency_confirm" => {
                        let msg = self.study.complete_emergency_unlock(&arg, &self.memory)?;
                        self.hud_state.set_live_badges(None, self.study.namaz_countdown_text(), None);
                        return Ok(CommandOutcome::simple(msg));
                    }
                    "allow_current" => {
                        let msg = self.study.allow_current_foreground(&self.memory);
                        return Ok(CommandOutcome::simple(msg));
                    }
                    "set_water" => {
                        let mins: u32 = arg
                            .split_whitespace()
                            .find_map(|w| w.trim_end_matches('m').parse::<u32>().ok())
                            .ok_or_else(|| anyhow::anyhow!("Pass minutes like 'set water interval 45'"))?;
                        let msg = self.study.set_water_interval(mins, &self.memory);
                        return Ok(CommandOutcome::simple(msg));
                    }
                    "set_browser" => {
                        let hint = arg.trim().to_lowercase();
                        if hint.is_empty() {
                            anyhow::bail!("Pass browser name like 'set default browser zen'");
                        }
                        self.study.default_browser_hint = hint.clone();
                        self.study.save_state(&self.memory);
                        return Ok(CommandOutcome::simple(format!(
                            "Default browser hint saved as '{}'.",
                            hint
                        )));
                    }
                    "stats" => {
                        let today = Local::now().format("%Y-%m-%d").to_string();
                        let stats = self.memory.load_today_study_analytics(&today);
                        let mut lines: Vec<DrawerLine> = if stats.is_empty() {
                            vec![DrawerLine {
                                tag: "STAT".into(),
                                text: "No completed subject blocks logged yet today — keep your lecture open.".into(),
                                action_cmd: None,
                            }]
                        } else {
                            stats
                                .into_iter()
                                .map(|(subj, focused_secs, blocked, water, namaz)| DrawerLine {
                                    tag: "STAT".into(),
                                    text: format!(
                                        "{}: {:.1}m focused | {} distractions blocked | {} hydration | {} namaz",
                                        subj,
                                        focused_secs as f64 / 60.0,
                                        blocked,
                                        water,
                                        namaz
                                    ),
                                    action_cmd: None,
                                })
                                .collect()
                        };
                        for l in self.study.status_lines() {
                            lines.push(DrawerLine { tag: "STUDY".into(), text: l, action_cmd: None });
                        }
                        return Ok(CommandOutcome {
                            status_line: "Today's NEET Study Analytics".into(),
                            spoken_text: Some("Showing today's study analytics by subject.".into()),
                            drawer_title: Some("NEET Study Analytics & Subject Log".into()),
                            drawer_lines: lines,
                            copy_payload: None,
                            workflow_suggestion: None,
                        });
                    }
                    "im_back" => {
                        let (msg, _restored) = self.study.resume_from_break_or_namaz(&self.memory);
                        return Ok(CommandOutcome {
                            status_line: msg.clone(),
                            spoken_text: Some(msg),
                            drawer_title: None,
                            drawer_lines: Vec::new(),
                            copy_payload: None,
                            workflow_suggestion: None,
                        });
                    }
                    "set_schedule" => {
                        let (start_m, end_m) = parse_schedule_window(&arg)
                            .ok_or_else(|| anyhow::anyhow!("Use format like 'set study schedule 8am to 6am' or '8:00 AM - 10:00 PM'"))?;
                        let msg = self.study.set_schedule(start_m, end_m, &self.memory);
                        return Ok(CommandOutcome::with_drawer(
                            "Study Schedule Updated",
                            msg.clone(),
                            vec![DrawerLine { tag: "SCHED".into(), text: msg, action_cmd: None }],
                        ));
                    }
                    "namaz_times" => {
                        let (pt, _) = namaz::today_jafari_times(&self.study.location);
                        let lines_raw = pt.format_summary_lines();
                        let lines = lines_raw
                            .into_iter()
                            .map(|l| DrawerLine { tag: "NAMAZ".into(), text: l, action_cmd: None })
                            .collect();
                        let summary = format!(
                            "Jafari times ({}): Fajr {}, Dhuhr {}, Maghrib {}, Isha {}.",
                            pt.city,
                            namaz::fmt_min_12h(pt.fajr_min),
                            namaz::fmt_min_12h(pt.dhuhr_min),
                            namaz::fmt_min_12h(pt.maghrib_min),
                            namaz::fmt_min_12h(pt.isha_min)
                        );
                        return Ok(CommandOutcome {
                            status_line: summary.clone(),
                            spoken_text: Some(summary),
                            drawer_title: Some("Shia Ithna Ashari (Jafari) Prayer Times".into()),
                            drawer_lines: lines,
                            copy_payload: None,
                            workflow_suggestion: None,
                        });
                    }
                    "set_location" => {
                        let nums: Vec<f64> = arg
                            .split_whitespace()
                            .filter_map(|w| w.parse::<f64>().ok())
                            .collect();
                        let loc = if nums.len() >= 3 {
                            namaz::LocationConfig {
                                city: "Custom Coords".into(),
                                lat: nums[0],
                                lon: nums[1],
                                tz_offset_hours: nums[2],
                            }
                        } else if let Some(city_cfg) = namaz::lookup_offline_city(&arg) {
                            city_cfg
                        } else {
                            anyhow::bail!("Unknown offline city '{}'. Pass e.g. 'set location Lucknow' or 'set coords 28.6 77.2 5.5'", arg);
                        };
                        let msg = self.study.set_location(loc, &self.memory);
                        return Ok(CommandOutcome::with_drawer(
                            "Prayer Location Updated",
                            msg.clone(),
                            vec![DrawerLine { tag: "NAMAZ".into(), text: msg, action_cmd: None }],
                        ));
                    }
                    "allow" => {
                        let term = if arg.is_empty() {
                            self.study
                                .lecture
                                .as_ref()
                                .map(|l| l.title.clone())
                                .unwrap_or_else(|| "lecture".into())
                        } else {
                            arg
                        };
                        let msg = self.study.allow_term(&term, &self.memory);
                        return Ok(CommandOutcome::simple(msg));
                    }
                    _ => {
                        let lines: Vec<DrawerLine> = self
                            .study
                            .status_lines()
                            .into_iter()
                            .map(|l| DrawerLine { tag: "STUDY".into(), text: l, action_cmd: None })
                            .collect();
                        return Ok(CommandOutcome {
                            status_line: "Study Mode Status".into(),
                            spoken_text: None,
                            drawer_title: Some("NEET Study Mode Overview".into()),
                            drawer_lines: lines,
                            copy_payload: None,
                            workflow_suggestion: None,
                        });
                    }
                }
            }
            Intent::Chat { raw } => {
                let ctx = ChatContext {
                    study_mode_active: self.study.active,
                    study_block_note: self.study.badge_text(),
                    next_namaz_note: self.study.namaz_countdown_text(),
                    working_set_mb: sys_gov::get_working_set_mb(),
                    recent_command: None,
                };
                if let Some(reply) = self.chat.respond(&raw, &ctx) {
                    if let Some(guard) = self.study.check_internal_query(&raw, reply.is_off_topic_in_study) {
                        if guard.return_to_lecture {
                            return Ok(CommandOutcome {
                                status_line: "__study_collapse_to_lecture".into(),
                                spoken_text: guard.spoken_alert,
                                drawer_title: None,
                                drawer_lines: Vec::new(),
                                copy_payload: None,
                                workflow_suggestion: None,
                            });
                        }
                        return Ok(CommandOutcome {
                            status_line: guard.status_line,
                            spoken_text: guard.spoken_alert,
                            drawer_title: guard.drawer_title,
                            drawer_lines: guard
                                .drawer_lines
                                .into_iter()
                                .map(|t| DrawerLine { tag: "GUARD".into(), text: t, action_cmd: None })
                                .collect(),
                            copy_payload: None,
                            workflow_suggestion: None,
                        });
                    }
                    let mut lines = vec![DrawerLine {
                        tag: "CHAT".into(),
                        text: reply.text.clone(),
                        action_cmd: None,
                    }];
                    for fu in reply.follow_ups {
                        lines.push(DrawerLine {
                            tag: "SUG".into(),
                            text: fu.clone(),
                            action_cmd: Some(fu),
                        });
                    }
                    return Ok(CommandOutcome {
                        status_line: reply.text.clone(),
                        spoken_text: Some(reply.text.clone()),
                        drawer_title: Some("F.R.I.D.A.Y.".into()),
                        drawer_lines: lines,
                        copy_payload: Some(reply.text),
                        workflow_suggestion: None,
                    });
                }
                Ok(CommandOutcome::simple("I'm listening—what would you like to do?"))
            }
            Intent::NamazReply { text } => {
                if let Some((msg, lines_raw)) =
                    self.study.handle_namaz_reply(&text, &self.memory, Local::now())
                {
                    self.hud_state.set_live_badges(
                        self.study.badge_text(),
                        self.study.namaz_countdown_text(),
                        None,
                    );
                    let lines = lines_raw
                        .into_iter()
                        .map(|l| DrawerLine {
                            tag: "NAMAZ".into(),
                            text: l,
                            action_cmd: None,
                        })
                        .collect();
                    return Ok(CommandOutcome {
                        status_line: msg.clone(),
                        spoken_text: Some(msg),
                        drawer_title: Some("Namaz & Study Flow".into()),
                        drawer_lines: lines,
                        copy_payload: None,
                        workflow_suggestion: None,
                    });
                }
                let ctx = ChatContext {
                    study_mode_active: self.study.active,
                    study_block_note: self.study.badge_text(),
                    next_namaz_note: self.study.namaz_countdown_text(),
                    working_set_mb: sys_gov::get_working_set_mb(),
                    recent_command: None,
                };
                let reply = self
                    .chat
                    .respond(&text, &ctx)
                    .unwrap_or_else(|| self.chat.respond_open_ended(&text, &ctx));
                Ok(CommandOutcome {
                    status_line: reply.text.clone(),
                    spoken_text: Some(reply.text.clone()),
                    drawer_title: Some("F.R.I.D.A.Y.".into()),
                    drawer_lines: vec![DrawerLine {
                        tag: "CHAT".into(),
                        text: reply.text,
                        action_cmd: None,
                    }],
                    copy_payload: None,
                    workflow_suggestion: None,
                })
            }
            Intent::PluginCommand { action, arg } => match action.as_str() {
                "list" => {
                    let lines_raw = self.plugins.list_plugins_lines();
                    let lines: Vec<DrawerLine> = lines_raw
                        .into_iter()
                        .enumerate()
                        .map(|(i, l)| DrawerLine {
                            tag: if i == 0 { "DIR".into() } else { "SKIL".into() },
                            text: l,
                            action_cmd: None,
                        })
                        .collect();
                    let n = self.plugins.skills.len();
                    Ok(CommandOutcome {
                        status_line: format!("{} hot-reloadable skill plugin(s) loaded.", n),
                        spoken_text: Some(format!("Loaded {} composable skill plugins.", n)),
                        drawer_title: Some("Composable Skill & Plugin Registry".into()),
                        drawer_lines: lines,
                        copy_payload: Some(self.plugins.plugins_dir.to_string_lossy().into_owned()),
                        workflow_suggestion: None,
                    })
                }
                "reload" => {
                    let cnt = self.plugins.reload()?;
                    let msg = format!("Reloaded {} skill plugin(s) cleanly from disk.", cnt);
                    Ok(CommandOutcome::simple(msg))
                }
                "create" => {
                    let dir = self.plugins.create_plugin_scaffold(&arg, "presentation")?;
                    let msg = format!("Created editable plugin scaffold at {}", dir.display());
                    Ok(CommandOutcome::with_drawer(
                        "New Skill Plugin Created",
                        msg.clone(),
                        vec![
                            DrawerLine { tag: "DIR".into(), text: msg, action_cmd: Some(format!("__open_folder:{}", dir.display())) },
                            DrawerLine { tag: "ACT".into(), text: format!("Test New Plugin '{}'", arg.trim()), action_cmd: Some(format!("test plugin {}", arg.trim())) },
                        ],
                    ))
                }
                "test" => {
                    let out = self.plugins.test_plugin(&arg)?;
                    let lines = out
                        .into_iter()
                        .map(|l| DrawerLine { tag: "TEST".into(), text: l, action_cmd: None })
                        .collect();
                    Ok(CommandOutcome::with_drawer(
                        "Sandboxed Rhai Plugin Test Passed",
                        format!("Plugin '{}' verified cleanly.", arg),
                        lines,
                    ))
                }
                _ => Ok(CommandOutcome::simple("Unknown plugin action.")),
            },
            Intent::DesktopAgent { goal } => {
                let out = self.desktop_agent.execute_goal(
                    &goal,
                    false,
                    &self.paths,
                    &mut self.plugins,
                    on_video_progress,
                )?;
                Ok(desktop_outcome_to_command_outcome(out))
            }
            Intent::DesktopConfirm { accept } => {
                let out = self.desktop_agent.confirm_pending(
                    accept,
                    &self.paths,
                    &mut self.plugins,
                    on_video_progress,
                )?;
                Ok(desktop_outcome_to_command_outcome(out))
            }
            Intent::FindFiles { query } => {
                let (hits, elapsed_ms) = self.fast_index.search_natural(&query, 14)?;
                if hits.is_empty() {
                    return Ok(CommandOutcome::simple(format!(
                        "No local files matched '{}' ({:.1} ms | {}).",
                        query,
                        elapsed_ms,
                        self.fast_index.index_status_text()
                    )));
                }
                let mut lines: Vec<DrawerLine> = hits
                    .iter()
                    .map(|f| {
                        let ps = f.full_path.to_string_lossy().into_owned();
                        let tag = fast_search::file_type_tag(&f.full_path).to_string();
                        let parent = fast_search::truncated_parent(&f.full_path, 46);
                        DrawerLine {
                            tag,
                            text: format!("{}  |  {}  |  {} KB", f.file_name, parent, f.size_kb),
                            action_cmd: Some(format!("__open_path:{}", ps)),
                        }
                    })
                    .collect();
                if let Some(first) = hits.first() {
                    let ps = first.full_path.to_string_lossy().into_owned();
                    if let Some(craft) = CraftKind::from_file_ext(&first.full_path) {
                        lines.push(DrawerLine {
                            tag: "ACT".into(),
                            text: format!("Edit Top Hit in {}", craft.display_name()),
                            action_cmd: Some(format!("{} open {}", craft.alias(), ps)),
                        });
                    }
                    if let Some(parent) = first.full_path.parent() {
                        lines.push(DrawerLine {
                            tag: "ACT".into(),
                            text: format!("Open Folder ({})", parent.display()),
                            action_cmd: Some(format!("__open_folder:{}", parent.display())),
                        });
                    }
                }
                Ok(CommandOutcome {
                    status_line: format!(
                        "Found {} file(s) in {:.1} ms ({})",
                        hits.len(),
                        elapsed_ms,
                        self.fast_index.index_status_text()
                    ),
                    spoken_text: Some(format!("Found {} files.", hits.len())),
                    drawer_title: Some(format!("Fast OS Search ('{}' — {:.1} ms)", query, elapsed_ms)),
                    drawer_lines: lines,
                    copy_payload: hits.first().map(|f| f.full_path.to_string_lossy().into_owned()),
                    workflow_suggestion: None,
                })
            }
            Intent::FindInsideDocs { query } => {
                let (hits, elapsed_ms) =
                    self.fast_index
                        .search_inside_documents(&query, Some(&self.memory), 12)?;
                if hits.is_empty() {
                    return Ok(CommandOutcome::simple(format!(
                        "No indexed documents contained '{}' ({:.1} ms).",
                        query, elapsed_ms
                    )));
                }
                let lines = hits
                    .iter()
                    .map(|h| {
                        let ps = h.full_path.to_string_lossy().into_owned();
                        let tag = if h.type_tag.is_empty() {
                            fast_search::file_type_tag(&h.full_path).to_string()
                        } else {
                            h.type_tag.to_string()
                        };
                        let parent = fast_search::truncated_parent(&h.full_path, 38);
                        DrawerLine {
                            tag,
                            text: format!("{} ({} | {} KB) — {}", h.file_name, parent, h.size_kb, h.snippet),
                            action_cmd: Some(format!("__open_path:{}", ps)),
                        }
                    })
                    .collect();
                Ok(CommandOutcome {
                    status_line: format!("Matched inside {} document(s) in {:.1} ms", hits.len(), elapsed_ms),
                    spoken_text: Some(format!("Found {} matching documents.", hits.len())),
                    drawer_title: Some(format!("Inside-Document Search ('{}' — {:.1} ms)", query, elapsed_ms)),
                    drawer_lines: lines,
                    copy_payload: hits.first().map(|h| h.full_path.to_string_lossy().into_owned()),
                    workflow_suggestion: None,
                })
            }
            Intent::WindowManage { target, action } => {
                let msg = gui_auto::manage_window_by_title(&target, &action)?;
                Ok(CommandOutcome::simple(msg))
            }
            Intent::ClickTarget { spec } => {
                if let Ok(num) = spec.trim().parse::<usize>() {
                    let target = self
                        .hud_state
                        .inner
                        .lock()
                        .ok()
                        .and_then(|g| g.overlay_targets.iter().find(|t| t.index == num).cloned());
                    if let Some(t) = target {
                        gui_auto::click_at(t.center_x, t.center_y, false, false)?;
                        return Ok(CommandOutcome::simple(format!("Clicked #{} ({})", t.index, t.name)));
                    }
                }
                if let Some((target_part, type_part)) = spec.split_once(" and type ") {
                    let targets = gui_auto::find_uia_targets(target_part.trim())?;
                    if let Some(t) = targets.first() {
                        gui_auto::click_at(t.center_x, t.center_y, false, false)?;
                        std::thread::sleep(std::time::Duration::from_millis(80));
                        gui_auto::type_unicode_text(type_part.trim())?;
                        return Ok(CommandOutcome::simple(format!("Clicked '{}' and typed text.", t.name)));
                    }
                }
                let targets = gui_auto::find_uia_targets(&spec)?;
                if let Some(t) = targets.first() {
                    gui_auto::click_at(t.center_x, t.center_y, false, false)?;
                    return Ok(CommandOutcome::simple(format!("Clicked '{}'.", t.name)));
                }
                anyhow::bail!("No UI element matched '{}'", spec)
            }
            Intent::WorkspaceMode { mode } => {
                let msg = self.launcher.activate_workspace(&mode, Some(&self.memory))?;
                if mode == "study" {
                    let _ = self.study.enable(&self.memory, &self.paths);
                    let p = self.pomodoro.start_focus("Study", 50);
                    return Ok(CommandOutcome::simple(format!("{} {}", msg, p)));
                }
                Ok(CommandOutcome::simple(msg))
            }
            Intent::Pomodoro { action, subject } => match action.as_str() {
                "start" => {
                    let subj = if subject.is_empty() { "Study" } else { &subject };
                    let msg = self.pomodoro.start_focus(subj, 50);
                    let today = Local::now().format("%Y-%m-%d").to_string();
                    let _ = self.memory.log_study_block(&today, subj, 50, "Pomodoro started");
                    Ok(CommandOutcome::simple(msg))
                }
                "stop" => {
                    self.pomodoro.stop();
                    Ok(CommandOutcome::simple("Pomodoro stopped."))
                }
                _ => Ok(CommandOutcome::simple(self.pomodoro.start_break())),
            },
            Intent::VaultQuery { query, quiz, import_path } => {
                if let Some(p) = import_path {
                    let count = self.vault.import_notes_file(Path::new(&p), Some(&self.memory))?;
                    return Ok(CommandOutcome::simple(format!(
                        "Imported {} study cards into compressed Zstd + FTS5 vault.",
                        count
                    )));
                }
                if quiz {
                    let due = self.memory.due_card_ids();
                    let card = if !query.is_empty() {
                        self.vault.lookup(&query).into_iter().next().cloned()
                    } else if let Some(first_due) = due.first() {
                        self.vault.cards().iter().find(|c| &c.id == first_due).cloned()
                    } else {
                        self.vault.cards().first().cloned()
                    };
                    if let Some(c) = card {
                        self.active_quiz_card_id = Some(c.id.clone());
                        let lines = vec![
                            DrawerLine { tag: "Q".into(), text: c.prompt.clone(), action_cmd: None },
                            DrawerLine { tag: "ANS".into(), text: c.answer.clone(), action_cmd: None },
                            DrawerLine {
                                tag: "SM2".into(),
                                text: "Rate Easy (5) -> schedule next spaced repetition".into(),
                                action_cmd: Some(format!("__rate_sm2:{}:5", c.id)),
                            },
                            DrawerLine {
                                tag: "SM2".into(),
                                text: "Rate Hard (2) -> review again tomorrow".into(),
                                action_cmd: Some(format!("__rate_sm2:{}:2", c.id)),
                            },
                        ];
                        return Ok(CommandOutcome {
                            status_line: format!("[{}] {}", c.subject, c.topic),
                            spoken_text: Some(c.prompt),
                            drawer_title: Some(format!("SM-2 Flashcard: {}", c.topic)),
                            drawer_lines: lines,
                            copy_payload: Some(c.answer),
                            workflow_suggestion: None,
                        });
                    }
                    return Ok(CommandOutcome::simple("No vault cards matched."));
                }

                let matches = self.vault.lookup(&query);
                if matches.is_empty() {
                    return Ok(CommandOutcome::simple(format!("No offline card matched '{}'.", query)));
                }
                let first = matches[0];
                let lines = matches
                    .iter()
                    .take(5)
                    .map(|c| DrawerLine {
                        tag: c.subject.chars().take(4).collect::<String>().to_uppercase(),
                        text: format!("{}: {}", c.topic, c.answer),
                        action_cmd: None,
                    })
                    .collect();
                Ok(CommandOutcome {
                    status_line: format!("[{}] {}: {}", first.subject, first.topic, first.answer),
                    spoken_text: Some(first.answer.clone()),
                    drawer_title: Some("Offline Knowledge Vault (BM25)".into()),
                    drawer_lines: lines,
                    copy_payload: Some(first.answer.clone()),
                    workflow_suggestion: None,
                })
            }
            Intent::SystemAction { action, arg } => match action.as_str() {
                "game_lock" => Ok(CommandOutcome::simple("__toggle_game_lock")),
                "kill" => Ok(CommandOutcome::simple(sys_gov::kill_process_by_name(&arg)?)),
                "priority_high" => Ok(CommandOutcome::simple(sys_gov::set_process_priority_by_name(&arg, true)?)),
                "delete_file" => Ok(CommandOutcome::simple(sys_gov::safe_delete_file(&self.sandbox, Path::new(&arg))?)),
                "set_dns" => {
                    let parts: Vec<&str> = arg.split_whitespace().collect();
                    let iface = parts.first().copied().unwrap_or("Wi-Fi");
                    let dns1 = parts.get(1).copied();
                    let dns2 = parts.get(2).copied();
                    Ok(CommandOutcome::simple(sys_gov::set_dns_profile(iface, dns1, dns2)?))
                }
                "power" => Ok(CommandOutcome::simple(sys_gov::system_power_action(&arg)?)),
                "empty_bin" => Ok(CommandOutcome::simple(sys_gov::empty_recycle_bin()?)),
                "ip" => {
                    let ip = sys_gov::get_local_ipv4();
                    let _ = vision_ocr::write_clipboard_text(&ip);
                    Ok(CommandOutcome::with_drawer(
                        "Network Info",
                        format!("Local IP: {} (copied)", ip),
                        vec![DrawerLine { tag: "IP".into(), text: ip.clone(), action_cmd: Some(format!("__copy:{}", ip)) }],
                    ))
                }
                "clip" => {
                    let pinned = self.memory.list_pinned_clips();
                    let latest = self.clipboard_recent.clone().or_else(|| pinned.first().cloned());
                    if let Some(txt) = latest {
                        let preview: String = txt.chars().take(60).collect();
                        let lines = pinned
                            .into_iter()
                            .take(6)
                            .map(|c| DrawerLine {
                                tag: "CLIP".into(),
                                text: c.chars().take(90).collect(),
                                action_cmd: Some(format!("__copy:{}", c)),
                            })
                            .collect();
                        Ok(CommandOutcome {
                            status_line: format!("Last clip: {}", preview),
                            spoken_text: None,
                            drawer_title: Some("Clipboard History".into()),
                            drawer_lines: lines,
                            copy_payload: Some(txt),
                            workflow_suggestion: None,
                        })
                    } else {
                        Ok(CommandOutcome::simple("Clipboard history is empty."))
                    }
                }
                "trim_ram" => {
                    sys_gov::trim_working_set();
                    let ws = sys_gov::get_working_set_mb();
                    let msg = format!("Working set trimmed to {:.1} MB.", ws);
                    Ok(CommandOutcome::with_drawer(
                        "Memory Governor",
                        msg.clone(),
                        vec![DrawerLine {
                            tag: "RAM".into(),
                            text: format!("Current F.R.I.D.A.Y. Working Set: {:.2} MB (K32EmptyWorkingSet)", ws),
                            action_cmd: None,
                        }],
                    ))
                }
                "health" => {
                    let full = sys_gov::get_system_health();
                    let lines = full
                        .split(" | ")
                        .map(|seg| DrawerLine {
                            tag: "SYS".into(),
                            text: seg.to_string(),
                            action_cmd: None,
                        })
                        .collect();
                    let ws = sys_gov::get_working_set_mb();
                    Ok(CommandOutcome {
                        status_line: full,
                        spoken_text: Some(format!("All systems healthy. Using {:.0} megabytes of RAM.", ws)),
                        drawer_title: Some("System Health & Battery".into()),
                        drawer_lines: lines,
                        copy_payload: None,
                        workflow_suggestion: None,
                    })
                }
                "reindex" => {
                    self.artcraft = ArtCraftSuite::discover();
                    let extras = self.artcraft.launch_entries();
                    self.launcher.rebuild_index_with_extras(&[], &extras);
                    Ok(CommandOutcome::simple(format!(
                        "Reindexed {} Windows and ArtCraft apps.",
                        self.launcher.indexed_count()
                    )))
                }
                "scroll" => {
                    let n = arg.parse::<i32>().unwrap_or(-3);
                    gui_auto::scroll_vertical(n)?;
                    Ok(CommandOutcome::simple("Scrolled active window."))
                }
                "drag" => {
                    let nums: Vec<i32> = arg
                        .replace("to", " ")
                        .replace(',', " ")
                        .split_whitespace()
                        .filter_map(|w| w.parse::<i32>().ok())
                        .collect();
                    if nums.len() == 4 {
                        gui_auto::drag_and_drop(nums[0], nums[1], nums[2], nums[3])?;
                        Ok(CommandOutcome::simple(format!(
                            "Dragged ({},{}) to ({},{}).",
                            nums[0], nums[1], nums[2], nums[3]
                        )))
                    } else {
                        anyhow::bail!("Usage: drag x1 y1 to x2 y2")
                    }
                }
                _ => Ok(CommandOutcome::simple("Action complete.")),
            },
            Intent::OpenTarget { target, as_admin, snap } => {
                let q = if as_admin {
                    format!("{} as admin", target)
                } else {
                    target.clone()
                };
                let msg = self.launcher.launch(&q, Some(&self.memory))?;
                if let Some(snap_act) = snap {
                    std::thread::sleep(std::time::Duration::from_millis(380));
                    let _ = gui_auto::manage_window_by_title(&target, &snap_act);
                }
                Ok(CommandOutcome::simple(msg))
            }
            Intent::WebBrowserSearch { query } => {
                let encoded = query.replace(' ', "+");
                let url = format!("https://www.google.com/search?q={}", encoded);
                let _ = self.launcher.launch(&url, Some(&self.memory))?;
                Ok(CommandOutcome::simple(format!("Searching web for {}.", query)))
            }
            Intent::RawPassthrough { text } => {
                // Layer 1a: Active Study Mode Namaz / Internal Guard Replies
                if let Some((msg, lines_raw)) =
                    self.study.handle_namaz_reply(&text, &self.memory, Local::now())
                {
                    self.hud_state.set_live_badges(
                        self.study.badge_text(),
                        self.study.namaz_countdown_text(),
                        None,
                    );
                    let lines = lines_raw
                        .into_iter()
                        .map(|l| DrawerLine { tag: "NAMAZ".into(), text: l, action_cmd: None })
                        .collect();
                    return Ok(CommandOutcome {
                        status_line: msg.clone(),
                        spoken_text: Some(msg),
                        drawer_title: Some("Namaz & Study Flow".into()),
                        drawer_lines: lines,
                        copy_payload: None,
                        workflow_suggestion: None,
                    });
                }
                if let Some(guard) = self.study.check_internal_query(&text, false) {
                    return Ok(CommandOutcome {
                        status_line: if guard.return_to_lecture {
                            "__study_collapse_to_lecture".into()
                        } else {
                            guard.status_line
                        },
                        spoken_text: guard.spoken_alert,
                        drawer_title: guard.drawer_title,
                        drawer_lines: guard
                            .drawer_lines
                            .into_iter()
                            .map(|t| DrawerLine { tag: "GUARD".into(), text: t, action_cmd: None })
                            .collect(),
                        copy_payload: None,
                        workflow_suggestion: None,
                    });
                }

                // Layer 1b: Installed App / URL / Direct Launch
                if let Ok(msg) = self.launcher.launch(&text, Some(&self.memory)) {
                    return Ok(CommandOutcome::simple(msg));
                }

                // Layer 1c: Local STEM / Symbolic Math Solver even without 'solve ' prefix
                if let Some(res) = solver::try_solve(&text) {
                    let _ = vision_ocr::write_clipboard_text(&res.answer);
                    let lines = res
                        .steps
                        .into_iter()
                        .map(|s| DrawerLine { tag: "STEP".into(), text: s, action_cmd: None })
                        .collect();
                    return Ok(CommandOutcome {
                        status_line: format!("{} (copied)", res.summary),
                        spoken_text: Some(res.summary),
                        drawer_title: Some("Local Symbolic Solver".into()),
                        drawer_lines: lines,
                        copy_payload: Some(res.answer),
                        workflow_suggestion: None,
                    });
                }

                // Layer 2: Question / Factual Sentences -> Offline Knowledge Vault OR Private Research
                let low = text.trim().to_lowercase();
                let is_question = low.ends_with('?')
                    || low.starts_with("why ")
                    || low.starts_with("how ")
                    || low.starts_with("what ")
                    || low.starts_with("who ")
                    || low.starts_with("when ")
                    || low.starts_with("where ")
                    || low.starts_with("which ")
                    || low.starts_with("is ")
                    || low.starts_with("are ")
                    || low.starts_with("can ")
                    || low.starts_with("does ")
                    || low.starts_with("why");
                if is_question && text.split_whitespace().count() >= 2 {
                    let v_hits = self.vault.lookup(&text);
                    if let Some(top) = v_hits.first() {
                        return Ok(CommandOutcome {
                            status_line: format!("[{}] {}: {}", top.subject, top.topic, top.answer),
                            spoken_text: Some(top.answer.clone()),
                            drawer_title: Some("Offline Knowledge Vault Answer".into()),
                            drawer_lines: vec![
                                DrawerLine { tag: "ANS".into(), text: format!("{}: {}", top.topic, top.answer), action_cmd: Some(format!("__copy:{}", top.answer)) },
                                DrawerLine { tag: "AI".into(), text: "Want deeper AI Mode synthesis? Escalate to Google AI Mode (udm=50)".into(), action_cmd: Some(format!("ask ai mode {}", text)) },
                            ],
                            copy_payload: Some(top.answer.clone()),
                            workflow_suggestion: None,
                        });
                    }
                    if let Ok(rep) = private_search::search_ephemeral(&text, self.searxng_url.as_deref()) {
                        if !rep.summary.trim().is_empty() && !rep.hits.is_empty() {
                            let mut lines = vec![DrawerLine {
                                tag: "ANS".into(),
                                text: format!("Direct Answer: {}", rep.summary),
                                action_cmd: Some(format!("__copy:{}", rep.summary)),
                            }];
                            for hit in rep.hits.iter().take(4) {
                                lines.push(DrawerLine {
                                    tag: "SRC".into(),
                                    text: private_search::format_source_card_line(hit),
                                    action_cmd: (!hit.url.is_empty()).then(|| hit.url.clone()),
                                });
                            }
                            lines.push(DrawerLine {
                                tag: "AI".into(),
                                text: "Ask Google AI Mode (udm=50) for full breakdown".into(),
                                action_cmd: Some(format!("ask ai mode {}", text)),
                            });
                            return Ok(CommandOutcome {
                                status_line: rep.summary.chars().take(120).collect(),
                                spoken_text: Some(rep.summary.clone()),
                                drawer_title: Some("Researched Answer (Zero History)".into()),
                                drawer_lines: lines,
                                copy_payload: Some(rep.summary.clone()),
                                workflow_suggestion: None,
                            });
                        }
                    }
                }

                // Layer 3 & 4: Always-On Contextual Chat + Sentiment + Memory + Optional AI Mode Chip (ZERO dead errors!)
                let ctx = ChatContext {
                    study_mode_active: self.study.active,
                    study_block_note: self.study.badge_text(),
                    next_namaz_note: self.study.namaz_countdown_text(),
                    working_set_mb: sys_gov::get_working_set_mb(),
                    recent_command: None,
                };
                let reply = self
                    .chat
                    .respond(&text, &ctx)
                    .unwrap_or_else(|| self.chat.respond_open_ended(&text, &ctx));
                let mut lines = vec![DrawerLine {
                    tag: "CHAT".into(),
                    text: reply.text.clone(),
                    action_cmd: None,
                }];
                for fu in reply.follow_ups {
                    let tag = if fu.starts_with("ask ai mode") { "AI" } else { "SUG" };
                    lines.push(DrawerLine {
                        tag: tag.into(),
                        text: fu.clone(),
                        action_cmd: Some(fu),
                    });
                }
                Ok(CommandOutcome {
                    status_line: reply.text.clone(),
                    spoken_text: Some(reply.text.clone()),
                    drawer_title: Some("F.R.I.D.A.Y. Conversational Engine".into()),
                    drawer_lines: lines,
                    copy_payload: Some(reply.text),
                    workflow_suggestion: None,
                })
            }
        }
    }

    fn escalate_to_google_ai_mode(&mut self, raw_q: &str) -> Result<CommandOutcome> {
        let clean_q = raw_q
            .replace(['\r', '\n'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if clean_q.is_empty() {
            anyhow::bail!("Nothing to ask Google AI Mode.");
        }
        self.study.register_ai_escalation(&clean_q);
        let url = format!(
            "https://www.google.com/search?udm=50&q={}",
            private_search::url_encode_pub(&clean_q)
        );
        let _ = self.launcher.launch(&url, Some(&self.memory))?;
        let lines = vec![
            DrawerLine {
                tag: "AI".into(),
                text: format!("Escalated query: {}", clean_q),
                action_cmd: None,
            },
            DrawerLine {
                tag: "ACT".into(),
                text: "Read Answer to Drawer (capture rendered Google AI Mode tab)".into(),
                action_cmd: Some("__read_ai_mode_answer".into()),
            },
            DrawerLine {
                tag: "LINK".into(),
                text: format!("Google AI Mode URL — {}", url),
                action_cmd: Some(url.clone()),
            },
        ];
        Ok(CommandOutcome {
            status_line: format!("Opened Google AI Mode (udm=50) for '{}'", clean_q.chars().take(65).collect::<String>()),
            spoken_text: Some("Opening Google AI Mode now. Click Read Answer to Drawer once it finishes loading.".into()),
            drawer_title: Some("Tier-3 Google AI Mode Escalation".into()),
            drawer_lines: lines,
            copy_payload: Some(url),
            workflow_suggestion: None,
        })
    }
}

fn desktop_outcome_to_command_outcome(out: desktop_agent::DesktopLoopOutcome) -> CommandOutcome {
    let mut lines: Vec<DrawerLine> = out
        .logs
        .into_iter()
        .map(|l| DrawerLine {
            tag: "CTRL".into(),
            text: l,
            action_cmd: None,
        })
        .collect();
    if let Some(ref conf) = out.pending_confirmation {
        lines.push(DrawerLine {
            tag: "SAFE".into(),
            text: format!("Confirm Action ({}) — {}", conf.action_label, conf.reason),
            action_cmd: Some("confirm action".into()),
        });
        lines.push(DrawerLine {
            tag: "STOP".into(),
            text: "Cancel Action".into(),
            action_cmd: Some("cancel action".into()),
        });
    }
    if let Some(ref shot) = out.screenshot_path {
        let p = shot.to_string_lossy().into_owned();
        lines.push(DrawerLine {
            tag: "IMG".into(),
            text: format!("Open Screenshot ({})", shot.file_name().unwrap_or_default().to_string_lossy()),
            action_cmd: Some(format!("__open_path:{}", p)),
        });
    }
    if let Some(ref wf) = out.saved_workflow_path {
        lines.push(DrawerLine {
            tag: "DIR".into(),
            text: format!("Open Saved Workflow Folder ({})", wf.display()),
            action_cmd: Some(format!("__open_folder:{}", wf.display())),
        });
    }
    CommandOutcome {
        status_line: out.status_line.clone(),
        spoken_text: Some(out.status_line.clone()),
        drawer_title: Some(if out.pending_confirmation.is_some() {
            "Desktop Control Policy Gate (Approval Required)".into()
        } else {
            "Autonomous Desktop Control".into()
        }),
        drawer_lines: lines,
        copy_payload: Some(out.status_line),
        workflow_suggestion: None,
    }
}

pub fn parse_schedule_window(raw: &str) -> Option<(u32, u32)> {
    let low = raw.trim().to_lowercase();
    let (a, b) = low
        .split_once(" to ")
        .or_else(|| low.split_once('-'))?;
    Some((parse_time_token_min(a)?, parse_time_token_min(b)?))
}

fn parse_time_token_min(tok: &str) -> Option<u32> {
    let t = tok.trim();
    let is_pm = t.ends_with("pm");
    let is_am = t.ends_with("am");
    let digits = t
        .trim_end_matches("pm")
        .trim_end_matches("am")
        .trim();
    let (h, m) = if let Some((hs, ms)) = digits.split_once(':') {
        (hs.trim().parse::<u32>().ok()?, ms.trim().parse::<u32>().ok()?)
    } else {
        (digits.parse::<u32>().ok()?, 0)
    };
    if m >= 60 || h > 24 {
        return None;
    }
    let h24 = if is_pm && h < 12 {
        h + 12
    } else if is_am && h == 12 {
        0
    } else {
        h % 24
    };
    Some(h24 * 60 + m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_core(dir: &Path) -> AssistantCore {
        let _ = std::fs::create_dir_all(dir);
        let paths = AppPaths {
            exe_dir: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
            db_path: dir.join("router_test.db"),
            vault_path: dir.join("vault.zst"),
            notes_dir: dir.join("notes"),
        };
        let memory = MemoryStore::open(&paths.db_path).unwrap();
        let vault = ZstdKnowledgeVault::load_or_seed(&paths.vault_path).unwrap();
        let plugins = PluginManager::load_or_seed(&paths);
        let artcraft = ArtCraftSuite {
            apps: std::collections::BTreeMap::new(),
        };
        let launcher = UniversalLauncher::new(&[]);
        let fast_index = Arc::new(FastFileIndex::new());
        let pomodoro = PomodoroEngine::new();
        let study = StudyModeEngine::load_from_memory(&memory);
        let chat = ChatEngine::new();
        let desktop_agent = DesktopAgentController::new();
        let sandbox = SafetySandbox::new(vec![dir.to_path_buf()]).unwrap();
        let hud_state = Arc::new(HudState::default());

        AssistantCore {
            paths,
            launcher,
            artcraft,
            fast_index,
            vault,
            memory,
            pomodoro,
            study,
            chat,
            plugins,
            desktop_agent,
            sandbox,
            tts: None,
            searxng_url: None,
            last_failed_query: None,
            active_quiz_card_id: None,
            pending_video_plan: None,
            clipboard_recent: None,
            hud_state,
            hud_hwnd_raw: 0,
        }
    }

    #[test]
    fn test_router_plugins_policy_gate_typos_and_reply_every_sentence() {
        let tmp = std::env::temp_dir().join("friday_router_e2e_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let mut core = test_core(&tmp);
        let noop = |_: f32, _: String| {};

        // 1. Plugin Registry lifecycle (list -> create -> test -> reload)
        let list_out = core.execute_command("list plugins", &noop).unwrap();
        assert!(list_out.drawer_lines.iter().any(|l| l.text.contains("svg-mask-morph")));

        let mk_out = core.execute_command("create plugin my-custom-viz", &noop).unwrap();
        assert!(mk_out.status_line.contains("my-custom-viz"));

        let test_out = core.execute_command("test plugin my-custom-viz", &noop).unwrap();
        assert!(test_out.status_line.contains("verified"));

        // 2. Typo-proof NLU & Greeting + 4-Layer "Reply to Every Sentence" (zero dead errors!)
        let typo_greet = core.execute_command("wassdup", &noop).unwrap();
        assert!(!typo_greet.status_line.is_empty());

        let mood_reply = core
            .execute_command("honestly feeling really exhausted right now", &noop)
            .unwrap();
        assert!(!mood_reply.status_line.is_empty());

        let open_q = core
            .execute_command("explain dopamine neurotransmitter briefly?", &noop)
            .unwrap();
        assert!(!open_q.status_line.is_empty());
        assert!(!open_q.drawer_lines.is_empty());

        // 3. Direct math without prefix
        let math_out = core.execute_command("solve 6+7", &noop).unwrap();
        assert!(math_out.status_line.contains("13"), "got: {}", math_out.status_line);

        // 4. Desktop Agent Mandatory Destructive Policy Gate + Cancel
        let gate = core
            .execute_command("permanently delete all old logs", &noop)
            .unwrap();
        assert!(gate.status_line.contains("Confirmation Required"));
        assert!(core.desktop_agent.pending.is_some());
        assert!(gate.drawer_lines.iter().any(|l| l.action_cmd.as_deref() == Some("confirm action")));

        let cancel = core.execute_command("cancel action", &noop).unwrap();
        assert!(cancel.status_line.contains("Cancelled"));
        assert!(core.desktop_agent.pending.is_none());

        drop(core);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
