use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::fast_search::FastFileIndex;
use crate::launcher::LaunchEntry;
use crate::paths::AppPaths;
use crate::sys_gov::CREATE_NO_WINDOW;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CraftKind {
    DeckCraft,
    FilmCraft,
    GridCraft,
    PdfCraft,
    PhotoCraft,
    WordCraft,
    ArtCraftLauncher,
}

impl CraftKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::DeckCraft => "DeckCraft",
            Self::FilmCraft => "FilmCraft",
            Self::GridCraft => "GridCraft",
            Self::PdfCraft => "PdfCraft",
            Self::PhotoCraft => "PhotoCraft",
            Self::WordCraft => "WordCraft",
            Self::ArtCraftLauncher => "ArtCraft",
        }
    }

    pub fn alias(self) -> &'static str {
        match self {
            Self::DeckCraft => "deckcraft",
            Self::FilmCraft => "filmcraft",
            Self::GridCraft => "gridcraft",
            Self::PdfCraft => "pdfcraft",
            Self::PhotoCraft => "photocraft",
            Self::WordCraft => "wordcraft",
            Self::ArtCraftLauncher => "artcraft",
        }
    }

    pub fn exe_names(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::DeckCraft => ("deckcraft.exe", Some("deckcraft-cli.exe")),
            Self::FilmCraft => ("filmcraft.exe", Some("filmcraft-cli.exe")),
            Self::GridCraft => ("gridcraft.exe", Some("gridcraft-cli.exe")),
            Self::PdfCraft => ("pdfcraft.exe", Some("pdfcraft-cli.exe")),
            Self::PhotoCraft => ("photocraft.exe", Some("photocraft-cli.exe")),
            Self::WordCraft => ("wordcraft.exe", Some("wordcraft-cli.exe")),
            Self::ArtCraftLauncher => ("artcraft-launcher.exe", None),
        }
    }

    pub fn from_alias(raw: &str) -> Option<Self> {
        let l = raw.trim().to_lowercase();
        match l.as_str() {
            "deckcraft" | "deck" | "slides" | "presentation" | "powerpoint" => {
                Some(Self::DeckCraft)
            }
            "filmcraft" | "film" | "video editor" => Some(Self::FilmCraft),
            "gridcraft" | "grid" | "spreadsheet" | "excel" => Some(Self::GridCraft),
            "pdfcraft" | "pdf" => Some(Self::PdfCraft),
            "photocraft" | "photo" | "image editor" => Some(Self::PhotoCraft),
            "wordcraft" | "word" | "word doc" | "doc" | "document" => Some(Self::WordCraft),
            "artcraft" | "artcraft launcher" => Some(Self::ArtCraftLauncher),
            _ => None,
        }
    }

    pub fn from_file_ext(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_lowercase();
        match ext.as_str() {
            "deckcraft" | "pptx" | "ppt" => Some(Self::DeckCraft),
            "fcproj" | "mp4" | "mov" | "mkv" | "webm" => Some(Self::FilmCraft),
            "xlsx" | "xlsm" | "csv" | "tsv" | "gridcraft" => Some(Self::GridCraft),
            "pdf" => Some(Self::PdfCraft),
            "pcraft" | "psd" | "png" | "jpg" | "jpeg" | "webp" | "tiff" | "exr" => {
                Some(Self::PhotoCraft)
            }
            "docx" | "doc" | "odt" | "rtf" | "wordcraft" => Some(Self::WordCraft),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ArtCraftApp {
    pub kind: CraftKind,
    pub display_name: String,
    pub gui_exe: PathBuf,
    pub cli_exe: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct ArtCraftSuite {
    pub apps: BTreeMap<CraftKind, ArtCraftApp>,
}

impl ArtCraftSuite {
    pub fn discover() -> Self {
        let mut apps = BTreeMap::new();
        let mut search_dirs = Vec::new();

        for env_key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Ok(base) = std::env::var(env_key) {
                let p = PathBuf::from(&base);
                search_dirs.push(p.join("ArtCraft"));
                search_dirs.push(p.join("Programs").join("ArtCraft"));
                search_dirs.push(p.join("Programs").join("ArtCraft").join("Launcher"));
            }
        }

        let kinds = [
            CraftKind::DeckCraft,
            CraftKind::FilmCraft,
            CraftKind::GridCraft,
            CraftKind::PdfCraft,
            CraftKind::PhotoCraft,
            CraftKind::WordCraft,
            CraftKind::ArtCraftLauncher,
        ];

        for kind in kinds {
            let (gui_name, cli_name) = kind.exe_names();
            let sub = match kind {
                CraftKind::ArtCraftLauncher => "Launcher",
                _ => kind.display_name(),
            };

            let mut found_gui: Option<PathBuf> = None;
            let mut found_cli: Option<PathBuf> = None;

            for root in &search_dirs {
                for dir in [root.join(sub), root.clone()] {
                    let g = dir.join(gui_name);
                    if found_gui.is_none() && g.exists() {
                        found_gui = Some(g);
                    }
                    if let Some(cn) = cli_name {
                        let c = dir.join(cn);
                        if found_cli.is_none() && c.exists() {
                            found_cli = Some(c);
                        }
                    }
                }
            }

            if let Some(gui_exe) = found_gui {
                apps.insert(
                    kind,
                    ArtCraftApp {
                        kind,
                        display_name: kind.display_name().to_string(),
                        gui_exe,
                        cli_exe: found_cli,
                    },
                );
            }
        }

        Self { apps }
    }

    pub fn launch_entries(&self) -> Vec<LaunchEntry> {
        self.apps
            .values()
            .map(|app| LaunchEntry {
                name: app.kind.alias().to_string(),
                display_name: app.display_name.clone(),
                target: app.gui_exe.to_string_lossy().into_owned(),
            })
            .collect()
    }

    pub fn interactive_templates_report(&self) -> Vec<String> {
        let installed: Vec<&str> = self
            .apps
            .values()
            .filter(|a| a.kind != CraftKind::ArtCraftLauncher)
            .map(|a| a.display_name.as_str())
            .collect();
        let mut lines = Vec::new();
        lines.push(if installed.is_empty() {
            "No ArtCraft desktop executables found under Program Files or LocalAppData.".into()
        } else {
            format!("Ready suites ({}): {}", installed.len(), installed.join(", "))
        });
        lines.push("Try: create a formatted word doc about human heart and cardiac cycle".into());
        lines.push("Try: make a presentation on electrochemistry and nernst equation".into());
        lines.push("Try: import clip.mp4 from Videos into filmcraft".into());
        lines.push("Try: open notes.pdf in pdfcraft  |  open budget.xlsx in gridcraft".into());
        lines.push("Try: pdfcraft info notes.pdf  |  wordcraft convert in.md out.docx".into());
        lines
    }

    pub fn open_file_in_app(&self, app_hint: Option<&str>, file_path: Option<&str>) -> Result<String> {
        let kind = if let Some(hint) = app_hint {
            CraftKind::from_alias(hint)
                .with_context(|| format!("Unknown ArtCraft app '{}'", hint))?
        } else if let Some(fp) = file_path {
            CraftKind::from_file_ext(Path::new(fp))
                .with_context(|| format!("No ArtCraft app mapped to '{}'", fp))?
        } else {
            CraftKind::ArtCraftLauncher
        };

        let app = self
            .apps
            .get(&kind)
            .with_context(|| format!("{} is not installed on this system", kind.display_name()))?;

        let mut cmd = Command::new(&app.gui_exe);
        cmd.creation_flags(CREATE_NO_WINDOW);
        if let Some(fp) = file_path {
            let clean = fp.trim().trim_matches('"');
            if !clean.is_empty() {
                cmd.arg(clean);
            }
        }
        cmd.spawn()
            .with_context(|| format!("Failed to launch {}", app.display_name))?;

        if let Some(fp) = file_path {
            let fname = Path::new(fp.trim().trim_matches('"'))
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file");
            Ok(format!("Opening {} in {}.", fname, app.display_name))
        } else {
            Ok(format!("Opening {}.", app.display_name))
        }
    }

    pub fn run_cli(&self, kind: CraftKind, args: &[&str]) -> Result<String> {
        let app = self
            .apps
            .get(&kind)
            .with_context(|| format!("{} not installed", kind.display_name()))?;
        let cli = app
            .cli_exe
            .as_ref()
            .with_context(|| format!("{} does not expose a CLI binary", app.display_name))?;

        let out = Command::new(cli)
            .creation_flags(CREATE_NO_WINDOW)
            .args(args)
            .output()
            .with_context(|| format!("Failed to execute {}", cli.display()))?;

        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !out.status.success() {
            bail!(
                "{} CLI exited {}: {}",
                app.display_name,
                out.status.code().unwrap_or(-1),
                if stderr.is_empty() { stdout } else { stderr }
            );
        }
        Ok(if stdout.is_empty() { stderr } else { stdout })
    }

    /// Creates a cleanly structured HTML source -> converts to `.docx` via `wordcraft-cli convert`
    /// -> opens the formatted `.docx` in WordCraft.
    pub fn create_formatted_word_doc(
        &self,
        topic: &str,
        paths: &AppPaths,
        open_gui: bool,
    ) -> Result<(PathBuf, String)> {
        let clean_topic = topic.trim();
        let slug = sanitize_filename(clean_topic);
        let out_dir = paths.notes_dir.join("artcraft_docs");
        std::fs::create_dir_all(&out_dir)?;
        let html_path = out_dir.join(format!("{}.html", slug));
        let docx_path = out_dir.join(format!("{}.docx", slug));

        let html = build_structured_word_html(clean_topic);
        std::fs::write(&html_path, html)?;

        let out_str = docx_path.to_string_lossy().into_owned();
        let in_str = html_path.to_string_lossy().into_owned();
        let cli_msg = self.run_cli(CraftKind::WordCraft, &["convert", &in_str, &out_str])?;
        let _ = std::fs::remove_file(&html_path);

        if open_gui {
            let _ = self.open_file_in_app(Some("wordcraft"), Some(&out_str));
        }

        let summary = format!(
            "Created formatted WordCraft document '{}' ({})",
            docx_path.file_name().unwrap_or_default().to_string_lossy(),
            if cli_msg.is_empty() { "DOCX ready" } else { &cli_msg }
        );
        Ok((docx_path, summary))
    }

    /// Builds a structured multi-slide outline -> runs `deckcraft-cli run --cmd-file ... --save out.deckcraft`
    /// -> opens the deck in DeckCraft.
    pub fn create_deckcraft_presentation(
        &self,
        topic: &str,
        paths: &AppPaths,
        open_gui: bool,
    ) -> Result<(PathBuf, String)> {
        let clean_topic = topic.trim();
        let slug = sanitize_filename(clean_topic);
        let out_dir = paths.notes_dir.join("artcraft_decks");
        std::fs::create_dir_all(&out_dir)?;
        let cmd_path = out_dir.join(format!("{}_cmds.txt", slug));
        let deck_path = out_dir.join(format!("{}.deckcraft", slug));

        let outline_md = build_structured_deck_outline(clean_topic);
        let outline_json = serde_json::json!({
            "text": outline_md,
            "markdown": true,
        });
        let props_json = serde_json::json!({
            "title": clean_topic,
            "author": "F.R.I.D.A.Y. Local Algorithmic Engine",
            "comments": "Structured study & briefing deck generated offline via DeckCraft CLI"
        });
        let cmd_script = format!(
            "file.properties={}\nslide.fromOutline={}\n",
            props_json, outline_json
        );
        std::fs::write(&cmd_path, cmd_script)?;

        let cmd_str = cmd_path.to_string_lossy().into_owned();
        let deck_str = deck_path.to_string_lossy().into_owned();
        let _ = self.run_cli(
            CraftKind::DeckCraft,
            &["run", "--cmd-file", &cmd_str, "--save", &deck_str],
        )?;
        let _ = std::fs::remove_file(&cmd_path);

        if open_gui {
            let _ = self.open_file_in_app(Some("deckcraft"), Some(&deck_str));
        }

        let summary = format!(
            "Created DeckCraft presentation '{}' with 5 structured slides.",
            deck_path.file_name().unwrap_or_default().to_string_lossy()
        );
        Ok((deck_path, summary))
    }

    /// Uses fast_search to locate media anywhere on disk, creates/imports a FilmCraft project
    /// using verified `filmcraft-cli --save-as <proj.fcproj> import <media>`, and opens FilmCraft.
    pub fn import_into_filmcraft(
        &self,
        raw_target: &str,
        fast_idx: &FastFileIndex,
        paths: &AppPaths,
        open_gui: bool,
    ) -> Result<(PathBuf, String)> {
        let resolved_media = resolve_or_find_file(raw_target, fast_idx)
            .with_context(|| format!("Could not locate video '{}' on local drives", raw_target))?;
        let out_dir = paths.notes_dir.join("filmcraft_projects");
        std::fs::create_dir_all(&out_dir)?;
        let stem = resolved_media
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("project");
        let fcproj = out_dir.join(format!("{}.fcproj", sanitize_filename(stem)));

        let fcproj_str = fcproj.to_string_lossy().into_owned();
        let media_str = resolved_media.to_string_lossy().into_owned();
        let _ = self.run_cli(
            CraftKind::FilmCraft,
            &["--save-as", &fcproj_str, "import", &media_str],
        )?;

        if open_gui {
            let _ = self.open_file_in_app(Some("filmcraft"), Some(&fcproj_str));
        }

        Ok((
            fcproj,
            format!(
                "Imported '{}' into FilmCraft project {}.fcproj.",
                resolved_media.file_name().unwrap_or_default().to_string_lossy(),
                sanitize_filename(stem)
            ),
        ))
    }

    pub fn handle_command(
        &self,
        raw_cmd: &str,
        fast_idx: &FastFileIndex,
        paths: &AppPaths,
    ) -> Result<(String, Vec<String>)> {
        let trimmed = raw_cmd.trim();
        let lower = trimmed.to_lowercase();

        // 1. WordCraft structured formatted document creation
        if let Some(topic) = extract_creation_topic(
            &lower,
            trimmed,
            &[
                "create a formatted word doc about ",
                "create formatted word doc about ",
                "create a word doc about ",
                "create word doc about ",
                "create a word document on ",
                "create a word document about ",
                "write a formatted doc about ",
                "create document about ",
                "wordcraft create ",
            ],
        ) {
            let (docx, msg) = self.create_formatted_word_doc(topic, paths, true)?;
            return Ok((
                msg.clone(),
                vec![
                    msg,
                    format!("Path: {}", docx.display()),
                    "Formatting: Title banner, H1/H2 sections, key-concepts table, structured bullets.".into(),
                ],
            ));
        }

        // 2. DeckCraft multi-slide presentation creation
        if let Some(topic) = extract_creation_topic(
            &lower,
            trimmed,
            &[
                "make a presentation on ",
                "make a presentation about ",
                "create a presentation on ",
                "create a presentation about ",
                "create presentation on ",
                "make slides on ",
                "create slides about ",
                "deckcraft create ",
            ],
        ) {
            let (deck, msg) = self.create_deckcraft_presentation(topic, paths, true)?;
            return Ok((
                msg.clone(),
                vec![
                    msg,
                    format!("Path: {}", deck.display()),
                    "Slides: Title, Agenda, Core Principles, Formulas/Comparisons, Takeaways.".into(),
                ],
            ));
        }

        // 3. FilmCraft fast import: "import <filename> from <folder/drive> into filmcraft"
        if lower.contains("into filmcraft") || lower.starts_with("import ") && lower.contains("filmcraft") {
            let query = lower
                .trim_start_matches("import ")
                .replace("into filmcraft", "")
                .replace("to filmcraft", "")
                .trim()
                .to_string();
            let orig_q = extract_preserving_case_middle(trimmed, &query);
            let (proj, msg) = self.import_into_filmcraft(&orig_q, fast_idx, paths, true)?;
            return Ok((msg.clone(), vec![msg, format!("Project: {}", proj.display())]));
        }

        // 4. Open / import file into any Craft app with millisecond OS fallback: "open notes.pdf in pdfcraft"
        if lower.contains(" in ") {
            if let Some((left, right)) = lower.split_once(" in ") {
                let app_name = right.trim();
                let orig_left = &trimmed[..left.len()];
                if lower.starts_with("create ") || lower.starts_with("new ") {
                    let msg = self.open_file_in_app(Some(app_name), None)?;
                    return Ok((msg.clone(), vec![msg]));
                }
                let file_tok = extract_file_token(orig_left).unwrap_or_else(|| orig_left.trim().to_string());
                let resolved = resolve_or_find_file(&file_tok, fast_idx)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(file_tok);
                let msg = self.open_file_in_app(Some(app_name), Some(&resolved))?;
                return Ok((msg.clone(), vec![msg, format!("Opened: {}", resolved)]));
            }
        }

        // 5. Direct CLI diagnostics / conversions: "pdfcraft info ...", "wordcraft convert ...", "gridcraft eval ..."
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() >= 2 {
            if let Some(kind) = CraftKind::from_alias(parts[0]) {
                let sub = parts[1].to_lowercase();
                if matches!(sub.as_str(), "info" | "text" | "probe" | "validate" | "audit" | "inspect" | "eval") {
                    let rest_args: Vec<&str> = parts[1..].iter().map(|s| s.trim_matches('"')).collect();
                    let output = self.run_cli(kind, &rest_args)?;
                    let lines: Vec<String> = output.lines().take(24).map(String::from).collect();
                    let summary = format!("{} {} complete.", kind.display_name(), sub);
                    return Ok((summary, lines));
                }
                if sub == "convert" && parts.len() >= 4 {
                    let rest_args: Vec<&str> = parts[1..].iter().map(|s| s.trim_matches('"')).collect();
                    let output = self.run_cli(kind, &rest_args)?;
                    let summary = format!("Converted via {}.", kind.display_name());
                    let lines = if output.is_empty() {
                        vec![summary.clone()]
                    } else {
                        output.lines().take(12).map(String::from).collect()
                    };
                    return Ok((summary, lines));
                }
            }
        }

        // 6. Status & Templates showcase
        if lower == "artcraft status" || lower == "artcraft" {
            let lines = self.interactive_templates_report();
            let count = self
                .apps
                .keys()
                .filter(|k| **k != CraftKind::ArtCraftLauncher)
                .count();
            return Ok((
                format!("Discovered {} ArtCraft suite apps and templates ready.", count),
                lines,
            ));
        }

        bail!("Not an ArtCraft CLI action")
    }
}

fn resolve_or_find_file(query_or_path: &str, fast_idx: &FastFileIndex) -> Option<PathBuf> {
    let direct = Path::new(query_or_path.trim().trim_matches('"'));
    if direct.exists() {
        return Some(direct.to_path_buf());
    }
    let clean_q = query_or_path
        .trim()
        .trim_start_matches("open ")
        .trim_start_matches("edit ")
        .trim_start_matches("import ")
        .trim();
    if let Ok((hits, _)) = fast_idx.search_natural(clean_q, 3) {
        if let Some(best) = hits.first() {
            return Some(best.full_path.clone());
        }
    }
    None
}

fn extract_creation_topic<'a>(lower: &str, orig: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for p in prefixes {
        if lower.starts_with(p) {
            let rest = orig[p.len()..].trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

fn extract_preserving_case_middle(orig: &str, fallback_lower: &str) -> String {
    let clean = orig
        .trim()
        .trim_start_matches("import ")
        .trim_start_matches("Import ")
        .trim();
    if let Some(pos) = clean.to_lowercase().find("into filmcraft") {
        clean[..pos].trim().to_string()
    } else {
        fallback_lower.to_string()
    }
}

fn extract_file_token(s: &str) -> Option<String> {
    if let Some(q1) = s.find('"') {
        if let Some(q2) = s[q1 + 1..].find('"') {
            return Some(s[q1 + 1..q1 + 1 + q2].to_string());
        }
    }
    for tok in s.split_whitespace().rev() {
        if tok.contains('.') || tok.contains('\\') || tok.contains('/') {
            return Some(tok.trim_matches('"').to_string());
        }
    }
    None
}

fn sanitize_filename(topic: &str) -> String {
    let s: String = topic
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    let trimmed = s.trim_matches('_').chars().take(40).collect::<String>();
    if trimmed.is_empty() { "untitled".into() } else { trimmed }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn build_structured_word_html(topic: &str) -> String {
    let t = escape_html(topic);
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>{t}</title>
<style>
  body {{ font-family: "Calibri", "Segoe UI", sans-serif; color: #1E293B; line-height: 1.55; margin: 36px; }}
  h1 {{ color: #0F4C81; border-bottom: 2px solid #38BDF8; padding-bottom: 8px; font-size: 24pt; }}
  h2 {{ color: #1E3A8A; margin-top: 22px; font-size: 15pt; }}
  .summary {{ background: #F0F9FF; border-left: 4px solid #0284C7; padding: 12px 16px; margin: 14px 0; }}
  table {{ width: 100%; border-collapse: collapse; margin: 16px 0; }}
  th {{ background: #0F4C81; color: #FFFFFF; text-align: left; padding: 8px 10px; }}
  td {{ border: 1px solid #CBD5E1; padding: 8px 10px; }}
  ul {{ margin-left: 20px; }}
</style>
</head>
<body>
  <h1>{t}</h1>
  <div class="summary"><strong>Executive Summary:</strong> Structured offline study and reference brief on <em>{t}</em> prepared by F.R.I.D.A.Y. &amp; WordCraft.</div>
  <h2>1. Core Principles &amp; Scope</h2>
  <ul>
    <li><strong>Definition &amp; Fundamentals:</strong> Formal laws, mechanisms, and key definitions governing {t}.</li>
    <li><strong>Variables &amp; Relationships:</strong> Primary parameters, units, and standard conditions relevant to problem solving.</li>
    <li><strong>Common Exam Pitfalls:</strong> Edge cases, exceptions, and dimensional checks to verify under test conditions.</li>
  </ul>
  <h2>2. Structured Reference Matrix</h2>
  <table>
    <thead>
      <tr><th>Dimension</th><th>Key Highlight</th><th>Application / Formula Note</th></tr>
    </thead>
    <tbody>
      <tr><td>Foundations</td><td>Primary governing laws &amp; terminology</td><td>Verify definitions &amp; SI units before substitution</td></tr>
      <tr><td>Mechanisms</td><td>Step-by-step cause and sequence</td><td>Trace state transitions sequentially</td></tr>
      <tr><td>Practice &amp; PYQ</td><td>Numerical &amp; assertion-reason focus</td><td>Cross-check limiting conditions and exceptions</td></tr>
    </tbody>
  </table>
  <h2>3. Quick Revision Checklist</h2>
  <ul>
    <li>Review diagrams, standard constants, and boundary cases for <strong>{t}</strong>.</li>
    <li>Solve 5 timed multiple-choice numericals after reviewing this sheet.</li>
  </ul>
</body>
</html>
"#
    )
}

fn build_structured_deck_outline(topic: &str) -> String {
    format!(
        "# {topic}\n\
         - Comprehensive Local Study & Briefing Deck\n\
         - Prepared offline via F.R.I.D.A.Y. + DeckCraft\n\n\
         # Agenda & Objectives\n\
         - Understand core definitions and foundational laws of {topic}\n\
         - Examine key formulas, pathways, and comparison criteria\n\
         - Highlight high-yield exam takeaways and practice focus\n\n\
         # Core Concepts & Mechanisms\n\
         - Fundamental principles governing {topic}\n\
         - Primary variables, constraints, and boundary behavior\n\
         - Step-by-step analytical breakdown\n\n\
         # Key Formulas & Comparisons\n\
         - Standard equations and units in SI convention\n\
         - Limiting cases, exceptions, and common misconceptions\n\
         - Structured comparison points for rapid recall\n\n\
         # Summary & Action Checklist\n\
         - Lock in core mechanisms and quantitative rules\n\
         - Practice 5 applied problems to cement retention\n\
         - Review mistakes and log active-recall flashcards\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_artcraft_aliases_and_ext_mapping() {
        assert_eq!(CraftKind::from_alias("filmcraft"), Some(CraftKind::FilmCraft));
        assert_eq!(CraftKind::from_alias("photocraft"), Some(CraftKind::PhotoCraft));
        assert_eq!(CraftKind::from_alias("pdfcraft"), Some(CraftKind::PdfCraft));
        assert_eq!(CraftKind::from_file_ext(Path::new("notes.pdf")), Some(CraftKind::PdfCraft));
        assert_eq!(CraftKind::from_file_ext(Path::new("banner.png")), Some(CraftKind::PhotoCraft));
        assert_eq!(CraftKind::from_file_ext(Path::new("budget.xlsx")), Some(CraftKind::GridCraft));
        assert_eq!(CraftKind::from_file_ext(Path::new("clip.mp4")), Some(CraftKind::FilmCraft));
    }

    #[test]
    fn test_artcraft_discovery_and_cli_creation() {
        let suite = ArtCraftSuite::discover();
        let paths = AppPaths::resolve();

        if Path::new(r"C:\Program Files\ArtCraft\FilmCraft\filmcraft.exe").exists() {
            assert!(suite.apps.contains_key(&CraftKind::FilmCraft));
            let ver = suite.run_cli(CraftKind::FilmCraft, &["--version"]).unwrap();
            assert!(!ver.trim().is_empty());
        }
        if Path::new(r"C:\Program Files\ArtCraft\WordCraft\wordcraft-cli.exe").exists() {
            let (docx, msg) = suite
                .create_formatted_word_doc("Human Cardiac Cycle", &paths, false)
                .unwrap();
            assert!(docx.exists() && std::fs::metadata(&docx).unwrap().len() > 500, "{}", msg);
            let _ = std::fs::remove_file(&docx);
        }
        if Path::new(r"C:\Program Files\ArtCraft\DeckCraft\deckcraft-cli.exe").exists() {
            let (deck, msg) = suite
                .create_deckcraft_presentation("Electrochemistry Nernst", &paths, false)
                .unwrap();
            assert!(deck.exists() && std::fs::metadata(&deck).unwrap().len() > 500, "{}", msg);
            let _ = std::fs::remove_file(&deck);
        }
    }
}
