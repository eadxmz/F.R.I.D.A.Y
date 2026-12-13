use anyhow::Result;
use chrono::Local;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::coach::{MemoryStore, PomodoroEngine, WorkflowSuggestion, ZstdKnowledgeVault};
use crate::code_assist;
use crate::gui_auto;
use crate::hud::HudState;
use crate::launcher::UniversalLauncher;
use crate::nlu::{parse_intent_plan, Intent};
use crate::paths::AppPaths;
use crate::private_search;
use crate::solver;
use crate::sys_gov::{self, SafetySandbox};
use crate::video_editor;
use crate::vision_ocr;
use crate::voice::LocalTtsEngine;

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
}

pub struct AssistantCore {
    pub paths: AppPaths,
    pub launcher: UniversalLauncher,
    pub vault: ZstdKnowledgeVault,
    pub memory: MemoryStore,
    pub pomodoro: PomodoroEngine,
    pub sandbox: SafetySandbox,
    pub tts: Option<Arc<LocalTtsEngine>>,
    pub searxng_url: Option<String>,
    pub last_failed_query: Option<(String, Instant)>,
    pub active_quiz_card_id: Option<String>,
    pub pending_video_plan: Option<video_editor::EditPlan>,
    pub clipboard_recent: Option<String>,
    pub hud_state: Arc<HudState>,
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

        // Check special UI button commands ("accept_workflow:<trig>|<acts>", "rate_sm2:<id>:<q>", "render_pending_video")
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

        // Check exact learned macro first
        if let Some(sequence) = self.memory.lookup_exact_macro(&lower) {
            return self.execute_sequence(&sequence, on_video_progress);
        }

        // Check learned alias correction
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

        // Auto-alias inference: if previous query failed within 10s, record confirmation
        let mut auto_note = None;
        if let Some((prev, when)) = self.last_failed_query.take() {
            if when.elapsed().as_secs() <= 10 && prev.to_lowercase() != lower {
                auto_note = self.memory.record_auto_alias_candidate(&prev, cmd);
            }
        }
        if let Some(note) = auto_note {
            last_outcome.status_line = format!("{} ({})", last_outcome.status_line, note);
        }

        // Periodically surface discovered Markov workflow suggestions
        if last_outcome.workflow_suggestion.is_none() {
            last_outcome.workflow_suggestion = self.memory.discover_workflow_suggestion();
        }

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
                    "Learned '{}' -> {}",
                    trigger, actions
                )))
            }
            Intent::LearnAlias { typo, canonical } => {
                self.memory.learn_correction(&typo, &canonical)?;
                Ok(CommandOutcome::simple(format!(
                    "Mapped '{}' -> '{}'",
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
                    return Ok(CommandOutcome::simple(
                        "No learned rules yet. Try: 'whenever I say morning, open chrome and spotify'",
                    ));
                }
                let lines = items
                    .iter()
                    .map(|(k, v)| DrawerLine {
                        tag: "MACRO".into(),
                        text: format!("{}  ->  {}", k, v),
                        action_cmd: Some(k.clone()),
                    })
                    .collect();
                Ok(CommandOutcome {
                    status_line: format!("{} learned workflow(s)", items.len()),
                    spoken_text: None,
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
                    "Still observing foreground habits—keep working normally!".into()
                };
                Ok(CommandOutcome {
                    status_line: msg.clone(),
                    spoken_text: Some(msg),
                    drawer_title: (!routine.is_empty()).then_some("Habit Suggestions".into()),
                    drawer_lines: routine
                        .into_iter()
                        .map(|r| DrawerLine {
                            tag: "HABIT".into(),
                            text: r.clone(),
                            action_cmd: Some(format!("open {}", r.trim_end_matches(".exe"))),
                        })
                        .collect(),
                    copy_payload: None,
                    workflow_suggestion: sug,
                })
            }
            Intent::SolveStem { query } => {
                if let Some(res) = solver::try_solve(&query) {
                    let _ = vision_ocr::write_clipboard_text(&res.answer);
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
                        spoken_text: Some(res.summary),
                        drawer_title: Some("Symbolic STEM Solver".into()),
                        drawer_lines: lines,
                        copy_payload: Some(res.answer),
                        workflow_suggestion: None,
                    });
                }
                anyhow::bail!("Could not solve '{}'", query)
            }
            Intent::PrivateSearch { query, searxng_set } => {
                if let Some(url) = searxng_set {
                    self.searxng_url = (!url.is_empty() && url != "off").then_some(url.clone());
                    return Ok(CommandOutcome::simple(match &self.searxng_url {
                        Some(u) => format!("Ephemeral SearXNG set to {}", u),
                        None => "Cleared SearXNG endpoint".into(),
                    }));
                }
                let report =
                    private_search::search_ephemeral(&query, self.searxng_url.as_deref())?;
                let mut lines: Vec<DrawerLine> = report
                    .key_points
                    .iter()
                    .map(|p| DrawerLine {
                        tag: "SUM".into(),
                        text: p.clone(),
                        action_cmd: None,
                    })
                    .collect();
                for hit in &report.hits {
                    lines.push(DrawerLine {
                        tag: "LINK".into(),
                        text: format!("{} — {}", hit.title, hit.url),
                        action_cmd: Some(hit.url.clone()),
                    });
                }
                lines.push(DrawerLine {
                    tag: "PRIV".into(),
                    text: report.source_note.clone(),
                    action_cmd: None,
                });
                let summary_short: String = report.summary.chars().take(130).collect();
                let copy_txt = report.summary.clone();
                Ok(CommandOutcome {
                    status_line: summary_short.clone(),
                    spoken_text: Some(summary_short),
                    drawer_title: Some("Private Research (Zero History)".into()),
                    drawer_lines: lines,
                    copy_payload: Some(copy_txt),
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
                if let Some(phrase) = action.strip_prefix("say:") {
                    if let Some(ref engine) = self.tts {
                        engine.speak(phrase)?;
                        return Ok(CommandOutcome::simple(format!("Speaking: {}", phrase)));
                    }
                    return Ok(CommandOutcome::simple("Offline TTS engine unavailable."));
                }
                if action == "voice test" || action == "test voice" {
                    let msg = "Top of the evening! F.R.I.D.A.Y. offline Irish voice pipeline is operational.";
                    if let Some(ref engine) = self.tts {
                        engine.speak(msg)?;
                    }
                    return Ok(CommandOutcome::simple("Running offline Irish voice test..."));
                }
                let report = if let Some(ref engine) = self.tts {
                    engine.status_summary(&self.paths)
                } else {
                    "TTS engine failed to initialize".into()
                };
                let lines = report
                    .lines()
                    .map(|l| DrawerLine {
                        tag: "VOICE".into(),
                        text: l.to_string(),
                        action_cmd: None,
                    })
                    .collect();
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
            Intent::FindFiles { query } => {
                let hits = sys_gov::find_local_files(&query, 12);
                if hits.is_empty() {
                    return Ok(CommandOutcome::simple(format!("No local files matched '{}'.", query)));
                }
                let lines = hits
                    .iter()
                    .map(|f| DrawerLine {
                        tag: "FILE".into(),
                        text: format!("{} ({} KB) — {}", f.name, f.size_kb, f.path),
                        action_cmd: Some(f.path.clone()),
                    })
                    .collect();
                Ok(CommandOutcome {
                    status_line: format!("Found {} file(s) for '{}'", hits.len(), query),
                    spoken_text: None,
                    drawer_title: Some(format!("Files matching '{}'", query)),
                    drawer_lines: lines,
                    copy_payload: hits.first().map(|f| f.path.clone()),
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
                    Ok(CommandOutcome::simple(format!("Local IP: {} (copied)", ip)))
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
                    Ok(CommandOutcome::simple(format!(
                        "Working-set trimmed -> {:.2} MB",
                        sys_gov::get_working_set_mb()
                    )))
                }
                "health" => Ok(CommandOutcome::simple(sys_gov::get_system_health())),
                "reindex" => {
                    self.launcher.rebuild_index(&[]);
                    Ok(CommandOutcome::simple(format!(
                        "Reindexed {} Windows apps.",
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
                            "Dragged ({},{}) -> ({},{})",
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
                let msg = self.launcher.launch(&url, Some(&self.memory))?;
                Ok(CommandOutcome::simple(msg))
            }
            Intent::RawPassthrough { text } => {
                let msg = self.launcher.launch(&text, Some(&self.memory))?;
                Ok(CommandOutcome::simple(msg))
            }
        }
    }
}
