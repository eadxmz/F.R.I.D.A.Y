use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::coach::ZstdKnowledgeVault;
use crate::doc_gen::{self, DocFormat};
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
        lines.push("Try: create a formatted word doc about the values of log".into());
        lines.push("Try: make a presentation on electrochemistry --academic".into());
        lines.push("Try: create a spreadsheet on values of log".into());
        lines.push("Try: create a proposal about solar microgrids --formal".into());
        lines.push("Try: import clip.mp4 from Videos into filmcraft".into());
        lines.push("Try: open notes.pdf in pdfcraft  |  open budget.xlsx in gridcraft".into());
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

    /// Creates a real researched/computed, image-embedded, context-formatted OOXML document,
    /// slide deck, spreadsheet, or PDF in `Documents\FRIDAY_Exports\` and opens it in ArtCraft.
    pub fn create_formatted_artifact_themed(
        &self,
        topic: &str,
        raw_full_prompt: &str,
        fmt: DocFormat,
        vault: Option<&ZstdKnowledgeVault>,
        paths: &AppPaths,
        enable_web: bool,
        open_gui: bool,
        plugins: Option<&crate::plugins::PluginManager>,
        on_progress: &(dyn Fn(f32, String) + Send + Sync),
    ) -> Result<(PathBuf, String, Vec<String>)> {
        let mut brief = doc_gen::build_research_brief(topic, vault, enable_web, true, on_progress)?;
        let explicit_theme = crate::themes::extract_explicit_theme_flag(raw_full_prompt);
        let mut theme =
            crate::themes::select_theme(brief.context, &brief.raw_topic, explicit_theme.as_deref());
        let mut dirs = crate::plugins::DeckPluginDirectives::default();
        let mut resolved_skills: Vec<String> = Vec::new();
        if let Some(pm) = plugins {
            resolved_skills = pm.resolve_skills_for_prompt(raw_full_prompt);
            if !resolved_skills.is_empty() {
                let topic_copy = brief.raw_topic.clone();
                let mut b_ref = Some(&mut brief);
                dirs = pm.run_hooks_for_skill_list(
                    &resolved_skills,
                    &topic_copy,
                    &mut theme,
                    &mut b_ref,
                );
                if dirs.force_wikimedia_visuals && enable_web && brief.images.len() < 3 {
                    let extra = crate::media_fetch::fetch_topic_images(&brief.raw_topic, 1);
                    brief.images.extend(extra);
                }
            }
        }

        let word_cli = self
            .apps
            .get(&CraftKind::WordCraft)
            .and_then(|a| a.cli_exe.as_deref());
        let out_path =
            doc_gen::save_generated_artifact_themed(&brief, fmt, paths, word_cli, &theme, &dirs)?;

        if let Some(pm) = plugins {
            if !resolved_skills.is_empty() {
                pm.run_postprocess(&resolved_skills, &out_path, &brief.raw_topic);
            }
        }

        let app_hint = match fmt {
            DocFormat::Docx => "wordcraft",
            DocFormat::Pptx => "deckcraft",
            DocFormat::Xlsx => "gridcraft",
            DocFormat::Pdf => "pdfcraft",
        };
        let open_note = if open_gui {
            match self.open_file_in_app(Some(app_hint), Some(&out_path.to_string_lossy())) {
                Ok(m) => m,
                Err(_) => format!("Saved to {}", out_path.display()),
            }
        } else {
            format!("Saved to {}", out_path.display())
        };

        let mut lines = Vec::new();
        lines.push(format!("File: {}", out_path.display()));
        lines.push(format!(
            "Style: {} | Theme: {} | Format: {}",
            brief.context.label(),
            theme.name,
            app_hint
        ));
        if !dirs.applied_skills.is_empty() {
            lines.push(format!("Applied Skills: {}", dirs.applied_skills.join(" + ")));
        }
        lines.push(format!(
            "Content: {} sections | {} tables | {} embedded visuals",
            brief.sections.len(),
            brief.tables.len(),
            brief.images.len()
        ));
        lines.push(open_note.clone());
        if !brief.references.is_empty() {
            lines.push(format!("Sources: {}", brief.references.join(" ; ")));
        }
        let msg = if dirs.applied_skills.is_empty() {
            format!(
                "Created {} '{}' ({} theme). {}",
                app_hint, brief.title, theme.name, open_note
            )
        } else {
            format!(
                "Created {} '{}' using {} ({} theme).",
                app_hint,
                brief.title,
                dirs.applied_skills.join(" + "),
                theme.name
            )
        };
        Ok((out_path, msg, lines))
    }

    pub fn create_formatted_artifact(
        &self,
        topic: &str,
        fmt: DocFormat,
        vault: Option<&ZstdKnowledgeVault>,
        paths: &AppPaths,
        enable_web: bool,
        open_gui: bool,
        on_progress: &(dyn Fn(f32, String) + Send + Sync),
    ) -> Result<(PathBuf, String, Vec<String>)> {
        let brief = doc_gen::build_research_brief(topic, vault, enable_web, true, on_progress)?;
        let word_cli = self
            .apps
            .get(&CraftKind::WordCraft)
            .and_then(|a| a.cli_exe.as_deref());
        let out_path = doc_gen::save_generated_artifact(&brief, fmt, paths, word_cli)?;
        let out_str = out_path.to_string_lossy().into_owned();

        let (app_alias, fmt_label) = match fmt {
            DocFormat::Docx => ("wordcraft", "WordCraft DOCX"),
            DocFormat::Pptx => ("deckcraft", "DeckCraft PPTX"),
            DocFormat::Xlsx => ("gridcraft", "GridCraft XLSX"),
            DocFormat::Pdf => ("pdfcraft", "PdfCraft PDF"),
        };
        if open_gui {
            let _ = self.open_file_in_app(Some(app_alias), Some(&out_str));
        }

        on_progress(1.0, format!("{} ready!", fmt_label));
        let fname = out_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        let summary = format!(
            "Created {} '{}' ({} formatting, {} images, {} tables)",
            fmt_label,
            fname,
            brief.context.label(),
            brief.images.len(),
            brief.tables.len()
        );
        let details = vec![
            summary.clone(),
            format!("Context: {}  |  Title: {}", brief.context.label(), brief.title),
            format!("Path: {}", out_path.display()),
            format!("Sections: {}", brief.sections.iter().map(|s| s.heading.as_str()).collect::<Vec<_>>().join(" | ")),
        ];
        Ok((out_path, summary, details))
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
        vault: Option<&ZstdKnowledgeVault>,
        paths: &AppPaths,
        plugins: Option<&crate::plugins::PluginManager>,
        on_progress: &(dyn Fn(f32, String) + Send + Sync),
    ) -> Result<(String, Vec<String>, Option<PathBuf>)> {
        let trimmed = raw_cmd.trim();
        let lower = trimmed.to_lowercase();

        // 1. WordCraft researched + context-formatted DOCX creation
        if let Some(topic) = extract_creation_topic(
            &lower,
            trimmed,
            &[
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
                "wordcraft create ",
            ],
        ) {
            let (path, msg, lines) = self.create_formatted_artifact_themed(
                topic,
                trimmed,
                DocFormat::Docx,
                vault,
                paths,
                true,
                true,
                plugins,
                on_progress,
            )?;
            return Ok((msg, lines, Some(path)));
        }

        // 2. DeckCraft multi-slide researched PPTX creation
        if let Some(topic) = extract_creation_topic(
            &lower,
            trimmed,
            &[
                "make a deck on ",
                "make a deck about ",
                "create a deck on ",
                "create a deck about ",
                "create deck on ",
                "make a presentation on ",
                "make a presentation about ",
                "create a presentation on ",
                "create a presentation about ",
                "create presentation on ",
                "make slides on ",
                "create slides on ",
                "create slides about ",
                "deckcraft create ",
            ],
        ) {
            let (path, msg, lines) = self.create_formatted_artifact_themed(
                topic,
                trimmed,
                DocFormat::Pptx,
                vault,
                paths,
                true,
                true,
                plugins,
                on_progress,
            )?;
            return Ok((msg, lines, Some(path)));
        }

        // 2a-bis. Explicit plugin mixing (`mix <skill1> + <skill2> for <topic>`)
        if lower.starts_with("mix ") {
            if let Some(for_pos) = lower.find(" for ") {
                let topic = trimmed[for_pos + 5..].trim();
                if !topic.is_empty() {
                    let fmt = if lower.contains("spreadsheet") || lower.contains("excel") || lower.contains("sheet") {
                        DocFormat::Xlsx
                    } else if lower.contains("word") || lower.contains("doc ") || lower.contains("document") {
                        DocFormat::Docx
                    } else if lower.contains("pdf") {
                        DocFormat::Pdf
                    } else {
                        DocFormat::Pptx
                    };
                    let (path, msg, lines) = self.create_formatted_artifact_themed(
                        topic,
                        trimmed,
                        fmt,
                        vault,
                        paths,
                        true,
                        true,
                        plugins,
                        on_progress,
                    )?;
                    return Ok((msg, lines, Some(path)));
                }
            }
        }

        // 2b. GridCraft formula-backed XLSX creation
        if let Some(topic) = extract_creation_topic(
            &lower,
            trimmed,
            &[
                "create a spreadsheet on ",
                "create a spreadsheet about ",
                "create a spreadsheet for ",
                "make a spreadsheet on ",
                "make an excel sheet on ",
                "create an excel sheet on ",
                "create an excel file about ",
                "create excel sheet about ",
                "gridcraft create ",
            ],
        ) {
            let (path, msg, lines) = self.create_formatted_artifact_themed(
                topic,
                trimmed,
                DocFormat::Xlsx,
                vault,
                paths,
                true,
                true,
                plugins,
                on_progress,
            )?;
            return Ok((msg, lines, Some(path)));
        }

        // 2c. PdfCraft PDF creation via styled DOCX -> wordcraft-cli convert
        if let Some(topic) = extract_creation_topic(
            &lower,
            trimmed,
            &[
                "create a pdf about ",
                "create a pdf on ",
                "make a pdf on ",
                "make a pdf about ",
                "pdfcraft create ",
            ],
        ) {
            let (path, msg, lines) = self.create_formatted_artifact(
                topic,
                DocFormat::Pdf,
                vault,
                paths,
                true,
                true,
                on_progress,
            )?;
            return Ok((msg, lines, Some(path)));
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
            return Ok((msg.clone(), vec![msg, format!("Project: {}", proj.display())], Some(proj)));
        }

        // 4. Open / import file into any Craft app with millisecond OS fallback: "open notes.pdf in pdfcraft"
        if lower.contains(" in ") {
            if let Some((left, right)) = lower.split_once(" in ") {
                let app_name = right.trim();
                let orig_left = &trimmed[..left.len()];
                if lower.starts_with("create ") || lower.starts_with("new ") {
                    let msg = self.open_file_in_app(Some(app_name), None)?;
                    return Ok((msg.clone(), vec![msg], None));
                }
                let file_tok = extract_file_token(orig_left).unwrap_or_else(|| orig_left.trim().to_string());
                let resolved = resolve_or_find_file(&file_tok, fast_idx)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(file_tok);
                let msg = self.open_file_in_app(Some(app_name), Some(&resolved))?;
                return Ok((msg.clone(), vec![msg, format!("Opened: {}", resolved)], Some(PathBuf::from(resolved))));
            }
        }

        // 5. Direct CLI diagnostics / conversions: "pdfcraft info ...", "wordcraft convert ...", "gridcraft eval ..."
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() >= 2 {
            if let Some(kind) = CraftKind::from_alias(parts[0]) {
                let sub = parts[1].to_lowercase();
                if matches!(sub.as_str(), "info" | "text" | "probe" | "validate" | "audit" | "inspect" | "eval" | "check") {
                    let rest_args: Vec<&str> = parts[1..].iter().map(|s| s.trim_matches('"')).collect();
                    let output = self.run_cli(kind, &rest_args)?;
                    let lines: Vec<String> = output.lines().take(24).map(String::from).collect();
                    let summary = format!("{} {} complete.", kind.display_name(), sub);
                    return Ok((summary, lines, None));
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
                    return Ok((summary, lines, None));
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
                None,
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
            let (docx, msg, _) = suite
                .create_formatted_artifact("the values of log", DocFormat::Docx, None, &paths, false, false, &|_, _| {})
                .unwrap();
            assert!(docx.exists() && std::fs::metadata(&docx).unwrap().len() > 2000, "{}", msg);
            let txt = suite.run_cli(CraftKind::WordCraft, &["text", &docx.to_string_lossy()]).unwrap();
            assert!(txt.contains("0.3010"), "WordCraft CLI extracted: {}", txt);
            doc_gen::assert_no_boilerplate(&txt).unwrap();
            let _ = std::fs::remove_file(&docx);
        }
        if Path::new(r"C:\Program Files\ArtCraft\DeckCraft\deckcraft-cli.exe").exists() {
            let (deck, msg, _) = suite
                .create_formatted_artifact("the values of log", DocFormat::Pptx, None, &paths, false, false, &|_, _| {})
                .unwrap();
            assert!(deck.exists() && std::fs::metadata(&deck).unwrap().len() > 2000, "{}", msg);
            let info = suite.run_cli(CraftKind::DeckCraft, &["info", &deck.to_string_lossy()]).unwrap();
            assert!(info.contains("slides") || info.contains("Values"), "DeckCraft info: {}", info);
            let _ = std::fs::remove_file(&deck);
        }
        if Path::new(r"C:\Program Files\ArtCraft\GridCraft\gridcraft-cli.exe").exists() {
            let (xlsx, msg, _) = suite
                .create_formatted_artifact("the values of log", DocFormat::Xlsx, None, &paths, false, false, &|_, _| {})
                .unwrap();
            assert!(xlsx.exists() && std::fs::metadata(&xlsx).unwrap().len() > 1500, "{}", msg);
            let chk = suite.run_cli(CraftKind::GridCraft, &["check", &xlsx.to_string_lossy()]).unwrap();
            assert!(!chk.contains("FAIL"), "GridCraft oracle: {}", chk);
            let _ = std::fs::remove_file(&xlsx);
        }
    }
}
