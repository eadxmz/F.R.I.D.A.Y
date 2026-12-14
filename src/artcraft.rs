use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::launcher::LaunchEntry;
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
            "deckcraft" | "deck" | "slides" => Some(Self::DeckCraft),
            "filmcraft" | "film" => Some(Self::FilmCraft),
            "gridcraft" | "grid" | "spreadsheet" => Some(Self::GridCraft),
            "pdfcraft" | "pdf" => Some(Self::PdfCraft),
            "photocraft" | "photo" => Some(Self::PhotoCraft),
            "wordcraft" | "word" => Some(Self::WordCraft),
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

    pub fn status_report(&self) -> Vec<String> {
        if self.apps.is_empty() {
            return vec!["No ArtCraft applications discovered in Program Files or LocalAppData.".into()];
        }
        self.apps
            .values()
            .map(|a| {
                let cli = a
                    .cli_exe
                    .as_ref()
                    .map(|p| format!("CLI: {}", p.file_name().unwrap_or_default().to_string_lossy()))
                    .unwrap_or_else(|| "GUI only".into());
                format!("{} -> {} ({})", a.display_name, a.gui_exe.display(), cli)
            })
            .collect()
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

    pub fn inspect_or_convert(&self, raw_cmd: &str) -> Result<(String, Vec<String>)> {
        let lower = raw_cmd.trim().to_lowercase();

        // e.g., "open notes.pdf in pdfcraft" / "edit banner.png in photocraft" / "create doc in wordcraft"
        if lower.contains(" in ") {
            if let Some((left, right)) = lower.split_once(" in ") {
                let app_name = right.trim();
                let orig_left = &raw_cmd.trim()[..left.len()];
                let file_tok = extract_file_token(orig_left);
                if lower.starts_with("create ") || lower.starts_with("new ") {
                    let msg = self.open_file_in_app(Some(app_name), None)?;
                    return Ok((msg.clone(), vec![msg]));
                }
                let msg = self.open_file_in_app(Some(app_name), file_tok.as_deref())?;
                return Ok((msg.clone(), vec![msg]));
            }
        }

        // e.g., "pdfcraft info file.pdf" / "wordcraft text doc.docx" / "gridcraft info data.xlsx" / "filmcraft probe clip.mp4" / "photocraft info img.png"
        let parts: Vec<&str> = raw_cmd.split_whitespace().collect();
        if parts.len() >= 2 {
            if let Some(kind) = CraftKind::from_alias(parts[0]) {
                let sub = parts[1].to_lowercase();
                if matches!(sub.as_str(), "info" | "text" | "probe" | "validate" | "audit" | "inspect") {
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

        // Fallback: list ArtCraft status
        if lower == "artcraft status" || lower == "artcraft" {
            let rep = self.status_report();
            return Ok((format!("Discovered {} ArtCraft app(s).", self.apps.len()), rep));
        }

        bail!("Not an ArtCraft CLI action")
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
    fn test_artcraft_discovery_and_cli_probe() {
        let suite = ArtCraftSuite::discover();
        // Verify discovery finds installed apps cleanly when present on this Windows machine
        if Path::new(r"C:\Program Files\ArtCraft\FilmCraft\filmcraft.exe").exists() {
            assert!(suite.apps.contains_key(&CraftKind::FilmCraft));
            let ver = suite.run_cli(CraftKind::FilmCraft, &["--version"]).unwrap();
            assert!(!ver.trim().is_empty());
        }
        if Path::new(r"C:\Program Files\ArtCraft\PdfCraft\pdfcraft-cli.exe").exists() {
            assert!(suite.apps.contains_key(&CraftKind::PdfCraft));
        }
    }
}
