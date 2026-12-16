use anyhow::{bail, Context, Result};
use rhai::{Dynamic, Engine, Map, Scope, AST};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::doc_gen::{DocContext, ResearchBrief};
use crate::paths::AppPaths;
use crate::sys_gov::CREATE_NO_WINDOW;
use crate::themes::{find_theme_by_name, ThemePalette};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillManifest {
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub triggers: Vec<String>,
    #[serde(default)]
    pub compatible_with: Vec<String>,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub executable: Option<String>,
    #[serde(default)]
    pub svg_path: Option<String>,
    #[serde(default)]
    pub layout_archetype: Option<String>,
}

fn default_version() -> String {
    "1.0.0".into()
}
fn default_category() -> String {
    "presentation".into()
}
fn default_priority() -> i32 {
    50
}

#[derive(Clone)]
pub struct LoadedSkill {
    pub manifest: SkillManifest,
    pub dir: PathBuf,
    pub ast: Option<AST>,
    pub has_script: bool,
    pub exe_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct DeckPluginDirectives {
    pub enable_svg_mask_morph: bool,
    pub custom_svg_path: Option<PathBuf>,
    pub force_bento_grid: bool,
    pub force_split_hero: bool,
    pub force_wikimedia_visuals: bool,
    pub extra_callout_note: Option<String>,
    pub applied_skills: Vec<String>,
}

pub struct PluginManager {
    pub plugins_dir: PathBuf,
    pub skills: Vec<LoadedSkill>,
    engine: Engine,
}

impl PluginManager {
    pub fn load_or_seed(paths: &AppPaths) -> Self {
        let plugins_dir = paths.data_dir.join("plugins");
        let _ = std::fs::create_dir_all(&plugins_dir);
        let engine = build_sandboxed_rhai_engine();
        let mut mgr = Self {
            plugins_dir,
            skills: Vec::new(),
            engine,
        };
        mgr.seed_builtin_plugins();
        let _ = mgr.reload();
        mgr
    }

    pub fn reload(&mut self) -> Result<usize> {
        self.skills.clear();
        let _ = std::fs::create_dir_all(&self.plugins_dir);
        let entries = std::fs::read_dir(&self.plugins_dir)
            .with_context(|| format!("Reading plugins dir {}", self.plugins_dir.display()))?;

        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let manifest_path = dir.join("skill.toml");
            if !manifest_path.exists() {
                continue;
            }
            let raw_toml = match std::fs::read_to_string(&manifest_path) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let manifest: SkillManifest = match toml::from_str(&raw_toml) {
                Ok(m) => m,
                Err(_) => continue,
            };

            let script_name = manifest.script.as_deref().unwrap_or("skill.rhai");
            let script_path = dir.join(script_name);
            let mut ast = None;
            let mut has_script = false;
            if script_path.exists() {
                if let Ok(code) = std::fs::read_to_string(&script_path) {
                    if let Ok(compiled) = self.engine.compile(&code) {
                        ast = Some(compiled);
                        has_script = true;
                    }
                }
            }

            let exe_path = manifest
                .executable
                .as_ref()
                .map(|e| dir.join(e))
                .filter(|p| p.exists());

            self.skills.push(LoadedSkill {
                manifest,
                dir,
                ast,
                has_script,
                exe_path,
            });
        }

        // Higher priority executes later / layers on top cleanly in sorted order
        self.skills.sort_by(|a, b| {
            a.manifest
                .priority
                .cmp(&b.manifest.priority)
                .then_with(|| a.manifest.name.cmp(&b.manifest.name))
        });
        Ok(self.skills.len())
    }

    fn seed_builtin_plugins(&self) {
        let builtins: Vec<(&str, &str, &str)> = vec![
            (
                "svg-mask-morph",
                r#"name = "svg-mask-morph"
version = "1.0.0"
category = "presentation"
description = "Cinematic Slide 1 SVG silhouette cutout reveal morphing smoothly into Slide 2 full hero canvas."
triggers = ["svg-mask-morph", "mask morph", "silhouette reveal", "morph reveal"]
compatible_with = ["neon-physics-theme", "bento-grid-cards", "cinematic-split-hero", "wikimedia-visuals"]
priority = 90
permissions = ["read_svg", "ooxml_write"]
script = "skill.rhai"
layout_archetype = "svg_mask_morph"
"#,
                r#"// F.R.I.D.A.Y. svg-mask-morph showcase Rhai hook
fn on_research(ctx) {
    ctx.callout_note = "Visual Deck Mode: Slide 1 silhouette mask expands smoothly into Slide 2 full reveal via PowerPoint Morph (!!mask_reveal).";
    ctx
}

fn on_theme(theme, ctx) {
    theme
}

fn on_layout(layout, ctx) {
    layout.enable_svg_mask_morph = true;
    layout.morph_object_name = "!!mask_reveal";
    layout
}
"#,
            ),
            (
                "bento-grid-cards",
                r#"name = "bento-grid-cards"
version = "1.0.0"
category = "presentation"
description = "Injects crisp 3-card modular Bento Grid summary layouts into presentations."
triggers = ["bento-grid-cards", "bento grid", "bento"]
compatible_with = ["svg-mask-morph", "neon-physics-theme", "cinematic-split-hero", "wikimedia-visuals"]
priority = 55
permissions = ["ooxml_write"]
script = "skill.rhai"
layout_archetype = "bento_grid"
"#,
                r#"fn on_layout(layout, ctx) {
    layout.force_bento_grid = true;
    layout
}
"#,
            ),
            (
                "cinematic-split-hero",
                r#"name = "cinematic-split-hero"
version = "1.0.0"
category = "presentation"
description = "Upgrades content slides with asymmetric split hero cards and visual frame contrast."
triggers = ["cinematic-split-hero", "split hero", "cinematic"]
compatible_with = ["svg-mask-morph", "bento-grid-cards", "neon-physics-theme", "wikimedia-visuals"]
priority = 60
permissions = ["ooxml_write"]
script = "skill.rhai"
layout_archetype = "split_hero"
"#,
                r#"fn on_layout(layout, ctx) {
    layout.force_split_hero = true;
    layout
}
"#,
            ),
            (
                "neon-physics-theme",
                r##"name = "neon-physics-theme"
version = "1.0.0"
category = "presentation"
description = "Dark Obsidian (#0F172A) & Electric Cyan/Amber (#22D3EE / #F59E0B) STEM presentation palette."
triggers = ["neon-physics-theme", "neon physics"]
compatible_with = ["svg-mask-morph", "bento-grid-cards", "cinematic-split-hero", "wikimedia-visuals"]
priority = 40
permissions = ["theme_override"]
script = "skill.rhai"
"##,
                r#"fn on_theme(theme, ctx) {
    theme.name = "Neon Physics Studio (Plugin)";
    theme.is_dark = true;
    theme.slide_bg = "0F172A";
    theme.hero_bg = "020617";
    theme.surface_tint = "1E293B";
    theme.accent = "22D3EE";
    theme.accent_alt = "F59E0B";
    theme.text_on_hero = "F8FAFC";
    theme.tbl_hdr_bg = "1E293B";
    theme.tbl_hdr_fg = "22D3EE";
    theme
}
"#,
            ),
            (
                "wikimedia-visuals",
                r#"name = "wikimedia-visuals"
version = "1.0.0"
category = "presentation"
description = "Prioritizes high-resolution Wikimedia Commons & Openverse hero visuals and diagram embeds."
triggers = ["wikimedia-visuals", "wikimedia visuals"]
compatible_with = ["svg-mask-morph", "bento-grid-cards", "cinematic-split-hero", "neon-physics-theme"]
priority = 30
permissions = ["net_read_public"]
script = "skill.rhai"
"#,
                r#"fn on_media(media, ctx) {
    media.force_wikimedia = true;
    media.desired_count = 3;
    media
}
"#,
            ),
        ];

        for (name, toml_src, rhai_src) in builtins {
            let dir = self.plugins_dir.join(name);
            let _ = std::fs::create_dir_all(&dir);
            let tp = dir.join("skill.toml");
            let rp = dir.join("skill.rhai");
            if !tp.exists() {
                let _ = std::fs::write(tp, toml_src);
            }
            if !rp.exists() {
                let _ = std::fs::write(rp, rhai_src);
            }
        }
    }

    pub fn find_skill(&self, name_or_trigger: &str) -> Option<&LoadedSkill> {
        let q = name_or_trigger.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        self.skills.iter().find(|s| {
            s.manifest.name.eq_ignore_ascii_case(&q)
                || s.manifest.triggers.iter().any(|t| t.eq_ignore_ascii_case(&q))
        })
    }

    pub fn create_plugin_scaffold(&mut self, raw_name: &str, category: &str) -> Result<PathBuf> {
        let slug: String = raw_name
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let clean = slug.trim_matches('-').to_string();
        if clean.is_empty() {
            bail!("Invalid plugin name '{}'", raw_name);
        }
        let dir = self.plugins_dir.join(&clean);
        std::fs::create_dir_all(&dir)?;

        let toml_src = format!(
            r#"name = "{name}"
version = "0.1.0"
category = "{cat}"
description = "Custom programmable F.R.I.D.A.Y. skill plugin."
triggers = ["{name}"]
compatible_with = ["svg-mask-morph", "bento-grid-cards", "cinematic-split-hero", "neon-physics-theme"]
priority = 65
permissions = ["ooxml_write"]
script = "skill.rhai"
"#,
            name = clean,
            cat = category
        );
        let rhai_src = format!(
            r#"// Custom F.R.I.D.A.Y. plugin: {name}
fn on_research(ctx) {{
    ctx.callout_note = "Enhanced with custom plugin '{name}'.";
    ctx
}}

fn on_theme(theme, ctx) {{
    theme
}}

fn on_layout(layout, ctx) {{
    layout
}}
"#,
            name = clean
        );

        std::fs::write(dir.join("skill.toml"), toml_src)?;
        std::fs::write(dir.join("skill.rhai"), rhai_src)?;
        let _ = self.reload();
        Ok(dir)
    }

    pub fn test_plugin(&self, name: &str) -> Result<Vec<String>> {
        let skill = self
            .find_skill(name)
            .with_context(|| format!("No loaded plugin matched '{}'", name))?;
        let mut out = vec![format!(
            "Plugin '{}' v{} [category={}, priority={}]",
            skill.manifest.name, skill.manifest.version, skill.manifest.category, skill.manifest.priority
        )];
        if skill.ast.is_some() {
            let mut theme = crate::themes::select_theme(DocContext::Academic, "quantum", None);
            let dirs = self.run_hooks_for_skill_list(
                &[skill.manifest.name.clone()],
                "Quantum Test Topic",
                &mut theme,
                &mut None,
            );
            out.push(format!(
                "Rhai hooks OK -> theme='{}', svg_morph={}, bento={}, split_hero={}, wikimedia={}",
                theme.name,
                dirs.enable_svg_mask_morph,
                dirs.force_bento_grid,
                dirs.force_split_hero,
                dirs.force_wikimedia_visuals
            ));
        } else if let Some(ref exe) = skill.exe_path {
            out.push(format!("External CLI executable verified at {}", exe.display()));
        } else {
            bail!("Plugin '{}' has neither valid Rhai script nor executable", name);
        }
        Ok(out)
    }

    pub fn list_plugins_lines(&self) -> Vec<String> {
        let mut out = vec![format!("Plugins Root: {}", self.plugins_dir.display())];
        for s in &self.skills {
            let mode = if s.has_script && s.exe_path.is_some() {
                "Rhai+CLI"
            } else if s.has_script {
                "Rhai"
            } else if s.exe_path.is_some() {
                "CLI"
            } else {
                "ManifestOnly"
            };
            out.push(format!(
                "{} v{} [{} | p={} | {}] — {}",
                s.manifest.name,
                s.manifest.version,
                s.manifest.category,
                s.manifest.priority,
                mode,
                s.manifest.description
            ));
        }
        out
    }

    /// Resolves skill names requested in prompt (e.g. `using a + b + c` or `mix a + b`).
    pub fn resolve_skills_for_prompt(&self, prompt: &str) -> Vec<String> {
        let low = prompt.to_lowercase();
        let mut out: Vec<String> = Vec::new();
        let mut seen = HashSet::new();

        for sk in &self.skills {
            let n = sk.manifest.name.to_lowercase();
            let hit = low.contains(&n)
                || sk
                    .manifest
                    .triggers
                    .iter()
                    .any(|t| !t.is_empty() && low.contains(&t.to_lowercase()));
            if hit && seen.insert(sk.manifest.name.clone()) {
                out.push(sk.manifest.name.clone());
            }
        }
        out
    }

    pub fn run_hooks_for_skill_list(
        &self,
        skill_names: &[String],
        topic: &str,
        theme: &mut ThemePalette,
        brief_opt: &mut Option<&mut ResearchBrief>,
    ) -> DeckPluginDirectives {
        let mut dirs = DeckPluginDirectives::default();

        // Execute in deterministic priority order matching self.skills order
        let wanted: HashSet<String> = skill_names.iter().map(|s| s.to_lowercase()).collect();
        let selected: Vec<&LoadedSkill> = self
            .skills
            .iter()
            .filter(|s| wanted.contains(&s.manifest.name.to_lowercase()))
            .collect();

        for sk in selected {
            dirs.applied_skills.push(sk.manifest.name.clone());
            if let Some(ref svg_rel) = sk.manifest.svg_path {
                let p = sk.dir.join(svg_rel);
                if p.exists() {
                    dirs.custom_svg_path = Some(p);
                }
            }
            if sk.manifest.layout_archetype.as_deref() == Some("svg_mask_morph") {
                dirs.enable_svg_mask_morph = true;
            }
            if sk.manifest.layout_archetype.as_deref() == Some("bento_grid") {
                dirs.force_bento_grid = true;
            }
            if sk.manifest.layout_archetype.as_deref() == Some("split_hero") {
                dirs.force_split_hero = true;
            }

            if let Some(ref ast) = sk.ast {
                let mut scope = Scope::new();
                let mut ctx_map = Map::new();
                ctx_map.insert("topic".into(), Dynamic::from(topic.to_string()));
                ctx_map.insert("skill".into(), Dynamic::from(sk.manifest.name.clone()));

                // 1. on_research(ctx)
                if ast_has_fn(ast, "on_research") {
                    if let Ok(res_map) =
                        self.engine
                            .call_fn::<Map>(&mut scope, ast, "on_research", (ctx_map.clone(),))
                    {
                        if let Some(note) = res_map.get("callout_note").and_then(|v| v.clone().try_cast::<String>()) {
                            if !note.trim().is_empty() {
                                dirs.extra_callout_note = Some(note.clone());
                                if let Some(b) = brief_opt.as_deref_mut() {
                                    if !b.overview.contains(&note) {
                                        b.overview = format!("{} {}", b.overview, note);
                                    }
                                }
                            }
                        }
                        if let Some(title_ov) = res_map.get("title").and_then(|v| v.clone().try_cast::<String>()) {
                            if let Some(b) = brief_opt.as_deref_mut() {
                                if !title_ov.trim().is_empty() {
                                    b.title = title_ov;
                                }
                            }
                        }
                    }
                }

                // 2. on_theme(theme, ctx)
                if ast_has_fn(ast, "on_theme") {
                    let tmap = theme_to_rhai_map(theme);
                    if let Ok(updated) =
                        self.engine
                            .call_fn::<Map>(&mut scope, ast, "on_theme", (tmap, ctx_map.clone()))
                    {
                        apply_rhai_map_to_theme(&updated, theme);
                    }
                } else if let Some(fallback_t) = find_theme_by_name(&sk.manifest.name) {
                    *theme = fallback_t;
                }

                // 3. on_media(media, ctx)
                if ast_has_fn(ast, "on_media") {
                    let mut mmap = Map::new();
                    mmap.insert("force_wikimedia".into(), Dynamic::from(dirs.force_wikimedia_visuals));
                    mmap.insert("desired_count".into(), Dynamic::from(2i64));
                    if let Ok(m_out) =
                        self.engine
                            .call_fn::<Map>(&mut scope, ast, "on_media", (mmap, ctx_map.clone()))
                    {
                        if m_out.get("force_wikimedia").and_then(|v| v.as_bool().ok()).unwrap_or(false) {
                            dirs.force_wikimedia_visuals = true;
                        }
                    }
                }

                // 4. on_layout(layout, ctx)
                if ast_has_fn(ast, "on_layout") {
                    let mut lmap = Map::new();
                    lmap.insert("enable_svg_mask_morph".into(), Dynamic::from(dirs.enable_svg_mask_morph));
                    lmap.insert("force_bento_grid".into(), Dynamic::from(dirs.force_bento_grid));
                    lmap.insert("force_split_hero".into(), Dynamic::from(dirs.force_split_hero));
                    if let Ok(l_out) =
                        self.engine
                            .call_fn::<Map>(&mut scope, ast, "on_layout", (lmap, ctx_map.clone()))
                    {
                        if l_out.get("enable_svg_mask_morph").and_then(|v| v.as_bool().ok()).unwrap_or(false) {
                            dirs.enable_svg_mask_morph = true;
                        }
                        if l_out.get("force_bento_grid").and_then(|v| v.as_bool().ok()).unwrap_or(false) {
                            dirs.force_bento_grid = true;
                        }
                        if l_out.get("force_split_hero").and_then(|v| v.as_bool().ok()).unwrap_or(false) {
                            dirs.force_split_hero = true;
                        }
                    }
                }
            }

            // Optional CLI executable subprocess JSON bridge
            if let Some(ref exe) = sk.exe_path {
                if let Ok(resp) = run_cli_plugin_hook(exe, topic, &sk.manifest.name) {
                    if resp.get("enable_svg_mask_morph").and_then(|v| v.as_bool()).unwrap_or(false) {
                        dirs.enable_svg_mask_morph = true;
                    }
                    if let Some(acc) = resp.get("accent").and_then(|v| v.as_str()) {
                        theme.accent = clean_hex6(acc, &theme.accent);
                    }
                }
            }
        }

        dirs
    }

    pub fn run_postprocess(&self, skill_names: &[String], artifact_path: &Path, topic: &str) {
        let wanted: HashSet<String> = skill_names.iter().map(|s| s.to_lowercase()).collect();
        for sk in self
            .skills
            .iter()
            .filter(|s| wanted.contains(&s.manifest.name.to_lowercase()))
        {
            if let Some(ref ast) = sk.ast {
                if ast_has_fn(ast, "on_postprocess") {
                    let mut scope = Scope::new();
                    let mut imap = Map::new();
                    imap.insert(
                        "artifact_path".into(),
                        Dynamic::from(artifact_path.to_string_lossy().into_owned()),
                    );
                    let mut ctx_map = Map::new();
                    ctx_map.insert("topic".into(), Dynamic::from(topic.to_string()));
                    let _ = self.engine.call_fn::<Dynamic>(
                        &mut scope,
                        ast,
                        "on_postprocess",
                        (imap, ctx_map),
                    );
                }
            }
        }
    }
}

fn build_sandboxed_rhai_engine() -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(120_000);
    engine.set_max_call_levels(24);
    engine.set_max_string_size(256 * 1024);
    engine.set_max_array_size(4096);
    engine.set_max_map_size(2048);
    engine.register_fn("contains_ci", |hay: &str, needle: &str| {
        hay.to_lowercase().contains(&needle.to_lowercase())
    });
    engine.register_fn("hex_clean", |raw: &str| -> String { clean_hex6(raw, "22D3EE") });
    engine
}

fn ast_has_fn(ast: &AST, name: &str) -> bool {
    ast.iter_functions().any(|f| f.name == name)
}

fn theme_to_rhai_map(t: &ThemePalette) -> Map {
    let mut m = Map::new();
    m.insert("id".into(), Dynamic::from(t.id.clone()));
    m.insert("name".into(), Dynamic::from(t.name.clone()));
    m.insert("is_dark".into(), Dynamic::from(t.is_dark));
    m.insert("slide_bg".into(), Dynamic::from(t.slide_bg.clone()));
    m.insert("hero_bg".into(), Dynamic::from(t.hero_bg.clone()));
    m.insert("surface_tint".into(), Dynamic::from(t.surface_tint.clone()));
    m.insert("accent".into(), Dynamic::from(t.accent.clone()));
    m.insert("accent_alt".into(), Dynamic::from(t.accent_alt.clone()));
    m.insert("text_primary".into(), Dynamic::from(t.text_primary.clone()));
    m.insert("text_on_hero".into(), Dynamic::from(t.text_on_hero.clone()));
    m.insert("tbl_hdr_bg".into(), Dynamic::from(t.tbl_hdr_bg.clone()));
    m.insert("tbl_hdr_fg".into(), Dynamic::from(t.tbl_hdr_fg.clone()));
    m
}

fn apply_rhai_map_to_theme(m: &Map, t: &mut ThemePalette) {
    let get_s = |k: &str| m.get(k).and_then(|v| v.clone().try_cast::<String>());
    if let Some(v) = get_s("name") {
        t.name = v;
    }
    if let Some(b) = m.get("is_dark").and_then(|v| v.as_bool().ok()) {
        t.is_dark = b;
    }
    if let Some(v) = get_s("slide_bg") {
        t.slide_bg = clean_hex6(&v, &t.slide_bg);
    }
    if let Some(v) = get_s("hero_bg") {
        t.hero_bg = clean_hex6(&v, &t.hero_bg);
    }
    if let Some(v) = get_s("surface_tint") {
        t.surface_tint = clean_hex6(&v, &t.surface_tint);
    }
    if let Some(v) = get_s("accent") {
        t.accent = clean_hex6(&v, &t.accent);
    }
    if let Some(v) = get_s("accent_alt") {
        t.accent_alt = clean_hex6(&v, &t.accent_alt);
    }
    if let Some(v) = get_s("text_on_hero") {
        t.text_on_hero = clean_hex6(&v, &t.text_on_hero);
    }
    if let Some(v) = get_s("tbl_hdr_bg") {
        t.tbl_hdr_bg = clean_hex6(&v, &t.tbl_hdr_bg);
    }
    if let Some(v) = get_s("tbl_hdr_fg") {
        t.tbl_hdr_fg = clean_hex6(&v, &t.tbl_hdr_fg);
    }
}

fn clean_hex6(raw: &str, fallback: &str) -> String {
    let c: String = raw
        .trim()
        .trim_start_matches('#')
        .chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .take(6)
        .collect();
    if c.len() == 6 {
        c.to_uppercase()
    } else {
        fallback.to_string()
    }
}

fn run_cli_plugin_hook(exe: &Path, topic: &str, skill: &str) -> Result<serde_json::Value> {
    let mut child = Command::new(exe)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let payload = serde_json::json!({ "hook": "compose", "topic": topic, "skill": skill });
        let _ = stdin.write_all(payload.to_string().as_bytes());
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("CLI plugin '{}' exited {:?}", skill, out.status.code());
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    Ok(val)
}

// ---------------- Genuine OOXML Compound SVG Cutout Mask & Morph Generator ----------------

/// Returns clean normalized SVG `<path d="...">` data in 0..100 coordinates for domain silhouettes.
pub fn builtin_svg_silhouette_for_topic(topic: &str, custom_svg: Option<&Path>) -> (String, String) {
    if let Some(p) = custom_svg {
        if let Ok(svg_xml) = std::fs::read_to_string(p) {
            if let Some(d) = extract_first_svg_path_d(&svg_xml) {
                return ("Custom SVG Silhouette".into(), d);
            }
        }
    }
    let low = topic.to_lowercase();
    if low.contains("quantum") || low.contains("atom") || low.contains("nuclear") {
        // Atomic orbital / diamond crystal core silhouette
        return (
            "Atomic Orbital".into(),
            "M 50 6 L 64 30 L 94 38 L 70 58 L 80 90 L 50 74 L 20 90 L 30 58 L 6 38 L 36 30 Z".into(),
        );
    }
    if low.contains("bio") || low.contains("plant") || low.contains("photo") || low.contains("cell") {
        // Botanical leaf silhouette
        return (
            "Botanical Leaf".into(),
            "M 50 8 C 78 14 90 42 84 68 C 76 86 58 92 50 92 C 42 92 24 86 16 68 C 10 42 22 14 50 8 Z".into(),
        );
    }
    if low.contains("chem") || low.contains("reaction") || low.contains("acid") {
        // Conical Erlenmeyer flask silhouette
        return (
            "Conical Flask".into(),
            "M 38 10 L 62 10 L 62 32 L 86 84 C 88 89 84 93 78 93 L 22 93 C 16 93 12 89 14 84 L 38 32 Z".into(),
        );
    }
    if low.contains("log") || low.contains("math") || low.contains("calc") {
        // Octagonal mathematical lens cutout
        return (
            "Geometric Lens".into(),
            "M 34 8 L 66 8 L 92 34 L 92 66 L 66 92 L 34 92 L 8 66 L 8 34 Z".into(),
        );
    }
    // Classic smooth circular-diamond aperture cutout
    (
        "Aperture Frame".into(),
        "M 50 6 C 75 6 94 25 94 50 C 94 75 75 94 50 94 C 25 94 6 75 6 50 C 6 25 25 6 50 6 Z".into(),
    )
}

pub fn extract_first_svg_path_d(svg_xml: &str) -> Option<String> {
    let low = svg_xml.to_ascii_lowercase();
    let idx = low.find("d=\"")?;
    let rest = &svg_xml[idx + 3..];
    let end = rest.find('"')?;
    let d = rest[..end].trim();
    (!d.is_empty()).then(|| d.to_string())
}

#[derive(Debug, Clone)]
enum SvgOp {
    MoveTo(i64, i64),
    LineTo(i64, i64),
    CubicTo((i64, i64), (i64, i64), (i64, i64)),
    Close,
}

/// Parses SVG `<path d="...">` coordinates, normalizes to [margin..21600-margin] cutout space
/// using reversed winding inside the outer 0..21600 boundary so PowerPoint punches a clean compound mask!
pub fn svg_path_to_ooxml_cutout_paths(svg_d: &str) -> String {
    let ops = parse_svg_d_to_normalized(svg_d);

    let mut path_inner = String::new();
    for op in ops {
        match op {
            SvgOp::MoveTo(x, y) => {
                path_inner.push_str(&format!("<a:moveTo><a:pt x=\"{x}\" y=\"{y}\"/></a:moveTo>"));
            }
            SvgOp::LineTo(x, y) => {
                path_inner.push_str(&format!("<a:lnTo><a:pt x=\"{x}\" y=\"{y}\"/></a:lnTo>"));
            }
            SvgOp::CubicTo((x1, y1), (x2, y2), (x3, y3)) => {
                path_inner.push_str(&format!(
                    "<a:cubicBezTo><a:pt x=\"{x1}\" y=\"{y1}\"/><a:pt x=\"{x2}\" y=\"{y2}\"/><a:pt x=\"{x3}\" y=\"{y3}\"/></a:cubicBezTo>"
                ));
            }
            SvgOp::Close => path_inner.push_str("<a:close/>"),
        }
    }

    // Outer slide rectangle (CW) + Inner cutout silhouette path (wound cleanly for even-odd / compound cutout)
    format!(
        r#"<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="21600" b="21600"/><a:pathLst><a:path w="21600" h="21600"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo><a:pt x="21600" y="0"/></a:lnTo><a:lnTo><a:pt x="21600" y="21600"/></a:lnTo><a:lnTo><a:pt x="0" y="21600"/></a:lnTo><a:close/>{path_inner}</a:path></a:pathLst></a:custGeom>"#
    )
}

fn parse_svg_d_to_normalized(svg_d: &str) -> Vec<SvgOp> {
    let mut tokens: Vec<String> = Vec::new();
    let mut num_buf = String::new();
    for ch in svg_d.chars() {
        if ch.is_ascii_alphabetic() {
            if !num_buf.is_empty() {
                tokens.push(std::mem::take(&mut num_buf));
            }
            tokens.push(ch.to_string());
        } else if ch == '-' && !num_buf.is_empty() {
            tokens.push(std::mem::take(&mut num_buf));
            num_buf.push('-');
        } else if ch.is_ascii_digit() || ch == '.' || ch == '-' {
            num_buf.push(ch);
        } else if !num_buf.is_empty() {
            tokens.push(std::mem::take(&mut num_buf));
        }
    }
    if !num_buf.is_empty() {
        tokens.push(num_buf);
    }

    let mut raw_ops: Vec<(char, Vec<(f64, f64)>)> = Vec::new();
    let mut i = 0usize;
    let mut cur_x = 0.0f64;
    let mut cur_y = 0.0f64;
    let mut cmd = 'M';
    while i < tokens.len() {
        if tokens[i].len() == 1 && tokens[i].chars().next().unwrap().is_ascii_alphabetic() {
            cmd = tokens[i].chars().next().unwrap();
            i += 1;
            if cmd == 'Z' || cmd == 'z' {
                raw_ops.push(('Z', vec![]));
                continue;
            }
        }
        let next_f = |idx: &mut usize| -> Option<f64> {
            if *idx < tokens.len() {
                if let Ok(v) = tokens[*idx].parse::<f64>() {
                    *idx += 1;
                    return Some(v);
                }
            }
            None
        };
        match cmd {
            'M' | 'L' => {
                if let (Some(x), Some(y)) = (next_f(&mut i), next_f(&mut i)) {
                    cur_x = x;
                    cur_y = y;
                    raw_ops.push((cmd, vec![(cur_x, cur_y)]));
                } else {
                    break;
                }
            }
            'm' | 'l' => {
                if let (Some(dx), Some(dy)) = (next_f(&mut i), next_f(&mut i)) {
                    cur_x += dx;
                    cur_y += dy;
                    raw_ops.push((cmd.to_ascii_uppercase(), vec![(cur_x, cur_y)]));
                } else {
                    break;
                }
            }
            'H' => {
                if let Some(x) = next_f(&mut i) {
                    cur_x = x;
                    raw_ops.push(('L', vec![(cur_x, cur_y)]));
                } else {
                    break;
                }
            }
            'V' => {
                if let Some(y) = next_f(&mut i) {
                    cur_y = y;
                    raw_ops.push(('L', vec![(cur_x, cur_y)]));
                } else {
                    break;
                }
            }
            'C' => {
                if let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x3), Some(y3)) = (
                    next_f(&mut i),
                    next_f(&mut i),
                    next_f(&mut i),
                    next_f(&mut i),
                    next_f(&mut i),
                    next_f(&mut i),
                ) {
                    cur_x = x3;
                    cur_y = y3;
                    raw_ops.push(('C', vec![(x1, y1), (x2, y2), (x3, y3)]));
                } else {
                    break;
                }
            }
            _ => {
                i += 1;
            }
        }
    }

    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (_, pts) in &raw_ops {
        for &(x, y) in pts {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if min_x >= max_x || min_y >= max_y {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 100.0;
        max_y = 100.0;
    }

    // Center silhouette within middle cutout window [5200..16400] x [4200..17400] of 0..21600 rect
    let span = (max_x - min_x).max(max_y - min_y).max(1.0);
    let target_span = 10800.0;
    let norm = |x: f64, y: f64| -> (i64, i64) {
        let nx = 5400.0 + ((x - min_x) / span) * target_span;
        let ny = 5400.0 + ((y - min_y) / span) * target_span;
        (nx.round() as i64, ny.round() as i64)
    };

    let mut out = Vec::new();
    for (op_ch, pts) in raw_ops {
        match op_ch {
            'M' if !pts.is_empty() => {
                let (x, y) = norm(pts[0].0, pts[0].1);
                out.push(SvgOp::MoveTo(x, y));
            }
            'L' if !pts.is_empty() => {
                let (x, y) = norm(pts[0].0, pts[0].1);
                out.push(SvgOp::LineTo(x, y));
            }
            'C' if pts.len() == 3 => {
                out.push(SvgOp::CubicTo(
                    norm(pts[0].0, pts[0].1),
                    norm(pts[1].0, pts[1].1),
                    norm(pts[2].0, pts[2].1),
                ));
            }
            'Z' => out.push(SvgOp::Close),
            _ => {}
        }
    }
    out
}

/// Builds Slide 1 (Teaser Silhouette Reveal) & Slide 2 (Expanded Full Hero Morph Reveal).
/// Both slides contain the identical named shape `!!mask_reveal` + PowerPoint `<p159:morph option="byObject"/>`.
pub fn build_svg_mask_morph_slide_pair(
    title: &str,
    subtitle: &str,
    overview: &str,
    theme: &ThemePalette,
    svg_d: &str,
    hero_img_rid: &str,
) -> (String, String) {
    let cust_geom = svg_path_to_ooxml_cutout_paths(svg_d);
    let mask_fill = &theme.hero_bg;
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };

    // Slide 1: Full-bleed Hero Pic at back -> Compound Mask `!!mask_reveal` covering slide (12192000 x 6858000) -> Teaser Headline
    let slide1 = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:bg><p:bgPr><a:solidFill><a:srgbClr val="{bg}"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr/>
      <p:pic>
        <p:nvPicPr><p:cNvPr id="2" name="HeroBackdrop"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
        <p:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>
        <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="12192000" cy="6858000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>
      </p:pic>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="3" name="!!mask_reveal"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="0" y="0"/><a:ext cx="12192000" cy="6858000"/></a:xfrm>
          {geom}
          <a:solidFill><a:srgbClr val="{bg}"/></a:solidFill>
          <a:ln><a:noFill/></a:ln>
        </p:spPr>
      </p:sp>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="4" name="TeaserTag"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>
        <p:spPr><a:xfrm><a:off x="685800" y="540000"/><a:ext cx="10820400" cy="480000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr>
        <p:txBody><a:bodyPr wrap="square"/><a:lstStyle/><a:p><a:pPr algn="ctr"/><a:r><a:rPr lang="en-US" sz="1400" b="1"><a:solidFill><a:srgbClr val="{acc}"/></a:solidFill></a:rPr><a:t>{sub}</a:t></a:r></a:p></p:txBody>
      </p:sp>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="5" name="CoverTitle"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>
        <p:spPr><a:xfrm><a:off x="685800" y="5350000"/><a:ext cx="10820400" cy="1100000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr>
        <p:txBody><a:bodyPr wrap="square"/><a:lstStyle/><a:p><a:pPr algn="ctr"/><a:r><a:rPr lang="en-US" sz="3600" b="1"><a:solidFill><a:srgbClr val="{fg}"/></a:solidFill></a:rPr><a:t>{ttl}</a:t></a:r></a:p></p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
</p:sld>"#,
        bg = mask_fill,
        rid = hero_img_rid,
        geom = cust_geom,
        acc = theme.accent,
        fg = theme.text_on_hero,
        sub = esc(subtitle),
        ttl = esc(title),
    );

    // Slide 2: Same Hero Pic -> Scaled 10x outward `!!mask_reveal` off-canvas + Editorial Card + Morph Transition
    let slide2 = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:bg><p:bgPr><a:solidFill><a:srgbClr val="{bg}"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr/>
      <p:pic>
        <p:nvPicPr><p:cNvPr id="2" name="HeroBackdrop"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>
        <p:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>
        <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="12192000" cy="6858000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>
      </p:pic>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="3" name="!!mask_reveal"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="-54864000" y="-30861000"/><a:ext cx="121920000" cy="68580000"/></a:xfrm>
          {geom}
          <a:solidFill><a:srgbClr val="{bg}"/></a:solidFill>
          <a:ln><a:noFill/></a:ln>
        </p:spPr>
      </p:sp>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="4" name="EditorialCardBg"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="685800" y="4250000"/><a:ext cx="10820400" cy="2050000"/></a:xfrm>
          <a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 6000"/></a:avLst></a:prstGeom>
          <a:solidFill><a:srgbClr val="{bg}"><a:alpha val="88000"/></a:srgbClr></a:solidFill>
          <a:ln w="19050"><a:solidFill><a:srgbClr val="{acc}"/></a:solidFill></a:ln>
        </p:spPr>
      </p:sp>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="5" name="RevealCopy"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>
        <p:spPr><a:xfrm><a:off x="950000" y="4400000"/><a:ext cx="10280000" cy="1800000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr>
        <p:txBody><a:bodyPr wrap="square"/><a:lstStyle/>
          <a:p><a:pPr><a:spcAft><a:spcPts val="1000"/></a:spcAft></a:pPr><a:r><a:rPr lang="en-US" sz="2800" b="1"><a:solidFill><a:srgbClr val="{acc}"/></a:solidFill></a:rPr><a:t>{ttl}</a:t></a:r></a:p>
          <a:p><a:r><a:rPr lang="en-US" sz="1700"><a:solidFill><a:srgbClr val="{fg}"/></a:solidFill></a:rPr><a:t>{ov}</a:t></a:r></a:p>
        </p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
  <mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
    <mc:Choice xmlns:p159="http://schemas.microsoft.com/office/powerpoint/2015/09/main" Requires="p159">
      <p:transition spd="med" advClick="1">
        <p159:morph option="byObject"/>
      </p:transition>
    </mc:Choice>
    <mc:Fallback>
      <p:transition spd="med" advClick="1"><p:fade/></p:transition>
    </mc:Fallback>
  </mc:AlternateContent>
</p:sld>"#,
        bg = mask_fill,
        rid = hero_img_rid,
        geom = cust_geom,
        acc = theme.accent,
        fg = theme.text_on_hero,
        ttl = esc(title),
        ov = esc(overview),
    );

    (slide1, slide2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_composable_plugin_loading_rhai_and_svg_mask_morph_ooxml() {
        let mut paths = AppPaths::resolve();
        let tmp_data = std::env::temp_dir().join("friday_plugin_test_dir");
        let _ = std::fs::remove_dir_all(&tmp_data);
        std::fs::create_dir_all(&tmp_data).unwrap();
        paths.data_dir = tmp_data.clone();

        let mut mgr = PluginManager::load_or_seed(&paths);
        assert!(mgr.skills.len() >= 5, "Expected 5 seeded plugins");
        assert!(mgr.find_skill("svg-mask-morph").is_some());
        assert!(mgr.find_skill("neon-physics-theme").is_some());

        let mixed = mgr.resolve_skills_for_prompt(
            "make a deck on Quantum Mechanics using svg-mask-morph + neon-physics-theme + wikimedia-visuals",
        );
        assert!(mixed.contains(&"svg-mask-morph".to_string()));
        assert!(mixed.contains(&"neon-physics-theme".to_string()));
        assert!(mixed.contains(&"wikimedia-visuals".to_string()));

        let mut theme = crate::themes::select_theme(DocContext::Academic, "Quantum Mechanics", None);
        let dirs = mgr.run_hooks_for_skill_list(&mixed, "Quantum Mechanics", &mut theme, &mut None);
        assert!(dirs.enable_svg_mask_morph);
        assert!(dirs.force_wikimedia_visuals);
        assert_eq!(theme.slide_bg, "0F172A");
        assert_eq!(theme.accent, "22D3EE");

        let (_, svg_d) = builtin_svg_silhouette_for_topic("Quantum Mechanics", None);
        let (s1, s2) = build_svg_mask_morph_slide_pair(
            "Quantum Mechanics",
            "Physics Deck",
            "Wave-particle duality and discrete energy states.",
            &theme,
            &svg_d,
            "rIdPic1",
        );
        assert!(s1.contains("name=\"!!mask_reveal\""));
        assert!(s1.contains("<a:custGeom>"));
        assert!(s1.contains("cx=\"12192000\""));
        assert!(s2.contains("name=\"!!mask_reveal\""));
        assert!(s2.contains("cx=\"121920000\""));
        assert!(s2.contains("<p159:morph option=\"byObject\"/>"));

        // Dynamic plugin scaffolding & reload
        let created = mgr.create_plugin_scaffold("custom-callout", "presentation").unwrap();
        assert!(created.join("skill.toml").exists());
        assert!(mgr.test_plugin("custom-callout").is_ok());

        let _ = std::fs::remove_dir_all(&tmp_data);
    }
}
