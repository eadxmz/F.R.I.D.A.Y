use anyhow::{bail, Result};
use chrono::Local;
use std::path::{Path, PathBuf};

use crate::coach::ZstdKnowledgeVault;
use crate::media_fetch::{self, FetchedMediaImage};
use crate::ooxml_zip::ZipBuilder;
use crate::paths::AppPaths;
use crate::private_search;

const BANNED_BOILERPLATE: &[&str] = &[
    "formal laws, mechanisms, and key definitions governing",
    "trace state transitions sequentially",
    "verify definitions & si units before substitution",
    "primary parameters, units, and standard conditions",
    "primary governing laws & terminology",
    "step-by-step cause and sequence",
    "comprehensive local study & briefing deck",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocContext {
    Academic,
    Formal,
    Informal,
}

impl DocContext {
    pub fn label(self) -> &'static str {
        match self {
            Self::Academic => "Academic",
            Self::Formal => "Formal",
            Self::Informal => "Informal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocFormat {
    Docx,
    Pptx,
    Xlsx,
    Pdf,
}

#[derive(Debug, Clone)]
pub struct ResearchSection {
    pub heading: String,
    pub paragraphs: Vec<String>,
    pub bullets: Vec<String>,
    pub callout: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct TableSpec {
    pub caption: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<TableCell>>,
    pub number_formats: Vec<CellFmt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellFmt {
    Text,
    Int,
    Dec4,
    Dec2,
    #[allow(dead_code)]
    Pct1,
}

#[derive(Debug, Clone)]
pub enum TableCell {
    Text(String),
    Number(f64),
    Formula { expr: String, cached: f64 },
}

#[derive(Debug, Clone)]
pub struct ResearchBrief {
    pub title: String,
    #[allow(dead_code)]
    pub raw_topic: String,
    pub context: DocContext,
    pub subtitle: String,
    pub overview: String,
    pub sections: Vec<ResearchSection>,
    pub tables: Vec<TableSpec>,
    pub images: Vec<FetchedMediaImage>,
    pub references: Vec<String>,
    pub created_date: String,
}

pub fn assert_no_boilerplate(text: &str) -> Result<()> {
    let low = text.to_lowercase();
    for phrase in BANNED_BOILERPLATE {
        if low.contains(phrase) {
            bail!("Rejected forbidden boilerplate filler phrase '{}'", phrase);
        }
    }
    Ok(())
}

/// Detects Academic vs Formal vs Informal context cleanly, honoring explicit `--academic`, `--formal`, `--casual`.
pub fn detect_doc_context(prompt: &str) -> DocContext {
    let low = prompt.to_lowercase();
    if low.contains("--academic") {
        return DocContext::Academic;
    }
    if low.contains("--formal") {
        return DocContext::Formal;
    }
    if low.contains("--casual") || low.contains("--informal") {
        return DocContext::Informal;
    }

    let academic_kw = [
        "neet", "jee", "ncert", "physics", "chemistry", "biology", "math", "mathematics",
        "log", "logarithm", "calculus", "chapter", "notes", "lab report", "research paper",
        "assignment", "essay", "bibliography", "theorem", "derivation", "study guide", "thesis",
        "school", "college", "optics", "kinematics", "electrochemistry", "trigonometry", "botany",
        "zoology", "organic", "thermodynamics", "integral", "derivative", "equation",
    ];
    let formal_kw = [
        "business", "proposal", "report", "executive summary", "resume", "cv", "cover letter",
        "memo", "official letter", "invoice", "meeting minutes", "quarterly", "strategy",
        "pitch deck", "sop", "policy", "client", "application", "budget", "financial", "roi",
    ];
    let informal_kw = [
        "blog", "guide", "fun", "hobby", "gaming", "anime", "travel plan", "travel", "recipe",
        "personal list", "workout", "story", "casual", "summary for friend", "brainstorming",
        "playlist", "checklist", "weekend", "tips",
    ];

    let acad_score: usize = academic_kw.iter().filter(|k| low.contains(*k)).count();
    let form_score: usize = formal_kw.iter().filter(|k| low.contains(*k)).count();
    let info_score: usize = informal_kw.iter().filter(|k| low.contains(*k)).count();

    if acad_score >= form_score && acad_score > 0 && acad_score >= info_score {
        DocContext::Academic
    } else if form_score > info_score && form_score > 0 {
        DocContext::Formal
    } else if info_score > 0 {
        DocContext::Informal
    } else {
        DocContext::Formal
    }
}

pub fn clean_topic_prompt(raw: &str) -> String {
    let mut s = raw
        .replace("--academic", "")
        .replace("--formal", "")
        .replace("--casual", "")
        .replace("--informal", "")
        .trim()
        .to_string();
    let low = s.to_lowercase();
    for art in ["the ", "a ", "an "] {
        if low.starts_with(art) && s.len() > art.len() + 2 {
            s = s[art.len()..].trim().to_string();
            break;
        }
    }
    if low == "log" || low == "values of log" || low == "the values of log" || low == "value of log" {
        return "Values of Logarithms".into();
    }
    s
}

pub fn to_title_case(raw: &str) -> String {
    let minor = [
        "a", "an", "and", "as", "at", "but", "by", "for", "in", "nor", "of", "on", "or", "per",
        "the", "to", "vs", "via",
    ];
    let cleaned = clean_topic_prompt(raw);
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.is_empty() {
        return "Research Brief".into();
    }
    words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let lw = w.to_lowercase();
            let expanded = match lw.as_str() {
                "log" if i == words.len() - 1 => "Logarithms",
                _ => lw.as_str(),
            };
            if matches!(
                expanded,
                "neet" | "jee" | "ncert" | "dna" | "rna" | "atp" | "pcr" | "ai" | "cpu" | "gpu"
                    | "roi" | "sop" | "ph" | "si"
            ) {
                return expanded.to_uppercase();
            }
            if i > 0 && i + 1 < words.len() && minor.contains(&expanded) {
                return expanded.to_string();
            }
            let mut cs = expanded.chars();
            match cs.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + cs.as_str(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn slug_filename(title: &str) -> String {
    let mut s: String = title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c
            } else if c.is_whitespace() || c == '-' {
                '_'
            } else {
                '_'
            }
        })
        .collect();
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    let clean = s.trim_matches('_').chars().take(48).collect::<String>();
    if clean.is_empty() {
        "Document".into()
    } else {
        clean
    }
}

pub fn exports_root_dir(paths: &AppPaths) -> PathBuf {
    if let Ok(up) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(up).join("Documents").join("FRIDAY_Exports");
        if std::fs::create_dir_all(&p).is_ok() {
            return p;
        }
    }
    let fallback = paths.data_dir.join("FRIDAY_Exports");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

/// 4-Stage Content-First Research & Computation Pipeline:
/// 1) Local Computation + Zstd/BM25 Vault
/// 2) Live RAM-only Wikipedia Sections + Web Research (DuckDuckGo / Readability / TextRank)
/// 3) Quantitative Plotter + Wikimedia/Openverse Web Images
/// 4) Structured OOXML assembly
pub fn build_research_brief(
    raw_prompt: &str,
    vault: Option<&ZstdKnowledgeVault>,
    enable_web: bool,
    enable_images: bool,
    on_progress: &(dyn Fn(f32, String) + Send + Sync),
) -> Result<ResearchBrief> {
    let context = detect_doc_context(raw_prompt);
    let title = to_title_case(raw_prompt);
    let topic_clean = clean_topic_prompt(raw_prompt);
    let today = Local::now().format("%B %d, %Y").to_string();

    on_progress(0.15, format!("Stage 1: Computing local STEM/vault facts for '{}'...", title));

    let mut sections: Vec<ResearchSection> = Vec::new();
    let mut tables: Vec<TableSpec> = Vec::new();
    let mut images: Vec<FetchedMediaImage> = Vec::new();
    let mut references: Vec<String> = Vec::new();
    let mut overview = String::new();

    // Stage 1A: Exact local computational synthesizers (e.g. logarithms, trigonometry, physics tables)
    if let Some(comp) = try_synthesize_computed_topic(&topic_clean, &title) {
        overview = comp.overview;
        sections.extend(comp.sections);
        tables.extend(comp.tables);
        if enable_images {
            images.extend(comp.charts);
        }
        references.extend(comp.references);
    }

    // Stage 1B: Offline Zstd + BM25 Vault extraction
    if let Some(v) = vault {
        let hits = v.lookup(&topic_clean);
        if !hits.is_empty() {
            let mut bullets = Vec::new();
            let mut seen_ids = std::collections::HashSet::new();
            for c in hits.into_iter().take(4) {
                if seen_ids.insert(c.id.clone()) {
                    bullets.push(format!("{} ({}): {}", c.topic, c.subject, c.answer));
                }
            }
            if !bullets.is_empty() {
                if overview.is_empty() {
                    overview = format!(
                        "{} — compiled from F.R.I.D.A.Y.'s verified local reference vault and computational engine.",
                        title
                    );
                }
                sections.push(ResearchSection {
                    heading: "Verified Reference Concepts & Formulas".into(),
                    paragraphs: Vec::new(),
                    bullets,
                    callout: None,
                });
                references.push("NCERT & Standard Reference Notes (F.R.I.D.A.Y. Local Vault)".into());
            }
        }
    }

    // Stage 2: Live Multi-Source Web Research (RAM-only, zero cookies, zero history)
    if enable_web && (sections.is_empty() || !is_pure_numeric_complete(&topic_clean)) {
        on_progress(0.40, format!("Stage 2: Researching '{}' via Wikipedia & private search...", title));
        if let Ok(wiki) = private_search::fetch_wikipedia_topic_detail(&topic_clean) {
            if overview.is_empty() && !wiki.lead.is_empty() {
                overview = shorten_sentences(&wiki.lead, 4);
            }
            references.push(format!("Wikipedia — {} ({})", wiki.title, wiki.url));
            for (h, body) in wiki.sections.into_iter().take(4) {
                let sents = private_search::extractive_summarize_textrank(&body, &topic_clean, 4);
                let para = if sents.is_empty() {
                    shorten_sentences(&body, 3)
                } else {
                    sents.join(" ")
                };
                if para.split_whitespace().count() >= 10 {
                    sections.push(ResearchSection {
                        heading: h,
                        paragraphs: vec![para],
                        bullets: Vec::new(),
                        callout: None,
                    });
                }
            }
        }

        if sections.len() < 2 {
            if let Ok(rep) = private_search::search_ephemeral(&topic_clean, None) {
                if overview.is_empty() && !rep.summary.is_empty() {
                    overview = rep.summary.clone();
                }
                if !rep.key_points.is_empty() {
                    sections.push(ResearchSection {
                        heading: "Researched Findings & Key Details".into(),
                        paragraphs: Vec::new(),
                        bullets: rep.key_points.clone(),
                        callout: None,
                    });
                }
                for hit in rep.hits.iter().take(4) {
                    if !hit.url.is_empty() {
                        references.push(format!("{} ({})", hit.title, hit.url));
                    }
                }
            }
        }
    }

    // Ensure non-empty real synthesis (zero fake boilerplate!)
    if sections.is_empty() && overview.is_empty() {
        bail!(
            "Could not synthesize concrete researched content for '{}' (no offline match and web unreachable)",
            title
        );
    }
    if overview.is_empty() {
        overview = format!(
            "Evidence-backed {} brief on {} covering computed data, definitions, and reference formulas.",
            context.label().to_lowercase(),
            title
        );
    }

    // Ensure tabular data exists for structured reports or Excel sheets
    if tables.is_empty() && !sections.is_empty() {
        let rows: Vec<Vec<TableCell>> = sections
            .iter()
            .take(5)
            .map(|s| {
                let highlight = s
                    .paragraphs
                    .first()
                    .or_else(|| s.bullets.first())
                    .cloned()
                    .unwrap_or_default();
                let short: String = highlight.chars().take(120).collect();
                vec![TableCell::Text(s.heading.clone()), TableCell::Text(short)]
            })
            .collect();
        if !rows.is_empty() {
            tables.push(TableSpec {
                caption: format!("Summary Overview — {}", title),
                headers: vec!["Topic Area".into(), "Key Factual Highlight".into()],
                rows,
                number_formats: vec![CellFmt::Text, CellFmt::Text],
            });
        }
    }

    // Stage 3: Automatic Web Image Discovery (Wikimedia Commons / Openverse) if needed
    if enable_images && images.len() < 2 {
        on_progress(0.68, format!("Stage 3: Discovering high-resolution visuals for '{}'...", title));
        let need = 2 - images.len();
        let fetched = media_fetch::fetch_topic_images(&topic_clean, need);
        for img in &fetched {
            if !img.source_url.is_empty() {
                references.push(format!("Image: {} — {} ({})", img.title, img.source_name, img.source_url));
            }
        }
        images.extend(fetched);
    }

    let subtitle = match context {
        DocContext::Academic => format!("Academic Reference & Derivation Brief  |  {}", today),
        DocContext::Formal => format!("Structured Brief  |  Prepared by F.R.I.D.A.Y.  |  {}", today),
        DocContext::Informal => format!("Quick Visual Guide  |  {}", today),
    };

    let brief = ResearchBrief {
        title,
        raw_topic: topic_clean,
        context,
        subtitle,
        overview,
        sections,
        tables,
        images,
        references,
        created_date: today,
    };

    validate_brief_content(&brief)?;
    on_progress(0.85, "Stage 4: Assembling context-formatted artifact...".into());
    Ok(brief)
}

fn validate_brief_content(brief: &ResearchBrief) -> Result<()> {
    assert_no_boilerplate(&brief.title)?;
    assert_no_boilerplate(&brief.overview)?;
    for s in &brief.sections {
        assert_no_boilerplate(&s.heading)?;
        for p in &s.paragraphs {
            assert_no_boilerplate(p)?;
        }
        for b in &s.bullets {
            assert_no_boilerplate(b)?;
        }
    }
    for t in &brief.tables {
        for row in &t.rows {
            for cell in row {
                if let TableCell::Text(txt) = cell {
                    assert_no_boilerplate(txt)?;
                }
            }
        }
    }
    Ok(())
}

fn is_pure_numeric_complete(topic: &str) -> bool {
    let low = topic.to_lowercase();
    low.contains("log") && (low.contains("value") || low.contains("table") || low == "logarithm" || low == "logarithms")
}

struct ComputedSynthesis {
    overview: String,
    sections: Vec<ResearchSection>,
    tables: Vec<TableSpec>,
    charts: Vec<FetchedMediaImage>,
    references: Vec<String>,
}

fn try_synthesize_computed_topic(topic: &str, title: &str) -> Option<ComputedSynthesis> {
    let low = topic.to_lowercase();

    // 1. Logarithms ("the values of log", "logarithms", "antilog")
    if low.contains("logarithm") || low.split_whitespace().any(|w| w == "log" || w == "ln" || w == "antilog") {
        let mut rows = Vec::new();
        for x in 1..=20 {
            let xf = x as f64;
            let row_idx = x + 1;
            rows.push(vec![
                TableCell::Number(xf),
                TableCell::Formula { expr: format!("LOG10(A{})", row_idx), cached: xf.log10() },
                TableCell::Formula { expr: format!("LN(A{})", row_idx), cached: xf.ln() },
                TableCell::Formula { expr: format!("LOG(A{},2)", row_idx), cached: xf.log2() },
                TableCell::Formula { expr: format!("POWER(10,B{})", row_idx), cached: xf },
            ]);
        }

        let log_table = TableSpec {
            caption: "Computed Common (log₁₀), Natural (ln), and Binary (log₂) Logarithm Values for x = 1 to 20".into(),
            headers: vec![
                "x".into(),
                "log₁₀(x)".into(),
                "ln(x)".into(),
                "log₂(x)".into(),
                "10^(log₁₀ x)".into(),
            ],
            rows,
            number_formats: vec![CellFmt::Int, CellFmt::Dec4, CellFmt::Dec4, CellFmt::Dec4, CellFmt::Dec2],
        };

        let key_primes_table = TableSpec {
            caption: "Essential Prime Logarithms & Scientific Constants for Fast Exam Mental Math".into(),
            headers: vec!["Expression".into(), "Exact Value (4 d.p.)".into(), "Exam & Chemistry Usage".into()],
            rows: vec![
                vec![TableCell::Text("log₁₀(2)".into()), TableCell::Number(0.3010), TableCell::Text("log₁₀(4) = 2×0.3010 = 0.6021; log₁₀(8) = 0.9031; log₁₀(5) = 1 − 0.3010 = 0.6990".into())],
                vec![TableCell::Text("log₁₀(3)".into()), TableCell::Number(0.4771), TableCell::Text("log₁₀(6) = 0.3010 + 0.4771 = 0.7782; log₁₀(9) = 2×0.4771 = 0.9542".into())],
                vec![TableCell::Text("log₁₀(7)".into()), TableCell::Number(0.8451), TableCell::Text("Used alongside log₁₀(2,3,5) to approximate almost any two-digit mantissa".into())],
                vec![TableCell::Text("ln(10) = logₑ(10)".into()), TableCell::Number(2.3026), TableCell::Text("Conversion factor: ln(x) = 2.303 × log₁₀(x) (Nernst 2.303RT/F = 0.0591 V at 298 K)".into())],
                vec![TableCell::Text("log₁₀(e)".into()), TableCell::Number(0.4343), TableCell::Text("log₁₀(e) = 1 / ln(10); arises when differentiating d/dx[log₁₀(x)] = 0.4343 / x".into())],
            ],
            number_formats: vec![CellFmt::Text, CellFmt::Dec4, CellFmt::Text],
        };

        let sections = vec![
            ResearchSection {
                heading: "1. Fundamental Definition & Core Logarithm Laws".into(),
                paragraphs: vec![
                    "For base b > 0 (b ≠ 1) and positive argument x > 0, y = log_b(x) is the unique exponent satisfying b^y = x. Common logarithms use base 10 (log₁₀), while natural logarithms use Euler's number e ≈ 2.71828 (ln x).".into(),
                ],
                bullets: vec![
                    "Product Law: log_b(M × N) = log_b(M) + log_b(N)".into(),
                    "Quotient Law: log_b(M / N) = log_b(M) − log_b(N)".into(),
                    "Power Law: log_b(M^k) = k × log_b(M), hence log₁₀(10^n) = n".into(),
                    "Change of Base: log_b(a) = log₁₀(a) / log₁₀(b) = ln(a) / ln(b)".into(),
                    "Identity & Zero: log_b(1) = 0, log_b(b) = 1, and b^(log_b x) = x (x > 0)".into(),
                ],
                callout: Some((
                    "Key Exam Rule — Characteristic & Mantissa".into(),
                    "Any common logarithm splits into an integer characteristic and positive fractional mantissa [0, 1): log₁₀(N × 10^k) = k + log₁₀(N). For N = 600 = 6 × 10², characteristic = 2 and mantissa = log₁₀(6) = 0.7782 -> 2.7782.".into(),
                )),
            },
            ResearchSection {
                heading: "2. Step-by-Step Worked NEET / JEE Examples".into(),
                paragraphs: Vec::new(),
                bullets: vec![
                    "Example 1 (Composite Decomposition): log₁₀(72) = log₁₀(2³ × 3²) = 3(0.3010) + 2(0.4771) = 0.9030 + 0.9542 = 1.8572.".into(),
                    "Example 2 (Chemistry pH): For [H⁺] = 2 × 10⁻⁴ M, pH = −log₁₀(2 × 10⁻⁴) = 4 − log₁₀(2) = 4 − 0.3010 = 3.699.".into(),
                    "Example 3 (Antilog Evaluation): antilog(−2.3010) = 10^(−3 + 0.6990) = 5 × 10⁻³ = 0.005 (shift decimal using integer characteristic −3).".into(),
                    "Example 4 (Calculus): d/dx[ln(x)] = 1/x, whereas d/dx[log₁₀(x)] = 1 / (x · ln 10) ≈ 0.4343 / x.".into(),
                ],
                callout: None,
            },
        ];

        let mut charts = Vec::new();
        if let Ok(ch) = media_fetch::generate_logarithm_chart_png() {
            charts.push(ch);
        }

        return Some(ComputedSynthesis {
            overview: format!(
                "{} provides exact computed base-10 (log₁₀), natural (ln), and base-2 (log₂) tables for integers 1 through 20, prime logarithm rules, characteristic-mantissa notation, and worked numerical derivations.",
                title
            ),
            sections,
            tables: vec![key_primes_table, log_table],
            charts,
            references: vec![
                "Exact IEEE-754 double-precision computation via F.R.I.D.A.Y. Rust Math Engine".into(),
                "NCERT Class 11–12 Physics, Chemistry (Equilibrium/Electrochemistry) & Mathematics Logarithm Appendix".into(),
            ],
        });
    }

    // 2. Trigonometry standard angles
    if low.contains("trigonometr") || low.contains("sin") && low.contains("cos") {
        let angles = [0.0f64, 30.0, 37.0, 45.0, 53.0, 60.0, 90.0, 120.0, 180.0];
        let mut rows = Vec::new();
        for (i, deg) in angles.iter().enumerate() {
            let r = deg.to_radians();
            let row_idx = i + 2;
            rows.push(vec![
                TableCell::Number(*deg),
                TableCell::Formula { expr: format!("RADIANS(A{})", row_idx), cached: r },
                TableCell::Formula { expr: format!("SIN(RADIANS(A{}))", row_idx), cached: r.sin() },
                TableCell::Formula { expr: format!("COS(RADIANS(A{}))", row_idx), cached: r.cos() },
                TableCell::Text(if (*deg - 90.0).abs() < 0.01 { "Undefined".into() } else { format!("{:.4}", r.tan()) }),
            ]);
        }
        return Some(ComputedSynthesis {
            overview: format!("{} summarizes exact trigonometric values for standard and 3-4-5 physics angles (37°, 53°), identities, and calculus relations.", title),
            sections: vec![ResearchSection {
                heading: "Core Identities & NEET Physics Angles (37° / 53°)".into(),
                paragraphs: vec!["sin²θ + cos²θ = 1, 1 + tan²θ = sec²θ, sin(2θ) = 2 sinθ cosθ, cos(2θ) = cos²θ − sin²θ.".into()],
                bullets: vec![
                    "3-4-5 Right Triangle: sin(37°) ≈ 3/5 = 0.60, cos(37°) ≈ 4/5 = 0.80, sin(53°) ≈ 4/5 = 0.80.".into(),
                    "Small-angle approximation (θ in radians ≪ 1): sinθ ≈ θ, tanθ ≈ θ, cosθ ≈ 1 − θ²/2.".into(),
                ],
                callout: None,
            }],
            tables: vec![TableSpec {
                caption: "Standard Trigonometric Ratios (0° to 180°)".into(),
                headers: vec!["Angle (deg)".into(), "Radians".into(), "sin(θ)".into(), "cos(θ)".into(), "tan(θ)".into()],
                rows,
                number_formats: vec![CellFmt::Dec2, CellFmt::Dec4, CellFmt::Dec4, CellFmt::Dec4, CellFmt::Text],
            }],
            charts: Vec::new(),
            references: vec!["F.R.I.D.A.Y. Local Math Engine".into()],
        });
    }

    None
}

fn shorten_sentences(text: &str, max_sentences: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for part in text.split_inclusive(". ") {
        out.push_str(part);
        count += 1;
        if count >= max_sentences || out.len() > 620 {
            break;
        }
    }
    if out.trim().is_empty() {
        text.chars().take(500).collect()
    } else {
        out.trim().to_string()
    }
}

// ---------------- Context Formatting Typography Specs ----------------

struct DocStyle {
    margin_tb_twips: u32,
    margin_lr_twips: u32,
    body_font: &'static str,
    head_font: &'static str,
    body_sz_hp: u32,  // half-points (11.5pt = 23)
    title_sz_hp: u32, // half-points (18pt = 36)
    h1_sz_hp: u32,    // half-points (14pt = 28)
    h2_sz_hp: u32,    // half-points (12.5pt = 25)
    body_color: &'static str,
    accent_color: &'static str,
    line_240: u32, // 240 = 1.0x, 276 = 1.15x, 300 = 1.25x, 360 = 1.5x
    para_after_twips: u32,
    tbl_hdr_bg: &'static str,
    tbl_hdr_fg: &'static str,
    tbl_zebra_bg: &'static str,
    tbl_border_hex: &'static str,
    booktabs_only: bool,
    callout_bg: &'static str,
    callout_bar: &'static str,
}

fn style_for(ctx: DocContext, compact_table_doc: bool) -> DocStyle {
    match ctx {
        DocContext::Academic => DocStyle {
            margin_tb_twips: 1440, // 1.0 in
            margin_lr_twips: 1440,
            body_font: "Times New Roman",
            head_font: "Georgia",
            body_sz_hp: 23,  // 11.5 pt
            title_sz_hp: 36, // 18 pt
            h1_sz_hp: 28,    // 14 pt
            h2_sz_hp: 25,    // 12.5 pt
            body_color: "1A1A1A",
            accent_color: "0F2942",
            line_240: if compact_table_doc { 276 } else { 360 }, // 1.15x compact vs 1.5x standard
            para_after_twips: 120, // 6 pt
            tbl_hdr_bg: "F1F5F9",
            tbl_hdr_fg: "0F2942",
            tbl_zebra_bg: "FFFFFF",
            tbl_border_hex: "334155",
            booktabs_only: true,
            callout_bg: "F8FAFC",
            callout_bar: "1E3A8A",
        },
        DocContext::Formal => DocStyle {
            margin_tb_twips: 1440, // 1.0 in
            margin_lr_twips: 1224, // 0.85 in
            body_font: "Calibri",
            head_font: "Segoe UI",
            body_sz_hp: 22,  // 11 pt
            title_sz_hp: 44, // 22 pt
            h1_sz_hp: 28,    // 14 pt
            h2_sz_hp: 24,    // 12 pt
            body_color: "1F2937",
            accent_color: "0B3954",
            line_240: 276, // 1.15x
            para_after_twips: 140, // 7 pt
            tbl_hdr_bg: "0B3954",
            tbl_hdr_fg: "FFFFFF",
            tbl_zebra_bg: "F8FAFC",
            tbl_border_hex: "CBD5E1",
            booktabs_only: false,
            callout_bg: "F1F5F9",
            callout_bar: "0B3954",
        },
        DocContext::Informal => DocStyle {
            margin_tb_twips: 1152, // 0.8 in
            margin_lr_twips: 1152,
            body_font: "Segoe UI",
            head_font: "Segoe UI",
            body_sz_hp: 22,  // 11 pt
            title_sz_hp: 48, // 24 pt
            h1_sz_hp: 30,    // 15 pt
            h2_sz_hp: 25,    // 12.5 pt
            body_color: "262626",
            accent_color: "2563EB",
            line_240: 300, // 1.25x
            para_after_twips: 160, // 8 pt
            tbl_hdr_bg: "EFF6FF",
            tbl_hdr_fg: "1E40AF",
            tbl_zebra_bg: "F8FAFC",
            tbl_border_hex: "E2E8F0",
            booktabs_only: false,
            callout_bg: "EFF6FF",
            callout_bar: "2563EB",
        },
    }
}

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

// ---------------- Native OOXML .docx Builder ----------------

pub fn build_docx_bytes(brief: &ResearchBrief) -> Result<Vec<u8>> {
    validate_brief_content(brief)?;
    let st = style_for(brief.context, !brief.tables.is_empty());
    let mut zip = ZipBuilder::new();

    zip.add_text(
        "[Content_Types].xml",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
</Types>"#,
    );

    zip.add_text(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
    );

    let mut doc_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rIdHdr1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rIdFtr1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
"#,
    );

    let mut image_rids = Vec::new();
    for (idx, img) in brief.images.iter().enumerate() {
        let rid = format!("rIdImg{}", idx + 1);
        let target = format!("media/image{}.png", idx + 1);
        zip.add_bytes(&format!("word/{}", target), &img.png_bytes, false);
        doc_rels.push_str(&format!(
            "  <Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"{}\"/>\n",
            rid, target
        ));
        image_rids.push(rid);
    }
    doc_rels.push_str("</Relationships>");
    zip.add_text("word/_rels/document.xml.rels", &doc_rels);

    // Header & Footer respecting exact Section 2 specs
    let hdr_xml = match brief.context {
        DocContext::Academic => format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{0}" w:hAnsi="{0}"/><w:color w:val="64748B"/><w:sz w:val="18"/></w:rPr><w:t>{1}</w:t></w:r></w:p></w:hdr>"#,
            st.body_font,
            xml_esc(&brief.title)
        ),
        DocContext::Formal => format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:pBdr><w:bottom w:val="single" w:sz="4" w:space="4" w:color="CBD5E1"/></w:pBdr></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{0}" w:hAnsi="{0}"/><w:color w:val="475569"/><w:sz w:val="18"/></w:rPr><w:t>{1}  |  {2}</w:t></w:r></w:p></w:hdr>"#,
            st.body_font,
            xml_esc(&brief.title),
            xml_esc(&brief.created_date)
        ),
        DocContext::Informal => r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p/></w:hdr>"#.to_string(),
    };
    zip.add_text("word/header1.xml", &hdr_xml);

    let ftr_align = match brief.context {
        DocContext::Academic => "center",
        DocContext::Formal => "right",
        DocContext::Informal => "center",
    };
    let ftr_prefix = if brief.context == DocContext::Formal {
        format!("Prepared by F.R.I.D.A.Y.  |  Page ")
    } else {
        "Page ".to_string()
    };
    let ftr_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:jc w:val="{0}"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{1}" w:hAnsi="{1}"/><w:color w:val="64748B"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">{2}</w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:rPr><w:rFonts w:ascii="{1}" w:hAnsi="{1}"/><w:color w:val="64748B"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve"> of </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> NUMPAGES </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:ftr>"#,
        ftr_align, st.body_font, ftr_prefix
    );
    zip.add_text("word/footer1.xml", &ftr_xml);

    zip.add_text(
        "word/styles.xml",
        &format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:color w:val="{bc}"/><w:sz w:val="{bs}"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="{pa}" w:line="{ln}" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults>
</w:styles>"#,
            bf = st.body_font,
            bc = st.body_color,
            bs = st.body_sz_hp,
            pa = st.para_after_twips,
            ln = st.line_240
        ),
    );

    let mut body = String::new();
    // Title
    body.push_str(&format!(
        r#"<w:p><w:pPr><w:spacing w:after="60"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{hf}" w:hAnsi="{hf}"/><w:b/><w:color w:val="{ac}"/><w:sz w:val="{ts}"/></w:rPr><w:t>{t}</w:t></w:r></w:p>"#,
        hf = st.head_font,
        ac = st.accent_color,
        ts = st.title_sz_hp,
        t = xml_esc(&brief.title)
    ));
    // Subtitle
    body.push_str(&format!(
        r#"<w:p><w:pPr><w:spacing w:after="160"/><w:pBdr><w:bottom w:val="single" w:sz="8" w:space="6" w:color="{ac}"/></w:pBdr></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:color w:val="64748B"/><w:sz w:val="20"/></w:rPr><w:t>{sub}</w:t></w:r></w:p>"#,
        ac = st.accent_color,
        bf = st.body_font,
        sub = xml_esc(&brief.subtitle)
    ));

    // Executive Overview Callout Box
    body.push_str(&render_docx_callout(&st, "Overview", &brief.overview));

    // Sections
    for sec in &brief.sections {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:spacing w:before="200" w:after="80"/><w:keepNext/>{bdr}</w:pPr><w:r><w:rPr><w:rFonts w:ascii="{hf}" w:hAnsi="{hf}"/><w:b/><w:color w:val="{ac}"/><w:sz w:val="{hs}"/></w:rPr><w:t>{h}</w:t></w:r></w:p>"#,
            bdr = if brief.context == DocContext::Formal {
                format!("<w:pBdr><w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"3\" w:color=\"{}\"/></w:pBdr>", st.tbl_border_hex)
            } else {
                String::new()
            },
            hf = st.head_font,
            ac = st.accent_color,
            hs = st.h1_sz_hp,
            h = xml_esc(&sec.heading)
        ));
        for p in &sec.paragraphs {
            body.push_str(&render_docx_para(&st, p));
        }
        for b in &sec.bullets {
            body.push_str(&render_docx_bullet(&st, b));
        }
        if let Some((ct, cb)) = &sec.callout {
            body.push_str(&render_docx_callout(&st, ct, cb));
        }
    }

    // Embedded Visual Figures
    for (idx, img) in brief.images.iter().enumerate() {
        let rid = &image_rids[idx];
        let max_emu_w: u64 = 5_400_000; // ~5.9 inches
        let w_emu = max_emu_w.min((img.width as u64) * 9_525).max(1_800_000);
        let h_emu = ((w_emu as f64) * (img.height as f64 / img.width.max(1) as f64)).round() as u64;
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:jc w:val="center"/><w:spacing w:before="140" w:after="60"/></w:pPr><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="Figure {id}"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:nvPicPr><pic:cNvPr id="{id}" name="img{id}.png"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rid}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
            cx = w_emu,
            cy = h_emu,
            id = idx + 1,
            rid = rid
        ));
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:jc w:val="center"/><w:spacing w:after="160"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:i/><w:color w:val="475569"/><w:sz w:val="19"/></w:rPr><w:t>{cap}</w:t></w:r></w:p>"#,
            bf = st.body_font,
            cap = xml_esc(&img.caption)
        ));
    }

    // Structured Data Tables (Booktabs / Corporate Zebra / Card style)
    for tbl in &brief.tables {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:spacing w:before="180" w:after="60"/><w:keepNext/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{hf}" w:hAnsi="{hf}"/><w:b/><w:color w:val="{ac}"/><w:sz w:val="{h2}"/></w:rPr><w:t>{cap}</w:t></w:r></w:p>"#,
            hf = st.head_font,
            ac = st.accent_color,
            h2 = st.h2_sz_hp,
            cap = xml_esc(&tbl.caption)
        ));
        body.push_str(&render_docx_table(&st, tbl));
    }

    // References
    if !brief.references.is_empty() {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:spacing w:before="200" w:after="60"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{hf}" w:hAnsi="{hf}"/><w:b/><w:color w:val="{ac}"/><w:sz w:val="{hs}"/></w:rPr><w:t>References &amp; Data Sources</w:t></w:r></w:p>"#,
            hf = st.head_font,
            ac = st.accent_color,
            hs = st.h2_sz_hp
        ));
        for r in &brief.references {
            body.push_str(&render_docx_bullet(&st, r));
        }
    }

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    {body}
    <w:sectPr>
      <w:headerReference w:type="default" r:id="rIdHdr1"/>
      <w:footerReference w:type="default" r:id="rIdFtr1"/>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="{mt}" w:right="{mlr}" w:bottom="{mt}" w:left="{mlr}" w:header="720" w:footer="720"/>
    </w:sectPr>
  </w:body>
</w:document>"#,
        body = body,
        mt = st.margin_tb_twips,
        mlr = st.margin_lr_twips
    );
    zip.add_text("word/document.xml", &document_xml);
    zip.finish_bytes()
}

fn render_docx_para(st: &DocStyle, text: &str) -> String {
    format!(
        r#"<w:p><w:pPr><w:spacing w:after="{pa}" w:line="{ln}" w:lineRule="auto"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:color w:val="{bc}"/><w:sz w:val="{bs}"/></w:rPr><w:t>{t}</w:t></w:r></w:p>"#,
        pa = st.para_after_twips,
        ln = st.line_240,
        bf = st.body_font,
        bc = st.body_color,
        bs = st.body_sz_hp,
        t = xml_esc(text)
    )
}

fn render_docx_bullet(st: &DocStyle, text: &str) -> String {
    let lead_bold = text.split_once(':').map(|(k, v)| (k.trim(), v.trim()));
    let runs = if let Some((k, v)) = lead_bold {
        if k.len() <= 48 {
            format!(
                r#"<w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:b/><w:color w:val="{ac}"/><w:sz w:val="{bs}"/></w:rPr><w:t xml:space="preserve">•  {k}: </w:t></w:r><w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:color w:val="{bc}"/><w:sz w:val="{bs}"/></w:rPr><w:t>{v}</w:t></w:r>"#,
                bf = st.body_font,
                ac = st.accent_color,
                bc = st.body_color,
                bs = st.body_sz_hp,
                k = xml_esc(k),
                v = xml_esc(v)
            )
        } else {
            format!(
                r#"<w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:color w:val="{bc}"/><w:sz w:val="{bs}"/></w:rPr><w:t xml:space="preserve">•  {t}</w:t></w:r>"#,
                bf = st.body_font,
                bc = st.body_color,
                bs = st.body_sz_hp,
                t = xml_esc(text)
            )
        }
    } else {
        format!(
            r#"<w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:color w:val="{bc}"/><w:sz w:val="{bs}"/></w:rPr><w:t xml:space="preserve">•  {t}</w:t></w:r>"#,
            bf = st.body_font,
            bc = st.body_color,
            bs = st.body_sz_hp,
            t = xml_esc(text)
        )
    };
    format!(
        r#"<w:p><w:pPr><w:ind w:left="360" w:hanging="220"/><w:spacing w:after="80" w:line="{}" w:lineRule="auto"/></w:pPr>{}</w:p>"#,
        st.line_240, runs
    )
}

fn render_docx_callout(st: &DocStyle, heading: &str, body: &str) -> String {
    format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/><w:tblBorders><w:left w:val="single" w:sz="24" w:space="0" w:color="{bar}"/><w:top w:val="none"/><w:right w:val="none"/><w:bottom w:val="none"/></w:tblBorders><w:tblCellMar><w:top w:w="110" w:type="dxa"/><w:bottom w:w="110" w:type="dxa"/><w:left w:w="180" w:type="dxa"/><w:right w:w="140" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tr><w:tc><w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="{bg}"/></w:tcPr><w:p><w:pPr><w:spacing w:after="40"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{hf}" w:hAnsi="{hf}"/><w:b/><w:color w:val="{bar}"/><w:sz w:val="22"/></w:rPr><w:t>{h}</w:t></w:r></w:p><w:p><w:pPr><w:spacing w:after="20" w:line="{ln}" w:lineRule="auto"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:color w:val="{bc}"/><w:sz w:val="21"/></w:rPr><w:t>{b}</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        bar = st.callout_bar,
        bg = st.callout_bg,
        hf = st.head_font,
        bf = st.body_font,
        bc = st.body_color,
        ln = st.line_240,
        h = xml_esc(heading),
        b = xml_esc(body)
    )
}

fn render_docx_table(st: &DocStyle, tbl: &TableSpec) -> String {
    let borders = if st.booktabs_only {
        format!(
            r#"<w:tblBorders><w:top w:val="single" w:sz="12" w:space="0" w:color="{0}"/><w:bottom w:val="single" w:sz="12" w:space="0" w:color="{0}"/><w:left w:val="none"/><w:right w:val="none"/><w:insideV w:val="none"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="E2E8F0"/></w:tblBorders>"#,
            st.tbl_border_hex
        )
    } else {
        format!(
            r#"<w:tblBorders><w:top w:val="single" w:sz="6" w:space="0" w:color="{0}"/><w:bottom w:val="single" w:sz="6" w:space="0" w:color="{0}"/><w:left w:val="single" w:sz="4" w:space="0" w:color="{0}"/><w:right w:val="single" w:sz="4" w:space="0" w:color="{0}"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="{0}"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="{0}"/></w:tblBorders>"#,
            st.tbl_border_hex
        )
    };

    let mut out = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/>{borders}<w:tblCellMar><w:top w:w="80" w:type="dxa"/><w:bottom w:w="80" w:type="dxa"/><w:left w:w="120" w:type="dxa"/><w:right w:w="120" w:type="dxa"/></w:tblCellMar></w:tblPr>"#
    );

    // Header row
    out.push_str("<w:tr><w:trPr><w:tblHeader/></w:trPr>");
    for h in &tbl.headers {
        let cell_bdr = if st.booktabs_only {
            format!("<w:tcBorders><w:bottom w:val=\"single\" w:sz=\"8\" w:space=\"0\" w:color=\"{}\"/></w:tcBorders>", st.tbl_border_hex)
        } else {
            String::new()
        };
        out.push_str(&format!(
            r#"<w:tc><w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="{bg}"/>{cb}</w:tcPr><w:p><w:pPr><w:spacing w:after="20"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{hf}" w:hAnsi="{hf}"/><w:b/><w:color w:val="{fg}"/><w:sz w:val="20"/></w:rPr><w:t>{txt}</w:t></w:r></w:p></w:tc>"#,
            bg = st.tbl_hdr_bg,
            cb = cell_bdr,
            hf = st.head_font,
            fg = st.tbl_hdr_fg,
            txt = xml_esc(h)
        ));
    }
    out.push_str("</w:tr>");

    for (r_idx, row) in tbl.rows.iter().enumerate() {
        let bg = if r_idx % 2 == 1 { st.tbl_zebra_bg } else { "FFFFFF" };
        out.push_str("<w:tr>");
        for (c_idx, cell) in row.iter().enumerate() {
            let fmt = tbl.number_formats.get(c_idx).copied().unwrap_or(CellFmt::Text);
            let txt = format_cell_display(cell, fmt);
            out.push_str(&format!(
                r#"<w:tc><w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="{bg}"/></w:tcPr><w:p><w:pPr><w:spacing w:after="10"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{bf}" w:hAnsi="{bf}"/><w:color w:val="{bc}"/><w:sz w:val="20"/></w:rPr><w:t>{txt}</w:t></w:r></w:p></w:tc>"#,
                bg = bg,
                bf = st.body_font,
                bc = st.body_color,
                txt = xml_esc(&txt)
            ));
        }
        out.push_str("</w:tr>");
    }
    out.push_str("</w:tbl>");
    out
}

fn format_cell_display(cell: &TableCell, fmt: CellFmt) -> String {
    match cell {
        TableCell::Text(s) => s.clone(),
        TableCell::Number(n) | TableCell::Formula { cached: n, .. } => match fmt {
            CellFmt::Int => format!("{}", n.round() as i64),
            CellFmt::Dec4 => format!("{:.4}", n),
            CellFmt::Dec2 => format!("{:.2}", n),
            CellFmt::Pct1 => format!("{:.1}%", n * 100.0),
            CellFmt::Text => format!("{:.4}", n),
        },
    }
}

// ---------------- Native 16:9 OOXML .pptx Builder ----------------

struct SlideModel {
    title: String,
    bullets: Vec<String>,
    image_idx: Option<usize>,
    table: Option<TableSpec>,
    is_hero: bool,
}

pub fn build_pptx_bytes(brief: &ResearchBrief) -> Result<Vec<u8>> {
    validate_brief_content(brief)?;
    let (bg_hex, title_bg_hex, accent_hex, text_hex, title_fg_hex, max_bullets, max_words) =
        match brief.context {
            DocContext::Academic => ("FAFAFA", "0F2942", "0E7490", "1E293B", "FFFFFF", 6usize, 60usize),
            DocContext::Formal => ("FFFFFF", "0B1F3A", "334155", "1F2937", "FFFFFF", 5usize, 50usize),
            DocContext::Informal => ("FFFBF5", "111827", "6366F1", "1F2937", "FFFFFF", 4usize, 35usize),
        };

    let mut slides: Vec<SlideModel> = Vec::new();
    slides.push(SlideModel {
        title: brief.title.clone(),
        bullets: vec![
            brief.subtitle.clone(),
            shorten_to_words(&brief.overview, max_words),
        ],
        image_idx: None,
        table: None,
        is_hero: true,
    });

    if brief.sections.len() >= 2 {
        let agenda: Vec<String> = brief
            .sections
            .iter()
            .take(max_bullets)
            .map(|s| s.heading.clone())
            .collect();
        slides.push(SlideModel {
            title: "Agenda & Core Focus".into(),
            bullets: agenda,
            image_idx: None,
            table: None,
            is_hero: false,
        });
    }

    let mut next_img = 0usize;
    for sec in brief.sections.iter().take(5) {
        let mut pts = Vec::new();
        for b in sec.bullets.iter().take(max_bullets) {
            pts.push(shorten_to_words(b, 14));
        }
        if pts.is_empty() {
            for p in &sec.paragraphs {
                for sent in p.split(". ").take(max_bullets) {
                    let s = sent.trim();
                    if !s.is_empty() {
                        pts.push(shorten_to_words(s, 14));
                    }
                }
            }
        }
        if let Some((ct, cb)) = &sec.callout {
            if pts.len() < max_bullets {
                pts.push(format!("{}: {}", ct, shorten_to_words(cb, 14)));
            }
        }
        pts = enforce_word_cap(pts, max_bullets, max_words);
        let attach_img = if next_img < brief.images.len() {
            let idx = next_img;
            next_img += 1;
            Some(idx)
        } else {
            None
        };
        slides.push(SlideModel {
            title: sec.heading.clone(),
            bullets: pts,
            image_idx: attach_img,
            table: None,
            is_hero: false,
        });
    }

    // Visual showcase slide if an image remains unplaced
    if next_img < brief.images.len() {
        slides.push(SlideModel {
            title: brief.images[next_img].title.clone(),
            bullets: vec![brief.images[next_img].caption.clone()],
            image_idx: Some(next_img),
            table: None,
            is_hero: false,
        });
    }

    // Table slide (compact top rows so it fits crisply inside 16:9 canvas)
    if let Some(tbl) = brief.tables.first() {
        let mut trimmed = tbl.clone();
        trimmed.rows.truncate(10);
        slides.push(SlideModel {
            title: trimmed.caption.clone(),
            bullets: Vec::new(),
            image_idx: None,
            table: Some(trimmed),
            is_hero: false,
        });
    }

    if !brief.references.is_empty() {
        slides.push(SlideModel {
            title: "References & Data Sources".into(),
            bullets: brief.references.iter().take(5).map(|r| r.chars().take(95).collect()).collect(),
            image_idx: None,
            table: None,
            is_hero: false,
        });
    }

    let mut zip = ZipBuilder::new();

    let mut ct = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  <Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>
  <Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>
  <Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>
"#,
    );
    for idx in 1..=slides.len() {
        ct.push_str(&format!(
            "  <Override PartName=\"/ppt/slides/slide{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>\n",
            idx
        ));
    }
    ct.push_str("</Types>");
    zip.add_text("[Content_Types].xml", &ct);

    zip.add_text(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
</Relationships>"#,
    );

    let mut pres_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdMaster1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/>
  <Relationship Id="rIdTheme1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>
"#,
    );
    let mut sld_id_lst = String::new();
    for idx in 1..=slides.len() {
        pres_rels.push_str(&format!(
            "  <Relationship Id=\"rIdSld{0}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{0}.xml\"/>\n",
            idx
        ));
        sld_id_lst.push_str(&format!("    <p:sldId id=\"{}\" r:id=\"rIdSld{}\"/>\n", 255 + idx, idx));
    }
    pres_rels.push_str("</Relationships>");
    zip.add_text("ppt/_rels/presentation.xml.rels", &pres_rels);

    zip.add_text(
        "ppt/presentation.xml",
        &format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rIdMaster1"/></p:sldMasterIdLst>
  <p:sldIdLst>
{sld_id_lst}  </p:sldIdLst>
  <p:sldSz cx="12192000" cy="6858000"/>
  <p:notesSz cx="6858000" cy="9144000"/>
</p:presentation>"#
        ),
    );

    zip.add_text(
        "ppt/theme/theme1.xml",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="FRIDAY Theme">
  <a:themeElements><a:clrScheme name="FRIDAY"><a:dk1><a:srgbClr val="0F2942"/></a:dk1><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="1E293B"/></a:dk2><a:lt2><a:srgbClr val="F8FAFC"/></a:lt2><a:accent1><a:srgbClr val="0E7490"/></a:accent1><a:accent2><a:srgbClr val="2563EB"/></a:accent2><a:accent3><a:srgbClr val="10B981"/></a:accent3><a:accent4><a:srgbClr val="F59E0B"/></a:accent4><a:accent5><a:srgbClr val="6366F1"/></a:accent5><a:accent6><a:srgbClr val="EC4899"/></a:accent6><a:hlink><a:srgbClr val="0284C7"/></a:hlink><a:folHlink><a:srgbClr val="7C3AED"/></a:folHlink></a:clrScheme><a:fontScheme name="Modern"><a:majorFont><a:latin typeface="Segoe UI"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Clean"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements>
</a:theme>"#,
    );

    zip.add_text(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdLayout1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
  <Relationship Id="rIdTheme1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/>
</Relationships>"#,
    );
    zip.add_text(
        "ppt/slideMasters/slideMaster1.xml",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld>
  <p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>
  <p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rIdLayout1"/></p:sldLayoutIdLst>
</p:sldMaster>"#,
    );

    zip.add_text(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdMaster1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/>
</Relationships>"#,
    );
    zip.add_text(
        "ppt/slideLayouts/slideLayout1.xml",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank">
  <p:cSld name="Blank"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld>
</p:sldLayout>"#,
    );

    for (idx, img) in brief.images.iter().enumerate() {
        zip.add_bytes(&format!("ppt/media/image{}.png", idx + 1), &img.png_bytes, false);
    }

    for (i, s) in slides.iter().enumerate() {
        let slide_num = i + 1;
        let sld_bg = if s.is_hero { title_bg_hex } else { bg_hex };
        let fg_title = if s.is_hero { title_fg_hex } else { title_bg_hex };
        let fg_body = if s.is_hero { "CBD5E1" } else { text_hex };

        let mut s_rels = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdLayout1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
"#,
        );
        let img_rid = if let Some(img_idx) = s.image_idx {
            let rid = "rIdPic1".to_string();
            s_rels.push_str(&format!(
                "  <Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/image{}.png\"/>\n",
                rid, img_idx + 1
            ));
            Some(rid)
        } else {
            None
        };
        s_rels.push_str("</Relationships>");
        zip.add_text(&format!("ppt/slides/_rels/slide{}.xml.rels", slide_num), &s_rels);

        let body_w = if img_rid.is_some() { "6100000" } else { "10800000" };
        let mut shapes = String::new();
        // Top accent bar
        shapes.push_str(&format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="AccentBar"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="12192000" cy="110000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="{}"/></a:solidFill><a:ln><a:noFill/></a:ln></p:spPr></p:sp>"#,
            accent_hex
        ));

        // Title textbox
        let title_y = if s.is_hero { "1700000" } else { "340000" };
        let title_sz = if s.is_hero { "3600" } else { "2800" };
        shapes.push_str(&format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="Title"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="685800" y="{ty}"/><a:ext cx="10820400" cy="900000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="square"/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="{tsz}" b="1"><a:solidFill><a:srgbClr val="{fg}"/></a:solidFill></a:rPr><a:t>{txt}</a:t></a:r></a:p></p:txBody></p:sp>"#,
            ty = title_y,
            tsz = title_sz,
            fg = fg_title,
            txt = xml_esc(&s.title)
        ));

        // Bullets or Table
        if !s.bullets.is_empty() {
            let body_y = if s.is_hero { "2900000" } else { "1450000" };
            let mut paras = String::new();
            for b in &s.bullets {
                let b_sz = if s.is_hero { "1800" } else { "1900" };
                let prefix = if s.is_hero { "" } else { "• " };
                paras.push_str(&format!(
                    r#"<a:p><a:pPr marL="228600" indent="-150000"><a:spcAft><a:spcPts val="1200"/></a:spcAft></a:pPr><a:r><a:rPr lang="en-US" sz="{bsz}"><a:solidFill><a:srgbClr val="{fg}"/></a:solidFill></a:rPr><a:t>{pre}{txt}</a:t></a:r></a:p>"#,
                    bsz = b_sz,
                    fg = fg_body,
                    pre = prefix,
                    txt = xml_esc(b)
                ));
            }
            shapes.push_str(&format!(
                r#"<p:sp><p:nvSpPr><p:cNvPr id="4" name="Body"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="685800" y="{by}"/><a:ext cx="{bw}" cy="4600000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr wrap="square"/><a:lstStyle/>{paras}</p:txBody></p:sp>"#,
                by = body_y,
                bw = body_w,
                paras = paras
            ));
        }

        if let (Some(rid), Some(img_idx)) = (&img_rid, s.image_idx) {
            let img = &brief.images[img_idx];
            let max_w: i64 = 4_350_000;
            let max_h: i64 = 4_200_000;
            let aspect = img.width.max(1) as f64 / img.height.max(1) as f64;
            let (pw, ph) = if (max_w as f64 / aspect) <= max_h as f64 {
                (max_w, (max_w as f64 / aspect).round() as i64)
            } else {
                ((max_h as f64 * aspect).round() as i64, max_h)
            };
            shapes.push_str(&format!(
                r#"<p:pic><p:nvPicPr><p:cNvPr id="5" name="Visual"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="7200000" y="1500000"/><a:ext cx="{pw}" cy="{ph}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#
            ));
        }

        if let Some(ref tbl) = s.table {
            shapes.push_str(&render_pptx_table(tbl, title_bg_hex, text_hex));
        }

        let slide_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:bg><p:bgPr><a:solidFill><a:srgbClr val="{bg}"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr/>
      {shapes}
    </p:spTree>
  </p:cSld>
</p:sld>"#,
            bg = sld_bg,
            shapes = shapes
        );
        zip.add_text(&format!("ppt/slides/slide{}.xml", slide_num), &slide_xml);
    }

    zip.finish_bytes()
}

fn render_pptx_table(tbl: &TableSpec, hdr_hex: &str, text_hex: &str) -> String {
    let cols = tbl.headers.len().max(1);
    let col_w = 10_800_000 / cols;
    let mut grid = String::new();
    for _ in 0..cols {
        grid.push_str(&format!("<a:gridCol w=\"{}\"/>", col_w));
    }
    let mut trs = String::new();
    trs.push_str("<a:tr h=\"420000\">");
    for h in &tbl.headers {
        trs.push_str(&format!(
            r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="1300" b="1"><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:rPr><a:t>{}</a:t></a:r></a:p></a:txBody><a:tcPr><a:solidFill><a:srgbClr val="{}"/></a:solidFill></a:tcPr></a:tc>"#,
            xml_esc(h),
            hdr_hex
        ));
    }
    trs.push_str("</a:tr>");

    for (ri, row) in tbl.rows.iter().take(10).enumerate() {
        let fill = if ri % 2 == 1 { "F1F5F9" } else { "FFFFFF" };
        trs.push_str("<a:tr h=\"360000\">");
        for (ci, cell) in row.iter().enumerate() {
            let fmt = tbl.number_formats.get(ci).copied().unwrap_or(CellFmt::Text);
            let txt = format_cell_display(cell, fmt);
            trs.push_str(&format!(
                r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="1200"><a:solidFill><a:srgbClr val="{}"/></a:solidFill></a:rPr><a:t>{}</a:t></a:r></a:p></a:txBody><a:tcPr><a:solidFill><a:srgbClr val="{}"/></a:solidFill></a:tcPr></a:tc>"#,
                text_hex,
                xml_esc(&txt),
                fill
            ));
        }
        trs.push_str("</a:tr>");
    }

    format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="6" name="Table"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="685800" y="1400000"/><a:ext cx="10800000" cy="4600000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr firstRow="1" bandRow="1"/><a:tblGrid>{}</a:tblGrid>{}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
        grid, trs
    )
}

fn shorten_to_words(s: &str, max_w: usize) -> String {
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.len() <= max_w {
        s.trim().to_string()
    } else {
        format!("{}...", words[..max_w].join(" "))
    }
}

fn enforce_word_cap(bullets: Vec<String>, max_bullets: usize, max_words: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut total = 0usize;
    for b in bullets.into_iter().take(max_bullets) {
        let wc = b.split_whitespace().count();
        if total + wc <= max_words {
            total += wc;
            out.push(b);
        } else {
            let rem = max_words.saturating_sub(total);
            if rem >= 4 {
                out.push(shorten_to_words(&b, rem));
            }
            break;
        }
    }
    out
}

// ---------------- Native OOXML .xlsx Builder (Real Formulas, Freeze Panes, AutoFilter, AutoWidth) ----------------

pub fn build_xlsx_bytes(brief: &ResearchBrief) -> Result<Vec<u8>> {
    validate_brief_content(brief)?;
    let tbl = brief
        .tables
        .iter()
        .max_by_key(|t| t.rows.len() * t.headers.len())
        .cloned()
        .unwrap_or_else(|| TableSpec {
            caption: brief.title.clone(),
            headers: vec!["Topic".into(), "Detail".into()],
            rows: vec![vec![TableCell::Text(brief.title.clone()), TableCell::Text(brief.overview.clone())]],
            number_formats: vec![CellFmt::Text, CellFmt::Text],
        });

    let st = style_for(brief.context, true);
    let mut zip = ZipBuilder::new();
    zip.add_text(
        "[Content_Types].xml",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
  <Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>
</Types>"#,
    );
    zip.add_text(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
    );
    zip.add_text(
        "xl/_rels/workbook.xml.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
</Relationships>"#,
    );
    zip.add_text(
        "xl/workbook.xml",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
    );

    // Styles:
    // 0: default text, 1: styled header, 2: text/int normal, 3: 0.0000 normal, 4: 0.00 normal,
    // 5: 0.0% normal, 6: zebra text/int, 7: zebra 0.0000, 8: zebra 0.00
    zip.add_text(
        "xl/styles.xml",
        &format!(
            r##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="3">
    <numFmt numFmtId="164" formatCode="0.0000"/>
    <numFmt numFmtId="165" formatCode="#,##0.00"/>
    <numFmt numFmtId="166" formatCode="0.0%"/>
  </numFmts>
  <fonts count="2">
    <font><sz val="11"/><name val="{bf}"/><color rgb="FF{bc}"/></font>
    <font><b/><sz val="11"/><name val="{hf}"/><color rgb="FF{hfg}"/></font>
  </fonts>
  <fills count="4">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FF{hbg}"/></patternFill></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFF1F5F9"/></patternFill></fill>
  </fills>
  <borders count="2">
    <border><left/><right/><top/><bottom/><diagonal/></border>
    <border><left style="thin"><color rgb="FFCBD5E1"/></left><right style="thin"><color rgb="FFCBD5E1"/></right><top style="thin"><color rgb="FFCBD5E1"/></top><bottom style="thin"><color rgb="FFCBD5E1"/></bottom><diagonal/></border>
  </borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="9">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1"/>
    <xf numFmtId="0" fontId="0" fillId="0" borderId="1" xfId="0" applyBorder="1"/>
    <xf numFmtId="164" fontId="0" fillId="0" borderId="1" xfId="0" applyNumberFormat="1" applyBorder="1"/>
    <xf numFmtId="165" fontId="0" fillId="0" borderId="1" xfId="0" applyNumberFormat="1" applyBorder="1"/>
    <xf numFmtId="166" fontId="0" fillId="0" borderId="1" xfId="0" applyNumberFormat="1" applyBorder="1"/>
    <xf numFmtId="0" fontId="0" fillId="3" borderId="1" xfId="0" applyFill="1" applyBorder="1"/>
    <xf numFmtId="164" fontId="0" fillId="3" borderId="1" xfId="0" applyNumberFormat="1" applyFill="1" applyBorder="1"/>
    <xf numFmtId="165" fontId="0" fillId="3" borderId="1" xfId="0" applyNumberFormat="1" applyFill="1" applyBorder="1"/>
  </cellXfs>
</styleSheet>"##,
            bf = st.body_font,
            bc = st.body_color,
            hf = st.head_font,
            hfg = st.tbl_hdr_fg,
            hbg = st.tbl_hdr_bg
        ),
    );

    let mut shared: Vec<String> = Vec::new();
    let mut intern_str = |s: &str| -> usize {
        if let Some(pos) = shared.iter().position(|x| x == s) {
            pos
        } else {
            shared.push(s.to_string());
            shared.len() - 1
        }
    };

    let ncols = tbl.headers.len().max(1);
    let mut max_col_chars: Vec<usize> = tbl.headers.iter().map(|h| h.chars().count().max(10)).collect();
    let mut rows_xml = String::new();

    // Row 1: Styled Header
    rows_xml.push_str("    <row r=\"1\" ht=\"24\" customHeight=\"1\">\n");
    for (ci, h) in tbl.headers.iter().enumerate() {
        let col_ref = col_letter(ci);
        let sid = intern_str(h);
        rows_xml.push_str(&format!(
            "      <c r=\"{col_ref}1\" t=\"s\" s=\"1\"><v>{sid}</v></c>\n"
        ));
    }
    rows_xml.push_str("    </row>\n");

    let mut total_row_idx = tbl.rows.len() + 2;
    let mut numeric_cols = vec![false; ncols];

    for (ri, row) in tbl.rows.iter().enumerate() {
        let r_num = ri + 2;
        let zebra = ri % 2 == 1;
        rows_xml.push_str(&format!("    <row r=\"{r_num}\">\n"));
        for (ci, cell) in row.iter().enumerate() {
            let col_ref = col_letter(ci);
            let fmt = tbl.number_formats.get(ci).copied().unwrap_or(CellFmt::Text);
            let style_id = match (fmt, zebra) {
                (CellFmt::Dec4, false) => 3,
                (CellFmt::Dec4, true) => 7,
                (CellFmt::Dec2, false) => 4,
                (CellFmt::Dec2, true) => 8,
                (CellFmt::Pct1, _) => 5,
                (_, false) => 2,
                (_, true) => 6,
            };
            let disp_len = format_cell_display(cell, fmt).chars().count();
            if ci < max_col_chars.len() {
                max_col_chars[ci] = max_col_chars[ci].max(disp_len);
            }
            match cell {
                TableCell::Text(s) => {
                    let sid = intern_str(s);
                    rows_xml.push_str(&format!(
                        "      <c r=\"{col_ref}{r_num}\" t=\"s\" s=\"{style_id}\"><v>{sid}</v></c>\n"
                    ));
                }
                TableCell::Number(n) => {
                    numeric_cols[ci] = true;
                    rows_xml.push_str(&format!(
                        "      <c r=\"{col_ref}{r_num}\" s=\"{style_id}\"><v>{}</v></c>\n",
                        clean_float(*n)
                    ));
                }
                TableCell::Formula { expr, cached } => {
                    numeric_cols[ci] = true;
                    rows_xml.push_str(&format!(
                        "      <c r=\"{col_ref}{r_num}\" s=\"{style_id}\"><f>{}</f><v>{}</v></c>\n",
                        xml_esc(expr),
                        clean_float(*cached)
                    ));
                }
            }
        }
        rows_xml.push_str("    </row>\n");
    }

    // Add real SUM totals row when numeric columns exist
    if numeric_cols.iter().any(|&b| b) && !tbl.rows.is_empty() {
        let last_data_row = tbl.rows.len() + 1;
        rows_xml.push_str(&format!("    <row r=\"{total_row_idx}\">\n"));
        for (ci, &is_num) in numeric_cols.iter().enumerate() {
            let col_ref = col_letter(ci);
            if ci == 0 && !is_num {
                let sid = intern_str("Column Sum");
                rows_xml.push_str(&format!(
                    "      <c r=\"{col_ref}{total_row_idx}\" t=\"s\" s=\"1\"><v>{sid}</v></c>\n"
                ));
            } else if is_num {
                let sum_val: f64 = tbl
                    .rows
                    .iter()
                    .filter_map(|r| match r.get(ci) {
                        Some(TableCell::Number(n)) | Some(TableCell::Formula { cached: n, .. }) => Some(*n),
                        _ => None,
                    })
                    .sum();
                let fmt = tbl.number_formats.get(ci).copied().unwrap_or(CellFmt::Dec4);
                let sid_style = match fmt {
                    CellFmt::Dec4 => 3,
                    CellFmt::Dec2 => 4,
                    _ => 2,
                };
                rows_xml.push_str(&format!(
                    "      <c r=\"{col_ref}{total_row_idx}\" s=\"{sid_style}\"><f>SUM({col_ref}2:{col_ref}{last_data_row})</f><v>{}</v></c>\n",
                    clean_float(sum_val)
                ));
            }
        }
        rows_xml.push_str("    </row>\n");
    } else {
        total_row_idx = tbl.rows.len() + 1;
    }

    let mut cols_xml = String::from("  <cols>\n");
    for (ci, chars) in max_col_chars.iter().enumerate() {
        let w = ((*chars as f64) + 5.0).clamp(12.0, 56.0);
        cols_xml.push_str(&format!(
            "    <col min=\"{0}\" max=\"{0}\" width=\"{1:.1}\" customWidth=\"1\"/>\n",
            ci + 1,
            w
        ));
    }
    cols_xml.push_str("  </cols>\n");

    let last_col = col_letter(ncols - 1);
    let last_data_r = tbl.rows.len() + 1;
    let sheet_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetViews><sheetView tabSelected="1" workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>
  <sheetFormatPr defaultRowHeight="19"/>
{cols_xml}  <sheetData>
{rows_xml}  </sheetData>
  <autoFilter ref="A1:{last_col}{last_data_r}"/>
</worksheet>"#,
    );
    let _ = total_row_idx;

    let mut sst_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{0}" uniqueCount="{0}">
"#,
        shared.len()
    );
    for s in &shared {
        sst_xml.push_str(&format!("  <si><t>{}</t></si>\n", xml_esc(s)));
    }
    sst_xml.push_str("</sst>");

    zip.add_text("xl/sharedStrings.xml", &sst_xml);
    zip.add_text("xl/worksheets/sheet1.xml", &sheet_xml);
    zip.finish_bytes()
}

fn col_letter(idx: usize) -> String {
    let mut n = idx;
    let mut out = Vec::new();
    loop {
        out.push((b'A' + (n % 26) as u8) as char);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    out.into_iter().rev().collect()
}

fn clean_float(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        "0".into()
    } else if (v - v.round()).abs() < 1e-13 && v.abs() < 1e14 {
        format!("{}", v.round() as i64)
    } else {
        format!("{}", v)
    }
}

pub fn save_generated_artifact(
    brief: &ResearchBrief,
    fmt: DocFormat,
    paths: &AppPaths,
    wordcraft_cli: Option<&Path>,
) -> Result<PathBuf> {
    let sub = match fmt {
        DocFormat::Docx => "Docs",
        DocFormat::Pptx => "Decks",
        DocFormat::Xlsx => "Sheets",
        DocFormat::Pdf => "PDFs",
    };
    let dir = exports_root_dir(paths).join(sub);
    std::fs::create_dir_all(&dir)?;
    let slug = slug_filename(&brief.title);

    match fmt {
        DocFormat::Docx => {
            let out = dir.join(format!("{}.docx", slug));
            std::fs::write(&out, build_docx_bytes(brief)?)?;
            Ok(out)
        }
        DocFormat::Pptx => {
            let out = dir.join(format!("{}.pptx", slug));
            std::fs::write(&out, build_pptx_bytes(brief)?)?;
            Ok(out)
        }
        DocFormat::Xlsx => {
            let out = dir.join(format!("{}.xlsx", slug));
            std::fs::write(&out, build_xlsx_bytes(brief)?)?;
            Ok(out)
        }
        DocFormat::Pdf => {
            let tmp_docx = dir.join(format!("{}_src.docx", slug));
            let out_pdf = dir.join(format!("{}.pdf", slug));
            std::fs::write(&tmp_docx, build_docx_bytes(brief)?)?;
            if let Some(cli) = wordcraft_cli {
                let status = std::process::Command::new(cli)
                    .args([
                        "convert",
                        &tmp_docx.to_string_lossy(),
                        &out_pdf.to_string_lossy(),
                    ])
                    .output();
                let _ = std::fs::remove_file(&tmp_docx);
                if let Ok(o) = status {
                    if o.status.success() && out_pdf.exists() {
                        return Ok(out_pdf);
                    }
                }
            }
            bail!("PdfCraft/WordCraft CLI needed to convert DOCX -> PDF");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ooxml_zip;

    #[test]
    fn test_context_detection_and_title_case() {
        assert_eq!(detect_doc_context("the values of log"), DocContext::Academic);
        assert_eq!(detect_doc_context("quarterly budget proposal"), DocContext::Formal);
        assert_eq!(detect_doc_context("tokyo travel plan checklist --casual"), DocContext::Informal);
        assert_eq!(to_title_case("the values of log"), "Values of Logarithms");
        assert_eq!(to_title_case("project proposal for solar grid"), "Project Proposal for Solar Grid");
    }

    #[test]
    fn test_real_logarithm_docx_pptx_xlsx_and_anti_boilerplate() {
        let vault = ZstdKnowledgeVault::load_or_seed(&std::env::temp_dir().join("friday_docgen_vault.zst")).unwrap();
        let brief = build_research_brief(
            "the values of log",
            Some(&vault),
            false,
            true,
            &|_, _| {},
        )
        .unwrap();

        assert_eq!(brief.context, DocContext::Academic);
        assert_eq!(brief.title, "Values of Logarithms");
        assert!(!brief.images.is_empty());

        let docx_bytes = build_docx_bytes(&brief).unwrap();
        let tmp_docx = std::env::temp_dir().join("friday_test_log_values.docx");
        std::fs::write(&tmp_docx, &docx_bytes).unwrap();
        let extracted = ooxml_zip::extract_document_plain_text(&tmp_docx, 20_000);
        assert!(extracted.contains("0.3010"), "Missing log10(2)=0.3010: {}", extracted);
        assert!(extracted.contains("0.4771"), "Missing log10(3)=0.4771: {}", extracted);
        assert_no_boilerplate(&extracted).unwrap();
        let _ = std::fs::remove_file(&tmp_docx);

        let pptx_bytes = build_pptx_bytes(&brief).unwrap();
        let tmp_pptx = std::env::temp_dir().join("friday_test_log_values.pptx");
        std::fs::write(&tmp_pptx, &pptx_bytes).unwrap();
        let ppt_text = ooxml_zip::extract_document_plain_text(&tmp_pptx, 20_000);
        assert!(ppt_text.contains("Values of Logarithms"));
        assert!(ppt_text.contains("0.3010") || ppt_text.contains("Product Law"));
        assert_no_boilerplate(&ppt_text).unwrap();
        let _ = std::fs::remove_file(&tmp_pptx);

        let xlsx_bytes = build_xlsx_bytes(&brief).unwrap();
        let tmp_xlsx = std::env::temp_dir().join("friday_test_log_values.xlsx");
        std::fs::write(&tmp_xlsx, &xlsx_bytes).unwrap();
        let entries = ooxml_zip::read_zip_entries_matching(&tmp_xlsx, |n| n == "xl/worksheets/sheet1.xml", 512_000).unwrap();
        let sheet_xml = String::from_utf8_lossy(&entries[0].1);
        assert!(sheet_xml.contains("LOG10(A"), "Missing real Excel LOG10 formula");
        assert!(sheet_xml.contains("SUM("), "Missing real SUM formula");
        assert!(sheet_xml.contains("state=\"frozen\""), "Missing freeze pane");
        assert!(sheet_xml.contains("autoFilter"), "Missing autoFilter");
        let _ = std::fs::remove_file(&tmp_xlsx);
    }

    #[test]
    fn test_anti_boilerplate_guard_catches_filler() {
        assert!(assert_no_boilerplate("Trace state transitions sequentially.").is_err());
    }

    #[test]
    fn test_distinct_formatting_across_academic_formal_informal() {
        let vault = ZstdKnowledgeVault::load_or_seed(&std::env::temp_dir().join("friday_docgen_ctx_vault.zst")).unwrap();
        let make_docx_xml = |topic: &str, expected_ctx: DocContext| {
            let b = build_research_brief(topic, Some(&vault), false, false, &|_, _| {}).unwrap();
            assert_eq!(b.context, expected_ctx);
            let bytes = build_docx_bytes(&b).unwrap();
            let p = std::env::temp_dir().join(format!("friday_ctx_{}_{:?}.docx", slug_filename(topic), expected_ctx));
            std::fs::write(&p, &bytes).unwrap();
            let doc_xml = ooxml_zip::read_zip_entries_matching(&p, |n| n == "word/document.xml", 512_000).unwrap();
            let _ = std::fs::remove_file(&p);
            String::from_utf8_lossy(&doc_xml[0].1).into_owned()
        };
        let acad = make_docx_xml("values of log --academic", DocContext::Academic);
        let formal = make_docx_xml("values of log --formal", DocContext::Formal);
        let casual = make_docx_xml("values of log --casual", DocContext::Informal);

        assert!(acad.contains("Times New Roman"));
        assert!(formal.contains("Calibri"));
        assert!(casual.contains("Segoe UI"));
    }
}
