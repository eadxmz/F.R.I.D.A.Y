use anyhow::Result;
use chrono::Local;

use crate::coach::{MemoryStore, PomodoroEngine, ZstdKnowledgeVault};
use crate::gui_auto;
use crate::hud::HudState;
use crate::launcher::UniversalLauncher;
use crate::sys_gov;
use crate::vision_ocr;
use crate::voice::LocalTtsEngine;

pub struct CommandContext<'a> {
    pub launcher: &'a mut UniversalLauncher,
    pub vault: &'a ZstdKnowledgeVault,
    pub memory: &'a MemoryStore,
    pub pomodoro: &'a mut PomodoroEngine,
    pub hud_state: &'a HudState,
    pub tts: Option<&'a LocalTtsEngine>,
}

pub fn execute_command(raw: &str, ctx: &mut CommandContext<'_>) -> Result<String> {
    let cmd = raw.trim();
    if cmd.is_empty() {
        return Ok("Ready.".into());
    }
    let lower = cmd.to_lowercase();

    // 0. Teach & Local Learning Commands
    if let Some(rest) = cmd.strip_prefix("teach ").or_else(|| cmd.strip_prefix("TEACH ")) {
        let split = rest.split_once("->").or_else(|| rest.split_once('='));
        if let Some((trigger, actions)) = split {
            let trig = trigger.trim();
            let acts = actions.trim();
            if !trig.is_empty() && !acts.is_empty() {
                ctx.memory.teach_macro(trig, acts)?;
                return Ok(format!("Learned '{}' -> {}", trig, acts));
            }
        }
        return Ok("Usage: teach <trigger> -> <cmd1>; <cmd2>".into());
    }

    if let Some(rest) = cmd.strip_prefix("learn ").or_else(|| cmd.strip_prefix("LEARN ")) {
        if let Some((typo, target)) = rest.split_once("->").or_else(|| rest.split_once('=')) {
            ctx.memory.learn_correction(typo, target)?;
            return Ok(format!("Mapped '{}' -> '{}'", typo.trim(), target.trim()));
        }
    }

    if let Some(trig) = lower.strip_prefix("forget ") {
        let removed = ctx.memory.forget_macro(trig)?;
        return Ok(if removed {
            format!("Forgot '{}'.", trig.trim())
        } else {
            format!("No learned rule named '{}'.", trig.trim())
        });
    }

    if lower == "learned" || lower == "list learned" {
        let items = ctx.memory.list_learned_macros();
        if items.is_empty() {
            return Ok("No taught rules yet. Try: teach yt -> www.youtube.com".into());
        }
        let summary: Vec<String> = items
            .into_iter()
            .take(4)
            .map(|(k, v)| format!("{} => {}", k, v))
            .collect();
        return Ok(summary.join(" | "));
    }

    if lower == "suggest" || lower == "routine" {
        let routine = ctx.memory.suggest_current_routine();
        if routine.is_empty() {
            return Ok("Still learning your hourly habits—keep launching apps & sites!".into());
        }
        return Ok(format!("Usual for this hour: {}", routine.join(", ")));
    }

    if let Some(sequence) = ctx.memory.lookup_exact_macro(&lower) {
        let mut last_out = String::new();
        for step in sequence.split(';') {
            let s = step.trim();
            if !s.is_empty() && s.to_lowercase() != lower {
                last_out = execute_single_step(s, ctx)?;
            }
        }
        return Ok(if last_out.is_empty() {
            format!("Executed learned workflow '{}'.", cmd)
        } else {
            last_out
        });
    }

    execute_single_step(cmd, ctx)
}

fn execute_single_step(cmd: &str, ctx: &mut CommandContext<'_>) -> Result<String> {
    let lower = cmd.trim().to_lowercase();

    // 1. Inline Safe Math Calculator
    if let Some(expr) = lower
        .strip_prefix('=')
        .or_else(|| lower.strip_prefix("calc "))
    {
        if let Some(val) = eval_math_expr(expr) {
            let formatted = format_number(val);
            let _ = vision_ocr::write_clipboard_text(&formatted);
            return Ok(format!("= {} (copied)", formatted));
        }
    } else if looks_like_math(&lower) {
        if let Some(val) = eval_math_expr(&lower) {
            let formatted = format_number(val);
            let _ = vision_ocr::write_clipboard_text(&formatted);
            return Ok(format!("= {} (copied)", formatted));
        }
    }

    // 2. Voice Test ("say hello" / "speak ...")
    if let Some(phrase) = cmd.strip_prefix("say ").or_else(|| cmd.strip_prefix("speak ")) {
        if let Some(engine) = ctx.tts {
            engine.speak(phrase.trim())?;
            return Ok(format!("Speaking: {}", phrase.trim()));
        }
        return Ok("Offline TTS engine unavailable.".into());
    }

    // 3. Workspace Modes
    if lower == "study mode" || lower == "activate study mode" {
        let msg = ctx.launcher.activate_workspace("study", Some(ctx.memory))?;
        let p = ctx.pomodoro.start_focus("Physics", 50);
        return Ok(format!("{} {}", msg, p));
    }
    if lower == "dev mode" || lower == "activate dev mode" {
        return ctx.launcher.activate_workspace("dev", Some(ctx.memory));
    }

    // 4. Web Search Shortcuts ("g <query>" or "search <query>")
    if let Some(q) = lower
        .strip_prefix("g ")
        .or_else(|| lower.strip_prefix("search "))
    {
        let encoded = q.trim().replace(' ', "+");
        let url = format!("https://www.google.com/search?q={}", encoded);
        return ctx.launcher.launch(&url, Some(ctx.memory));
    }

    // 5. Direct URL / Domain ("www.google.com", "https://...", "youtube.com")
    if UniversalLauncher::normalize_url(&lower).is_some() {
        return ctx.launcher.launch(cmd, Some(ctx.memory));
    }

    // 6. Universal App & URL Launcher
    if let Some(target) = lower
        .strip_prefix("open ")
        .or_else(|| lower.strip_prefix("launch "))
    {
        return ctx.launcher.launch(target, Some(ctx.memory));
    }

    if lower == "reindex" || lower == "refresh apps" {
        ctx.launcher.rebuild_index(&[]);
        return Ok(format!("Reindexed {} Windows apps.", ctx.launcher.indexed_count()));
    }

    // 7. Process Killer & QoL System Actions
    if let Some(proc_query) = lower.strip_prefix("kill ") {
        return sys_gov::kill_process_by_name(proc_query.trim());
    }
    if matches!(lower.as_str(), "lock" | "sleep" | "restart") {
        return sys_gov::system_power_action(&lower);
    }
    if lower == "empty bin" || lower == "empty recycle bin" {
        return sys_gov::empty_recycle_bin();
    }
    if lower == "ip" || lower == "my ip" {
        let ip = sys_gov::get_local_ipv4();
        let _ = vision_ocr::write_clipboard_text(&ip);
        return Ok(format!("Local IP: {} (copied)", ip));
    }
    if lower == "clip" || lower == "clipboard" {
        if let Some(latest) = ctx.hud_state.get_clipboard_item(0) {
            let preview: String = latest.chars().take(48).collect();
            return Ok(format!("Last clip: {}", preview));
        }
        return Ok("Clipboard history is empty.".into());
    }

    // 8. Numbered Grid & UIAutomation Clicks
    if let Some(rest) = lower.strip_prefix("click ") {
        if let Ok(num) = rest.trim().parse::<usize>() {
            let target = ctx
                .hud_state
                .overlay_targets
                .lock()
                .ok()
                .and_then(|list| list.iter().find(|t| t.index == num).cloned());
            if let Some(t) = target {
                gui_auto::click_at(t.center_x, t.center_y, false, false)?;
                return Ok(format!("Clicked #{} ({})", t.index, t.name));
            }
        }

        if let Some((target_part, type_part)) = rest.split_once(" and type ") {
            let targets = gui_auto::find_uia_targets(target_part.trim())?;
            if let Some(t) = targets.first() {
                gui_auto::click_at(t.center_x, t.center_y, false, false)?;
                std::thread::sleep(std::time::Duration::from_millis(80));
                gui_auto::type_unicode_text(type_part.trim())?;
                return Ok(format!("Clicked '{}' and typed text.", t.name));
            }
        }

        let targets = gui_auto::find_uia_targets(rest.trim())?;
        if let Some(t) = targets.first() {
            gui_auto::click_at(t.center_x, t.center_y, false, false)?;
            return Ok(format!("Clicked '{}'.", t.name));
        }
    }

    // 9. Window Management
    if let Some(win) = lower.strip_prefix("snap left ") {
        return gui_auto::manage_window_by_title(win, "snap_left");
    }
    if let Some(win) = lower.strip_prefix("snap right ") {
        return gui_auto::manage_window_by_title(win, "snap_right");
    }
    if let Some(win) = lower.strip_prefix("close ") {
        return gui_auto::manage_window_by_title(win, "close");
    }

    // 10. Pomodoro & Offline Knowledge Vault
    if let Some(subj) = lower.strip_prefix("start pomodoro ") {
        let msg = ctx.pomodoro.start_focus(subj.trim(), 50);
        let today = Local::now().format("%Y-%m-%d").to_string();
        let _ = ctx.memory.log_study_block(&today, subj.trim(), 50, "Pomodoro started");
        return Ok(msg);
    }
    if lower == "start break" {
        return Ok(ctx.pomodoro.start_break());
    }
    if let Some(topic) = lower
        .strip_prefix("formula for ")
        .or_else(|| lower.strip_prefix("lookup "))
        .or_else(|| lower.strip_prefix("quiz me on "))
    {
        let matches = ctx.vault.lookup(topic.trim());
        if let Some(card) = matches.first() {
            return Ok(format!("[{}] {}: {}", card.subject, card.topic, card.answer));
        }
        return Ok(format!("No offline card matched '{}'.", topic.trim()));
    }

    // 11. System Governance & Offline Error Diagnostics
    if lower == "trim ram" {
        sys_gov::trim_working_set();
        return Ok("Working-set RAM trimmed.".into());
    }
    if lower == "diagnose error" {
        let clip = vision_ocr::read_clipboard_text().unwrap_or_default();
        if let Some(fix) = vision_ocr::diagnose_offline_traceback(&clip) {
            let _ = vision_ocr::write_clipboard_text(fix);
            return Ok(format!("Fix copied to clipboard: {}", fix));
        }
        return Ok("No known error signature found in clipboard.".into());
    }

    // 12. Smart Fallback: Launch directly as indexed app or learned alias
    ctx.launcher.launch(cmd, Some(ctx.memory))
}

fn looks_like_math(s: &str) -> bool {
    let has_digit = s.chars().any(|c| c.is_ascii_digit());
    let has_op = s.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '%' | '^'));
    let valid_chars = s
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' | '.' | ' '));
    has_digit && has_op && valid_chars
}

fn format_number(v: f64) -> String {
    if (v.fract()).abs() < 1e-9 && v.abs() < 1e15 {
        format!("{}", v.round() as i64)
    } else {
        format!("{:.6}", v)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

fn eval_math_expr(expr: &str) -> Option<f64> {
    let bytes: Vec<u8> = expr.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.is_empty() {
        return None;
    }
    let mut pos = 0;
    let val = parse_add_sub(&bytes, &mut pos)?;
    if pos == bytes.len() && val.is_finite() {
        Some(val)
    } else {
        None
    }
}

fn parse_add_sub(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut lhs = parse_mul_div(b, pos)?;
    while *pos < b.len() && (b[*pos] == b'+' || b[*pos] == b'-') {
        let op = b[*pos];
        *pos += 1;
        let rhs = parse_mul_div(b, pos)?;
        lhs = if op == b'+' { lhs + rhs } else { lhs - rhs };
    }
    Some(lhs)
}

fn parse_mul_div(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut lhs = parse_pow(b, pos)?;
    while *pos < b.len() && matches!(b[*pos], b'*' | b'/' | b'%') {
        let op = b[*pos];
        *pos += 1;
        let rhs = parse_pow(b, pos)?;
        if (op == b'/' || op == b'%') && rhs.abs() < 1e-12 {
            return None;
        }
        lhs = match op {
            b'*' => lhs * rhs,
            b'/' => lhs / rhs,
            _ => lhs % rhs,
        };
    }
    Some(lhs)
}

fn parse_pow(b: &[u8], pos: &mut usize) -> Option<f64> {
    let base = parse_unary(b, pos)?;
    if *pos < b.len() && b[*pos] == b'^' {
        *pos += 1;
        let exp = parse_pow(b, pos)?;
        Some(base.powf(exp))
    } else {
        Some(base)
    }
}

fn parse_unary(b: &[u8], pos: &mut usize) -> Option<f64> {
    if *pos < b.len() && b[*pos] == b'-' {
        *pos += 1;
        return Some(-parse_unary(b, pos)?);
    }
    if *pos < b.len() && b[*pos] == b'+' {
        *pos += 1;
        return parse_unary(b, pos);
    }
    parse_primary(b, pos)
}

fn parse_primary(b: &[u8], pos: &mut usize) -> Option<f64> {
    if *pos >= b.len() {
        return None;
    }
    if b[*pos] == b'(' {
        *pos += 1;
        let v = parse_add_sub(b, pos)?;
        if *pos < b.len() && b[*pos] == b')' {
            *pos += 1;
            return Some(v);
        }
        return None;
    }
    let start = *pos;
    while *pos < b.len() && (b[*pos].is_ascii_digit() || b[*pos] == b'.') {
        *pos += 1;
    }
    if start == *pos {
        return None;
    }
    std::str::from_utf8(&b[start..*pos]).ok()?.parse::<f64>().ok()
}
