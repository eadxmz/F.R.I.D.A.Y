use anyhow::{Context, Result};
use chrono::{Datelike, Local, Timelike};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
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

#[derive(Debug, Clone)]
pub struct ReminderItem {
    pub due_at: Instant,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct WorkflowSuggestion {
    pub prompt: String,
    pub trigger_name: String,
    pub action_sequence: String,
}

pub struct PomodoroEngine {
    active_since: Option<Instant>,
    duration: Duration,
    is_break: bool,
    pub active_subject: String,
    reminders: Vec<ReminderItem>,
}

impl PomodoroEngine {
    pub fn new() -> Self {
        Self {
            active_since: None,
            duration: Duration::from_secs(50 * 60),
            is_break: false,
            active_subject: "Physics".to_string(),
            reminders: Vec::new(),
        }
    }

    pub fn is_active(&self) -> bool {
        self.active_since.is_some() || !self.reminders.is_empty()
    }

    pub fn add_reminder(&mut self, minutes: f64, message: String) -> String {
        let secs = (minutes * 60.0).round().max(3.0) as u64;
        let due_at = Instant::now() + Duration::from_secs(secs);
        self.reminders.push(ReminderItem {
            due_at,
            message: message.clone(),
        });
        format!("Reminder set in {:.1} min: {}", minutes, message)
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
        let now_inst = Instant::now();
        let mut alert_msg: Option<String> = None;

        // Check reminders first
        let mut remaining = Vec::with_capacity(self.reminders.len());
        for rem in self.reminders.drain(..) {
            if now_inst >= rem.due_at {
                alert_msg = Some(format!("Reminder: {}", rem.message));
            } else {
                remaining.push(rem);
            }
        }
        self.reminders = remaining;

        let Some(started) = self.active_since else {
            let rem_badge = self
                .reminders
                .first()
                .map(|r| {
                    let s = r.due_at.saturating_duration_since(now_inst).as_secs();
                    format!("REM {:02}:{:02}", s / 60, s % 60)
                })
                .unwrap_or_default();
            return (rem_badge, alert_msg);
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
            return ("DONE".into(), Some(alert_msg.unwrap_or(msg)));
        }

        let rem = self.duration.saturating_sub(elapsed).as_secs();
        let tag = if self.is_break { "BRK" } else { "FOC" };
        (format!("{} {:02}:{:02}", tag, rem / 60, rem % 60), alert_msg)
    }
}

// ---------------- BM25 + Zstd Knowledge Vault ----------------

pub struct ZstdKnowledgeVault {
    cards: Vec<KnowledgeCard>,
    vault_path: std::path::PathBuf,
}

impl ZstdKnowledgeVault {
    pub fn load_or_seed(path: &Path) -> Result<Self> {
        if path.exists() {
            let blob = std::fs::read(path).context("Failed to read vault.zst")?;
            let mut v = Self::from_compressed_blob(&blob)?;
            v.vault_path = path.to_path_buf();
            // Merge any newly shipped built-in NEET/JEE cards not yet in vault.zst
            let existing: HashSet<String> = v.cards.iter().map(|c| c.id.clone()).collect();
            let mut added_new = false;
            for card in Self::default_seed_cards() {
                if !existing.contains(&card.id) {
                    v.cards.push(card);
                    added_new = true;
                }
            }
            if added_new {
                let _ = v.save();
            }
            return Ok(v);
        }

        let seed = Self::default_seed_cards();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let packed = Self::pack_cards(&seed)?;
        let _ = std::fs::write(path, packed);
        Ok(Self {
            cards: seed,
            vault_path: path.to_path_buf(),
        })
    }

    pub fn from_compressed_blob(compressed: &[u8]) -> Result<Self> {
        let raw = zstd::bulk::decompress(compressed, 16 * 1024 * 1024)
            .context("Failed to decompress Zstd vault")?;
        let cards: Vec<KnowledgeCard> =
            bincode::deserialize(&raw).context("Failed to deserialize knowledge cards")?;
        Ok(Self {
            cards,
            vault_path: std::path::PathBuf::new(),
        })
    }

    pub fn pack_cards(cards: &[KnowledgeCard]) -> Result<Vec<u8>> {
        let encoded = bincode::serialize(cards)?;
        let compressed = zstd::bulk::compress(&encoded, 19)?;
        Ok(compressed)
    }

    pub fn cards(&self) -> &[KnowledgeCard] {
        &self.cards
    }

    pub fn save(&self) -> Result<()> {
        if let Some(parent) = self.vault_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let packed = Self::pack_cards(&self.cards)?;
        std::fs::write(&self.vault_path, packed)?;
        Ok(())
    }

    pub fn import_notes_file(&mut self, file_path: &Path, memory: Option<&MemoryStore>) -> Result<usize> {
        let ext = file_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let text = if ext == "pdf" {
            let bytes = std::fs::read(file_path)?;
            extract_basic_pdf_text(&bytes)
        } else {
            std::fs::read_to_string(file_path).context("Failed to read study notes file")?
        };
        let subject = file_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Notes")
            .to_string();

        let mut added = 0usize;
        let mut current_topic = subject.clone();
        let mut buffer = Vec::new();

        let flush = |cards: &mut Vec<KnowledgeCard>, topic: &str, buf: &mut Vec<String>, idx: usize| -> Option<KnowledgeCard> {
            let body = buf.join(" ").trim().to_string();
            buf.clear();
            if body.len() < 15 {
                return None;
            }
            let card = KnowledgeCard {
                id: format!("imp_{}_{}", subject.to_lowercase().replace(' ', "_"), idx),
                subject: subject.clone(),
                topic: topic.to_string(),
                prompt: format!("Explain key points of {}", topic),
                answer: body,
                key_concepts: tokenize_bm25(topic),
            };
            cards.push(card.clone());
            Some(card)
        };

        for line in text.lines() {
            let t = line.trim();
            if let Some(h) = t.strip_prefix('#') {
                if let Some(c) = flush(&mut self.cards, &current_topic, &mut buffer, added) {
                    if let Some(mem) = memory {
                        let _ = mem.index_vault_card(&c);
                    }
                    added += 1;
                }
                current_topic = h.trim_start_matches('#').trim().to_string();
            } else if t.is_empty() && buffer.join(" ").len() > 240 {
                if let Some(c) = flush(&mut self.cards, &current_topic, &mut buffer, added) {
                    if let Some(mem) = memory {
                        let _ = mem.index_vault_card(&c);
                    }
                    added += 1;
                }
            } else if !t.is_empty() {
                buffer.push(t.to_string());
            }
        }
        if let Some(c) = flush(&mut self.cards, &current_topic, &mut buffer, added) {
            if let Some(mem) = memory {
                let _ = mem.index_vault_card(&c);
            }
            added += 1;
        }
        if added > 0 {
            let _ = self.save();
        }
        Ok(added)
    }

    pub fn lookup(&self, query: &str) -> Vec<&KnowledgeCard> {
        let q_tokens = tokenize_bm25(query);
        if q_tokens.is_empty() {
            return Vec::new();
        }

        // Compute BM25 over all cards (k1 = 1.5, b = 0.75)
        let n = self.cards.len().max(1) as f64;
        let doc_tokens: Vec<Vec<String>> = self
            .cards
            .iter()
            .map(|c| {
                let combined = format!(
                    "{} {} {} {} {}",
                    c.subject,
                    c.topic,
                    c.topic,
                    c.prompt,
                    c.key_concepts.join(" ")
                );
                let mut toks = tokenize_bm25(&combined);
                toks.extend(tokenize_bm25(&c.answer));
                toks
            })
            .collect();

        let avgdl = (doc_tokens.iter().map(|d| d.len()).sum::<usize>() as f64 / n).max(1.0);
        let mut df: HashMap<&str, usize> = HashMap::new();
        for toks in &doc_tokens {
            let uniq: HashSet<&str> = toks.iter().map(String::as_str).collect();
            for t in uniq {
                *df.entry(t).or_default() += 1;
            }
        }

        let k1 = 1.5;
        let b = 0.75;
        let q_lower = query.trim().to_lowercase();
        let mut scored: Vec<(&KnowledgeCard, f64)> = self
            .cards
            .iter()
            .zip(&doc_tokens)
            .filter_map(|(card, dtoks)| {
                let dl = dtoks.len() as f64;
                let mut tf: HashMap<&str, usize> = HashMap::new();
                for t in dtoks {
                    *tf.entry(t.as_str()).or_default() += 1;
                }
                let mut score = 0.0;
                for qt in &q_tokens {
                    let freq = *tf.get(qt.as_str()).unwrap_or(&0) as f64;
                    if freq > 0.0 {
                        let d_f = *df.get(qt.as_str()).unwrap_or(&0) as f64;
                        let idf = ((n - d_f + 0.5) / (d_f + 0.5) + 1.0).ln();
                        let denom = freq + k1 * (1.0 - b + b * (dl / avgdl));
                        score += idf * (freq * (k1 + 1.0)) / denom;
                    }
                }
                if card.topic.to_lowercase().contains(&q_lower) {
                    score += 3.0;
                }
                (score > 0.0).then_some((card, score))
            })
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.into_iter().map(|(c, _)| c).collect()
    }

    fn default_seed_cards() -> Vec<KnowledgeCard> {
        vec![
            KnowledgeCard {
                id: "phy_doppler".into(),
                subject: "Physics".into(),
                topic: "Doppler Effect".into(),
                prompt: "State the apparent frequency formula in the Doppler effect for sound.".into(),
                answer: "f' = f * (v +- v_o) / (v -+ v_s), where v is speed of sound, v_o observer speed, v_s source speed.".into(),
                key_concepts: vec!["observer".into(), "source".into(), "velocity".into(), "frequency".into()],
            },
            KnowledgeCard {
                id: "phy_lensmaker".into(),
                subject: "Physics".into(),
                topic: "Lens Maker Formula".into(),
                prompt: "State the Lens Maker's formula.".into(),
                answer: "1/f = (n2/n1 - 1) * (1/R1 - 1/R2).".into(),
                key_concepts: vec!["refractive index".into(), "focal length".into(), "optics".into()],
            },
            KnowledgeCard {
                id: "phy_electrostatics".into(),
                subject: "Physics".into(),
                topic: "Gauss's Law & Electric Flux".into(),
                prompt: "State Gauss's Law in electrostatics.".into(),
                answer: "Φ_E = ∮ E · dA = q_enclosed / ε_0, where ε_0 = 8.854e-12 F/m.".into(),
                key_concepts: vec!["gauss".into(), "flux".into(), "charge".into()],
            },
            KnowledgeCard {
                id: "chem_reimer_tiemann".into(),
                subject: "Chemistry".into(),
                topic: "Reimer-Tiemann Reaction".into(),
                prompt: "What are the reagents and major product of the Reimer-Tiemann reaction?".into(),
                answer: "Phenol + CHCl3 + aq. NaOH gives salicylaldehyde via dichlorocarbene (:CCl2) intermediate.".into(),
                key_concepts: vec!["phenol".into(), "chloroform".into(), "salicylaldehyde".into()],
            },
            KnowledgeCard {
                id: "chem_nernst".into(),
                subject: "Chemistry".into(),
                topic: "Nernst Equation".into(),
                prompt: "Write the Nernst equation at 298 K.".into(),
                answer: "E_cell = E°_cell - (0.0591 / n) * log10(Q), where n is moles of electrons transferred and Q is reaction quotient.".into(),
                key_concepts: vec!["electrochemistry".into(), "emf".into(), "nernst".into()],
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
                id: "math_bayes".into(),
                subject: "Mathematics".into(),
                topic: "Bayes' Theorem".into(),
                prompt: "State Bayes' Theorem for conditional probability.".into(),
                answer: "P(A|B) = P(B|A) * P(A) / P(B), where P(B) = Σ P(B|A_i) P(A_i).".into(),
                key_concepts: vec!["probability".into(), "conditional".into(), "posterior".into()],
            },
            KnowledgeCard {
                id: "cs_dijkstra".into(),
                subject: "Computer Science".into(),
                topic: "Dijkstra's Shortest Path".into(),
                prompt: "State the time complexity and precondition of Dijkstra's algorithm with a binary heap.".into(),
                answer: "O((V + E) log V) using a min-priority queue; requires non-negative edge weights.".into(),
                key_concepts: vec!["graph".into(), "shortest path".into(), "greedy".into(), "complexity".into()],
            },
            KnowledgeCard {
                id: "code_rust_arc_mutex".into(),
                subject: "Coding".into(),
                topic: "Rust Shared Mutable State".into(),
                prompt: "How do you safely share mutable state across threads in Rust?".into(),
                answer: "Wrap T in Arc<Mutex<T>> or Arc<RwLock<T>>, or isolate !Send types inside an actor thread with std::sync::mpsc.".into(),
                key_concepts: vec!["arc".into(), "mutex".into(), "mpsc".into(), "threads".into()],
            },
            KnowledgeCard {
                id: "chem_aldol".into(),
                subject: "Chemistry".into(),
                topic: "Aldol Condensation (NEET/JEE Organic)".into(),
                prompt: "Which aldehydes/ketones undergo Aldol condensation, and what is the final product on heating?".into(),
                answer: "Aldehydes or ketones containing at least one alpha-hydrogen react with dilute NaOH (293 K) to form beta-hydroxy aldehyde/ketone (Aldol), which dehydrates on warming to yield alpha,beta-unsaturated carbonyl compound.".into(),
                key_concepts: vec!["aldol".into(), "alpha hydrogen".into(), "enolate".into(), "dilute naoh".into()],
            },
            KnowledgeCard {
                id: "chem_cannizzaro".into(),
                subject: "Chemistry".into(),
                topic: "Cannizzaro Reaction (NEET/JEE Organic)".into(),
                prompt: "Describe the condition and products of the Cannizzaro reaction.".into(),
                answer: "Aldehydes lacking alpha-hydrogen (e.g. HCHO, C6H5CHO) heated with conc. NaOH/KOH (50%) undergo disproportionation into one molecule of alcohol (reduction) and one carboxylic acid salt (oxidation).".into(),
                key_concepts: vec!["cannizzaro".into(), "no alpha hydrogen".into(), "conc naoh".into(), "disproportionation".into()],
            },
            KnowledgeCard {
                id: "chem_hoffmann_bromamide".into(),
                subject: "Chemistry".into(),
                topic: "Hoffmann Bromamide Degradation".into(),
                prompt: "What are the reagents and carbon-chain outcome in Hoffmann Bromamide degradation?".into(),
                answer: "R-CONH2 + Br2 + 4 KOH -> R-NH2 + K2CO3 + 2 KBr + 2 H2O. Produces a primary amine with ONE carbon fewer than the parent amide (step-down reaction).".into(),
                key_concepts: vec!["hoffmann".into(), "amide".into(), "primary amine".into(), "br2 koh".into()],
            },
            KnowledgeCard {
                id: "chem_sandmeyer_gabriel".into(),
                subject: "Chemistry".into(),
                topic: "Sandmeyer & Gabriel Phthalimide Synthesis".into(),
                prompt: "Compare Sandmeyer reaction and Gabriel Phthalimide synthesis.".into(),
                answer: "Sandmeyer converts benzene diazonium chloride (ArN2+Cl-) with CuCl/HCl, CuBr/HBr, or CuCN/KCN into Ar-Cl/Br/CN. Gabriel Phthalimide prepares pure aliphatic primary amines (R-NH2) from phthalimide + KOH + R-X (aryl halides cannot react due to partial double-bond C-X character).".into(),
                key_concepts: vec!["sandmeyer".into(), "gabriel".into(), "diazonium".into(), "phthalimide".into()],
            },
            KnowledgeCard {
                id: "chem_friedel_kolbe".into(),
                subject: "Chemistry".into(),
                topic: "Kolbe Electrolysis & Friedel-Crafts".into(),
                prompt: "Explain Kolbe's reaction (phenol) and Friedel-Crafts acylation.".into(),
                answer: "Kolbe: Sodium phenoxide + CO2 (400 K, 4-7 atm) then H+ yields salicylic acid (2-hydroxybenzoic acid). Friedel-Crafts: Benzene + R-COCl + anhydrous AlCl3 yields aryl ketone (does not undergo poly-substitution or carbocation rearrangement unlike alkylation; fails on strongly deactivated rings like nitrobenzene or aniline).".into(),
                key_concepts: vec!["kolbe".into(), "salicylic acid".into(), "friedel crafts".into(), "alcl3".into()],
            },
            KnowledgeCard {
                id: "chem_cft_coordination".into(),
                subject: "Chemistry".into(),
                topic: "Crystal Field Theory (CFT) & Spectrochemical Series".into(),
                prompt: "State ligand strength order, octahedral vs tetrahedral splitting, and high/low spin rule.".into(),
                answer: "Spectrochemical order: I- < Br- < SCN- < Cl- < S2- < F- < OH- < C2O4^2- < H2O < NCS- < edta^4- < NH3 < en < CN- < CO. Relation: Delta_t = (4/9) * Delta_o. For d4-d7 octahedral: if Delta_o > pairing energy P (strong field CN-/CO/en), low-spin t2g pairing occurs (d2sp3 inner orbital); if Delta_o < P (weak field), high-spin sp3d2 outer orbital forms.".into(),
                key_concepts: vec!["cft".into(), "crystal field".into(), "spectrochemical".into(), "coordination".into(), "hybridization".into()],
            },
            KnowledgeCard {
                id: "chem_periodic_trends".into(),
                subject: "Chemistry".into(),
                topic: "Periodic Trends & Exceptions (NCERT Chemistry)".into(),
                prompt: "List critical NCERT periodic exceptions for Ionization Enthalpy and Electron Gain Enthalpy.".into(),
                answer: "IE1 anomalies: Be > B (penetrating 2s2 > 2p1) and N > O (stable half-filled 2p3). Electron gain enthalpy: Cl > F (3p has lower inter-electronic repulsion than compact 2p) and S > O; noble gases have positive ΔegH. Diagonal pairs: Li-Mg, Be-Al, B-Si due to similar polarizing power / ionic potential.".into(),
                key_concepts: vec!["ionization enthalpy".into(), "electron affinity".into(), "periodic".into(), "ncert".into(), "exceptions".into()],
            },
            KnowledgeCard {
                id: "bio_krebs_respiration".into(),
                subject: "Biology".into(),
                topic: "Glycolysis & Krebs Cycle Yield (NEET Biology)".into(),
                prompt: "State cellular location and net ATP/NADH/FADH2 yield of Glycolysis and Krebs (TCA) cycle.".into(),
                answer: "Glycolysis (EMP pathway) occurs in cytoplasm: 1 glucose -> 2 pyruvate + 2 ATP (net) + 2 NADH + H+. Link reaction (PDH in matrix) makes 2 NADH + 2 Acetyl-CoA. Two turns of Krebs cycle (mitochondrial matrix) per glucose produce 2 GTP/ATP + 6 NADH + 2 FADH2 + 4 CO2; complete aerobic oxidation yields 38 ATP (or 36 with shuttle).".into(),
                key_concepts: vec!["krebs".into(), "glycolysis".into(), "atp".into(), "nadh".into(), "mitochondria".into()],
            },
            KnowledgeCard {
                id: "bio_calvin_c3_c4".into(),
                subject: "Biology".into(),
                topic: "Calvin Cycle (C3) & Photorespiration (NEET Biology)".into(),
                prompt: "Key enzyme, primary acceptor, and ATP/NADPH cost for 1 glucose in Calvin Cycle.".into(),
                answer: "RuBisCO catalyzes carboxylation of 5C RuBP forming two 3-PGA (first stable product) in stroma. Synthesizing 1 glucose (6 turns) consumes 18 ATP and 12 NADPH. C4 plants avoid RuBisCO oxygenation/photorespiration via Kranz anatomy and spatial separation (mesophyll PEPcase -> bundle sheath RuBisCO), costing 30 ATP + 12 NADPH.".into(),
                key_concepts: vec!["calvin".into(), "rubisco".into(), "kranz".into(), "photorespiration".into(), "c3".into()],
            },
            KnowledgeCard {
                id: "bio_lac_operon_pcr".into(),
                subject: "Biology".into(),
                topic: "Lac Operon & PCR Steps (NEET Genetics/Biotech)".into(),
                prompt: "Explain negative regulation of Lac Operon and the 3 thermal steps of PCR.".into(),
                answer: "Lac operon (Jacob & Monod): z (beta-galactosidase), y (permease), a (transacetylase); inducer allolactose/lactose binds repressor protein from regulator i so RNA polymerase transcribes structural genes. PCR cycles: (1) Denaturation at 94 C, (2) Annealing of primers at 50-65 C, (3) Extension at 72 C using thermostable Taq polymerase (Thermus aquaticus).".into(),
                key_concepts: vec!["lac operon".into(), "pcr".into(), "taq polymerase".into(), "genetics".into()],
            },
            KnowledgeCard {
                id: "bio_cardiac_nephron".into(),
                subject: "Biology".into(),
                topic: "Cardiac Cycle & Nephron Filtration (NEET Human Physiology)".into(),
                prompt: "Give NCERT values for Cardiac Cycle, Stroke Volume, GFR, and Nephron hormone actions.".into(),
                answer: "Cardiac cycle = 0.8 s (72 bpm); Stroke Volume = 70 mL -> Cardiac Output = 5040 mL/min (~5 L/min). GFR = 125 mL/min (180 L/day, 99% reabsorbed). ADH/Vasopressin reabsorbs water from DCT/collecting duct; Aldosterone reabsorbs Na+ & water in DCT; ANF (atria) causes vasodilation checking RAAS.".into(),
                key_concepts: vec!["cardiac".into(), "stroke volume".into(), "gfr".into(), "nephron".into(), "raas".into()],
            },
            KnowledgeCard {
                id: "bio_hardy_weinberg".into(),
                subject: "Biology".into(),
                topic: "Hardy-Weinberg Equilibrium & Factors (NEET Evolution)".into(),
                prompt: "State Hardy-Weinberg equation and 5 factors disturbing equilibrium.".into(),
                answer: "p + q = 1 and p^2 + 2pq + q^2 = 1 (constant allele frequencies across generations). Disturbed by: (1) Gene migration / gene flow, (2) Genetic drift (founder effect), (3) Mutation, (4) Genetic recombination, (5) Natural selection (stabilizing, directional, disruptive).".into(),
                key_concepts: vec!["hardy weinberg".into(), "allele frequency".into(), "evolution".into(), "genetic drift".into()],
            },
        ]
    }
}

fn tokenize_bm25(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2)
        .map(String::from)
        .collect()
}

fn extract_basic_pdf_text(bytes: &[u8]) -> String {
    // Lightweight printable ASCII/UTF-8 text & PDF literal string `(text)` extractor
    let raw = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut in_paren = false;
    let mut escaped = false;
    let mut cur = String::new();
    for c in raw.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            continue;
        }
        if c == '\\' && in_paren {
            escaped = true;
            continue;
        }
        if c == '(' && !in_paren {
            in_paren = true;
            cur.clear();
        } else if c == ')' && in_paren {
            in_paren = false;
            let words = cur.split_whitespace().count();
            if words >= 2 && cur.chars().all(|ch| ch.is_ascii_graphic() || ch == ' ') {
                out.push_str(&cur);
                out.push('\n');
            }
        } else if in_paren {
            cur.push(c);
        }
    }
    if out.len() < 40 {
        // Fallback: readable ASCII runs
        raw.lines()
            .filter(|l| l.len() > 20 && l.chars().filter(|c| c.is_ascii_alphabetic()).count() > l.len() / 2)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        out
    }
}

// ---------------- SQLite MemoryStore (Habit Mining, SM-2, FTS5, Auto-Alias) ----------------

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
                target TEXT NOT NULL,
                ts_epoch INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS app_sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                app_name TEXT NOT NULL,
                window_title TEXT NOT NULL,
                hour_bucket INTEGER NOT NULL,
                weekday INTEGER NOT NULL,
                started_epoch INTEGER NOT NULL,
                duration_secs INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS app_transitions (
                from_app TEXT NOT NULL,
                to_app TEXT NOT NULL,
                transition_count INTEGER NOT NULL DEFAULT 1,
                last_epoch INTEGER NOT NULL,
                PRIMARY KEY (from_app, to_app)
            );

            CREATE TABLE IF NOT EXISTS auto_alias_candidates (
                typo_phrase TEXT NOT NULL,
                canonical_phrase TEXT NOT NULL,
                confirmations INTEGER NOT NULL DEFAULT 1,
                last_epoch INTEGER NOT NULL,
                PRIMARY KEY (typo_phrase, canonical_phrase)
            );

            CREATE TABLE IF NOT EXISTS pinned_clips (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content TEXT UNIQUE NOT NULL,
                created_epoch INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS ui_prefs (
                pref_key TEXT PRIMARY KEY,
                pref_val TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS study_subject_stats (
                study_date TEXT NOT NULL,
                subject TEXT NOT NULL,
                focused_secs INTEGER NOT NULL DEFAULT 0,
                distractions_blocked INTEGER NOT NULL DEFAULT 0,
                hydration_count INTEGER NOT NULL DEFAULT 0,
                namaz_pauses INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (study_date, subject)
            );

            CREATE TABLE IF NOT EXISTS namaz_status (
                date TEXT NOT NULL,
                prayer_name TEXT NOT NULL,
                completed_at TEXT NOT NULL,
                skipped_reason TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (date, prayer_name)
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS doc_content_fts USING fts5(
                full_path,
                file_name,
                ext,
                modified_epoch UNINDEXED,
                content_snippet
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS macros_fts USING fts5(
                trigger_phrase,
                action_json
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS vault_fts USING fts5(
                card_id,
                subject,
                topic,
                body
            );
            ",
        )?;
        Ok(Self { conn })
    }

    pub fn index_vault_card(&self, c: &KnowledgeCard) -> Result<()> {
        let _ = self.conn.execute("DELETE FROM vault_fts WHERE card_id = ?1", params![c.id]);
        self.conn.execute(
            "INSERT INTO vault_fts (card_id, subject, topic, body) VALUES (?1, ?2, ?3, ?4)",
            params![c.id, c.subject, c.topic, format!("{} {}", c.prompt, c.answer)],
        )?;
        Ok(())
    }

    pub fn sync_vault_fts(&self, cards: &[KnowledgeCard]) {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM vault_fts", [], |r| r.get(0))
            .unwrap_or(0);
        if count == 0 && !cards.is_empty() {
            for c in cards {
                let _ = self.index_vault_card(c);
            }
        }
    }

    pub fn review_sm2_card(&self, card: &KnowledgeCard, quality: u8) -> Result<String> {
        let q = quality.min(5) as i64;
        let now_epoch = Local::now().timestamp();
        let row: Option<(i64, i64, f64)> = self
            .conn
            .query_row(
                "SELECT repetitions, interval_days, ease_factor FROM sm2_cards WHERE card_id = ?1",
                params![card.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();

        let (mut reps, mut interval, mut ef) = row.unwrap_or((0, 1, 2.5));
        if q < 3 {
            reps = 0;
            interval = 1;
        } else {
            reps += 1;
            interval = match reps {
                1 => 1,
                2 => 6,
                _ => ((interval as f64) * ef).round().max(1.0) as i64,
            };
        }
        let fq = q as f64;
        ef = (ef + (0.1 - (5.0 - fq) * (0.08 + (5.0 - fq) * 0.02))).max(1.3);
        let next_epoch = now_epoch + interval * 86_400;

        self.conn.execute(
            "INSERT INTO sm2_cards (card_id, subject, topic, repetitions, interval_days, ease_factor, next_review_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(card_id) DO UPDATE SET
                repetitions = excluded.repetitions,
                interval_days = excluded.interval_days,
                ease_factor = excluded.ease_factor,
                next_review_epoch = excluded.next_review_epoch",
            params![card.id, card.subject, card.topic, reps, interval, ef, next_epoch],
        )?;

        Ok(format!(
            "SM-2 updated '{}': next review in {} day(s) (EF {:.2}).",
            card.topic, interval, ef
        ))
    }

    pub fn due_card_ids(&self) -> Vec<String> {
        let now = Local::now().timestamp();
        let mut out = Vec::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT card_id FROM sm2_cards WHERE next_review_epoch <= ?1 ORDER BY next_review_epoch ASC LIMIT 5",
        ) {
            if let Ok(rows) = stmt.query_map(params![now], |r| r.get::<_, String>(0)) {
                for id in rows.flatten() {
                    out.push(id);
                }
            }
        }
        out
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
            "SELECT trigger_phrase, action_sequence FROM learned_macros ORDER BY use_count DESC LIMIT 20",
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
            "INSERT INTO habit_events (hour_bucket, weekday, target, ts_epoch) VALUES (?1, ?2, ?3, ?4)",
            params![hour_bucket, weekday, resolved_target, epoch],
        )?;
        Ok(())
    }

    pub fn record_foreground_switch(
        &self,
        prev_app: Option<(&str, i64)>,
        app_name: &str,
        window_title: &str,
    ) -> Result<()> {
        let now = Local::now();
        let epoch = now.timestamp();
        let hour = now.hour() as i64;
        let weekday = now.weekday().num_days_from_monday() as i64;

        if let Some((prev, started)) = prev_app {
            let dur = (epoch - started).clamp(0, 7200);
            let _ = self.conn.execute(
                "UPDATE app_sessions SET duration_secs = ?1 WHERE app_name = ?2 AND started_epoch = ?3",
                params![dur, prev, started],
            );
            if prev != app_name {
                let _ = self.conn.execute(
                    "INSERT INTO app_transitions (from_app, to_app, transition_count, last_epoch)
                     VALUES (?1, ?2, 1, ?3)
                     ON CONFLICT(from_app, to_app) DO UPDATE SET
                        transition_count = app_transitions.transition_count + 1,
                        last_epoch = excluded.last_epoch",
                    params![prev, app_name, epoch],
                );
            }
        }

        self.conn.execute(
            "INSERT INTO app_sessions (app_name, window_title, hour_bucket, weekday, started_epoch, duration_secs)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)",
            params![app_name, window_title, hour, weekday, epoch],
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

    pub fn record_auto_alias_candidate(&self, failed_query: &str, resolved_cmd: &str) -> Option<String> {
        let q = failed_query.trim().to_lowercase();
        let c = resolved_cmd.trim().to_lowercase();
        if q.is_empty() || c.is_empty() || q == c || q.len() < 2 || q.len() > 40 {
            return None;
        }
        let now = Local::now().timestamp();
        let _ = self.conn.execute(
            "INSERT INTO auto_alias_candidates (typo_phrase, canonical_phrase, confirmations, last_epoch)
             VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(typo_phrase, canonical_phrase) DO UPDATE SET
                confirmations = auto_alias_candidates.confirmations + 1,
                last_epoch = excluded.last_epoch",
            params![q, c, now],
        );

        let count: i64 = self
            .conn
            .query_row(
                "SELECT confirmations FROM auto_alias_candidates WHERE typo_phrase = ?1 AND canonical_phrase = ?2",
                params![q, c],
                |r| r.get(0),
            )
            .unwrap_or(0);

        if count >= 2 {
            let _ = self.learn_correction(&q, &c);
            return Some(format!("Auto-learned alias '{}' -> '{}'", q, c));
        }
        None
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
             GROUP BY target ORDER BY cnt DESC LIMIT 4",
        ) {
            if let Ok(rows) = stmt.query_map(params![hour], |r| r.get::<_, String>(0)) {
                for target in rows.flatten() {
                    results.push(target);
                }
            }
        }
        if results.is_empty() {
            if let Ok(mut stmt) = self.conn.prepare(
                "SELECT app_name, COUNT(*) as cnt FROM app_sessions
                 WHERE ABS(hour_bucket - ?1) <= 1
                 GROUP BY app_name ORDER BY cnt DESC LIMIT 4",
            ) {
                if let Ok(rows) = stmt.query_map(params![hour], |r| r.get::<_, String>(0)) {
                    for app in rows.flatten() {
                        results.push(app);
                    }
                }
            }
        }
        results
    }

    pub fn discover_workflow_suggestion(&self) -> Option<WorkflowSuggestion> {
        // Mine co-occurring apps/targets within 3-minute (180s) buckets from app_sessions + habit_events
        let mut events: Vec<(i64, String)> = Vec::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT started_epoch, app_name FROM app_sessions ORDER BY id DESC LIMIT 120",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                for row in rows.flatten() {
                    events.push(row);
                }
            }
        }
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT ts_epoch, target FROM habit_events WHERE ts_epoch > 0 ORDER BY id DESC LIMIT 80",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                for row in rows.flatten() {
                    events.push(row);
                }
            }
        }
        events.sort_by_key(|(ts, _)| *ts);

        let mut pair_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
        for i in 0..events.len() {
            for j in (i + 1)..events.len() {
                if events[j].0 - events[i].0 > 180 {
                    break;
                }
                let a = clean_app_label(&events[i].1);
                let b = clean_app_label(&events[j].1);
                if a != b && !a.is_empty() && !b.is_empty() {
                    let key = if a < b { (a, b) } else { (b, a) };
                    *pair_counts.entry(key).or_default() += 1;
                }
            }
        }

        // Also incorporate direct Markov transitions
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT from_app, to_app, transition_count FROM app_transitions WHERE transition_count >= 2 ORDER BY transition_count DESC LIMIT 10",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, usize>(2)?))
            }) {
                for (a, b, cnt) in rows.flatten() {
                    let ca = clean_app_label(&a);
                    let cb = clean_app_label(&b);
                    if ca != cb {
                        let key = if ca < cb { (ca, cb) } else { (cb, ca) };
                        *pair_counts.entry(key).or_default() += cnt;
                    }
                }
            }
        }

        let ((a, b), count) = pair_counts
            .into_iter()
            .max_by_key(|(_, c)| *c)?;
        if count < 3 {
            return None;
        }

        let trigger = format!("{} setup", a);
        if self.lookup_exact_macro(&trigger).is_some() {
            return None;
        }

        let actions = format!("open {}; open {}", a, b);
        Some(WorkflowSuggestion {
            prompt: format!("Launch your usual setup? ({} + {})", a, b),
            trigger_name: trigger,
            action_sequence: actions,
        })
    }

    pub fn pin_clip(&self, text: &str) -> Result<()> {
        let now = Local::now().timestamp();
        self.conn.execute(
            "INSERT OR IGNORE INTO pinned_clips (content, created_epoch) VALUES (?1, ?2)",
            params![text, now],
        )?;
        Ok(())
    }

    pub fn list_pinned_clips(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(mut stmt) = self
            .conn
            .prepare("SELECT content FROM pinned_clips ORDER BY id DESC LIMIT 15")
        {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                for c in rows.flatten() {
                    out.push(c);
                }
            }
        }
        out
    }

    pub fn set_pref(&self, key: &str, val: &str) {
        let _ = self.conn.execute(
            "INSERT INTO ui_prefs (pref_key, pref_val) VALUES (?1, ?2)
             ON CONFLICT(pref_key) DO UPDATE SET pref_val = excluded.pref_val",
            params![key, val],
        );
    }

    pub fn get_pref(&self, key: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT pref_val FROM ui_prefs WHERE pref_key = ?1",
                params![key],
                |r| r.get(0),
            )
            .ok()
    }

    pub fn save_orb_position(&self, x: i32, y: i32) {
        self.set_pref("orb_pos", &format!("{},{}", x, y));
    }

    pub fn load_orb_position(&self) -> Option<(i32, i32)> {
        let val = self.get_pref("orb_pos")?;
        let (xs, ys) = val.split_once(',')?;
        Some((xs.parse().ok()?, ys.parse().ok()?))
    }

    pub fn upsert_doc_content(&self, full_path: &Path, modified_epoch: u32, text: &str) {
        let fp = full_path.to_string_lossy().into_owned();
        let fname = full_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let ext = full_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        let body: String = text.chars().take(12_000).collect();
        let existing_mod: Option<i64> = self
            .conn
            .query_row(
                "SELECT modified_epoch FROM doc_content_fts WHERE full_path = ?1 LIMIT 1",
                params![fp],
                |r| r.get(0),
            )
            .ok();
        if existing_mod == Some(modified_epoch as i64) {
            return;
        }
        let _ = self
            .conn
            .execute("DELETE FROM doc_content_fts WHERE full_path = ?1", params![fp]);
        let _ = self.conn.execute(
            "INSERT INTO doc_content_fts (full_path, file_name, ext, modified_epoch, content_snippet)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![fp, fname, ext, modified_epoch as i64, body],
        );
    }

    pub fn search_doc_content_fts(&self, query: &str, limit: usize) -> Vec<(PathBuf, String)> {
        let clean_terms: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.len() >= 2)
            .map(|t| format!("{}*", t.to_lowercase()))
            .collect();
        if clean_terms.is_empty() {
            return Vec::new();
        }
        let match_expr = clean_terms.join(" ");
        let mut out = Vec::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT full_path, snippet(doc_content_fts, 4, '[', ']', '...', 18)
             FROM doc_content_fts
             WHERE doc_content_fts MATCH ?1
             LIMIT ?2",
        ) {
            if let Ok(rows) = stmt.query_map(params![match_expr, limit as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for row in rows.flatten() {
                    let p = PathBuf::from(row.0);
                    if p.exists() {
                        out.push((p, row.1));
                    }
                }
            }
        }
        out
    }

    pub fn record_study_analytics(
        &self,
        study_date: &str,
        subject: &str,
        add_focused_secs: u32,
        add_blocked: u32,
        add_hydration: u32,
        add_namaz: u32,
    ) {
        let _ = self.conn.execute(
            "INSERT INTO study_subject_stats (study_date, subject, focused_secs, distractions_blocked, hydration_count, namaz_pauses)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(study_date, subject) DO UPDATE SET
               focused_secs = focused_secs + excluded.focused_secs,
               distractions_blocked = distractions_blocked + excluded.distractions_blocked,
               hydration_count = hydration_count + excluded.hydration_count,
               namaz_pauses = namaz_pauses + excluded.namaz_pauses",
            params![
                study_date,
                subject,
                add_focused_secs as i64,
                add_blocked as i64,
                add_hydration as i64,
                add_namaz as i64
            ],
        );
    }

    pub fn load_today_study_analytics(&self, study_date: &str) -> Vec<(String, u32, u32, u32, u32)> {
        let mut out = Vec::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT subject, focused_secs, distractions_blocked, hydration_count, namaz_pauses
             FROM study_subject_stats
             WHERE study_date = ?1
             ORDER BY focused_secs DESC",
        ) {
            if let Ok(rows) = stmt.query_map(params![study_date], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u32,
                    r.get::<_, i64>(2)? as u32,
                    r.get::<_, i64>(3)? as u32,
                    r.get::<_, i64>(4)? as u32,
                ))
            }) {
                for row in rows.flatten() {
                    out.push(row);
                }
            }
        }
        out
    }

    pub fn mark_namaz_completed(&self, date: &str, prayer_name: &str) {
        let now_str = Local::now().format("%H:%M:%S").to_string();
        let _ = self.conn.execute(
            "INSERT INTO namaz_status (date, prayer_name, completed_at, skipped_reason)
             VALUES (?1, ?2, ?3, '')
             ON CONFLICT(date, prayer_name) DO UPDATE SET
               completed_at = excluded.completed_at,
               skipped_reason = ''",
            params![date, prayer_name, now_str],
        );
    }

    pub fn mark_namaz_skipped(&self, date: &str, prayer_name: &str, reason: &str) {
        let _ = self.conn.execute(
            "INSERT INTO namaz_status (date, prayer_name, completed_at, skipped_reason)
             VALUES (?1, ?2, '', ?3)
             ON CONFLICT(date, prayer_name) DO UPDATE SET
               completed_at = '',
               skipped_reason = excluded.skipped_reason",
            params![date, prayer_name, reason],
        );
    }

    pub fn get_namaz_status(&self, date: &str, prayer_name: &str) -> Option<(String, String)> {
        self.conn
            .query_row(
                "SELECT completed_at, skipped_reason FROM namaz_status WHERE date = ?1 AND prayer_name = ?2",
                params![date, prayer_name],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .ok()
    }

    pub fn is_namaz_handled_today(&self, date: &str, prayer_name: &str) -> bool {
        if let Some((comp, skip)) = self.get_namaz_status(date, prayer_name) {
            !comp.trim().is_empty() || !skip.trim().is_empty()
        } else {
            false
        }
    }
}

fn clean_app_label(raw: &str) -> String {
    let base = Path::new(raw)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(raw)
        .trim()
        .to_lowercase();
    base.trim_end_matches(".exe").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bm25_vault_lookup() {
        let vault = ZstdKnowledgeVault {
            cards: ZstdKnowledgeVault::default_seed_cards(),
            vault_path: std::path::PathBuf::new(),
        };
        let hits = vault.lookup("doppler frequency sound");
        assert!(!hits.is_empty());
        assert_eq!(hits[0].id, "phy_doppler");
    }

    #[test]
    fn test_auto_alias_promotion_and_markov_mining() {
        let mem = MemoryStore::open(Path::new(":memory:")).unwrap();
        assert!(mem.record_auto_alias_candidate("gogle", "www.google.com").is_none());
        let promoted = mem.record_auto_alias_candidate("gogle", "www.google.com");
        assert!(promoted.is_some());
        assert_eq!(mem.lookup_correction("gogle").as_deref(), Some("www.google.com"));

        for _ in 0..3 {
            let _ = mem.record_foreground_switch(Some(("code.exe", 100)), "wt.exe", "Terminal");
            let _ = mem.record_foreground_switch(Some(("wt.exe", 105)), "code.exe", "VS Code");
        }
        let sug = mem.discover_workflow_suggestion();
        assert!(sug.is_some());
    }

    #[test]
    fn test_namaz_status_persistence() {
        let mem = MemoryStore::open(Path::new(":memory:")).unwrap();
        assert!(!mem.is_namaz_handled_today("2026-12-16", "Dhuhr"));
        mem.mark_namaz_completed("2026-12-16", "Dhuhr");
        assert!(mem.is_namaz_handled_today("2026-12-16", "Dhuhr"));
        let st = mem.get_namaz_status("2026-12-16", "Dhuhr").unwrap();
        assert!(!st.0.is_empty());

        mem.mark_namaz_skipped("2026-12-16", "Maghrib", "travel");
        assert!(mem.is_namaz_handled_today("2026-12-16", "Maghrib"));
    }
}
