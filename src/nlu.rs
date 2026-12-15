use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    TeachMacro { trigger: String, actions: String },
    LearnAlias { typo: String, canonical: String },
    ForgetMacro { trigger: String },
    ListLearned,
    SuggestRoutine,
    CheatSheet,
    SolveStem { query: String },
    SolveScreen,
    AskAiMode { query: String },
    PrivateSearch { query: String, searxng_set: Option<String> },
    AnalyzeCode { target: Option<String> },
    AnalyzeImage { target: Option<String>, reverse_web: bool },
    VideoEdit { instruction: String },
    ArtCraft { command: String },
    MediaControl { action: crate::media_ctrl::MediaAction },
    VoiceControl { action: String },
    StudyControl { action: String, arg: String },
    Chat { raw: String },
    SetReminder { minutes: f64, message: String },
    AudioControl { action: String },
    NoteCommand { action: String, text: String },
    FindFiles { query: String },
    FindInsideDocs { query: String },
    WindowManage { target: String, action: String },
    ClickTarget { spec: String },
    WorkspaceMode { mode: String },
    Pomodoro { action: String, subject: String },
    VaultQuery { query: String, quiz: bool, import_path: Option<String> },
    SystemAction { action: String, arg: String },
    OpenTarget { target: String, as_admin: bool, snap: Option<String> },
    WebBrowserSearch { query: String },
    RawPassthrough { text: String },
}

pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    if m == 0 { return n; }
    if n == 0 { return m; }

    let mut d = vec![vec![0usize; n + 1]; m + 1];
    for i in 0..=m { d[i][0] = i; }
    for j in 0..=n { d[0][j] = j; }

    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            let mut best = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                best = best.min(d[i - 2][j - 2] + cost);
            }
            d[i][j] = best;
        }
    }
    d[m][n]
}

pub fn trigram_similarity(a: &str, b: &str) -> f64 {
    let ga = trigrams(a);
    let gb = trigrams(b);
    if ga.is_empty() || gb.is_empty() {
        return 0.0;
    }
    let inter = ga.intersection(&gb).count() as f64;
    let union = ga.union(&gb).count() as f64;
    if union == 0.0 { 0.0 } else { inter / union }
}

fn trigrams(s: &str) -> BTreeSet<[char; 3]> {
    let padded = format!("  {}  ", s.to_lowercase());
    let chars: Vec<char> = padded.chars().collect();
    let mut set = BTreeSet::new();
    for w in chars.windows(3) {
        set.insert([w[0], w[1], w[2]]);
    }
    set
}

pub fn fuzzy_match_score(query: &str, candidate: &str) -> f64 {
    let q = query.trim().to_lowercase();
    let c = candidate.trim().to_lowercase();
    if q.is_empty() || c.is_empty() {
        return 0.0;
    }
    if q == c {
        return 100.0;
    }
    if c.starts_with(&q) {
        return 82.0 - ((c.len() - q.len()) as f64 * 0.25).min(15.0);
    }
    if c.split(|ch: char| !ch.is_alphanumeric()).any(|w| w.starts_with(&q)) {
        return 68.0;
    }
    if c.contains(&q) {
        return 55.0;
    }

    let tri = trigram_similarity(&q, &c);
    let dist = damerau_levenshtein(&q, &c);
    let max_len = q.chars().count().max(c.chars().count()).max(1);
    let edit_sim = 1.0 - (dist as f64 / max_len as f64);

    if edit_sim >= 0.58 || tri >= 0.30 {
        (edit_sim * 38.0 + tri * 32.0).min(64.0)
    } else {
        0.0
    }
}

pub fn strip_conversational_fillers(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    loop {
        let lower = s.to_lowercase();
        let mut changed = false;
        for filler in [
            "hey friday ", "ok friday ", "friday ", "please ", "can you ", "could you ",
            "would you ", "just ", "go ahead and ",
        ] {
            if lower.starts_with(filler) {
                s = s[filler.len()..].trim().to_string();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    s
}

pub fn parse_natural_teach(raw: &str) -> Option<(String, String)> {
    let lower = raw.trim().to_lowercase();

    // Classic: teach <trigger> -> <actions>
    if let Some(rest) = lower.strip_prefix("teach ") {
        let orig_rest = &raw.trim()[6..];
        if let Some((t, a)) = orig_rest.split_once("->").or_else(|| orig_rest.split_once('=')) {
            let trig = t.trim().to_string();
            let acts = a.trim().to_string();
            if !trig.is_empty() && !acts.is_empty() {
                return Some((trig, acts));
            }
        } else if let Some((t, a)) = rest.split_once(" means ") {
            return Some((t.trim().to_string(), a.trim().to_string()));
        }
    }

    // Natural: "whenever I say morning, open chrome and spotify" / "when i type wk launch code"
    for prefix in ["whenever i say ", "whenever i type ", "when i say ", "when i type ", "if i say "] {
        if let Some(rest_l) = lower.strip_prefix(prefix) {
            let orig_rest = &raw.trim()[prefix.len()..];
            let split = orig_rest
                .split_once(',')
                .or_else(|| {
                    rest_l.find(" then ").map(|i| (&orig_rest[..i], &orig_rest[i + 6..]))
                })
                .or_else(|| {
                    rest_l.find(" do ").map(|i| (&orig_rest[..i], &orig_rest[i + 4..]))
                });
            if let Some((trig, acts)) = split {
                let t = trig.trim().trim_matches('"').trim_matches('\'').to_string();
                let normalized_acts = split_compound_clauses(acts.trim())
                    .into_iter()
                    .map(|c| c.trim().to_string())
                    .collect::<Vec<_>>()
                    .join("; ");
                if !t.is_empty() && !normalized_acts.is_empty() {
                    return Some((t, normalized_acts));
                }
            }
        }
    }

    None
}

pub fn split_compound_clauses(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let lower = trimmed.to_lowercase();
    // Do not split math, code snippets, teach statements, or private search queries
    if trimmed.starts_with('=')
        || lower.starts_with("teach ")
        || lower.starts_with("learn ")
        || lower.starts_with("whenever ")
        || lower.starts_with("when i ")
        || lower.starts_with("solve ")
        || lower.starts_with("balance ")
        || lower.starts_with("edit ")
        || lower.starts_with("note ")
        || lower.starts_with("create ")
        || lower.starts_with("make ")
        || lower.starts_with("write ")
        || lower.starts_with("ask ")
        || lower.starts_with("emergency ")
        || lower.starts_with("set ")
        || lower.starts_with("what is ")
        || lower.starts_with("find ")
        || lower.starts_with("search ")
        || lower.starts_with("research ")
        || lower.starts_with("g ")
    {
        return vec![trimmed.to_string()];
    }

    let mut out = Vec::new();
    for seg in trimmed.split(';') {
        let mut cur = seg.trim().to_string();
        loop {
            let l = cur.to_lowercase();
            let split_at = find_action_conjunction(&l);
            if let Some((idx, sep_len)) = split_at {
                let left = cur[..idx].trim().to_string();
                let right = cur[idx + sep_len..].trim().to_string();
                if !left.is_empty() {
                    out.push(left);
                }
                cur = right;
            } else {
                if !cur.is_empty() {
                    out.push(cur);
                }
                break;
            }
        }
    }
    out
}

fn find_action_conjunction(lower: &str) -> Option<(usize, usize)> {
    let mut earliest: Option<(usize, usize)> = None;
    for sep in [" and then ", " then ", ", then "] {
        if let Some(i) = lower.find(sep) {
            if earliest.map(|(e, _)| i < e).unwrap_or(true) {
                earliest = Some((i, sep.len()));
            }
        }
    }
    // Check earliest " and <verb>"
    let action_starts = [
        "open ", "launch ", "start ", "fire up ", "run ", "boot ", "visit ", "go to ",
        "snap ", "close ", "minimize ", "maximize ", "focus ", "click ", "mute", "unmute",
        "play", "pause", "lock", "trim ",
    ];
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find(" and ") {
        let idx = pos + rel;
        if earliest.map(|(e, _)| idx >= e).unwrap_or(false) {
            break;
        }
        let rhs = lower[idx + 5..].trim_start();
        if action_starts.iter().any(|p| rhs.starts_with(p)) {
            earliest = Some((idx, 5));
            break;
        }
        pos = idx + 5;
    }
    earliest
}

pub fn parse_intent_plan(raw: &str) -> Vec<Intent> {
    let cleaned = strip_conversational_fillers(raw);
    if cleaned.is_empty() {
        return Vec::new();
    }

    if let Some((trigger, actions)) = parse_natural_teach(&cleaned) {
        return vec![Intent::TeachMacro { trigger, actions }];
    }

    let clauses = split_compound_clauses(&cleaned);
    let mut plan = Vec::with_capacity(clauses.len());
    let mut last_target: Option<String> = None;

    for clause in clauses {
        let intent = parse_single_intent(&clause, last_target.as_deref());
        match &intent {
            Intent::OpenTarget { target, .. } => last_target = Some(target.clone()),
            Intent::WindowManage { target, .. } if target != "it" => {
                last_target = Some(target.clone())
            }
            _ => {}
        }
        plan.push(intent);
    }
    plan
}

fn parse_single_intent(raw: &str, prev_target: Option<&str>) -> Intent {
    let cmd = strip_conversational_fillers(raw);
    let lower = cmd.to_lowercase();

    // Interactive Cheat-Sheet
    if matches!(
        lower.as_str(),
        "?" | "help" | "commands" | "cheat sheet" | "cheatsheet" | "what can you do?"
    ) {
        return Intent::CheatSheet;
    }

    // Explicit Tier-3 Google AI Mode Escalation ("ask ai mode ...", "<query> --ai")
    if let Some(q) = strip_ci(&cmd, &lower, &["ask ai mode ", "ask google ai ", "ai mode ", "google ai "]) {
        return Intent::AskAiMode { query: q.trim().to_string() };
    }
    if lower.ends_with(" --ai") && cmd.len() > 5 {
        return Intent::AskAiMode {
            query: cmd[..cmd.len() - 5].trim().to_string(),
        };
    }

    // Learn alias
    if let Some(rest) = lower.strip_prefix("learn ") {
        let orig_rest = &cmd[6..];
        if let Some((a, b)) = orig_rest.split_once("->").or_else(|| orig_rest.split_once('=')) {
            return Intent::LearnAlias {
                typo: a.trim().to_string(),
                canonical: b.trim().to_string(),
            };
        }
        let _ = rest;
    }
    if let Some(trig) = lower.strip_prefix("forget ") {
        return Intent::ForgetMacro { trigger: trig.trim().to_string() };
    }
    if matches!(lower.as_str(), "learned" | "list learned" | "macros" | "routines") {
        return Intent::ListLearned;
    }
    if matches!(lower.as_str(), "suggest" | "routine" | "habits" | "what should i open") {
        return Intent::SuggestRoutine;
    }

    // Voice & TTS controls / setup / diagnostics
    if matches!(
        lower.as_str(),
        "voice status"
            | "voice test"
            | "test voice"
            | "mic test"
            | "setup voice"
            | "install voice"
            | "install irish voice"
            | "stop speaking"
            | "stop talking"
            | "pause talking"
            | "resume talking"
            | "next sentence"
    ) {
        return Intent::VoiceControl { action: lower };
    }
    if let Some(phrase) = strip_ci(&cmd, &lower, &["say ", "speak ", "read aloud "]) {
        return Intent::VoiceControl {
            action: format!("say:{}", phrase.trim()),
        };
    }

    // Autonomous NEET Study Mode & Namaz Controls (must precede generic chat/workspace!)
    if matches!(
        lower.as_str(),
        "enable study mode"
            | "start study mode"
            | "activate study mode"
            | "start study"
            | "study mode on"
            | "study mode"
            | "lock in"
            | "lock in mode"
    ) {
        return Intent::StudyControl { action: "enable".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "disable study mode" | "stop study mode" | "study mode off") {
        return Intent::StudyControl { action: "disable".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "toggle study mode") {
        return Intent::StudyControl { action: "toggle".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "study status" | "study log") {
        return Intent::StudyControl { action: "status".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "study stats" | "study analytics" | "subject stats") {
        return Intent::StudyControl { action: "stats".into(), arg: String::new() };
    }
    if matches!(
        lower.as_str(),
        "this is my lecture" | "studying this" | "allow this window" | "allow this app" | "allow current window"
    ) {
        return Intent::StudyControl { action: "allow_current".into(), arg: String::new() };
    }
    if matches!(
        lower.as_str(),
        "emergency unlock" | "emergency unlock study mode" | "unlock study mode"
    ) {
        return Intent::StudyControl { action: "emergency_begin".into(), arg: String::new() };
    }
    if let Some(code) = strip_ci(&cmd, &lower, &["emergency unlock confirm "]) {
        return Intent::StudyControl { action: "emergency_confirm".into(), arg: code.trim().into() };
    }
    if let Some(mins) = strip_ci(&cmd, &lower, &["set water interval ", "water interval "]) {
        return Intent::StudyControl { action: "set_water".into(), arg: mins.trim().into() };
    }
    if let Some(browser) = strip_ci(&cmd, &lower, &["set default browser ", "default browser "]) {
        return Intent::StudyControl { action: "set_browser".into(), arg: browser.trim().into() };
    }
    if matches!(
        lower.as_str(),
        "i am back" | "im back" | "i'm back" | "back to study" | "resume study"
    ) {
        return Intent::StudyControl { action: "im_back".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "namaz" | "namaz times" | "prayer times" | "jafari times" | "azan times") {
        return Intent::StudyControl { action: "namaz_times".into(), arg: String::new() };
    }
    if let Some(rest) = strip_ci(&cmd, &lower, &["set study schedule ", "study schedule "]) {
        return Intent::StudyControl { action: "set_schedule".into(), arg: rest.trim().into() };
    }
    if let Some(rest) = strip_ci(&cmd, &lower, &["set location ", "set prayer location ", "set coords "]) {
        return Intent::StudyControl { action: "set_location".into(), arg: rest.trim().into() };
    }
    if let Some(rest) = strip_ci(&cmd, &lower, &["allow this tab", "allow topic ", "allow in study "]) {
        return Intent::StudyControl { action: "allow".into(), arg: rest.trim().into() };
    }

    // On-screen question / formula solver
    if matches!(
        lower.as_str(),
        "solve screen" | "solve this" | "solve on screen" | "solve question" | "solve the screen"
    ) {
        return Intent::SolveScreen;
    }

    // Image analysis & web visual lookup
    if matches!(lower.as_str(), "analyze clipboard image" | "reverse search screen" | "find this image on the web" | "reverse image screen") {
        return Intent::AnalyzeImage {
            target: None,
            reverse_web: lower.contains("reverse") || lower.contains("web"),
        };
    }
    if let Some(rest) = strip_ci(&cmd, &lower, &["analyze image ", "inspect image ", "reverse image ", "find image "]) {
        return Intent::AnalyzeImage {
            target: Some(rest.trim().trim_matches('"').to_string()),
            reverse_web: lower.contains("reverse") || lower.contains("find "),
        };
    }

    // ArtCraft Suite orchestration ("create formatted word doc...", "make a presentation...", "import x into filmcraft", "open x in pdfcraft")
    if is_artcraft_intent(&lower) {
        return Intent::ArtCraft { command: cmd };
    }

    // Universal Video, Media & Anime Playback Controls (before open/go-to and video edit!)
    if let Some(act) = crate::media_ctrl::parse_media_command(&cmd) {
        return Intent::MediaControl { action: act };
    }

    // Reminder: "remind me in 25m to check build"
    if let Some(rem) = parse_reminder(&cmd, &lower) {
        return rem;
    }

    // Video editor triggers
    if lower.starts_with("edit ")
        || lower.starts_with("video ")
        || lower.starts_with("render ")
        || lower.starts_with("cut silence")
        || lower.starts_with("beat sync")
        || lower.starts_with("plan edit ")
    {
        return Intent::VideoEdit { instruction: cmd };
    }

    // Code assistant triggers
    if matches!(
        lower.as_str(),
        "analyze code" | "check code" | "audit code" | "find bugs" | "lint" | "diagnose error" | "fix code"
    ) || lower.starts_with("analyze code ")
        || lower.starts_with("check code ")
        || lower.starts_with("audit ")
        || lower.starts_with("review code")
    {
        let arg = lower
            .split_once(' ')
            .map(|(_, r)| r.trim().to_string())
            .filter(|s| !s.is_empty() && s != "code" && s != "bugs" && s != "error");
        return Intent::AnalyzeCode { target: arg };
    }

    // Symbolic STEM / Math Solver (checked BEFORE PrivateSearch when clear math/STEM query!)
    if crate::solver::try_solve(&cmd).is_some() {
        return Intent::SolveStem { query: cmd };
    }

    // Inside-Document Content Search (MUST precede generic "search " / "find " triggers!)
    if let Some(dq) = strip_ci(
        &cmd,
        &lower,
        &[
            "find inside ",
            "search docs for ",
            "search inside ",
            "content search ",
            "grep docs ",
        ],
    ) {
        return Intent::FindInsideDocs { query: dq.trim().to_string() };
    }

    // Private Search triggers
    if let Some(url) = lower.strip_prefix("set searxng ") {
        return Intent::PrivateSearch {
            query: String::new(),
            searxng_set: Some(url.trim().to_string()),
        };
    }
    if let Some(q) = strip_ci(
        &cmd,
        &lower,
        &[
            "private search ", "privately search ", "research ", "search ", "look up ",
            "ddg ", "wiki ", "what is ", "who is ", "explain ", "define ", "docs.rs ", "mdn ",
        ],
    ) {
        let keep_prefix = if lower.starts_with("docs.rs ") {
            format!("docs.rs {}", q.trim())
        } else if lower.starts_with("mdn ") {
            format!("mdn {}", q.trim())
        } else if lower.starts_with("define ") {
            format!("define {}", q.trim())
        } else {
            q.trim().to_string()
        };
        return Intent::PrivateSearch { query: keep_prefix, searxng_set: None };
    }
    if let Some(q) = strip_ci(&cmd, &lower, &["g ", "google "]) {
        return Intent::WebBrowserSearch { query: q.trim().to_string() };
    }

    // Notes & Files
    if let Some(body) = strip_ci(&cmd, &lower, &["note ", "save note ", "jot "]) {
        return Intent::NoteCommand { action: "save".into(), text: body.trim().to_string() };
    }
    if lower == "notes" || lower.starts_with("search notes ") {
        let q = lower.strip_prefix("search notes ").unwrap_or("").trim().to_string();
        return Intent::NoteCommand { action: "search".into(), text: q };
    }
    if let Some(fq) = strip_ci(
        &cmd,
        &lower,
        &[
            "find file ",
            "find files ",
            "locate file ",
            "locate ",
            "where is ",
            "find ",
        ],
    ) {
        return Intent::FindFiles { query: fq.trim().to_string() };
    }

    // Audio & media control
    if matches!(
        lower.as_str(),
        "mute" | "unmute" | "vol up" | "volume up" | "vol down" | "volume down" | "play" | "pause" | "next" | "next track" | "prev" | "previous track"
    ) || lower.starts_with("volume ") || lower.starts_with("set volume ") {
        let act = lower.strip_prefix("set ").unwrap_or(&lower).to_string();
        return Intent::AudioControl { action: act };
    }

    // Game Lock Mode
    if matches!(lower.as_str(), "game mode" | "gaming mode" | "lock orb" | "unlock orb" | "focus lock") {
        return Intent::SystemAction { action: "game_lock".into(), arg: String::new() };
    }

    // Workspace Modes
    if matches!(lower.as_str(), "study mode" | "activate study mode" | "start study") {
        return Intent::WorkspaceMode { mode: "study".into() };
    }
    if matches!(lower.as_str(), "dev mode" | "activate dev mode" | "coding mode") {
        return Intent::WorkspaceMode { mode: "dev".into() };
    }

    // Pomodoro & Vault
    if let Some(subj) = strip_ci(&cmd, &lower, &["start pomodoro ", "pomodoro ", "focus on "]) {
        return Intent::Pomodoro { action: "start".into(), subject: subj.trim().to_string() };
    }
    if matches!(lower.as_str(), "stop pomodoro" | "end pomodoro" | "cancel pomodoro") {
        return Intent::Pomodoro { action: "stop".into(), subject: String::new() };
    }
    if lower == "start break" || lower == "take break" {
        return Intent::Pomodoro { action: "break".into(), subject: String::new() };
    }
    if let Some(path) = strip_ci(&cmd, &lower, &["import notes ", "import vault "]) {
        return Intent::VaultQuery {
            query: String::new(),
            quiz: false,
            import_path: Some(path.trim().trim_matches('"').to_string()),
        };
    }
    if let Some(topic) = strip_ci(&cmd, &lower, &["quiz me on ", "quiz "]) {
        return Intent::VaultQuery { query: topic.trim().to_string(), quiz: true, import_path: None };
    }
    if lower == "quiz" || lower == "review" {
        return Intent::VaultQuery { query: String::new(), quiz: true, import_path: None };
    }
    if let Some(topic) = strip_ci(&cmd, &lower, &["formula for ", "lookup ", "vault "]) {
        return Intent::VaultQuery { query: topic.trim().to_string(), quiz: false, import_path: None };
    }

    // Click / Automation
    if let Some(spec) = strip_ci(&cmd, &lower, &["click "]) {
        return Intent::ClickTarget { spec: spec.trim().to_string() };
    }
    if let Some(rest) = strip_ci(&cmd, &lower, &["drag "]) {
        return Intent::SystemAction { action: "drag".into(), arg: rest.trim().to_string() };
    }
    if let Some(num_s) = strip_ci(&cmd, &lower, &["scroll down ", "scroll up "]) {
        let sign = if lower.starts_with("scroll down") { -1 } else { 1 };
        let n = num_s.trim().parse::<i32>().unwrap_or(3) * sign;
        return Intent::SystemAction { action: "scroll".into(), arg: n.to_string() };
    }

    // Window Management with pronoun ("snap it left", "minimize it")
    for (prefix, action) in [
        ("snap left ", "snap_left"),
        ("snap right ", "snap_right"),
        ("focus ", "focus"),
        ("minimize ", "minimize"),
        ("maximize ", "maximize"),
        ("close ", "close"),
    ] {
        if let Some(rest) = strip_ci(&cmd, &lower, &[prefix]) {
            let tgt = resolve_pronoun(rest.trim(), prev_target);
            return Intent::WindowManage { target: tgt, action: action.into() };
        }
    }
    if let Some(rest) = strip_ci(&cmd, &lower, &["snap "]) {
        let rl = rest.to_lowercase();
        let (action, tgt_raw) = if rl.ends_with(" on the left") {
            ("snap_left", rest[..rest.len() - 12].trim())
        } else if rl.ends_with(" left") {
            ("snap_left", rest[..rest.len() - 5].trim())
        } else if rl.ends_with(" on the right") {
            ("snap_right", rest[..rest.len() - 13].trim())
        } else if rl.ends_with(" right") {
            ("snap_right", rest[..rest.len() - 6].trim())
        } else {
            ("focus", rest.trim())
        };
        return Intent::WindowManage {
            target: resolve_pronoun(tgt_raw, prev_target),
            action: action.into(),
        };
    }

    // System Actions
    if let Some(p) = strip_ci(&cmd, &lower, &["kill "]) {
        return Intent::SystemAction { action: "kill".into(), arg: p.trim().to_string() };
    }
    if let Some(p) = strip_ci(&cmd, &lower, &["boost ", "high priority "]) {
        return Intent::SystemAction { action: "priority_high".into(), arg: p.trim().to_string() };
    }
    if let Some(p) = strip_ci(&cmd, &lower, &["delete file "]) {
        return Intent::SystemAction { action: "delete_file".into(), arg: p.trim().to_string() };
    }
    if let Some(p) = strip_ci(&cmd, &lower, &["set dns "]) {
        return Intent::SystemAction { action: "set_dns".into(), arg: p.trim().to_string() };
    }
    if matches!(lower.as_str(), "lock" | "sleep" | "restart") {
        return Intent::SystemAction { action: "power".into(), arg: lower };
    }
    if matches!(lower.as_str(), "empty bin" | "empty recycle bin") {
        return Intent::SystemAction { action: "empty_bin".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "ip" | "my ip") {
        return Intent::SystemAction { action: "ip".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "clip" | "clipboard") {
        return Intent::SystemAction { action: "clip".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "trim ram" | "clean ram" | "free ram") {
        return Intent::SystemAction { action: "trim_ram".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "health" | "ram" | "status" | "battery" | "stats") {
        return Intent::SystemAction { action: "health".into(), arg: String::new() };
    }
    if matches!(lower.as_str(), "reindex" | "refresh apps") {
        return Intent::SystemAction { action: "reindex".into(), arg: String::new() };
    }

    // Open / Launch / Fire up / Go to / Visit (with optional snap slot)
    let open_prefixes = ["open ", "launch ", "fire up ", "boot ", "start ", "run ", "go to ", "visit ", "pull up "];
    if let Some(rest) = strip_ci(&cmd, &lower, &open_prefixes) {
        return build_open_intent(rest);
    }

    // Conversational Personality fallback (greetings, jokes, small talk, time, gratitude, follow-ups)
    if crate::chat::ChatEngine::is_casual_chat(&cmd) {
        return Intent::Chat { raw: cmd };
    }

    Intent::RawPassthrough { text: cmd }
}

fn build_open_intent(rest: &str) -> Intent {
    let mut s = rest.trim().to_string();
    let lower = s.to_lowercase();
    let mut snap = None;
    for (suffix, action) in [
        (" on the left", "snap_left"),
        (" to the left", "snap_left"),
        (" on left", "snap_left"),
        (" on the right", "snap_right"),
        (" to the right", "snap_right"),
        (" on right", "snap_right"),
    ] {
        if lower.ends_with(suffix) {
            s = s[..s.len() - suffix.len()].trim().to_string();
            snap = Some(action.to_string());
            break;
        }
    }
    let as_admin = s.to_lowercase().ends_with(" as admin");
    if as_admin {
        s = s[..s.len() - 9].trim().to_string();
    }
    Intent::OpenTarget { target: s, as_admin, snap }
}

fn resolve_pronoun(raw: &str, prev: Option<&str>) -> String {
    let l = raw.trim().to_lowercase();
    if matches!(l.as_str(), "it" | "that" | "that window" | "this") {
        prev.unwrap_or(raw).to_string()
    } else {
        raw.trim().to_string()
    }
}

fn parse_reminder(cmd: &str, lower: &str) -> Option<Intent> {
    let rest = strip_ci(cmd, lower, &["remind me in ", "reminder in ", "alarm in ", "timer "])?;
    let rl = rest.to_lowercase();
    let (dur_part, msg_part) = rl
        .split_once(" to ")
        .map(|(a, b)| (a.trim(), rest[rest.len() - b.len()..].trim()))
        .unwrap_or((rl.trim(), "Reminder"));

    let num_str: String = dur_part.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let val: f64 = num_str.parse().ok()?;
    let unit = dur_part[num_str.len()..].trim();
    let minutes = if unit.starts_with('s') {
        val / 60.0
    } else if unit.starts_with('h') {
        val * 60.0
    } else {
        val
    };
    Some(Intent::SetReminder {
        minutes: minutes.max(0.05),
        message: if msg_part.is_empty() { "Reminder".into() } else { msg_part.to_string() },
    })
}

fn strip_ci<'a>(orig: &'a str, lower: &str, prefixes: &[&str]) -> Option<&'a str> {
    for p in prefixes {
        if lower.starts_with(p) {
            return Some(&orig[p.len()..]);
        }
    }
    None
}

fn is_artcraft_intent(lower: &str) -> bool {
    if lower == "artcraft" || lower == "artcraft status" {
        return true;
    }
    for pref in [
        "create a formatted word doc about ",
        "create a formatted word doc on ",
        "create formatted word doc about ",
        "create a word doc about ",
        "create a word doc on ",
        "create a word doc for ",
        "create word doc about ",
        "create a word document on ",
        "create a word document about ",
        "create a word document for ",
        "write a formatted doc about ",
        "write a doc about ",
        "create a doc about ",
        "create a doc on ",
        "create document about ",
        "create an essay on ",
        "write an assignment on ",
        "create a report on ",
        "create a proposal for ",
        "create a proposal about ",
        "make a presentation on ",
        "make a presentation about ",
        "create a presentation on ",
        "create a presentation about ",
        "create presentation on ",
        "make slides on ",
        "create slides on ",
        "create slides about ",
        "create a spreadsheet on ",
        "create a spreadsheet about ",
        "create a spreadsheet for ",
        "make a spreadsheet on ",
        "make an excel sheet on ",
        "create an excel sheet on ",
        "create an excel file about ",
        "create excel sheet about ",
        "create a pdf about ",
        "create a pdf on ",
        "make a pdf on ",
        "make a pdf about ",
    ] {
        if lower.starts_with(pref) {
            return true;
        }
    }
    if lower.contains("into filmcraft") || lower.contains("to filmcraft") {
        return true;
    }
    for app in ["filmcraft", "photocraft", "wordcraft", "deckcraft", "gridcraft", "pdfcraft"] {
        if lower.ends_with(&format!(" in {}", app)) || lower.starts_with(&format!("{} ", app)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fuzzy_and_damerau() {
        assert_eq!(damerau_levenshtein("gogle", "google"), 1);
        assert_eq!(damerau_levenshtein("chorme", "chrome"), 1);
        assert!(fuzzy_match_score("chorme", "chrome") > 40.0);
        assert!(fuzzy_match_score("vscode", "Visual Studio Code") > 40.0 || fuzzy_match_score("code", "Visual Studio Code") > 50.0);
    }

    #[test]
    fn test_compound_chaining_and_pronoun() {
        let plan = parse_intent_plan("open vscode and snap it left then open github.com on the right");
        assert_eq!(plan.len(), 3);
        assert_eq!(
            plan[0],
            Intent::OpenTarget { target: "vscode".into(), as_admin: false, snap: None }
        );
        assert_eq!(
            plan[1],
            Intent::WindowManage { target: "vscode".into(), action: "snap_left".into() }
        );
        assert_eq!(
            plan[2],
            Intent::OpenTarget { target: "github.com".into(), as_admin: false, snap: Some("snap_right".into()) }
        );
    }

    #[test]
    fn test_natural_teaching() {
        let plan = parse_intent_plan("whenever I say morning, open chrome and launch spotify");
        assert_eq!(
            plan,
            vec![Intent::TeachMacro {
                trigger: "morning".into(),
                actions: "open chrome; launch spotify".into()
            }]
        );
    }

    #[test]
    fn test_new_intents_ai_mode_find_inside_cheatsheet_and_study() {
        assert_eq!(parse_intent_plan("?"), vec![Intent::CheatSheet]);
        assert_eq!(parse_intent_plan("help"), vec![Intent::CheatSheet]);
        assert_eq!(
            parse_intent_plan("ask ai mode derive lenz law"),
            vec![Intent::AskAiMode { query: "derive lenz law".into() }]
        );
        assert_eq!(
            parse_intent_plan("explain kirchhoff loop rule --ai"),
            vec![Intent::AskAiMode { query: "explain kirchhoff loop rule".into() }]
        );
        assert_eq!(
            parse_intent_plan("find inside photosynthesis"),
            vec![Intent::FindInsideDocs { query: "photosynthesis".into() }]
        );
        assert_eq!(
            parse_intent_plan("search docs for thermodynamics"),
            vec![Intent::FindInsideDocs { query: "thermodynamics".into() }]
        );
        assert_eq!(
            parse_intent_plan("lock in"),
            vec![Intent::StudyControl { action: "enable".into(), arg: String::new() }]
        );
        assert_eq!(
            parse_intent_plan("study stats"),
            vec![Intent::StudyControl { action: "stats".into(), arg: String::new() }]
        );
        assert_eq!(
            parse_intent_plan("emergency unlock confirm ABCD1234"),
            vec![Intent::StudyControl { action: "emergency_confirm".into(), arg: "ABCD1234".into() }]
        );
    }
}
