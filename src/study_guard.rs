use chrono::{Local, NaiveDate, Timelike};
use std::collections::HashSet;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::HWND as WIN_HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationValuePattern,
    TreeScope_Descendants, UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_TextPatternId,
    UIA_ValuePatternId,
};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindow, ShowWindow,
    SetForegroundWindow, SW_MINIMIZE, SW_RESTORE,
};

use crate::coach::MemoryStore;
use crate::namaz::{self, fmt_min_12h, LocationConfig, PrayerName};
use crate::observer::ForegroundSwitchEvent;
use crate::vision_ocr;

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
            start_min: 8 * 60,     // 8:00 AM
            end_min: 22 * 60,      // 10:00 PM
            study_block_mins: 50,
            break_mins: 10,
            water_interval_mins: 45,
            google_grace_mins: 5,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LectureAnchor {
    pub hwnd_raw: isize,
    pub exe: String,
    pub title: String,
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

pub struct StudyModeEngine {
    pub active: bool,
    pub schedule: StudySchedule,
    pub location: LocationConfig,
    pub whitelist_terms: Vec<String>,
    pub lecture: Option<LectureAnchor>,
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
}

impl StudyModeEngine {
    pub fn load_from_memory(mem: &MemoryStore) -> Self {
        let mut eng = Self {
            active: false,
            schedule: StudySchedule::default(),
            location: LocationConfig::default(),
            whitelist_terms: Vec::new(),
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

    pub fn save_state(&self, mem: &MemoryStore) {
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

    pub fn enable(&mut self, mem: &MemoryStore) -> Vec<String> {
        self.active = true;
        self.pause = None;
        self.block_started = Instant::now();
        self.block_elapsed_secs = 0;
        self.last_water_at = Instant::now();
        self.google_started = None;
        self.google_reminded = false;
        self.ai_session_started = None;
        self.ai_reminded = false;
        self.ai_strikes = 0;
        self.internal_strikes = 0;

        // Immediately inspect current foreground in case user already has PW/YouTube open
        if let Some((hwnd_raw, exe, title)) = get_current_foreground_window_info() {
            let fake = ForegroundSwitchEvent {
                hwnd_raw,
                app_name: exe,
                window_title: title,
                is_title_change: false,
            };
            let _ = self.on_foreground_event(&fake);
        }

        self.save_state(mem);
        self.status_lines()
    }

    pub fn disable(&mut self, mem: &MemoryStore) {
        self.active = false;
        self.pause = None;
        self.save_state(mem);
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
            self.whitelist_terms.push(low.clone());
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
                let lec = self
                    .lecture
                    .as_ref()
                    .map(|l| if l.title.to_lowercase().contains("wallah") || l.title.to_lowercase().contains("pw") { "PW" } else { "LEC" })
                    .unwrap_or("STUDY");
                Some(format!("{} {:02}:{:02}", lec, rem_secs / 60, rem_secs % 60))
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
                "Study Mode: {} (Schedule {} -> {}, currently {})",
                if self.active { "ACTIVE" } else { "OFF" },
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
                "Bookmarked lecture: {}",
                self.lecture
                    .as_ref()
                    .map(|l| format!("{} ({})", l.title, l.exe))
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
            v.push(format!("Allowed custom topics: {}", self.whitelist_terms.join(", ")));
        }
        v
    }

    /// Evaluates internal queries typed/spoken into F.R.I.D.A.Y. while Study Mode is active.
    /// Strike 1 -> gentle warning; Strike 2 -> intervention + return to lecture.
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
            let msg = "Hey, NEET is coming up—let's save casual banter for break time and stick to your studies or equations.".to_string();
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
            let msg = "That's enough off-topic chatter—closing this tangent and taking you right back to your lecture.".to_string();
            Some(GuardNotification {
                status_line: "Returned to active lecture".into(),
                spoken_alert: Some(msg.clone()),
                drawer_title: None,
                drawer_lines: Vec::new(),
                return_to_lecture: true,
            })
        }
    }

    /// Event-driven foreground switch / browser tab change handler (0% idle CPU).
    pub fn on_foreground_event(&mut self, ev: &ForegroundSwitchEvent) -> Option<GuardNotification> {
        if !self.active || self.pause.is_some() {
            return None;
        }

        let is_browser = is_browser_exe(&ev.app_name);
        let url_hint = if is_browser {
            read_browser_address_bar(ev.hwnd_raw).unwrap_or_default()
        } else {
            String::new()
        };

        let kind = classify_foreground(
            &ev.app_name,
            &ev.window_title,
            &url_hint,
            &self.whitelist_terms,
        );

        match kind {
            ForegroundKind::LectureAnchor => {
                self.lecture = Some(LectureAnchor {
                    hwnd_raw: ev.hwnd_raw,
                    exe: ev.app_name.clone(),
                    title: ev.window_title.clone(),
                });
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
                    format!("{} {}", ev.window_title, url_hint)
                } else {
                    sample_text
                };
                let h = quick_hash(&text_to_score);
                if h != self.last_ai_hash && !text_to_score.trim().is_empty() {
                    self.last_ai_hash = h;
                    if let RelevanceVerdict::OffTopic(reason) =
                        classify_study_relevance(&text_to_score, &self.whitelist_terms)
                    {
                        self.ai_strikes = self.ai_strikes.saturating_add(1);
                        if self.ai_strikes == 1 {
                            let msg = format!(
                                "Hey, you're going off-topic in {} ({})—NEET is approaching. Stick to equations and study topics or head back to your lecture.",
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
                            if is_browser {
                                send_ctrl_w_to_active_tab();
                            } else {
                                unsafe {
                                    ShowWindow(ev.hwnd_raw as HWND, SW_MINIMIZE);
                                }
                            }
                            let _ = self.focus_lecture();
                            let msg = format!(
                                "Continued off-topic conversation in {}—closed distraction and returning you to your lecture.",
                                tool_name
                            );
                            return Some(GuardNotification {
                                status_line: format!("Closed off-topic {} tab -> back to lecture", tool_name),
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
                send_ctrl_w_to_active_tab();
                let _ = self.focus_lecture();
                let msg = format!(
                    "Closed distracting browser tab ({}). Back to your NEET lecture!",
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
                unsafe {
                    ShowWindow(ev.hwnd_raw as HWND, SW_MINIMIZE);
                }
                let _ = self.focus_lecture();
                let msg = format!(
                    "Minimized distracting app ({}). Let's stay locked in on your studies!",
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

    /// 1-second tick while Study Mode is active: runs timers, hydration, Namaz pre-alerts & auto-pause,
    /// Google Research expiry, and active External AI re-checking.
    pub fn tick(&mut self, mem: &MemoryStore) -> Option<GuardNotification> {
        if !self.active {
            return None;
        }

        let now = Local::now();
        let today = now.date_naive();
        if today != self.last_date {
            self.last_date = today;
            self.daily_studied_secs = 0;
        }
        let now_min = now.hour() * 60 + now.minute();
        let now_epoch = now.timestamp();

        // 1. Offline Shia Ithna Ashari (Jafari) Namaz Check
        let pt = namaz::compute_jafari_times(today, &self.location);
        for (prayer, p_min) in pt.obligatory_slots() {
            // 5 minutes pre-Azan alert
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

            // Exact Azan time -> Auto-pause (minimum 45m afternoon lunch window for Dhuhr)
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
                PauseState::Namaz { min_until_epoch, .. } => {
                    // Stay paused cleanly without nagging during the 45m lunch / namaz window
                    let _ = min_until_epoch;
                    return None;
                }
                PauseState::Manual => return None,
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

        // 2. Active Study Accounting + Hydration Reminder + Break Transition
        if is_within_schedule(now_min, self.schedule.start_min, self.schedule.end_min) {
            self.daily_studied_secs += 1;
            self.block_elapsed_secs += 1;
            if self.daily_studied_secs % 60 == 0 {
                self.save_state(mem);
            }
        }

        if self.last_water_at.elapsed() >= Duration::from_secs(self.schedule.water_interval_mins as u64 * 60) {
            self.last_water_at = Instant::now();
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

        // 3. Google Research 5-minute Grace Period Check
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

        // 4. Periodic check when user stays on an External AI tool (every 4 ticks inspect prompt text)
        if let Some((hwnd_raw, exe, title)) = get_current_foreground_window_info() {
            if self.daily_studied_secs % 4 == 0 && (is_browser_exe(&exe) || is_ai_exe(&exe)) {
                let url_hint = if is_browser_exe(&exe) {
                    read_browser_address_bar(hwnd_raw).unwrap_or_default()
                } else {
                    String::new()
                };
                if let Some(tool_name) = detect_external_ai_tool(&exe, &title, &url_hint) {
                    let sample = read_external_ai_prompt_and_chat(hwnd_raw);
                    let fake = ForegroundSwitchEvent {
                        hwnd_raw,
                        app_name: exe,
                        window_title: title,
                        is_title_change: true,
                    };
                    if let Some(note) = self.on_foreground_event(&fake) {
                        return Some(note);
                    }
                    let _ = (tool_name, sample);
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
        // Overnight / wrap-around daily window e.g. 8:00 AM -> 6:00 AM next day
        now_min >= start_min || now_min < end_min
    }
}

pub fn classify_foreground(
    exe: &str,
    title: &str,
    url_hint: &str,
    whitelist: &[String],
) -> ForegroundKind {
    let el = exe.to_lowercase();
    let tl = title.to_lowercase();
    let ul = url_hint.to_lowercase();
    let combined = format!("{} {} {}", el, tl, ul);

    if matches!(
        el.as_str(),
        "friday.exe" | "explorer.exe" | "systemsettings.exe" | "shellexperiencehost.exe"
    ) || tl.trim().is_empty()
    {
        return ForegroundKind::Ignored;
    }

    // User custom whitelist always overrides
    if whitelist.iter().any(|w| combined.contains(w)) {
        if is_browser_exe(&el) && (combined.contains("youtube") || combined.contains("pw")) {
            return ForegroundKind::LectureAnchor;
        }
        return ForegroundKind::StudyApp;
    }

    // 1. Cross-App External AI Tools (allow for equations/study, police off-topic!)
    if let Some(tool_name) = detect_external_ai_tool(&el, &tl, &ul) {
        let hwnd = unsafe { GetForegroundWindow() } as isize;
        let sample = read_external_ai_prompt_and_chat(hwnd);
        return ForegroundKind::ExternalAi {
            tool_name,
            sample_text: sample,
        };
    }

    // 2. Lecture Anchor: Physics Wallah (`pw.live`) or Study-topic YouTube lecture
    if ul.contains("pw.live") || tl.contains("physics wallah") || tl.contains("pw skills") || tl.contains("pw ") {
        return ForegroundKind::LectureAnchor;
    }
    if ul.contains("youtube.com") || tl.contains("- youtube") {
        if ul.contains("youtube.com/shorts") || tl.contains("#shorts") || tl.contains("shorts") {
            return ForegroundKind::DistractionBrowser("YouTube Shorts".into());
        }
        if matches!(
            classify_study_relevance(&tl, whitelist),
            RelevanceVerdict::StudyRelevant
        ) {
            return ForegroundKind::LectureAnchor;
        }
        return ForegroundKind::DistractionBrowser("Non-study YouTube video".into());
    }

    // 3. Google Search Research Grace Period
    if (ul.contains("google.") || tl.contains("- google search"))
        && !ul.contains("udm=50")
        && !tl.contains("ai mode")
    {
        return ForegroundKind::GoogleResearch(title.to_string());
    }

    // 4. Dedicated Study / Productivity Apps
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
            | "code.exe"
            | "wt.exe"
    ) || tl.contains(".pdf")
        || tl.contains("ncert")
        || tl.contains("neet")
        || tl.contains("jee")
    {
        return ForegroundKind::StudyApp;
    }

    // 5. Known Distraction Apps & Browser Sites
    if is_browser_exe(&el) {
        for bad in [
            "reddit",
            "instagram",
            "twitter",
            "x.com",
            "facebook",
            "tiktok",
            "netflix",
            "crunchyroll",
            "hianime",
            "twitch",
            "discord.com",
            "steampowered",
            "9gag",
            "hotstar",
        ] {
            if combined.contains(bad) {
                return ForegroundKind::DistractionBrowser(bad.to_string());
            }
        }
        // Generic unknown browser page: only treat as study if title matches study terms
        if matches!(
            classify_study_relevance(&tl, whitelist),
            RelevanceVerdict::StudyRelevant | RelevanceVerdict::Neutral
        ) {
            return ForegroundKind::StudyApp;
        }
        return ForegroundKind::DistractionBrowser("Distracting site".into());
    }

    for bad_exe in [
        "discord.exe",
        "steam.exe",
        "steamwebhelper.exe",
        "epicgameslauncher.exe",
        "spotify.exe",
        "valorant.exe",
        "riotclientservices.exe",
        "telegram.exe",
        "whatsapp.exe",
    ] {
        if el == bad_exe {
            return ForegroundKind::DistractionApp(bad_exe.trim_end_matches(".exe").into());
        }
    }

    ForegroundKind::StudyApp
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
        "study", "notes", "pomodoro", "namaz", "prayer", "fajr", "dhuhr", "maghrib", "isha",
        "water", "hydration", "im back", "i am back", "volume", "pause", "skip intro", "quiz",
    ];
    let distraction_terms = [
        "joke", "roast", "meme", "memes", "gossip", "movie", "trailer", "song", "lyrics",
        "anime", "crunchyroll", "gaming", "gameplay", "valorant", "minecraft", "gta", "fortnite",
        "storytime", "write a story", "play a game", "riddle", "horoscope", "astrology",
        "cricket score", "ipl score", "netflix", "funny video", "prank", "vlog", "tiktok",
        "reels", "shorts", "smash", "dating", "girlfriend", "who won", "celebrity",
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

    // Equation/math structure boosts study relevance cleanly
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
        "zen.exe" | "chrome.exe" | "msedge.exe" | "firefox.exe" | "brave.exe" | "opera.exe"
    )
}

fn is_ai_exe(exe_low: &str) -> bool {
    matches!(
        exe_low,
        "antigravity.exe" | "chatgpt.exe" | "claude.exe" | "copilot.exe"
    )
}

fn get_current_foreground_window_info() -> Option<(isize, String, String)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let mut tbuf = [0u16; 256];
        let tlen = GetWindowTextW(fg, tbuf.as_mut_ptr(), tbuf.len() as i32);
        let title = if tlen > 0 {
            String::from_utf16_lossy(&tbuf[..tlen as usize])
        } else {
            String::new()
        };
        let proc_h = windows_sys::Win32::System::Threading::OpenProcess(
            windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if proc_h.is_null() {
            return None;
        }
        let mut pbuf = [0u16; 520];
        let mut sz = pbuf.len() as u32;
        let ok = windows_sys::Win32::System::Threading::QueryFullProcessImageNameW(
            proc_h,
            0,
            pbuf.as_mut_ptr(),
            &mut sz,
        );
        windows_sys::Win32::Foundation::CloseHandle(proc_h);
        if ok == 0 || sz == 0 {
            return None;
        }
        let path_s = String::from_utf16_lossy(&pbuf[..sz as usize]);
        let exe = std::path::Path::new(&path_s)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        Some((fg as isize, exe, title))
    }
}

fn read_browser_address_bar(hwnd_raw: isize) -> Option<String> {
    if hwnd_raw == 0 {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Option<String> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let root = uia
                .ElementFromHandle(WIN_HWND(hwnd_raw as *mut core::ffi::c_void))
                .ok()?;
            let cond = uia
                .CreatePropertyCondition(
                    UIA_ControlTypePropertyId,
                    &windows::core::VARIANT::from(UIA_EditControlTypeId.0 as i32),
                )
                .ok()?;
            let edits = root.FindAll(TreeScope_Descendants, &cond).ok()?;
            let n = edits.Length().unwrap_or(0).min(12);
            for i in 0..n {
                if let Ok(el) = edits.GetElement(i) {
                    if let Ok(pat) = el.GetCurrentPattern(UIA_ValuePatternId) {
                        if let Ok(vp) = pat.cast::<IUIAutomationValuePattern>() {
                            if let Ok(val) = vp.CurrentValue() {
                                let s = val.to_string();
                                if s.contains('.') || s.contains("://") || s.contains('/') {
                                    return Some(s);
                                }
                            }
                        }
                    }
                }
            }
            None
        })();
        CoUninitialize();
        res
    }
}

/// Layer 1 + targeted OCR fallback inspection of external AI prompt input & recent visible text.
fn read_external_ai_prompt_and_chat(hwnd_raw: isize) -> String {
    if hwnd_raw == 0 {
        return String::new();
    }
    let uia_res = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let text = (|| -> Option<String> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let root = uia
                .ElementFromHandle(WIN_HWND(hwnd_raw as *mut core::ffi::c_void))
                .ok()?;
            let cond = uia.CreateTrueCondition().ok()?;
            let arr = root.FindAll(TreeScope_Descendants, &cond).ok()?;
            let len = arr.Length().unwrap_or(0).min(80);
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for i in 0..len {
                let Ok(el) = arr.GetElement(i) else { continue; };
                if let Ok(pat) = el.GetCurrentPattern(UIA_ValuePatternId) {
                    if let Ok(vp) = pat.cast::<IUIAutomationValuePattern>() {
                        if let Ok(val) = vp.CurrentValue() {
                            let s = val.to_string().trim().to_string();
                            if s.len() >= 4 && !s.starts_with("http") && seen.insert(s.clone()) {
                                out.push(s);
                            }
                        }
                    }
                }
                if let Ok(pat) = el.GetCurrentPattern(UIA_TextPatternId) {
                    if let Ok(tp) = pat.cast::<IUIAutomationTextPattern>() {
                        if let Ok(doc) = tp.DocumentRange() {
                            if let Ok(bstr) = doc.GetText(900) {
                                let s = bstr.to_string().trim().to_string();
                                if s.len() >= 6 && seen.insert(s.clone()) {
                                    out.push(s);
                                }
                            }
                        }
                    }
                }
            }
            (!out.is_empty()).then(|| out.join(" | "))
        })();
        CoUninitialize();
        text
    };

    if let Some(txt) = uia_res {
        if !txt.trim().is_empty() {
            return txt;
        }
    }

    // Targeted OCR fallback ONLY on the active foreground AI window if UIA exposed nothing
    if let Ok(rep) = vision_ocr::read_screen_multilayer(0, None, true) {
        return rep.combined_text.chars().take(600).collect();
    }
    String::new()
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

fn send_ctrl_w_to_active_tab() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_CONTROL,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: b'W' as u16,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: b'W' as u16,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_CONTROL,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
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
        // Overnight custom schedule 8:00 AM (480) -> 6:00 AM (360)
        assert!(is_within_schedule(9 * 60, 8 * 60, 6 * 60));
        assert!(is_within_schedule(23 * 60, 8 * 60, 6 * 60));
        assert!(is_within_schedule(2 * 60, 8 * 60, 6 * 60));
        assert!(!is_within_schedule(7 * 60, 8 * 60, 6 * 60));
    }

    #[test]
    fn test_youtube_and_cross_app_ai_classifier() {
        assert_eq!(
            classify_foreground("zen.exe", "Electrostatics One Shot Lecture - NEET 2026 - YouTube", "https://youtube.com/watch?v=abc", &[]),
            ForegroundKind::LectureAnchor
        );
        assert!(matches!(
            classify_foreground("zen.exe", "Top 10 Funny Gaming Memes #Shorts - YouTube", "https://youtube.com/shorts/xyz", &[]),
            ForegroundKind::DistractionBrowser(_)
        ));
        assert!(matches!(
            classify_foreground("chrome.exe", "Physics Wallah Batch", "https://www.pw.live/study", &[]),
            ForegroundKind::LectureAnchor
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
}
