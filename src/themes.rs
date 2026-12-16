use crate::doc_gen::DocContext;

#[derive(Debug, Clone)]
pub struct ThemePalette {
    pub id: String,
    pub name: String,
    pub is_dark: bool,
    pub slide_bg: String,
    pub hero_bg: String,
    pub surface_tint: String,
    pub accent: String,
    pub accent_alt: String,
    pub text_primary: String,
    pub text_on_hero: String,
    #[allow(dead_code)]
    pub muted_text: String,
    pub tbl_hdr_bg: String,
    pub tbl_hdr_fg: String,
    pub tbl_zebra_bg: String,
    pub tbl_border: String,
    pub callout_bg: String,
    pub callout_bar: String,
    pub doc_head_font: String,
    pub doc_body_font: String,
    pub slide_head_font: String,
    pub slide_body_font: String,
}

pub fn builtin_themes() -> Vec<ThemePalette> {
    vec![
        // ---------------- Academic (Subject-Matched, Non-Generic-Blue!) ----------------
        ThemePalette {
            id: "botanical-biology".into(),
            name: "Botanical Editorial (Biology / Medicine)".into(),
            is_dark: false,
            slide_bg: "F7FBF8".into(),
            hero_bg: "14532D".into(),
            surface_tint: "ECFDF5".into(),
            accent: "C2410C".into(),
            accent_alt: "15803D".into(),
            text_primary: "14291D".into(),
            text_on_hero: "FFFFFF".into(),
            muted_text: "4D6B57".into(),
            tbl_hdr_bg: "ECFDF5".into(),
            tbl_hdr_fg: "14532D".into(),
            tbl_zebra_bg: "F9FCFA".into(),
            tbl_border: "86EFAC".into(),
            callout_bg: "FEFCE8".into(),
            callout_bar: "C2410C".into(),
            doc_head_font: "Georgia".into(),
            doc_body_font: "Georgia".into(),
            slide_head_font: "Georgia".into(),
            slide_body_font: "Segoe UI".into(),
        },
        ThemePalette {
            id: "obsidian-amber-physics".into(),
            name: "Obsidian & Amber Lab (Physics / Astronomy)".into(),
            is_dark: true,
            slide_bg: "18181B".into(),
            hero_bg: "09090B".into(),
            surface_tint: "27272A".into(),
            accent: "D97706".into(),
            accent_alt: "4F46E5".into(),
            text_primary: "18181B".into(), // Document body stays legible on paper
            text_on_hero: "FAFAFA".into(),
            muted_text: "A1A1AA".into(),
            tbl_hdr_bg: "27272A".into(),
            tbl_hdr_fg: "FBBF24".into(),
            tbl_zebra_bg: "F4F4F5".into(),
            tbl_border: "D4D4D8".into(),
            callout_bg: "FFFBEB".into(),
            callout_bar: "D97706".into(),
            doc_head_font: "Segoe UI".into(),
            doc_body_font: "Georgia".into(),
            slide_head_font: "Cascadia Code".into(),
            slide_body_font: "Segoe UI".into(),
        },
        ThemePalette {
            id: "alchemist-teal-chemistry".into(),
            name: "Alchemist Teal & Coral (Chemistry)".into(),
            is_dark: false,
            slide_bg: "F0FDFA".into(),
            hero_bg: "115E59".into(),
            surface_tint: "CCFBF1".into(),
            accent: "E11D48".into(),
            accent_alt: "0D9488".into(),
            text_primary: "132A27".into(),
            text_on_hero: "FFFFFF".into(),
            muted_text: "476C68".into(),
            tbl_hdr_bg: "CCFBF1".into(),
            tbl_hdr_fg: "115E59".into(),
            tbl_zebra_bg: "F7FEFC".into(),
            tbl_border: "5EEAD4".into(),
            callout_bg: "FFF1F2".into(),
            callout_bar: "E11D48".into(),
            doc_head_font: "Georgia".into(),
            doc_body_font: "Times New Roman".into(),
            slide_head_font: "Segoe UI".into(),
            slide_body_font: "Calibri".into(),
        },
        ThemePalette {
            id: "swiss-editorial-math".into(),
            name: "Swiss Grid Editorial (Mathematics / Logic)".into(),
            is_dark: false,
            slide_bg: "FAFAF9".into(),
            hero_bg: "111827".into(),
            surface_tint: "F5F5F4".into(),
            accent: "BE123C".into(),
            accent_alt: "374151".into(),
            text_primary: "111827".into(),
            text_on_hero: "FFFFFF".into(),
            muted_text: "57534E".into(),
            tbl_hdr_bg: "F5F5F4".into(),
            tbl_hdr_fg: "111827".into(),
            tbl_zebra_bg: "FFFFFF".into(),
            tbl_border: "44403C".into(),
            callout_bg: "FFF1F2".into(),
            callout_bar: "BE123C".into(),
            doc_head_font: "Georgia".into(),
            doc_body_font: "Times New Roman".into(),
            slide_head_font: "Segoe UI".into(),
            slide_body_font: "Segoe UI".into(),
        },
        ThemePalette {
            id: "warm-monograph".into(),
            name: "Warm Monograph (History / Humanities)".into(),
            is_dark: false,
            slide_bg: "FAF7F2".into(),
            hero_bg: "7F1D1D".into(),
            surface_tint: "FEF3C7".into(),
            accent: "B45309".into(),
            accent_alt: "991B1B".into(),
            text_primary: "292524".into(),
            text_on_hero: "FFFBEB".into(),
            muted_text: "78716C".into(),
            tbl_hdr_bg: "FEF3C7".into(),
            tbl_hdr_fg: "7F1D1D".into(),
            tbl_zebra_bg: "FFFDF9".into(),
            tbl_border: "D6D3D1".into(),
            callout_bg: "FFFBEB".into(),
            callout_bar: "B45309".into(),
            doc_head_font: "Georgia".into(),
            doc_body_font: "Georgia".into(),
            slide_head_font: "Georgia".into(),
            slide_body_font: "Calibri".into(),
        },
        // ---------------- Formal / Executive (Varied Palettes) ----------------
        ThemePalette {
            id: "obsidian-gold-exec".into(),
            name: "Obsidian & Champagne Gold (Executive)".into(),
            is_dark: false,
            slide_bg: "FFFFFF".into(),
            hero_bg: "18181B".into(),
            surface_tint: "F4F4F5".into(),
            accent: "CA8A04".into(),
            accent_alt: "3F3F46".into(),
            text_primary: "18181B".into(),
            text_on_hero: "FEF9C3".into(),
            muted_text: "52525B".into(),
            tbl_hdr_bg: "18181B".into(),
            tbl_hdr_fg: "FDE047".into(),
            tbl_zebra_bg: "FAFAFA".into(),
            tbl_border: "D4D4D8".into(),
            callout_bg: "FEFCE8".into(),
            callout_bar: "CA8A04".into(),
            doc_head_font: "Segoe UI".into(),
            doc_body_font: "Calibri".into(),
            slide_head_font: "Segoe UI".into(),
            slide_body_font: "Calibri".into(),
        },
        ThemePalette {
            id: "slate-emerald-exec".into(),
            name: "Deep Slate & Emerald (Executive)".into(),
            is_dark: false,
            slide_bg: "F8FAFC".into(),
            hero_bg: "064E3B".into(),
            surface_tint: "ECFDF5".into(),
            accent: "059669".into(),
            accent_alt: "334155".into(),
            text_primary: "1E293B".into(),
            text_on_hero: "FFFFFF".into(),
            muted_text: "64748B".into(),
            tbl_hdr_bg: "064E3B".into(),
            tbl_hdr_fg: "FFFFFF".into(),
            tbl_zebra_bg: "F1F5F9".into(),
            tbl_border: "CBD5E1".into(),
            callout_bg: "ECFDF5".into(),
            callout_bar: "059669".into(),
            doc_head_font: "Segoe UI".into(),
            doc_body_font: "Calibri".into(),
            slide_head_font: "Segoe UI".into(),
            slide_body_font: "Calibri".into(),
        },
        ThemePalette {
            id: "charcoal-burgundy-exec".into(),
            name: "Charcoal & Burgundy (Executive)".into(),
            is_dark: false,
            slide_bg: "FFFFFF".into(),
            hero_bg: "27272A".into(),
            surface_tint: "FEF2F2".into(),
            accent: "9F1239".into(),
            accent_alt: "52525B".into(),
            text_primary: "1F2937".into(),
            text_on_hero: "FFFFFF".into(),
            muted_text: "6B7280".into(),
            tbl_hdr_bg: "881337".into(),
            tbl_hdr_fg: "FFFFFF".into(),
            tbl_zebra_bg: "F9FAFB".into(),
            tbl_border: "E5E7EB".into(),
            callout_bg: "FFF1F2".into(),
            callout_bar: "9F1239".into(),
            doc_head_font: "Calibri".into(),
            doc_body_font: "Calibri".into(),
            slide_head_font: "Segoe UI".into(),
            slide_body_font: "Calibri".into(),
        },
        ThemePalette {
            id: "navy-exec".into(),
            name: "Classic Navy Executive".into(),
            is_dark: false,
            slide_bg: "FFFFFF".into(),
            hero_bg: "0B1F3A".into(),
            surface_tint: "F1F5F9".into(),
            accent: "0284C7".into(),
            accent_alt: "334155".into(),
            text_primary: "1F2937".into(),
            text_on_hero: "FFFFFF".into(),
            muted_text: "64748B".into(),
            tbl_hdr_bg: "0B3954".into(),
            tbl_hdr_fg: "FFFFFF".into(),
            tbl_zebra_bg: "F8FAFC".into(),
            tbl_border: "CBD5E1".into(),
            callout_bg: "F1F5F9".into(),
            callout_bar: "0B3954".into(),
            doc_head_font: "Segoe UI".into(),
            doc_body_font: "Calibri".into(),
            slide_head_font: "Segoe UI".into(),
            slide_body_font: "Calibri".into(),
        },
        // ---------------- Informal / Creative Themes ----------------
        ThemePalette {
            id: "sunset-coral".into(),
            name: "Sunset Coral & Midnight".into(),
            is_dark: false,
            slide_bg: "FFFBF5".into(),
            hero_bg: "1E1B4B".into(),
            surface_tint: "FFF7ED".into(),
            accent: "F97316".into(),
            accent_alt: "EC4899".into(),
            text_primary: "1F2937".into(),
            text_on_hero: "FFF7ED".into(),
            muted_text: "6B7280".into(),
            tbl_hdr_bg: "FFEDD5".into(),
            tbl_hdr_fg: "9A3412".into(),
            tbl_zebra_bg: "FFFBEB".into(),
            tbl_border: "FED7AA".into(),
            callout_bg: "FFF7ED".into(),
            callout_bar: "F97316".into(),
            doc_head_font: "Segoe UI".into(),
            doc_body_font: "Segoe UI".into(),
            slide_head_font: "Segoe UI".into(),
            slide_body_font: "Segoe UI".into(),
        },
        ThemePalette {
            id: "neobrutalist-mint".into(),
            name: "Neo-Brutalist Mint & Ink".into(),
            is_dark: false,
            slide_bg: "ECFDF5".into(),
            hero_bg: "111827".into(),
            surface_tint: "A7F3D0".into(),
            accent: "10B981".into(),
            accent_alt: "111827".into(),
            text_primary: "111827".into(),
            text_on_hero: "6EE7B7".into(),
            muted_text: "374151".into(),
            tbl_hdr_bg: "111827".into(),
            tbl_hdr_fg: "6EE7B7".into(),
            tbl_zebra_bg: "D1FAE5".into(),
            tbl_border: "111827".into(),
            callout_bg: "D1FAE5".into(),
            callout_bar: "111827".into(),
            doc_head_font: "Cascadia Code".into(),
            doc_body_font: "Segoe UI".into(),
            slide_head_font: "Cascadia Code".into(),
            slide_body_font: "Segoe UI".into(),
        },
        ThemePalette {
            id: "neon-studio".into(),
            name: "Dark Mode Neon Studio".into(),
            is_dark: true,
            slide_bg: "0F172A".into(),
            hero_bg: "020617".into(),
            surface_tint: "1E293B".into(),
            accent: "22D3EE".into(),
            accent_alt: "A855F7".into(),
            text_primary: "1E293B".into(),
            text_on_hero: "F8FAFC".into(),
            muted_text: "94A3B8".into(),
            tbl_hdr_bg: "1E293B".into(),
            tbl_hdr_fg: "22D3EE".into(),
            tbl_zebra_bg: "F1F5F9".into(),
            tbl_border: "475569".into(),
            callout_bg: "F0F9FF".into(),
            callout_bar: "0891B2".into(),
            doc_head_font: "Segoe UI".into(),
            doc_body_font: "Segoe UI".into(),
            slide_head_font: "Cascadia Code".into(),
            slide_body_font: "Segoe UI".into(),
        },
        ThemePalette {
            id: "magazine-pastel".into(),
            name: "Warm Magazine Pastel".into(),
            is_dark: false,
            slide_bg: "FDF8F6".into(),
            hero_bg: "4A044E".into(),
            surface_tint: "FCE7F3".into(),
            accent: "DB2777".into(),
            accent_alt: "8B5CF6".into(),
            text_primary: "27272A".into(),
            text_on_hero: "FDF4FF".into(),
            muted_text: "71717A".into(),
            tbl_hdr_bg: "FAE8FF".into(),
            tbl_hdr_fg: "701A75".into(),
            tbl_zebra_bg: "FFFDFD".into(),
            tbl_border: "F5D0FE".into(),
            callout_bg: "FDF2F8".into(),
            callout_bar: "DB2777".into(),
            doc_head_font: "Georgia".into(),
            doc_body_font: "Segoe UI".into(),
            slide_head_font: "Georgia".into(),
            slide_body_font: "Segoe UI".into(),
        },
    ]
}

pub fn find_theme_by_name(raw: &str) -> Option<ThemePalette> {
    let low = raw.trim().to_lowercase();
    if low.is_empty() {
        return None;
    }
    let all = builtin_themes();
    for t in &all {
        if t.id == low || t.name.to_lowercase().contains(&low) {
            return Some(t.clone());
        }
    }
    for (kw, id) in [
        ("botanical", "botanical-biology"),
        ("biology", "botanical-biology"),
        ("bio", "botanical-biology"),
        ("forest", "botanical-biology"),
        ("obsidian-amber", "obsidian-amber-physics"),
        ("amber", "obsidian-amber-physics"),
        ("neon-physics", "neon-studio"),
        ("alchemist", "alchemist-teal-chemistry"),
        ("teal", "alchemist-teal-chemistry"),
        ("swiss", "swiss-editorial-math"),
        ("crimson", "swiss-editorial-math"),
        ("monograph", "warm-monograph"),
        ("champagne", "obsidian-gold-exec"),
        ("gold", "obsidian-gold-exec"),
        ("emerald", "slate-emerald-exec"),
        ("burgundy", "charcoal-burgundy-exec"),
        ("coral", "sunset-coral"),
        ("sunset", "sunset-coral"),
        ("mint", "neobrutalist-mint"),
        ("brutalist", "neobrutalist-mint"),
        ("neon", "neon-studio"),
        ("pastel", "magazine-pastel"),
    ] {
        if low.contains(kw) {
            return all.into_iter().find(|t| t.id == id);
        }
    }
    None
}

pub fn select_theme(context: DocContext, topic: &str, explicit_theme: Option<&str>) -> ThemePalette {
    if let Some(exp) = explicit_theme {
        if let Some(found) = find_theme_by_name(exp) {
            return found;
        }
    }
    let low = topic.to_lowercase();
    let all = builtin_themes();

    match context {
        DocContext::Academic => {
            if [
                "biology", "botany", "zoology", "cell", "plant", "photosynthesis", "genetics",
                "human", "anatomy", "physiology", "medicine", "nephron", "cardiac", "dna",
                "ecology", "evolution", "neet", "enzyme", "respiration", "circulation",
            ]
            .iter()
            .any(|k| low.contains(k))
            {
                return all.into_iter().find(|t| t.id == "botanical-biology").unwrap();
            }
            if [
                "physics", "quantum", "mechanics", "kinematics", "optics", "wave", "photon",
                "bohr", "magnetism", "electrostatic", "capacitor", "gravitation", "relativity",
                "astronomy", "solar", "nuclear", "thermodynamics", "entropy", "circuit",
            ]
            .iter()
            .any(|k| low.contains(k))
            {
                return all.into_iter().find(|t| t.id == "obsidian-amber-physics").unwrap();
            }
            if [
                "chemistry", "organic", "inorganic", "acid", "base", "equilibrium", "polymer",
                "coordination", "hydrocarbon", "aldehyde", "ketone", "benzene", "orbital",
                "electrochemistry", "nernst", "faraday", "molecule", "periodic",
            ]
            .iter()
            .any(|k| low.contains(k))
            {
                return all.into_iter().find(|t| t.id == "alchemist-teal-chemistry").unwrap();
            }
            if [
                "math", "log", "logarithm", "calculus", "integral", "derivative", "algebra",
                "trigonometry", "matrix", "determinant", "probability", "theorem", "geometry",
                "vector", "statistics", "equation",
            ]
            .iter()
            .any(|k| low.contains(k))
            {
                return all.into_iter().find(|t| t.id == "swiss-editorial-math").unwrap();
            }
            all.into_iter().find(|t| t.id == "warm-monograph").unwrap()
        }
        DocContext::Formal => {
            let formal_ids = [
                "obsidian-gold-exec",
                "slate-emerald-exec",
                "charcoal-burgundy-exec",
                "navy-exec",
            ];
            let hash: usize = low.bytes().fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
            let pick = if low.contains("finance") || low.contains("pitch") || low.contains("executive") {
                "obsidian-gold-exec"
            } else if low.contains("sustainability") || low.contains("health") || low.contains("growth") {
                "slate-emerald-exec"
            } else if low.contains("legal") || low.contains("audit") || low.contains("policy") {
                "charcoal-burgundy-exec"
            } else {
                formal_ids[hash % formal_ids.len()]
            };
            all.into_iter().find(|t| t.id == pick).unwrap()
        }
        DocContext::Informal => {
            let inf_ids = ["sunset-coral", "neobrutalist-mint", "neon-studio", "magazine-pastel"];
            let hash: usize = low.bytes().fold(7usize, |acc, b| acc.wrapping_mul(33).wrapping_add(b as usize));
            let pick = if low.contains("gaming") || low.contains("tech") || low.contains("dark") || low.contains("cyber") {
                "neon-studio"
            } else if low.contains("travel") || low.contains("anime") || low.contains("workout") {
                "sunset-coral"
            } else if low.contains("recipe") || low.contains("fashion") || low.contains("hobby") {
                "magazine-pastel"
            } else {
                inf_ids[hash % inf_ids.len()]
            };
            all.into_iter().find(|t| t.id == pick).unwrap()
        }
    }
}

pub fn extract_explicit_theme_flag(prompt: &str) -> Option<String> {
    let low = prompt.to_lowercase();
    if let Some(pos) = low.find("--theme ") {
        let rest = &prompt[pos + 8..];
        let val = rest.split_whitespace().next().unwrap_or("").trim_matches('"');
        if !val.is_empty() {
            return Some(val.to_string());
        }
    }
    if let Some(pos) = low.find("--theme=") {
        let rest = &prompt[pos + 8..];
        let val = rest.split_whitespace().next().unwrap_or("").trim_matches('"');
        if !val.is_empty() {
            return Some(val.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_creative_non_blue_academic_theme_selection() {
        let bio = select_theme(DocContext::Academic, "Human Physiology & Photosynthesis", None);
        let phy = select_theme(DocContext::Academic, "Quantum Mechanics & Wave Optics", None);
        let chem = select_theme(DocContext::Academic, "Organic Reaction Mechanisms", None);
        let math = select_theme(DocContext::Academic, "Values of Logarithms", None);

        assert_eq!(bio.id, "botanical-biology");
        assert_eq!(phy.id, "obsidian-amber-physics");
        assert_eq!(chem.id, "alchemist-teal-chemistry");
        assert_eq!(math.id, "swiss-editorial-math");

        // Ensure Academic palettes are distinct & NOT generic flat blue!
        assert_ne!(bio.hero_bg, math.hero_bg);
        assert_ne!(chem.accent, phy.accent);
        assert_ne!(bio.hero_bg, "0F2942");
        assert_ne!(math.hero_bg, "0F2942");

        let explicit = select_theme(DocContext::Formal, "quarterly review", Some("emerald"));
        assert_eq!(explicit.id, "slate-emerald-exec");
    }
}
