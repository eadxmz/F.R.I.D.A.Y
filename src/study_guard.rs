use anyhow::{bail, Result};
use chrono::{Local, NaiveDate, Timelike};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::HWND as WIN_HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationValuePattern,
    TreeScope_Descendants, UIA_ControlTypePropertyId, UIA_EditControlTypeId,
    UIA_TabItemControlTypeId, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows_sys::Win32::Foundation::{BOOL, CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL, VK_LEFT,
    VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, SetForegroundWindow, ShowWindow, SW_MINIMIZE, SW_RESTORE,
};

use crate::coach::MemoryStore;
use crate::namaz::{self, fmt_min_12h, LocationConfig, PrayerName};
use crate::observer::ForegroundSwitchEvent;
use crate::paths::AppPaths;
use crate::vision_ocr;
use crate::watchdog::StudyWatchdogSupervisor;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    Physics,
    Chemistry,
    Biology,
    GeneralStudy,
}

impl SubjectKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Physics => "Physics",
            Self::Chemistry => "Chemistry",
            Self::Biology => "Biology",
            Self::GeneralStudy => "General NEET",
        }
    }
}

#[derive(Debug, Clone)]
pub struct StudySchedule {
    pub start_min: u32,
    pub end_min: u32,
    pub study_block_mins: u32,
    pub break_mins: u32,
    pub water_interval_mins: u32,
    pub google_grace_mins: u32,
}

impl Default for StudySchedule {
    fn default() -> Self {
        Self {
            start_min: 8 * 60,
            end_min: 22 * 60,
            study_block_mins: 50,
            break_mins: 10,
            water_interval_mins: 45,
            google_grace_mins: 5,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveLectureContext {
    pub hwnd_raw: isize,
    pub exe: String,
    pub title: String,
    pub subject: SubjectKind,
    #[allow(dead_code)]
    pub chapter_keywords: Vec<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum PauseState {
    Manual,
    Break,
    Namaz {
        prayer: PrayerName,
        started_epoch: i64,
        min_until_epoch: i64,
        is_afternoon_lunch: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForegroundKind {
    Ignored,
    TaskMonitor(String),
    LectureAnchor,
    StudyApp,
    GoogleResearch(String),
    ExternalAi { tool_name: String, sample_text: String },
    DistractionBrowser(String),
    DistractionApp(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelevanceVerdict {
    StudyRelevant,
    OffTopic(String),
    Neutral,
}

#[derive(Debug, Clone)]
pub struct GuardNotification {
    pub status_line: String,
    pub spoken_alert: Option<String>,
    pub drawer_title: Option<String>,
    pub drawer_lines: Vec<String>,
    pub return_to_lecture: bool,
}

struct UiaProbeRequest {
    hwnd_raw: isize,
    exe: String,
    title: String,
    need_ai_sample: bool,
}

struct UiaProbeResult {
    hwnd_raw: isize,
    exe: String,
    title: String,
    url_hint: String,
    tab_count: usize,
    ai_sample: String,
}

pub struct EmergencyChallenge {
    pub phrase: String,
    pub started_at: Instant,
}

pub struct StudyModeEngine {
    pub active: bool,
    pub schedule: StudySchedule,
    pub location: LocationConfig,
    pub whitelist_terms: Vec<String>,
    pub default_browser_hint: String,
    pub lecture: Option<ActiveLectureContext>,
    pub pause: Option<PauseState>,
    pub daily_studied_secs: u32,
    pub last_date: NaiveDate,
    pub block_started: Instant,
    pub block_elapsed_secs: u32,
    pub last_water_at: Instant,
    pub google_started: Option<Instant>,
    pub google_reminded: bool,
    pub ai_session_started: Option<Instant>,
    pub ai_reminded: bool,
    pub ai_strikes: u8,
    pub last_ai_hash: u64,
    pub internal_strikes: u8,
    pub last_namaz_prealert: Option<(NaiveDate, PrayerName)>,
    pub last_namaz_paused: Option<(NaiveDate, PrayerName)>,
    pub last_namaz_grace_prompted: Option<(NaiveDate, PrayerName)>,
    pub pending_namaz_prompt: Option<(PrayerName, u32)>,
    pub ai_escalation_tokens: Vec<(String, Instant)>,
    pub pending_unlock: Option<EmergencyChallenge>,
    pub watchdog: Option<StudyWatchdogSupervisor>,
    url_cache: Arc<Mutex<HashMap<isize, (String, String, usize, Instant)>>>,
    uia_tx: mpsc::Sender<UiaProbeRequest>,
    uia_rx: mpsc::Receiver<UiaProbeResult>,
}

impl StudyModeEngine {
    pub fn load_from_memory(mem: &MemoryStore) -> Self {
        let url_cache = Arc::new(Mutex::new(HashMap::new()));
        let (uia_tx, uia_rx) = spawn_persistent_sta_uia_worker(url_cache.clone());

        let mut eng = Self {
            active: false,
            schedule: StudySchedule::default(),
            location: LocationConfig::default(),
            whitelist_terms: Vec::new(),
            default_browser_hint: "zen".into(),
            lecture: None,
            pause: None,
            daily_studied_secs: 0,
            last_date: Local::now().date_naive(),
            block_started: Instant::now(),
            block_elapsed_secs: 0,
            last_water_at: Instant::now(),
            google_started: None,
            google_reminded: false,
            ai_session_started: None,
            ai_reminded: false,
            ai_strikes: 0,
            last_ai_hash: 0,
            internal_strikes: 0,
            last_namaz_prealert: None,
            last_namaz_paused: None,
            last_namaz_grace_prompted: None,
            pending_namaz_prompt: None,
            ai_escalation_tokens: Vec::new(),
            pending_unlock: None,
            watchdog: None,
            url_cache,
            uia_tx,
            uia_rx,
        };

        if let Some(loc_s) = mem.get_pref("namaz_location") {
            let p: Vec<&str> = loc_s.split('|').collect();
            if p.len() == 4 {
                if let (Ok(lat), Ok(lon), Ok(tz)) =
                    (p[1].parse::<f64>(), p[2].parse::<f64>(), p[3].parse::<f64>())
                {
                    eng.location = LocationConfig {
                        city: p[0].to_string(),
                        lat,
                        lon,
                        tz_offset_hours: tz,
                    };
                }
            }
        }
        if let Some(sched) = mem.get_pref("study_schedule") {
            let p: Vec<&str> = sched.split(',').collect();
            if p.len() >= 6 {
                eng.schedule.start_min = p[0].parse().unwrap_or(8 * 60);
                eng.schedule.end_min = p[1].parse().unwrap_or(22 * 60);
                eng.schedule.study_block_mins = p[2].parse().unwrap_or(50);
                eng.schedule.break_mins = p[3].parse().unwrap_or(10);
                eng.schedule.water_interval_mins = p[4].parse().unwrap_or(45);
                eng.schedule.google_grace_mins = p[5].parse().unwrap_or(5);
            }
        }
        if let Some(b) = mem.get_pref("default_browser") {
            if !b.trim().is_empty() {
                eng.default_browser_hint = b;
            }
        }
        if let Some(wl) = mem.get_pref("study_whitelist") {
            eng.whitelist_terms = wl
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_lowercase)
                .collect();
        }
        if let Some(log) = mem.get_pref("study_daily_log") {
            if let Some((d_s, secs_s)) = log.split_once('|') {
                if d_s == eng.last_date.to_string() {
                    eng.daily_studied_secs = secs_s.parse().unwrap_or(0);
                }
            }
        }
        eng
    }

    pub fn is_locked(&self) -> bool {
        self.active
    }

    pub fn save_state(&self, mem: &MemoryStore) {
        mem.set_pref("study_active", if self.active { "1" } else { "0" });
        mem.set_pref("default_browser", &self.default_browser_hint);
        mem.set_pref(
            "namaz_location",
            &format!(
                "{}|{}|{}|{}",
                self.location.city,
                self.location.lat,
                self.location.lon,
                self.location.tz_offset_hours
            ),
        );
        mem.set_pref(
            "study_schedule",
            &format!(
                "{},{},{},{},{},{}",
                self.schedule.start_min,
                self.schedule.end_min,
                self.schedule.study_block_mins,
                self.schedule.break_mins,
                self.schedule.water_interval_mins,
                self.schedule.google_grace_mins
            ),
        );
        mem.set_pref("study_whitelist", &self.whitelist_terms.join(";"));
        mem.set_pref(
            "study_daily_log",
            &format!("{}|{}", self.last_date, self.daily_studied_secs),
        );
    }

    /// Immediately snapshots ALL visible top-level windows (`EnumWindows`), bookmarks any
    /// PW/YouTube/NCERT lecture in < 50 ms, locks process termination DACL, and spawns `friday-watchdog`.
    pub fn enable(&mut self, mem: &MemoryStore, paths: &AppPaths) -> Vec<String> {
        self.enable_at(mem, paths, Local::now(), true)
    }

    pub fn enable_at(
        &mut self,
        mem: &MemoryStore,
        paths: &AppPaths,
        now: chrono::DateTime<Local>,
        spawn_watchdog: bool,
    ) -> Vec<String> {
        self.active = true;
        self.pause = None;
        self.pending_unlock = None;
        self.pending_namaz_prompt = None;
        self.block_started = Instant::now();
        self.block_elapsed_secs = 0;
        self.last_water_at = Instant::now();
        self.google_started = None;
        self.google_reminded = false;
        self.ai_session_started = None;
        self.ai_reminded = false;
        self.ai_strikes = 0;
        self.internal_strikes = 0;

        if !cfg!(test) {
            self.anchor_best_open_lecture();
        }

        if spawn_watchdog && self.watchdog.is_none() {
            self.watchdog = StudyWatchdogSupervisor::start(paths);
        }

        let today = now.date_naive();
        let today_str = today.format("%Y-%m-%d").to_string();
        let now_min = now.hour() * 60 + now.minute();
        let pt = namaz::compute_jafari_times(today, &self.location);
        let mut active_namaz_banner: Option<String> = None;

        if let Some((prayer, elapsed)) = pt.active_grace_prayer(now_min) {
            if !mem.is_namaz_handled_today(&today_str, prayer.label()) {
                self.pending_namaz_prompt = Some((prayer, elapsed));
                self.last_namaz_grace_prompted = Some((today, prayer));
                let extra = if prayer.is_afternoon_lunch() {
                    " & lunch"
                } else {
                    ""
                };
                active_namaz_banner = Some(format!(
                    "Active {} Window: It is already {} minutes past {} Azan. Have you completed {}{}? Say 'already done' / 'ate and offered' to continue studying, or 'going now' to auto-pause.",
                    prayer.label(),
                    elapsed,
                    prayer.label(),
                    prayer.label(),
                    extra
                ));
            }
        }

        self.save_state(mem);
        let mut lines = Vec::new();
        if let Some(banner) = active_namaz_banner {
            lines.push(banner);
        }
        lines.extend(self.status_lines());
        lines
    }

    pub fn effective_whitelist(&self) -> Vec<String> {
        let mut out = self.whitelist_terms.clone();
        if let Some(ref lec) = self.lecture {
            for kw in &lec.chapter_keywords {
                if !out.contains(kw) {
                    out.push(kw.clone());
                }
            }
        }
        out
    }

    /// Handles natural user replies about an active or paused Namaz window:
    /// e.g. `"I already ate food and offered namaz"`, `"already done"`, `"going now"`, `"pause it"`.
    pub fn handle_namaz_reply(
        &mut self,
        reply: &str,
        mem: &MemoryStore,
        now: chrono::DateTime<Local>,
    ) -> Option<(String, Vec<String>)> {
        if !self.active {
            return None;
        }
        let low = reply.trim().to_lowercase();
        let today = now.date_naive();
        let today_str = today.format("%Y-%m-%d").to_string();
        let now_min = now.hour() * 60 + now.minute();
        let now_epoch = now.timestamp();

        let mentions_namaz_words = [
            "namaz", "prayer", "pray", "offered", "azan", "fajr", "dhuhr", "zuhr", "maghrib",
            "isha", "ate food", "had lunch", "already done", "i am back", "im back",
        ]
        .iter()
        .any(|k| low.contains(k));

        let active_prayer = if let Some((p, _)) = self.pending_namaz_prompt {
            Some(p)
        } else if let Some(PauseState::Namaz { prayer, .. }) = self.pause {
            Some(prayer)
        } else if mentions_namaz_words {
            let pt = namaz::compute_jafari_times(today, &self.location);
            pt.active_grace_prayer(now_min).map(|(p, _)| p).or_else(|| {
                if low.contains("fajr") {
                    Some(PrayerName::Fajr)
                } else if low.contains("maghrib") {
                    Some(PrayerName::Maghrib)
                } else if low.contains("isha") {
                    Some(PrayerName::Isha)
                } else {
                    Some(PrayerName::Dhuhr)
                }
            })
        } else {
            None
        };

        let prayer = active_prayer?;
        if self.pending_namaz_prompt.is_none() && !mentions_namaz_words && !matches!(self.pause, Some(PauseState::Namaz { .. })) {
            return None;
        }

        let is_done = ["already", "done", "offered", "prayed", "ate", "finished", "completed", "back", "resume"]
            .iter()
            .any(|k| low.contains(k));
        let is_going = ["going", "pause", "wait", "heading", "break", "later", "now"]
            .iter()
            .any(|k| low.contains(k))
            && !is_done;
        let is_skip = ["skip", "exempt", "travel"].iter().any(|k| low.contains(k));

        if is_done {
            mem.mark_namaz_completed(&today_str, prayer.label());
            self.pending_namaz_prompt = None;
            if matches!(self.pause, Some(PauseState::Namaz { .. })) {
                self.pause = None;
            }
            self.block_started = Instant::now();
            self.save_state(mem);
            let msg = format!(
                "Alhamdulillah — marked {} Namaz{} as completed today. Study Mode stays locked in; let's crush this block!",
                prayer.label(),
                if prayer.is_afternoon_lunch() && low.contains("ate") {
                    " and lunch"
                } else {
                    ""
                }
            );
            return Some((
                msg.clone(),
                vec![
                    format!("Prayer Log ({}): {} Completed", today_str, prayer.label()),
                    msg,
                ],
            ));
        }

        if is_going {
            let afternoon = prayer.is_afternoon_lunch();
            let min_pause_secs = if afternoon { 45 * 60 } else { 15 * 60 };
            self.pending_namaz_prompt = None;
            self.last_namaz_paused = Some((today, prayer));
            self.pause = Some(PauseState::Namaz {
                prayer,
                started_epoch: now_epoch,
                min_until_epoch: now_epoch + min_pause_secs,
                is_afternoon_lunch: afternoon,
            });
            let subj = self.lecture.as_ref().map(|l| l.subject.label()).unwrap_or("General NEET");
            mem.record_study_analytics(&today_str, subj, 0, 0, 0, 1);
            self.save_state(mem);
            let msg = if afternoon {
                format!(
                    "Paused cleanly for {} Namaz and lunch (at least 45 minutes). Say 'already done' or 'I am back' when finished.",
                    prayer.label()
                )
            } else {
                format!(
                    "Paused cleanly for {} Namaz. Say 'already done' or 'I am back' whenever you return!",
                    prayer.label()
                )
            };
            return Some((
                msg.clone(),
                vec![
                    format!("Study Paused: {} Namaz", prayer.label()),
                    msg,
                ],
            ));
        }

        if is_skip {
            mem.mark_namaz_skipped(&today_str, prayer.label(), reply.trim());
            self.pending_namaz_prompt = None;
            self.save_state(mem);
            let msg = format!(
                "Noted for {} ({}). Continuing focus block cleanly.",
                prayer.label(),
                today_str
            );
            return Some((msg.clone(), vec![msg]));
        }

        None
    }

    pub fn anchor_best_open_lecture(&mut self) {
        let windows = enumerate_visible_windows();
        for (hwnd_raw, exe, title) in windows {
            let kind = classify_foreground(&exe, &title, "", &self.whitelist_terms, &[]);
            if kind == ForegroundKind::LectureAnchor {
                self.update_lecture_context(hwnd_raw, &exe, &title);
                if is_browser_exe(&exe) {
                    let _ = self.uia_tx.send(UiaProbeRequest {
                        hwnd_raw,
                        exe,
                        title,
                        need_ai_sample: false,
                    });
                }
                return;
            }
        }
        // Fallback: if a study PDF or Anki is open, bookmark it so focus restoration always has a target
        if let Some((hwnd_raw, exe, title)) = get_current_foreground_window_info() {
            let kind = classify_foreground(&exe, &title, "", &self.whitelist_terms, &[]);
            if matches!(kind, ForegroundKind::StudyApp) {
                self.update_lecture_context(hwnd_raw, &exe, &title);
            }
        }
    }

    fn update_lecture_context(&mut self, hwnd_raw: isize, exe: &str, title: &str) {
        let (subject, chapter_keywords) = detect_subject_and_keywords(title);
        self.lecture = Some(ActiveLectureContext {
            hwnd_raw,
            exe: exe.to_string(),
            title: title.to_string(),
            subject,
            chapter_keywords,
        });
    }

    pub fn disable_legitimately(&mut self, mem: &MemoryStore) {
        self.active = false;
        self.pause = None;
        self.pending_unlock = None;
        if let Some(mut wd) = self.watchdog.take() {
            wd.stop_cleanly();
        }
        self.save_state(mem);
    }

    /// Generates a 24-char random alphanumeric challenge and starts the 45-second cool-off.
    pub fn begin_emergency_unlock(&mut self) -> (String, Vec<String>) {
        if !self.active {
            return (
                "Study Mode is not active.".into(),
                vec!["Study Mode is already unlocked.".into()],
            );
        }
        let phrase = generate_24char_challenge();
        self.pending_unlock = Some(EmergencyChallenge {
            phrase: phrase.clone(),
            started_at: Instant::now(),
        });
        let lines = vec![
            "ANTI-BYPASS SAFEGUARD ACTIVE (Mandatory 45s wait + 24-character verification)".into(),
            format!("Step 1: Wait 45 seconds before confirming."),
            format!("Step 2: Run: emergency unlock confirm {}", phrase),
        ];
        (
            format!("Emergency challenge generated (wait 45s): {}", phrase),
            lines,
        )
    }

    pub fn complete_emergency_unlock(
        &mut self,
        typed_code: &str,
        mem: &MemoryStore,
    ) -> Result<String> {
        if !self.active {
            return Ok("Study Mode is already off.".into());
        }
        let Some(ref chal) = self.pending_unlock else {
            bail!("Run 'emergency unlock study mode' first to obtain your 24-character challenge.");
        };
        let elapsed = chal.started_at.elapsed().as_secs();
        if elapsed < 45 {
            bail!(
                "Cool-off period active: {} seconds remaining before emergency unlock is allowed.",
                45 - elapsed
            );
        }
        if typed_code.trim() != chal.phrase {
            bail!("24-character verification phrase did not match cleanly.");
        }
        self.disable_legitimately(mem);
        Ok("Emergency verification passed. Study Mode unlocked, DACL restored, and watchdog exited cleanly.".into())
    }

    pub fn register_ai_escalation(&mut self, query: &str) {
        let now = Instant::now();
        self.ai_escalation_tokens
            .retain(|(_, exp)| *exp > now);
        for tok in query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 3)
            .take(8)
        {
            self.ai_escalation_tokens
                .push((tok.to_lowercase(), now + Duration::from_secs(600)));
        }
        self.ai_escalation_tokens
            .push(("udm=50".into(), now + Duration::from_secs(600)));
    }

    pub fn allow_current_foreground(&mut self, mem: &MemoryStore) -> String {
        if let Some((hwnd_raw, exe, title)) = get_current_foreground_window_info() {
            let (subj, kws) = detect_subject_and_keywords(&title);
            for kw in &kws {
                if !self.whitelist_terms.contains(kw) {
                    self.whitelist_terms.push(kw.clone());
                }
            }
            self.lecture = Some(ActiveLectureContext {
                hwnd_raw,
                exe,
                title: title.clone(),
                subject: subj,
                chapter_keywords: kws,
            });
            self.save_state(mem);
            return format!(
                "Anchored active {} session: '{}'.",
                subj.label(),
                title.chars().take(64).collect::<String>()
            );
        }
        "No active window detected to anchor.".into()
    }

    pub fn set_schedule(&mut self, start_min: u32, end_min: u32, mem: &MemoryStore) -> String {
        self.schedule.start_min = start_min % 1440;
        self.schedule.end_min = end_min % 1440;
        self.save_state(mem);
        format!(
            "Study schedule saved: {} to {} ({}m focus / {}m break, water every {}m).",
            fmt_min_12h(self.schedule.start_min),
            fmt_min_12h(self.schedule.end_min),
            self.schedule.study_block_mins,
            self.schedule.break_mins,
            self.schedule.water_interval_mins
        )
    }

    pub fn set_water_interval(&mut self, mins: u32, mem: &MemoryStore) -> String {
        self.schedule.water_interval_mins = mins.clamp(10, 180);
        self.last_water_at = Instant::now();
        self.save_state(mem);
        format!(
            "Hydration reminder interval set to every {} minutes.",
            self.schedule.water_interval_mins
        )
    }

    pub fn set_location(&mut self, loc: LocationConfig, mem: &MemoryStore) -> String {
        self.location = loc;
        self.last_namaz_prealert = None;
        self.last_namaz_paused = None;
        self.save_state(mem);
        let (pt, _) = namaz::today_jafari_times(&self.location);
        format!(
            "Prayer location set to {} (Jafari). Fajr {}, Dhuhr {}, Maghrib {}, Isha {}.",
            self.location.city,
            fmt_min_12h(pt.fajr_min),
            fmt_min_12h(pt.dhuhr_min),
            fmt_min_12h(pt.maghrib_min),
            fmt_min_12h(pt.isha_min)
        )
    }

    pub fn allow_term(&mut self, term: &str, mem: &MemoryStore) -> String {
        let low = term.trim().to_lowercase();
        if !low.is_empty() && !self.whitelist_terms.contains(&low) {
            self.whitelist_terms.push(low);
            self.save_state(mem);
        }
        format!("Added '{}' to Study Mode allowed topics.", term.trim())
    }

    pub fn resume_from_break_or_namaz(&mut self, mem: &MemoryStore) -> (String, bool) {
        let prev = self.pause.take();
        self.block_elapsed_secs = 0;
        self.block_started = Instant::now();
        self.ai_strikes = 0;
        self.internal_strikes = 0;
        let restored = self.focus_lecture();
        self.save_state(mem);

        let msg = match prev {
            Some(PauseState::Namaz { prayer, .. }) => format!(
                "Welcome back boss! {} pause ended cleanly—resuming NEET Study Mode and returning to your lecture.",
                prayer.label()
            ),
            _ => "Welcome back! Study Mode timer and Focus Guard resumed.".to_string(),
        };
        (msg, restored)
    }

    pub fn focus_lecture(&self) -> bool {
        if let Some(ref anchor) = self.lecture {
            return focus_window_raw(anchor.hwnd_raw);
        }
        false
    }

    pub fn badge_text(&self) -> Option<String> {
        if !self.active {
            return None;
        }
        match &self.pause {
            Some(PauseState::Namaz {
                prayer,
                is_afternoon_lunch,
                ..
            }) => Some(if *is_afternoon_lunch {
                format!("PAUSED: {}+LUNCH", prayer.label().to_uppercase())
            } else {
                format!("PAUSED: {}", prayer.label().to_uppercase())
            }),
            Some(PauseState::Break) => Some("STUDY BREAK".into()),
            Some(PauseState::Manual) => Some("STUDY PAUSED".into()),
            None => {
                let rem_secs = (self.schedule.study_block_mins * 60)
                    .saturating_sub(self.block_elapsed_secs);
                let subj = self
                    .lecture
                    .as_ref()
                    .map(|l| match l.subject {
                        SubjectKind::Physics => "PHY",
                        SubjectKind::Chemistry => "CHEM",
                        SubjectKind::Biology => "BIO",
                        SubjectKind::GeneralStudy => "STUDY",
                    })
                    .unwrap_or("STUDY");
                Some(format!("{} {:02}:{:02}", subj, rem_secs / 60, rem_secs % 60))
            }
        }
    }

    pub fn namaz_countdown_text(&self) -> Option<String> {
        if !self.active {
            return None;
        }
        let (pt, now_min) = namaz::today_jafari_times(&self.location);
        let (next_p, mins_left) = pt.next_prayer_from(now_min);
        let hrs = mins_left / 60;
        let rem = mins_left % 60;
        Some(if hrs > 0 {
            format!("{} in {}h{:02}m", next_p.label(), hrs, rem)
        } else {
            format!("{} in {}m", next_p.label(), rem)
        })
    }

    pub fn status_lines(&self) -> Vec<String> {
        let (pt, now_min) = namaz::today_jafari_times(&self.location);
        let (next_p, left_m) = pt.next_prayer_from(now_min);
        let in_sched = is_within_schedule(now_min, self.schedule.start_min, self.schedule.end_min);
        let mut v = vec![
            format!(
                "Study Mode: {} ({} | Schedule {} -> {}, currently {})",
                if self.active { "LOCKED ACTIVE" } else { "OFF" },
                if self.active { "Watchdog + Quit Lock ON" } else { "Unlocked" },
                fmt_min_12h(self.schedule.start_min),
                fmt_min_12h(self.schedule.end_min),
                if in_sched { "in window" } else { "outside window" }
            ),
            format!(
                "Studied today: {}m | Block: {}m/{}m break | Hydration every {}m",
                self.daily_studied_secs / 60,
                self.schedule.study_block_mins,
                self.schedule.break_mins,
                self.schedule.water_interval_mins
            ),
            format!(
                "Active Lecture: {}",
                self.lecture
                    .as_ref()
                    .map(|l| format!("[{}] {} ({})", l.subject.label(), l.title, l.exe))
                    .unwrap_or_else(|| "None yet — open PW or a YouTube lecture tab".into())
            ),
            format!(
                "Next Jafari Azan ({}): {} in {}m (Dhuhr includes 45m lunch auto-pause)",
                self.location.city,
                next_p.label(),
                left_m
            ),
        ];
        if !self.whitelist_terms.is_empty() {
            v.push(format!("Allowed topics: {}", self.whitelist_terms.join(", ")));
        }
        v
    }

    pub fn check_internal_query(
        &mut self,
        query: &str,
        is_chat_offtopic: bool,
    ) -> Option<GuardNotification> {
        if !self.active || self.pause.is_some() {
            return None;
        }
        let verdict = classify_study_relevance(query, &self.whitelist_terms);
        let is_bad = is_chat_offtopic || matches!(verdict, RelevanceVerdict::OffTopic(_));
        if !is_bad {
            self.internal_strikes = 0;
            return None;
        }
        self.internal_strikes = self.internal_strikes.saturating_add(1);
        if self.internal_strikes == 1 {
            let msg = "Hey, NEET is coming up—save casual banter for break time and stick to your studies or equations.".to_string();
            Some(GuardNotification {
                status_line: "Study Guard (Strike 1/2): Off-topic warning".into(),
                spoken_alert: Some(msg.clone()),
                drawer_title: Some("NEET Study Guard — Stay Focused".into()),
                drawer_lines: vec![msg],
                return_to_lecture: false,
            })
        } else {
            self.internal_strikes = 0;
            let _ = self.focus_lecture();
            let msg = "Enough off-topic chatter—collapsing F.R.I.D.A.Y. and returning you directly to your lecture.".to_string();
            Some(GuardNotification {
                status_line: "Returned to active lecture".into(),
                spoken_alert: Some(msg.clone()),
                drawer_title: None,
                drawer_lines: Vec::new(),
                return_to_lecture: true,
            })
        }
    }

    /// Two-Tier Instant Foreground Handler:
    /// Tier 1 Fast Path evaluates title + exe + cached URL in < 0.1 ms.
    /// Tier 2 Asynchronous Persistent STA UIA inspects browser URL bar & AI prompt box cleanly.
    pub fn on_foreground_event(&mut self, ev: &ForegroundSwitchEvent) -> Option<GuardNotification> {
        if !self.active || self.pause.is_some() {
            return None;
        }

        let now = Instant::now();
        self.ai_escalation_tokens.retain(|(_, exp)| *exp > now);
        let esc_terms: Vec<String> = self
            .ai_escalation_tokens
            .iter()
            .map(|(t, _)| t.clone())
            .collect();

        let (cached_url, cached_tabs) = self
            .url_cache
            .lock()
            .ok()
            .and_then(|c| {
                c.get(&ev.hwnd_raw).and_then(|(t, u, tabs, ts)| {
                    (t == &ev.window_title && ts.elapsed() < Duration::from_secs(4))
                        .then_some((u.clone(), *tabs))
                })
            })
            .unwrap_or_else(|| (String::new(), 2));

        let is_browser = is_browser_exe(&ev.app_name);
        if is_browser || is_ai_exe(&ev.app_name) {
            let _ = self.uia_tx.send(UiaProbeRequest {
                hwnd_raw: ev.hwnd_raw,
                exe: ev.app_name.clone(),
                title: ev.window_title.clone(),
                need_ai_sample: detect_external_ai_tool(&ev.app_name, &ev.window_title.to_lowercase(), &cached_url).is_some(),
            });
        }

        let kind = classify_foreground(
            &ev.app_name,
            &ev.window_title,
            &cached_url,
            &self.whitelist_terms,
            &esc_terms,
        );
        self.evaluate_foreground_kind(ev.hwnd_raw, &ev.app_name, &ev.window_title, &cached_url, cached_tabs, kind, &esc_terms)
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_foreground_kind(
        &mut self,
        hwnd_raw: isize,
        exe: &str,
        title: &str,
        url_hint: &str,
        tab_count: usize,
        kind: ForegroundKind,
        esc_terms: &[String],
    ) -> Option<GuardNotification> {
        match kind {
            ForegroundKind::TaskMonitor(proc_name) => {
                unsafe {
                    ShowWindow(hwnd_raw as HWND, SW_MINIMIZE);
                }
                let _ = self.focus_lecture();
                let msg = format!(
                    "Nice try—{} is locked during Study Mode. Get back to your NEET lecture!",
                    proc_name
                );
                Some(GuardNotification {
                    status_line: format!("Task monitor ({}) blocked — Study Lock active", proc_name),
                    spoken_alert: Some(msg.clone()),
                    drawer_title: Some("Study Mode Tamper Protection".into()),
                    drawer_lines: vec![msg],
                    return_to_lecture: true,
                })
            }
            ForegroundKind::LectureAnchor => {
                self.update_lecture_context(hwnd_raw, exe, title);
                self.google_started = None;
                self.google_reminded = false;
                self.ai_session_started = None;
                self.ai_reminded = false;
                self.ai_strikes = 0;
                None
            }
            ForegroundKind::Ignored | ForegroundKind::StudyApp => {
                self.google_started = None;
                self.ai_session_started = None;
                None
            }
            ForegroundKind::GoogleResearch(_) => {
                if self.google_started.is_none() {
                    self.google_started = Some(Instant::now());
                    self.google_reminded = false;
                }
                None
            }
            ForegroundKind::ExternalAi { tool_name, sample_text } => {
                if self.ai_session_started.is_none() {
                    self.ai_session_started = Some(Instant::now());
                    self.ai_reminded = false;
                }
                let text_to_score = if sample_text.trim().is_empty() {
                    format!("{} {}", title, url_hint)
                } else {
                    sample_text
                };
                if esc_terms.iter().any(|t| text_to_score.to_lowercase().contains(t)) {
                    self.ai_strikes = 0;
                    return None;
                }
                let h = quick_hash(&text_to_score);
                if h != self.last_ai_hash && !text_to_score.trim().is_empty() {
                    self.last_ai_hash = h;
                    if let RelevanceVerdict::OffTopic(reason) =
                        classify_study_relevance(&text_to_score, &self.whitelist_terms)
                    {
                        self.ai_strikes = self.ai_strikes.saturating_add(1);
                        if self.ai_strikes == 1 {
                            let msg = format!(
                                "You're going off-topic in {} ({}) — NEET is coming up. Stick to study doubts or head back to your lecture.",
                                tool_name, reason
                            );
                            return Some(GuardNotification {
                                status_line: format!("AI Guard Strike 1 in {}", tool_name),
                                spoken_alert: Some(msg.clone()),
                                drawer_title: Some(format!("Cross-App AI Guard ({})", tool_name)),
                                drawer_lines: vec![msg],
                                return_to_lecture: false,
                            });
                        } else {
                            self.ai_strikes = 0;
                            if is_browser_exe(exe) {
                                safe_close_or_deflect_browser_tab(hwnd_raw, tab_count);
                            } else {
                                unsafe {
                                    ShowWindow(hwnd_raw as HWND, SW_MINIMIZE);
                                }
                            }
                            let _ = self.focus_lecture();
                            let msg = format!(
                                "Continued off-topic conversation in {} — closed distraction and returning you to your lecture.",
                                tool_name
                            );
                            return Some(GuardNotification {
                                status_line: format!("Closed off-topic {} -> back to lecture", tool_name),
                                spoken_alert: Some(msg.clone()),
                                drawer_title: Some("Returned to Lecture".into()),
                                drawer_lines: vec![msg],
                                return_to_lecture: true,
                            });
                        }
                    } else if matches!(
                        classify_study_relevance(&text_to_score, &self.whitelist_terms),
                        RelevanceVerdict::StudyRelevant
                    ) {
                        self.ai_strikes = 0;
                    }
                }
                None
            }
            ForegroundKind::DistractionBrowser(reason) => {
                if !cfg!(test) {
                    let _ = crate::media_ctrl::execute_media_action(crate::media_ctrl::MediaAction::Pause);
                    safe_close_or_deflect_browser_tab(hwnd_raw, tab_count);
                    let _ = self.focus_lecture();
                }
                let msg = format!(
                    "Closed distracting tab ({}). Getting you right back to your NEET lecture!",
                    reason
                );
                Some(GuardNotification {
                    status_line: format!("Blocked tab ({}) -> back to lecture", reason),
                    spoken_alert: Some(msg.clone()),
                    drawer_title: Some("Distraction Blocked".into()),
                    drawer_lines: vec![msg],
                    return_to_lecture: true,
                })
            }
            ForegroundKind::DistractionApp(reason) => {
                if !cfg!(test) {
                    let _ = crate::media_ctrl::execute_media_action(crate::media_ctrl::MediaAction::Pause);
                    unsafe {
                        ShowWindow(hwnd_raw as HWND, SW_MINIMIZE);
                    }
                    let _ = self.focus_lecture();
                }
                let msg = format!(
                    "Paused & minimized distracting app ({}). Stay locked in on your studies!",
                    reason
                );
                Some(GuardNotification {
                    status_line: format!("Blocked app ({}) -> back to lecture", reason),
                    spoken_alert: Some(msg.clone()),
                    drawer_title: Some("App Distraction Blocked".into()),
                    drawer_lines: vec![msg],
                    return_to_lecture: true,
                })
            }
        }
    }

    /// 1-second tick while Study Mode is active: drains async STA UIA results (< 150 ms response),
    /// tracks analytics, Namaz auto-pause / active-grace alerts, hydration, breaks, and Google grace timer.
    pub fn tick(&mut self, mem: &MemoryStore) -> Option<GuardNotification> {
        self.tick_at(mem, Local::now())
    }

    pub fn tick_at(
        &mut self,
        mem: &MemoryStore,
        now: chrono::DateTime<Local>,
    ) -> Option<GuardNotification> {
        if !self.active {
            return None;
        }

        let today = now.date_naive();
        let today_str = today.format("%Y-%m-%d").to_string();
        if today != self.last_date {
            self.last_date = today;
            self.daily_studied_secs = 0;
        }
        let now_min = now.hour() * 60 + now.minute();
        let now_epoch = now.timestamp();
        let subj_name = self
            .lecture
            .as_ref()
            .map(|l| l.subject.label())
            .unwrap_or("General NEET");
        let eff_whitelist = self.effective_whitelist();

        // Drain async STA UIA probe results (never stalls UI or worker!)
        let esc_terms: Vec<String> = self
            .ai_escalation_tokens
            .iter()
            .filter(|(_, exp)| *exp > Instant::now())
            .map(|(t, _)| t.clone())
            .collect();
        while let Ok(res) = self.uia_rx.try_recv() {
            if self.pause.is_none() {
                if !res.ai_sample.trim().is_empty() {
                    if let Some(tool) = detect_external_ai_tool(
                        &res.exe.to_lowercase(),
                        &res.title.to_lowercase(),
                        &res.url_hint.to_lowercase(),
                    ) {
                        if let Some(note) = self.evaluate_foreground_kind(
                            res.hwnd_raw,
                            &res.exe,
                            &res.title,
                            &res.url_hint,
                            res.tab_count,
                            ForegroundKind::ExternalAi {
                                tool_name: tool,
                                sample_text: res.ai_sample,
                            },
                            &esc_terms,
                        ) {
                            mem.record_study_analytics(&today_str, subj_name, 0, 1, 0, 0);
                            return Some(note);
                        }
                    }
                } else {
                    let kind = classify_foreground(
                        &res.exe,
                        &res.title,
                        &res.url_hint,
                        &eff_whitelist,
                        &esc_terms,
                    );
                    if matches!(
                        kind,
                        ForegroundKind::DistractionBrowser(_) | ForegroundKind::DistractionApp(_)
                    ) {
                        if let Some(note) = self.evaluate_foreground_kind(
                            res.hwnd_raw,
                            &res.exe,
                            &res.title,
                            &res.url_hint,
                            res.tab_count,
                            kind,
                            &esc_terms,
                        ) {
                            mem.record_study_analytics(&today_str, subj_name, 0, 1, 0, 0);
                            return Some(note);
                        }
                    }
                }
            }
        }

        // 1. Offline Shia Ithna Ashari (Jafari) Namaz Check (Pre-alert, Exact Azan, + Active Grace Window!)
        let pt = namaz::compute_jafari_times(today, &self.location);
        if self.pause.is_none() {
            if let Some((grace_prayer, elapsed)) = pt.active_grace_prayer(now_min) {
                if elapsed >= 2
                    && !mem.is_namaz_handled_today(&today_str, grace_prayer.label())
                    && self.last_namaz_grace_prompted != Some((today, grace_prayer))
                {
                    self.pending_namaz_prompt = Some((grace_prayer, elapsed));
                    self.last_namaz_grace_prompted = Some((today, grace_prayer));
                    let msg = format!(
                        "Heads up — it's already {} minutes past {} Azan! Have you finished {} yet? Reply 'already done' / 'ate and offered', or 'going now' to pause.",
                        elapsed,
                        grace_prayer.label(),
                        grace_prayer.label()
                    );
                    return Some(GuardNotification {
                        status_line: format!("{} Window ({}m past Azan)", grace_prayer.label(), elapsed),
                        spoken_alert: Some(msg.clone()),
                        drawer_title: Some(format!("{} Namaz Confirmation", grace_prayer.label())),
                        drawer_lines: vec![msg],
                        return_to_lecture: false,
                    });
                }
            }
        }
        for (prayer, p_min) in pt.obligatory_slots() {
            if p_min >= 5 && now_min == p_min - 5 && self.last_namaz_prealert != Some((today, prayer)) {
                self.last_namaz_prealert = Some((today, prayer));
                let msg = format!(
                    "Namaz time ({}) is in 5 minutes—wrap up this section and get ready.",
                    prayer.label()
                );
                return Some(GuardNotification {
                    status_line: format!("{} Azan in 5 minutes", prayer.label()),
                    spoken_alert: Some(msg.clone()),
                    drawer_title: Some("Jafari Prayer Reminder".into()),
                    drawer_lines: vec![msg],
                    return_to_lecture: false,
                });
            }

            if (now_min == p_min || now_min == p_min + 1)
                && self.last_namaz_paused != Some((today, prayer))
            {
                self.last_namaz_paused = Some((today, prayer));
                let afternoon = prayer.is_afternoon_lunch();
                let min_pause_secs = if afternoon { 45 * 60 } else { 15 * 60 };
                self.pause = Some(PauseState::Namaz {
                    prayer,
                    started_epoch: now_epoch,
                    min_until_epoch: now_epoch + min_pause_secs,
                    is_afternoon_lunch: afternoon,
                });
                mem.record_study_analytics(&today_str, subj_name, 0, 0, 0, 1);
                self.save_state(mem);
                let msg = if afternoon {
                    format!(
                        "{} Namaz time! Study Mode is paused for at least 45 minutes for Namaz and lunch. Say 'I am back' whenever you're ready.",
                        prayer.label()
                    )
                } else {
                    format!(
                        "{} Namaz time! Study Mode is paused cleanly. Say 'I am back' whenever you finish.",
                        prayer.label()
                    )
                };
                return Some(GuardNotification {
                    status_line: if afternoon {
                        format!("Paused for {} + Lunch (>= 45m)", prayer.label())
                    } else {
                        format!("Paused for {} Namaz", prayer.label())
                    },
                    spoken_alert: Some(msg.clone()),
                    drawer_title: Some("Namaz Auto-Pause Active".into()),
                    drawer_lines: vec![msg],
                    return_to_lecture: false,
                });
            }
        }

        // Check active pause window
        if let Some(ref pause_state) = self.pause.clone() {
            match pause_state {
                PauseState::Namaz { .. } | PauseState::Manual => return None,
                PauseState::Break => {
                    self.block_elapsed_secs += 1;
                    if self.block_elapsed_secs >= self.schedule.break_mins * 60 {
                        self.pause = None;
                        self.block_elapsed_secs = 0;
                        let _ = self.focus_lecture();
                        let msg = "Break over! Resuming deep focus block—back to your lecture.";
                        return Some(GuardNotification {
                            status_line: "Break complete — back to study!".into(),
                            spoken_alert: Some(msg.into()),
                            drawer_title: Some("Break Over".into()),
                            drawer_lines: vec![msg.into()],
                            return_to_lecture: true,
                        });
                    }
                    return None;
                }
            }
        }

        // 2. Study Accounting + Hydration Reminder + Break Transition
        if is_within_schedule(now_min, self.schedule.start_min, self.schedule.end_min) {
            self.daily_studied_secs += 1;
            self.block_elapsed_secs += 1;
            if self.daily_studied_secs % 60 == 0 {
                mem.record_study_analytics(&today_str, subj_name, 60, 0, 0, 0);
                self.save_state(mem);
            }
        }

        if self.last_water_at.elapsed() >= Duration::from_secs(self.schedule.water_interval_mins as u64 * 60) {
            self.last_water_at = Instant::now();
            mem.record_study_analytics(&today_str, subj_name, 0, 0, 1, 0);
            let msg = "Hydration check! Drink a glass of water before your next numerical.";
            return Some(GuardNotification {
                status_line: "Hydration Reminder: Drink Water".into(),
                spoken_alert: Some(msg.into()),
                drawer_title: Some("Hydration Reminder".into()),
                drawer_lines: vec![msg.into()],
                return_to_lecture: false,
            });
        }

        if self.block_elapsed_secs >= self.schedule.study_block_mins * 60 {
            self.pause = Some(PauseState::Break);
            self.block_elapsed_secs = 0;
            self.save_state(mem);
            let msg = format!(
                "{}-minute study block finished! Take a {}-minute stretch break.",
                self.schedule.study_block_mins, self.schedule.break_mins
            );
            return Some(GuardNotification {
                status_line: format!("Study Break ({}m)", self.schedule.break_mins),
                spoken_alert: Some(msg.clone()),
                drawer_title: Some("Smart Break Time".into()),
                drawer_lines: vec![msg],
                return_to_lecture: false,
            });
        }

        // 3. Google Research Grace Check
        if let Some(started) = self.google_started {
            if !self.google_reminded
                && started.elapsed() >= Duration::from_secs(self.schedule.google_grace_mins as u64 * 60)
            {
                self.google_reminded = true;
                let msg = format!(
                    "You've been on Google Research for {} minutes—remember to head back to your PW or YouTube lecture.",
                    self.schedule.google_grace_mins
                );
                return Some(GuardNotification {
                    status_line: "Google Research grace expired -> return to lecture".into(),
                    spoken_alert: Some(msg.clone()),
                    drawer_title: Some("Return to Lecture".into()),
                    drawer_lines: vec![msg],
                    return_to_lecture: false,
                });
            }
        }

        // 4. Async AI prompt poll every 4 ticks when user stays inside external AI tab
        if self.daily_studied_secs % 4 == 0 {
            if let Some((hwnd_raw, exe, title)) = get_current_foreground_window_info() {
                let low_e = exe.to_lowercase();
                let low_t = title.to_lowercase();
                if detect_external_ai_tool(&low_e, &low_t, "").is_some() {
                    let _ = self.uia_tx.send(UiaProbeRequest {
                        hwnd_raw,
                        exe,
                        title,
                        need_ai_sample: true,
                    });
                }
            }
        }

        None
    }
}

pub fn is_within_schedule(now_min: u32, start_min: u32, end_min: u32) -> bool {
    if start_min == end_min {
        return true;
    }
    if start_min < end_min {
        now_min >= start_min && now_min < end_min
    } else {
        now_min >= start_min || now_min < end_min
    }
}

pub fn detect_subject_and_keywords(title: &str) -> (SubjectKind, Vec<String>) {
    let low = title.to_lowercase();
    let phy_kw = [
        "physics", "kinematics", "mechanics", "nlm", "friction", "rotation", "gravitation",
        "electrostatics", "capacitor", "magnetism", "optics", "lens", "ydse", "doppler", "bohr",
        "photoelectric", "work energy", "thermodynamics", "alakh",
    ];
    let chem_kw = [
        "chemistry", "organic", "inorganic", "molarity", "molality", "stoichiometry",
        "equilibrium", "nernst", "faraday", "aldol", "cannizzaro", "sandmeyer", "cft",
        "coordination", "hybridization", "periodic", "electrochemistry", "pankaj",
    ];
    let bio_kw = [
        "biology", "botany", "zoology", "ncert", "glycolysis", "krebs", "calvin", "rubisco",
        "operon", "pcr", "nephron", "cardiac", "genetics", "mendel", "evolution", "ecology",
        "reproduction", "physiology", "tarun",
    ];

    let p_hits = phy_kw.iter().filter(|k| low.contains(*k)).count();
    let c_hits = chem_kw.iter().filter(|k| low.contains(*k)).count();
    let b_hits = bio_kw.iter().filter(|k| low.contains(*k)).count();

    let subj = if p_hits >= c_hits && p_hits >= b_hits && p_hits > 0 {
        SubjectKind::Physics
    } else if c_hits >= p_hits && c_hits >= b_hits && c_hits > 0 {
        SubjectKind::Chemistry
    } else if b_hits > 0 {
        SubjectKind::Biology
    } else {
        SubjectKind::GeneralStudy
    };

    let stop = ["youtube", "physics", "wallah", "watch", "lecture", "class", "part", "shot", "neet", "2026", "2027"];
    let kws: Vec<String> = low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 4 && !stop.contains(w))
        .take(6)
        .map(String::from)
        .collect();

    (subj, kws)
}

pub fn classify_foreground(
    exe: &str,
    title: &str,
    url_hint: &str,
    whitelist: &[String],
    escalation_tokens: &[String],
) -> ForegroundKind {
    let el = exe.to_lowercase();
    let tl = title.to_lowercase();
    let ul = url_hint.to_lowercase();
    let combined = format!("{} {} {}", el, tl, ul);

    if matches!(
        el.as_str(),
        "friday.exe"
            | "friday-watchdog.exe"
            | "explorer.exe"
            | "systemsettings.exe"
            | "shellexperiencehost.exe"
    ) || tl.trim().is_empty()
    {
        return ForegroundKind::Ignored;
    }

    // Active Task Manager / kill utility guard
    if matches!(
        el.as_str(),
        "taskmgr.exe" | "procexp.exe" | "procexp64.exe" | "processhacker.exe"
    ) || tl.contains("task manager")
        || ((el == "cmd.exe" || el == "powershell.exe" || el == "wt.exe")
            && (tl.contains("taskkill") && tl.contains("friday")))
    {
        return ForegroundKind::TaskMonitor(exe.trim_end_matches(".exe").to_string());
    }

    // F.R.I.D.A.Y. Tier-3 escalated AI search handshake
    if !escalation_tokens.is_empty()
        && escalation_tokens.iter().any(|t| combined.contains(t))
        && (ul.contains("udm=50") || tl.contains("google") || tl.contains("ai mode"))
    {
        return ForegroundKind::LectureAnchor;
    }

    if whitelist.iter().any(|w| combined.contains(w)) {
        if is_browser_exe(&el) && (combined.contains("youtube") || combined.contains("pw")) {
            return ForegroundKind::LectureAnchor;
        }
        return ForegroundKind::StudyApp;
    }

    // 1. Cross-App External AI Tools
    if let Some(tool_name) = detect_external_ai_tool(&el, &tl, &ul) {
        return ForegroundKind::ExternalAi {
            tool_name,
            sample_text: String::new(),
        };
    }

    // 2. Lecture Anchor: Verified Study Platforms or Study-relevant YouTube
    for edu_domain in [
        "pw.live", "ncert.nic.in", "nta.ac.in", "allen.ac.in", "aakash.ac.in",
        "unacademy.com", "khanacademy.org", "vedantu.com", "byjus.com", "toppr.com",
        "doubtnut.com", "embibe.com", "sarthaks.com", "physics wallah", "pw skills",
    ] {
        if ul.contains(edu_domain) || tl.contains(edu_domain) {
            return ForegroundKind::LectureAnchor;
        }
    }
    if ul.contains("youtube.com") || ul.contains("youtu.be") || tl.contains("- youtube") {
        if ul.contains("youtube.com/shorts")
            || tl.contains("#shorts")
            || tl.contains("shorts")
            || tl.trim() == "youtube"
            || ul.trim_end_matches('/') == "https://www.youtube.com"
        {
            return ForegroundKind::DistractionBrowser("YouTube Feed/Shorts".into());
        }
        if matches!(
            classify_study_relevance(&tl, whitelist),
            RelevanceVerdict::StudyRelevant
        ) {
            return ForegroundKind::LectureAnchor;
        }
        return ForegroundKind::DistractionBrowser("Non-study YouTube video".into());
    }

    // 3. Google Search — Strictly Topic-Verified! Unrelated random searches are BLOCKED immediately!
    if (ul.contains("google.") && (ul.contains("/search") || ul.contains("q=")))
        || tl.contains("- google search")
    {
        if !ul.contains("udm=50") && !tl.contains("ai mode") {
            let query_text = extract_google_query_text(title, url_hint);
            if query_text.trim().is_empty() {
                return ForegroundKind::GoogleResearch(title.to_string());
            }
            match classify_study_relevance(&query_text, whitelist) {
                RelevanceVerdict::StudyRelevant => {
                    return ForegroundKind::GoogleResearch(query_text);
                }
                _ => {
                    let preview: String = query_text.chars().take(36).collect();
                    return ForegroundKind::DistractionBrowser(format!(
                        "Unrelated Google search '{}'",
                        preview
                    ));
                }
            }
        }
    }

    // 4. STRICT DEFAULT-DENY BROWSER ALLOWLIST
    if is_browser_exe(&el) {
        for approved_ref in [
            "wikipedia.org",
            "wiktionary.org",
            "pubchem.ncbi",
            "arxiv.org",
            "libretexts.org",
            "hyperphysics",
            "chemguide",
            "britannica.com",
        ] {
            if ul.contains(approved_ref) || tl.contains(approved_ref) {
                return ForegroundKind::StudyApp;
            }
        }
        if tl.contains(".pdf")
            || ul.starts_with("file:///")
            || tl == "new tab"
            || ul.starts_with("about:blank")
        {
            return ForegroundKind::StudyApp;
        }
        if matches!(
            classify_study_relevance(&tl, whitelist),
            RelevanceVerdict::StudyRelevant
        ) {
            return ForegroundKind::StudyApp;
        }
        let reason = extract_domain_or_title_label(url_hint, title);
        return ForegroundKind::DistractionBrowser(reason);
    }

    // 5. Desktop Media Players — Strictly Block Unless Explicitly Studying a Lecture File
    let media_exes = [
        "vlc.exe",
        "mpc-hc.exe",
        "mpc-hc64.exe",
        "potplayermini64.exe",
        "potplayer.exe",
        "mpv.exe",
        "spotify.exe",
        "wmplayer.exe",
        "video.ui.exe",
        "music.ui.exe",
        "cone.exe",
    ];
    if media_exes.contains(&el.as_str()) {
        if whitelist.iter().any(|w| combined.contains(w))
            || matches!(classify_study_relevance(&tl, whitelist), RelevanceVerdict::StudyRelevant)
        {
            return ForegroundKind::StudyApp;
        }
        return ForegroundKind::DistractionApp(el.trim_end_matches(".exe").to_string());
    }

    // 6. Explicit Verified Study & Productivity Applications
    if matches!(
        el.as_str(),
        "wordcraft.exe"
            | "pdfcraft.exe"
            | "deckcraft.exe"
            | "gridcraft.exe"
            | "anki.exe"
            | "obsidian.exe"
            | "onenote.exe"
            | "acrobat.exe"
            | "sumatrapdf.exe"
            | "foxitpdfreader.exe"
            | "xournalpp.exe"
    ) || tl.contains(".pdf")
        || tl.contains("ncert")
        || tl.contains("neet")
        || tl.contains("jee")
        || whitelist.iter().any(|w| combined.contains(w))
        || matches!(classify_study_relevance(&tl, whitelist), RelevanceVerdict::StudyRelevant)
    {
        return ForegroundKind::StudyApp;
    }

    // Brief harmless OS shell transient focus (explorer / taskbar)
    if matches!(
        el.as_str(),
        "explorer.exe" | "shellexperiencehost.exe" | "searchhost.exe" | "lockapp.exe"
    ) {
        return ForegroundKind::StudyApp;
    }

    // 7. STRICT DEFAULT-DENY DESKTOP APPS (games, chats, coding distractions, unknown media)
    ForegroundKind::DistractionApp(el.trim_end_matches(".exe").to_string())
}

pub fn detect_external_ai_tool(exe_low: &str, title_low: &str, url_low: &str) -> Option<String> {
    let combo = format!("{} {} {}", exe_low, title_low, url_low);
    if url_low.contains("udm=50") || title_low.contains("ai mode") || title_low.contains("google ai") {
        return Some("Google AI Mode".into());
    }
    if combo.contains("gemini.google.com") || combo.contains("google gemini") || title_low == "gemini" || title_low.contains(" - gemini") {
        return Some("Gemini".into());
    }
    if combo.contains("chatgpt.com") || combo.contains("chatgpt") || exe_low == "chatgpt.exe" {
        return Some("ChatGPT".into());
    }
    if combo.contains("antigravity") {
        return Some("Antigravity".into());
    }
    if combo.contains("claude.ai") || exe_low == "claude.exe" {
        return Some("Claude".into());
    }
    if combo.contains("perplexity.ai") || title_low.contains("perplexity") {
        return Some("Perplexity".into());
    }
    if combo.contains("copilot.microsoft") || exe_low == "copilot.exe" {
        return Some("Copilot".into());
    }
    None
}

pub fn classify_study_relevance(text: &str, whitelist: &[String]) -> RelevanceVerdict {
    let low = text.trim().to_lowercase();
    if low.is_empty() {
        return RelevanceVerdict::Neutral;
    }

    if whitelist.iter().any(|w| low.contains(w)) {
        return RelevanceVerdict::StudyRelevant;
    }

    let study_terms = [
        "physics", "chemistry", "biology", "botany", "zoology", "organic", "inorganic",
        "ncert", "neet", "jee", "one shot", "oneshot", "lecture", "pyq", "chapter", "revision",
        "pw", "alakh", "wallah", "kinematics", "mechanics", "nlm", "friction", "work energy",
        "rotation", "gravitation", "electrostatics", "capacitor", "current", "kirchhoff",
        "magnetism", "optics", "lens", "mirror", "ydse", "doppler", "thermodynamics", "entropy",
        "enthalpy", "bohr", "photoelectric", "nuclear", "half life", "molarity", "molality",
        "stoichiometry", "equilibrium", "nernst", "faraday", "aldol", "cannizzaro", "sandmeyer",
        "cft", "coordination", "hybridization", "periodic", "glycolysis", "krebs", "calvin",
        "rubisco", "operon", "pcr", "nephron", "cardiac", "genetics", "mendel", "evolution",
        "formula", "equation", "solve", "calculate", "derive", "derivative", "integral", "matrix",
        "logarithm", "trigonometry", "vector", "probability", "reaction", "catalyst", "isomer",
        "quantum", "schrodinger", "heisenberg", "de broglie", "mitochondria", "chloroplast",
        "chromosome", "enzyme", "hormone", "kidney", "neuron", "synapse", "benzene", "alkane",
        "alkene", "ester", "sn1", "sn2", "iupac", "ohm", "coulomb", "gauss", "ampere",
        "torque", "momentum", "wavelength", "frequency", "photon", "diode", "transistor",
        "cell", "tissue", "atom", "molecule", "mole", "redox", "acid", "base",
        "study", "notes", "pomodoro", "namaz", "prayer", "fajr", "dhuhr", "maghrib", "isha",
        "water", "hydration", "im back", "i am back", "volume", "pause", "skip intro", "quiz",
        "emergency unlock",
    ];
    let distraction_terms = [
        "joke", "roast", "meme", "memes", "gossip", "movie", "movies", "trailer", "song", "lyrics",
        "anime", "crunchyroll", "hianime", "gaming", "gameplay", "valorant", "minecraft", "gta", "fortnite",
        "storytime", "write a story", "play a game", "riddle", "horoscope", "astrology",
        "cricket", "ipl", "netflix", "funny", "prank", "vlog", "tiktok",
        "reels", "shorts", "smash", "dating", "girlfriend", "who won", "celebrity", "music video",
        "weather", "recipe", "shopping", "iphone", "reddit", "instagram", "streamers",
    ];

    let mut study_score = 0i32;
    let mut off_score = 0i32;
    let mut off_hit = "";

    for kw in study_terms {
        if low.contains(kw) {
            study_score += 2;
        }
    }
    for kw in distraction_terms {
        if low.contains(kw) {
            off_score += 3;
            off_hit = kw;
        }
    }

    let has_digit = low.chars().any(|c| c.is_ascii_digit());
    let has_math_sym = low
        .chars()
        .any(|c| matches!(c, '=' | '^' | '+' | '∫' | 'Δ' | '→' | '√' | 'π'));
    if (has_digit && has_math_sym) || low.contains("m/s") || low.contains("mol") {
        study_score += 3;
    }

    if study_score >= 2 && study_score >= off_score {
        RelevanceVerdict::StudyRelevant
    } else if off_score >= 2 {
        RelevanceVerdict::OffTopic(off_hit.to_string())
    } else {
        RelevanceVerdict::Neutral
    }
}

fn is_browser_exe(exe_low: &str) -> bool {
    matches!(
        exe_low,
        "zen.exe" | "chrome.exe" | "msedge.exe" | "firefox.exe" | "brave.exe" | "opera.exe" | "vivaldi.exe"
    )
}

fn is_ai_exe(exe_low: &str) -> bool {
    matches!(exe_low, "chatgpt.exe" | "claude.exe" | "antigravity.exe" | "copilot.exe")
}

fn url_decode_q(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn extract_google_query_text(title: &str, url_hint: &str) -> String {
    for pat in ["?q=", "&q="] {
        if let Some(pos) = url_hint.find(pat) {
            let after = &url_hint[pos + pat.len()..];
            let end = after.find('&').unwrap_or(after.len());
            let decoded = url_decode_q(&after[..end]);
            if !decoded.trim().is_empty() {
                return decoded.trim().to_string();
            }
        }
    }
    let tl = title.to_lowercase();
    if let Some(pos) = tl.find(" - google search") {
        return title[..pos].trim().to_string();
    }
    String::new()
}

fn extract_domain_or_title_label(url_hint: &str, title: &str) -> String {
    if let Some(rest) = url_hint.split("://").nth(1) {
        let host = rest.split('/').next().unwrap_or(rest).trim();
        if !host.is_empty() {
            return host.to_string();
        }
    }
    let clean: String = title.trim().chars().take(36).collect();
    if clean.is_empty() { "Non-study site".into() } else { clean }
}

fn enumerate_visible_windows() -> Vec<(isize, String, String)> {
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut tbuf = [0u16; 256];
        let tlen = GetWindowTextW(hwnd, tbuf.as_mut_ptr(), tbuf.len() as i32);
        if tlen <= 2 {
            return 1;
        }
        let title = String::from_utf16_lossy(&tbuf[..tlen as usize]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return 1;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return 1;
        }
        let mut pbuf = [0u16; 520];
        let mut sz = pbuf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, pbuf.as_mut_ptr(), &mut sz);
        CloseHandle(h);
        if ok != 0 && sz > 0 {
            let exe = Path::new(&String::from_utf16_lossy(&pbuf[..sz as usize]))
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            if !exe.is_empty() {
                let list = &mut *(lparam as *mut Vec<(isize, String, String)>);
                list.push((hwnd as isize, exe, title));
            }
        }
        1
    }

    let mut out: Vec<(isize, String, String)> = Vec::new();
    unsafe {
        EnumWindows(Some(enum_proc), &mut out as *mut _ as LPARAM);
    }
    out
}

pub fn get_current_foreground_window_info() -> Option<(isize, String, String)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return None;
        }
        let mut title_buf = [0u16; 256];
        let tlen = GetWindowTextW(fg, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let title = if tlen > 0 {
            String::from_utf16_lossy(&title_buf[..tlen as usize])
        } else {
            String::new()
        };
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, &mut pid);
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut pbuf = [0u16; 520];
        let mut sz = pbuf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, pbuf.as_mut_ptr(), &mut sz);
        CloseHandle(h);
        if ok == 0 || sz == 0 {
            return None;
        }
        let exe = Path::new(&String::from_utf16_lossy(&pbuf[..sz as usize]))
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        Some((fg as isize, exe, title))
    }
}

/// Persistent single-STA UIAutomation worker (COM + CUIAutomation initialized ONCE,
/// inspects only lightweight Edit/TabItem controls so overhead stays < 50 ms & 0% idle CPU).
fn spawn_persistent_sta_uia_worker(
    cache: Arc<Mutex<HashMap<isize, (String, String, usize, Instant)>>>,
) -> (mpsc::Sender<UiaProbeRequest>, mpsc::Receiver<UiaProbeResult>) {
    let (tx, rx_req) = mpsc::channel::<UiaProbeRequest>();
    let (tx_res, rx_res) = mpsc::channel::<UiaProbeResult>();

    let _ = thread::Builder::new()
        .name("friday-uia-sta".into())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let uia: Option<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();

            while let Ok(req) = rx_req.recv() {
                let Some(ref auto) = uia else { continue; };
                if req.hwnd_raw == 0 {
                    continue;
                }
                let Ok(root) = auto.ElementFromHandle(WIN_HWND(req.hwnd_raw as *mut core::ffi::c_void)) else {
                    continue;
                };

                let mut url_hint = String::new();
                if let Ok(cond_edit) = auto.CreatePropertyCondition(
                    UIA_ControlTypePropertyId,
                    &windows::core::VARIANT::from(UIA_EditControlTypeId.0 as i32),
                ) {
                    if let Ok(edits) = root.FindAll(TreeScope_Descendants, &cond_edit) {
                        let n = edits.Length().unwrap_or(0).min(8);
                        for i in 0..n {
                            if let Ok(el) = edits.GetElement(i) {
                                if let Ok(pat) = el.GetCurrentPattern(UIA_ValuePatternId) {
                                    if let Ok(vp) = pat.cast::<IUIAutomationValuePattern>() {
                                        if let Ok(val) = vp.CurrentValue() {
                                            let s = val.to_string();
                                            if s.contains('.') || s.contains("://") || s.contains("udm=50") {
                                                url_hint = s;
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let mut tab_count = 2usize;
                if let Ok(cond_tab) = auto.CreatePropertyCondition(
                    UIA_ControlTypePropertyId,
                    &windows::core::VARIANT::from(UIA_TabItemControlTypeId.0 as i32),
                ) {
                    if let Ok(tabs) = root.FindAll(TreeScope_Descendants, &cond_tab) {
                        let c = tabs.Length().unwrap_or(2).max(1) as usize;
                        tab_count = c;
                    }
                }

                let mut ai_sample = String::new();
                if req.need_ai_sample {
                    if let Ok(cond_edit) = auto.CreatePropertyCondition(
                        UIA_ControlTypePropertyId,
                        &windows::core::VARIANT::from(UIA_EditControlTypeId.0 as i32),
                    ) {
                        if let Ok(edits) = root.FindAll(TreeScope_Descendants, &cond_edit) {
                            let n = edits.Length().unwrap_or(0).min(8);
                            for i in 0..n {
                                if let Ok(el) = edits.GetElement(i) {
                                    if let Ok(pat) = el.GetCurrentPattern(UIA_TextPatternId) {
                                        if let Ok(tp) = pat.cast::<IUIAutomationTextPattern>() {
                                            if let Ok(doc) = tp.DocumentRange() {
                                                if let Ok(bstr) = doc.GetText(400) {
                                                    let t = bstr.to_string().trim().to_string();
                                                    if t.len() >= 4 {
                                                        ai_sample.push_str(&t);
                                                        ai_sample.push(' ');
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if ai_sample.trim().is_empty() {
                        if let Ok(rep) = vision_ocr::read_screen_multilayer(0, None, true) {
                            ai_sample = rep.combined_text.chars().take(500).collect();
                        }
                    }
                }

                if let Ok(mut g) = cache.lock() {
                    if g.len() >= 32 {
                        g.clear();
                    }
                    g.insert(req.hwnd_raw, (req.title.clone(), url_hint.clone(), tab_count, Instant::now()));
                }

                let _ = tx_res.send(UiaProbeResult {
                    hwnd_raw: req.hwnd_raw,
                    exe: req.exe,
                    title: req.title,
                    url_hint,
                    tab_count,
                    ai_sample,
                });
            }

            drop(uia);
            CoUninitialize();
        });

    (tx, rx_res)
}

fn focus_window_raw(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = hwnd_raw as HWND;
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        ShowWindow(hwnd, SW_RESTORE);
        let cur_tid = GetCurrentThreadId();
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_null() {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        } else {
            0
        };
        if fg_tid != 0 && fg_tid != cur_tid {
            AttachThreadInput(fg_tid, cur_tid, 1);
        }
        let ok = SetForegroundWindow(hwnd) != 0;
        if fg_tid != 0 && fg_tid != cur_tid {
            AttachThreadInput(fg_tid, cur_tid, 0);
        }
        ok
    }
}

/// Closes a distracting tab safely: sends Ctrl+W only when multiple tabs exist;
/// on single-tab windows navigates Back (Alt+Left) + minimizes instead of killing the browser.
fn safe_close_or_deflect_browser_tab(hwnd_raw: isize, tab_count: usize) {
    if tab_count <= 1 {
        send_key_chord(VK_MENU, VK_LEFT);
        unsafe {
            ShowWindow(hwnd_raw as HWND, SW_MINIMIZE);
        }
    } else {
        send_key_chord(VK_CONTROL, b'W' as u16);
    }
}

fn send_key_chord(mod_vk: u16, key_vk: u16) {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: mod_vk, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: key_vk, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: key_vk, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: mod_vk, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 },
            },
        },
    ];
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

fn generate_24char_challenge() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut seed = Local::now().timestamp_nanos_opt().unwrap_or(987654321) as u64
        ^ ((std::process::id() as u64) << 17);
    let mut out = String::with_capacity(24);
    for _ in 0..24 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let idx = (seed as usize) % ALPHABET.len();
        out.push(ALPHABET[idx] as char);
    }
    out
}

fn quick_hash(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wrap_around_schedule_window() {
        assert!(is_within_schedule(9 * 60, 8 * 60, 6 * 60));
        assert!(is_within_schedule(23 * 60, 8 * 60, 6 * 60));
        assert!(is_within_schedule(2 * 60, 8 * 60, 6 * 60));
        assert!(!is_within_schedule(7 * 60, 8 * 60, 6 * 60));
    }

    #[test]
    fn test_youtube_and_cross_app_ai_classifier_and_taskmgr() {
        assert_eq!(
            classify_foreground("zen.exe", "Electrostatics One Shot Lecture - NEET 2026 - YouTube", "https://youtube.com/watch?v=abc", &[], &[]),
            ForegroundKind::LectureAnchor
        );
        assert!(matches!(
            classify_foreground("zen.exe", "Top 10 Funny Gaming Memes #Shorts - YouTube", "https://youtube.com/shorts/xyz", &[], &[]),
            ForegroundKind::DistractionBrowser(_)
        ));
        assert!(matches!(
            classify_foreground("chrome.exe", "Physics Wallah Batch", "https://www.pw.live/study", &[], &[]),
            ForegroundKind::LectureAnchor
        ));
        assert!(matches!(
            classify_foreground("chrome.exe", "eadxmz/F.R.I.D.A.Y - GitHub", "https://github.com/eadxmz", &[], &[]),
            ForegroundKind::DistractionBrowser(_)
        ));
        assert!(matches!(
            classify_foreground("taskmgr.exe", "Task Manager", "", &[], &[]),
            ForegroundKind::TaskMonitor(_)
        ));

        assert_eq!(
            detect_external_ai_tool("zen.exe", "Google Search", "https://www.google.com/search?q=eq&udm=50").as_deref(),
            Some("Google AI Mode")
        );
        assert_eq!(
            detect_external_ai_tool("chrome.exe", "ChatGPT - Gauss Law", "https://chatgpt.com/c/123").as_deref(),
            Some("ChatGPT")
        );
        assert_eq!(
            detect_external_ai_tool("antigravity.exe", "Antigravity Workspace", "").as_deref(),
            Some("Antigravity")
        );

        assert_eq!(
            classify_study_relevance("Solve F = k*q1*q2/r^2 for electrostatics NEET", &[]),
            RelevanceVerdict::StudyRelevant
        );
        assert!(matches!(
            classify_study_relevance("Tell me a funny joke and write a story about valorant", &[]),
            RelevanceVerdict::OffTopic(_)
        ));
    }

    #[test]
    fn test_multi_subject_context_escalation_and_emergency_override() {
        let dir = std::env::temp_dir().join("friday_study_multi_test");
        let _ = std::fs::create_dir_all(&dir);
        let mem = MemoryStore::open(&dir.join("study.db")).unwrap();
        let mut eng = StudyModeEngine::load_from_memory(&mem);
        eng.active = true;

        // Multi-subject transition Physics -> Biology
        eng.update_lecture_context(100, "zen.exe", "Electrostatics Gauss Law Physics Wallah");
        assert_eq!(eng.lecture.as_ref().unwrap().subject, SubjectKind::Physics);
        eng.update_lecture_context(101, "zen.exe", "Krebs Cycle & Glycolysis NEET Biology YouTube");
        assert_eq!(eng.lecture.as_ref().unwrap().subject, SubjectKind::Biology);

        // Tier-3 escalation token allows Google AI Mode search without distraction penalty
        eng.register_ai_escalation("derivation of nernst equation");
        let esc: Vec<String> = eng.ai_escalation_tokens.iter().map(|(t, _)| t.clone()).collect();
        assert_eq!(
            classify_foreground("zen.exe", "derivation of nernst equation - Google Search", "https://www.google.com/search?udm=50&q=nernst", &[], &esc),
            ForegroundKind::LectureAnchor
        );

        // 24-char emergency challenge + 45s cooloff enforcement
        let (msg, _) = eng.begin_emergency_unlock();
        assert!(msg.contains("24") || eng.pending_unlock.as_ref().unwrap().phrase.len() == 24);
        let code = eng.pending_unlock.as_ref().unwrap().phrase.clone();
        // Should fail immediately before 45s wait!
        assert!(eng.complete_emergency_unlock(&code, &mem).is_err());
        // Simulate 46s elapsed + wrong code fails
        eng.pending_unlock.as_mut().unwrap().started_at = Instant::now() - Duration::from_secs(46);
        assert!(eng.complete_emergency_unlock("WRONGCODE123456789012345", &mem).is_err());
        // Correct code after 46s unlocks cleanly!
        assert!(eng.complete_emergency_unlock(&code, &mem).is_ok());
        assert!(!eng.active);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_strict_default_deny_google_media_and_websites() {
        // Unrelated websites (never seen before, not in explicit study allowlist) MUST be blocked!
        assert!(matches!(
            classify_foreground("zen.exe", "Solo Leveling Episode 12 - HiAnime", "https://hianime.to/watch/solo-leveling", &[], &[]),
            ForegroundKind::DistractionBrowser(_)
        ));
        assert!(matches!(
            classify_foreground("chrome.exe", "Random Tech News Portal", "https://some-random-blog.example/news", &[], &[]),
            ForegroundKind::DistractionBrowser(_)
        ));
        // Random non-study Google search MUST be blocked immediately!
        assert!(matches!(
            classify_foreground("zen.exe", "best anime 2026 - Google Search", "https://www.google.com/search?q=best+anime+2026", &[], &[]),
            ForegroundKind::DistractionBrowser(_)
        ));
        // Unrelated neutral Google query without study context MUST also be blocked!
        assert!(matches!(
            classify_foreground("chrome.exe", "weather in mumbai - Google Search", "https://www.google.com/search?q=best+coffee+shops", &[], &[]),
            ForegroundKind::DistractionBrowser(_)
        ));
        // Study-relevant Google search IS allowed under research grace period!
        assert!(matches!(
            classify_foreground("zen.exe", "kirchhoff junction rule - Google Search", "https://www.google.com/search?q=kirchhoff+law+circuit", &[], &[]),
            ForegroundKind::GoogleResearch(_)
        ));
        // Non-study media player MUST be blocked; study-titled lecture video is allowed!
        assert!(matches!(
            classify_foreground("vlc.exe", "Jujutsu_Kaisen_E04.mkv - VLC media player", "", &[], &[]),
            ForegroundKind::DistractionApp(_)
        ));
        assert_eq!(
            classify_foreground("vlc.exe", "Electrostatics_Physics_Lecture_02.mp4 - VLC media player", "", &[], &[]),
            ForegroundKind::StudyApp
        );
    }

    #[test]
    fn test_active_namaz_grace_window_and_natural_replies() {
        use chrono::TimeZone;
        let dir = std::env::temp_dir().join("friday_namaz_grace_test");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mem = MemoryStore::open(Path::new(":memory:")).unwrap();
        let paths = AppPaths {
            exe_dir: dir.clone(),
            data_dir: dir.clone(),
            db_path: dir.join("namaz_test.db"),
            vault_path: dir.join("vault.zst"),
            notes_dir: dir.join("notes"),
        };
        let mut eng = StudyModeEngine::load_from_memory(&mem);
        eng.location = namaz::lookup_offline_city("Lucknow").unwrap();
        let d = NaiveDate::from_ymd_opt(2026, 6, 21).unwrap();
        let pt = namaz::compute_jafari_times(d, &eng.location);

        // Simulate enabling Study Mode 22 minutes AFTER Dhuhr Azan!
        let fake_min = pt.dhuhr_min + 22;
        let fake_dt = Local
            .with_ymd_and_hms(2026, 6, 21, fake_min / 60, fake_min % 60, 0)
            .unwrap();
        let lines = eng.enable_at(&mem, &paths, fake_dt, false);
        assert!(
            lines.iter().any(|l| l.contains("22 minutes past Dhuhr")),
            "Expected active Dhuhr alert, got: {:?}",
            lines
        );
        assert_eq!(eng.pending_namaz_prompt, Some((PrayerName::Dhuhr, 22)));

        // Natural reply: "I already ate food and offered namaz"
        let resp = eng
            .handle_namaz_reply("I already ate food and offered namaz", &mem, fake_dt)
            .unwrap();
        assert!(resp.0.contains("Dhuhr Namaz"));
        assert!(eng.pending_namaz_prompt.is_none());
        assert!(eng.pause.is_none());
        assert!(mem.is_namaz_handled_today("2026-06-21", "Dhuhr"));

        // Turning off & re-enabling same day should NOT nag again for Dhuhr!
        eng.disable_legitimately(&mem);
        let lines2 = eng.enable_at(&mem, &paths, fake_dt, false);
        assert!(!lines2.iter().any(|l| l.contains("minutes past Dhuhr")));

        // Maghrib active window (+10m): user replies "going now" -> enters PauseState::Namaz!
        let mag_min = pt.maghrib_min + 10;
        let mag_dt = Local
            .with_ymd_and_hms(2026, 6, 21, mag_min / 60, mag_min % 60, 0)
            .unwrap();
        let mag_lines = eng.enable_at(&mem, &paths, mag_dt, false);
        assert!(mag_lines.iter().any(|l| l.contains("10 minutes past Maghrib")));
        let go_resp = eng.handle_namaz_reply("going now", &mem, mag_dt).unwrap();
        assert!(go_resp.0.contains("Maghrib"));
        assert!(matches!(eng.pause, Some(PauseState::Namaz { prayer: PrayerName::Maghrib, .. })));

        drop(eng);
        drop(mem);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
