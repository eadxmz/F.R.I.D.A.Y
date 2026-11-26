use anyhow::{Context, Result};
use chrono::{Datelike, Local, Timelike};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnowledgeCard {
    pub id: String,
    pub subject: String,
    pub topic: String,
    pub prompt: String,
    pub answer: String,
    pub key_concepts: Vec<String>,
}

pub struct PomodoroEngine {
    active_since: Option<Instant>,
    duration: Duration,
    is_break: bool,
    pub active_subject: String,
}

impl PomodoroEngine {
    pub fn new() -> Self {
        Self {
            active_since: None,
            duration: Duration::from_secs(50 * 60),
            is_break: false,
            active_subject: "Physics".to_string(),
        }
    }

    pub fn start_focus(&mut self, subject: &str, minutes: u64) -> String {
        let clamped = minutes.clamp(45, 50);
        self.active_subject = subject.to_string();
        self.duration = Duration::from_secs(clamped * 60);
        self.is_break = false;
        self.active_since = Some(Instant::now());
        format!("Focus block started: {} ({} min).", subject, clamped)
    }

    pub fn start_break(&mut self) -> String {
        self.duration = Duration::from_secs(10 * 60);
        self.is_break = true;
        self.active_since = Some(Instant::now());
        "10-minute recovery break started.".into()
    }

    pub fn stop(&mut self) {
        self.active_since = None;
    }

    pub fn tick(&mut self) -> (String, Option<String>) {
        let Some(started) = self.active_since else {
            return (String::new(), None);
        };
        let elapsed = started.elapsed();
        if elapsed >= self.duration {
            self.active_since = None;
            let now = Local::now();
            let late_nudge = if now.hour() >= 23 && now.minute() >= 30 {
                " Late-night wrap-up: sleep consolidates memory—log your session and wind down."
            } else {
                ""
            };
            let msg = if self.is_break {
                format!("Break finished. Ready for your next focus block.{}", late_nudge)
            } else {
                format!(
                    "{} focus block complete! Take a 10-minute break.{}",
                    self.active_subject, late_nudge
                )
            };
            return ("DONE".into(), Some(msg));
        }

        let rem = self.duration.saturating_sub(elapsed).as_secs();
        let tag = if self.is_break { "BRK" } else { "FOC" };
        (format!("{} {:02}:{:02}", tag, rem / 60, rem % 60), None)
    }
}

pub struct ZstdKnowledgeVault {
    cards: Vec<KnowledgeCard>,
}

impl ZstdKnowledgeVault {
    pub fn load_or_seed(path: &Path) -> Result<Self> {
        if path.exists() {
            let blob = std::fs::read(path).context("Failed to read vault.zst")?;
            return Self::from_compressed_blob(&blob);
        }

        let seed = Self::default_seed_cards();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let packed = Self::pack_cards(&seed)?;
        let _ = std::fs::write(path, packed);
        Ok(Self { cards: seed })
    }

    pub fn from_compressed_blob(compressed: &[u8]) -> Result<Self> {
        let raw = zstd::bulk::decompress(compressed, 4 * 1024 * 1024)
            .context("Failed to decompress Zstd vault")?;
        let cards: Vec<KnowledgeCard> =
            bincode::deserialize(&raw).context("Failed to deserialize knowledge cards")?;
        Ok(Self { cards })
    }

    pub fn pack_cards(cards: &[KnowledgeCard]) -> Result<Vec<u8>> {
        let encoded = bincode::serialize(cards)?;
        let compressed = zstd::bulk::compress(&encoded, 19)?;
        Ok(compressed)
    }

    pub fn lookup(&self, query: &str) -> Vec<&KnowledgeCard> {
        let q = query.to_lowercase();
        self.cards
            .iter()
            .filter(|c| {
                c.topic.to_lowercase().contains(&q)
                    || c.subject.to_lowercase().contains(&q)
                    || c.prompt.to_lowercase().contains(&q)
            })
            .collect()
    }

    fn default_seed_cards() -> Vec<KnowledgeCard> {
        vec![
            KnowledgeCard {
                id: "phy_doppler".into(),
                subject: "Physics".into(),
                topic: "Doppler Effect".into(),
                prompt: "State the apparent frequency formula in the Doppler effect for sound.".into(),
                answer: "f' = f * (v +- v_o) / (v -+ v_s), where v is speed of sound, v_o observer speed, v_s source speed.".into(),
                key_concepts: vec!["observer".into(), "source".into(), "velocity".into()],
            },
            KnowledgeCard {
                id: "phy_lensmaker".into(),
                subject: "Physics".into(),
                topic: "Lens Maker Formula".into(),
                prompt: "State the Lens Maker's formula.".into(),
                answer: "1/f = (n2/n1 - 1) * (1/R1 - 1/R2).".into(),
                key_concepts: vec!["refractive index".into(), "r1".into(), "r2".into()],
            },
            KnowledgeCard {
                id: "chem_reimer_tiemann".into(),
                subject: "Chemistry".into(),
                topic: "Reimer-Tiemann Reaction".into(),
                prompt: "What are the reagents and major product of the Reimer-Tiemann reaction?".into(),
                answer: "Phenol + CHCl3 + aq. NaOH gives salicylaldehyde via dichlorocarbene intermediate.".into(),
                key_concepts: vec!["phenol".into(), "chloroform".into(), "salicylaldehyde".into()],
            },
            KnowledgeCard {
                id: "bio_c4_pathway".into(),
                subject: "Biology".into(),
                topic: "C4 Hatch-Slack Pathway".into(),
                prompt: "Name the primary CO2 acceptor and first stable product in C4 plants.".into(),
                answer: "Primary acceptor is PEP in mesophyll cells; first stable product is oxaloacetic acid (OAA).".into(),
                key_concepts: vec!["pep".into(), "mesophyll".into(), "oxaloacetic".into()],
            },
            KnowledgeCard {
                id: "code_rust_arc_mutex".into(),
                subject: "Coding".into(),
                topic: "Rust Shared Mutable State".into(),
                prompt: "How do you safely share mutable state across threads in Rust?".into(),
                answer: "Wrap T in Arc<Mutex<T>> or Arc<RwLock<T>>, or isolate !Send types inside an actor thread with std::sync::mpsc.".into(),
                key_concepts: vec!["arc".into(), "mutex".into(), "mpsc".into()],
            },
        ]
    }
}

pub struct MemoryStore {
    conn: Connection,
}

impl MemoryStore {
    pub fn open(db_path: &Path) -> Result<Self> {
        let conn = Connection::open(db_path).context("Failed to open SQLite memory DB")?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS study_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                study_date TEXT NOT NULL,
                subject TEXT NOT NULL,
                minutes INTEGER NOT NULL,
                notes TEXT
            );

            CREATE TABLE IF NOT EXISTS sm2_cards (
                card_id TEXT PRIMARY KEY,
                subject TEXT NOT NULL,
                topic TEXT NOT NULL,
                repetitions INTEGER NOT NULL DEFAULT 0,
                interval_days INTEGER NOT NULL DEFAULT 1,
                ease_factor REAL NOT NULL DEFAULT 2.5,
                next_review_epoch INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS learned_macros (
                trigger_phrase TEXT PRIMARY KEY,
                action_sequence TEXT NOT NULL,
                use_count INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS launch_frecency (
                resolved_target TEXT PRIMARY KEY,
                last_query TEXT NOT NULL,
                use_count INTEGER NOT NULL DEFAULT 1,
                last_used_epoch INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS learned_corrections (
                typo_phrase TEXT PRIMARY KEY,
                canonical_phrase TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS habit_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                hour_bucket INTEGER NOT NULL,
                weekday INTEGER NOT NULL,
                target TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS macros_fts USING fts5(
                trigger_phrase,
                action_json
            );
            ",
        )?;
        Ok(Self { conn })
    }

    pub fn log_study_block(
        &self,
        date: &str,
        subject: &str,
        minutes: i64,
        notes: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO study_logs (study_date, subject, minutes, notes) VALUES (?1, ?2, ?3, ?4)",
            params![date, subject, minutes, notes],
        )?;
        Ok(())
    }

    pub fn teach_macro(&self, trigger: &str, action_sequence: &str) -> Result<()> {
        let key = trigger.trim().to_lowercase();
        let val = action_sequence.trim();
        self.conn.execute(
            "INSERT INTO learned_macros (trigger_phrase, action_sequence, use_count)
             VALUES (?1, ?2, 1)
             ON CONFLICT(trigger_phrase) DO UPDATE SET action_sequence = excluded.action_sequence",
            params![key, val],
        )?;
        let _ = self.conn.execute(
            "DELETE FROM macros_fts WHERE trigger_phrase = ?1",
            params![key],
        );
        let _ = self.conn.execute(
            "INSERT INTO macros_fts (trigger_phrase, action_json) VALUES (?1, ?2)",
            params![key, val],
        );
        Ok(())
    }

    pub fn forget_macro(&self, trigger: &str) -> Result<bool> {
        let key = trigger.trim().to_lowercase();
        let changed = self.conn.execute(
            "DELETE FROM learned_macros WHERE trigger_phrase = ?1",
            params![key],
        )?;
        let _ = self.conn.execute(
            "DELETE FROM macros_fts WHERE trigger_phrase = ?1",
            params![key],
        );
        Ok(changed > 0)
    }

    pub fn lookup_exact_macro(&self, trigger: &str) -> Option<String> {
        let key = trigger.trim().to_lowercase();
        let res: Option<String> = self
            .conn
            .query_row(
                "SELECT action_sequence FROM learned_macros WHERE trigger_phrase = ?1",
                params![key],
                |row| row.get(0),
            )
            .ok();
        if res.is_some() {
            let _ = self.conn.execute(
                "UPDATE learned_macros SET use_count = use_count + 1 WHERE trigger_phrase = ?1",
                params![key],
            );
        }
        res
    }

    pub fn list_learned_macros(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT trigger_phrase, action_sequence FROM learned_macros ORDER BY use_count DESC LIMIT 12",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                for row in rows.flatten() {
                    out.push(row);
                }
            }
        }
        out
    }

    pub fn record_launch(&self, query: &str, resolved_target: &str) -> Result<()> {
        let now = Local::now();
        let epoch = now.timestamp();
        self.conn.execute(
            "INSERT INTO launch_frecency (resolved_target, last_query, use_count, last_used_epoch)
             VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(resolved_target) DO UPDATE SET
                last_query = excluded.last_query,
                use_count = launch_frecency.use_count + 1,
                last_used_epoch = excluded.last_used_epoch",
            params![resolved_target, query.trim().to_lowercase(), epoch],
        )?;

        let hour_bucket = now.hour() as i64;
        let weekday = now.weekday().num_days_from_monday() as i64;
        self.conn.execute(
            "INSERT INTO habit_events (hour_bucket, weekday, target) VALUES (?1, ?2, ?3)",
            params![hour_bucket, weekday, resolved_target],
        )?;
        Ok(())
    }

    pub fn get_frecency_score(&self, resolved_target: &str) -> f64 {
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT use_count, last_used_epoch FROM launch_frecency WHERE resolved_target = ?1",
                params![resolved_target],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();

        if let Some((count, last_epoch)) = row {
            let now_epoch = Local::now().timestamp();
            let delta_hours = ((now_epoch - last_epoch).max(0) as f64) / 3600.0;
            (count as f64) * (-0.05 * delta_hours).exp()
        } else {
            0.0
        }
    }

    pub fn learn_correction(&self, typo: &str, canonical: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO learned_corrections (typo_phrase, canonical_phrase)
             VALUES (?1, ?2)
             ON CONFLICT(typo_phrase) DO UPDATE SET canonical_phrase = excluded.canonical_phrase",
            params![typo.trim().to_lowercase(), canonical.trim().to_lowercase()],
        )?;
        Ok(())
    }

    pub fn lookup_correction(&self, query: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT canonical_phrase FROM learned_corrections WHERE typo_phrase = ?1",
                params![query.trim().to_lowercase()],
                |r| r.get(0),
            )
            .ok()
    }

    pub fn suggest_current_routine(&self) -> Vec<String> {
        let hour = Local::now().hour() as i64;
        let mut results = Vec::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT target, COUNT(*) as cnt FROM habit_events
             WHERE ABS(hour_bucket - ?1) <= 1
             GROUP BY target ORDER BY cnt DESC LIMIT 3",
        ) {
            if let Ok(rows) = stmt.query_map(params![hour], |r| r.get::<_, String>(0)) {
                for target in rows.flatten() {
                    results.push(target);
                }
            }
        }
        results
    }
}
