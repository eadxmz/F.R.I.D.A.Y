use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub exe_dir: PathBuf,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub vault_path: PathBuf,
    pub notes_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));

        let data_dir = resolve_data_dir(&exe_dir);
        let _ = std::fs::create_dir_all(&data_dir);

        let notes_dir = data_dir.join("notes");
        let _ = std::fs::create_dir_all(&notes_dir);

        let db_path = data_dir.join("friday_memory.db");
        let vault_path = resolve_vault_path(&exe_dir, &data_dir);

        Self {
            exe_dir,
            data_dir,
            db_path,
            vault_path,
            notes_dir,
        }
    }

    pub fn search_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        let mut cur: Option<&Path> = Some(self.exe_dir.as_path());
        for _ in 0..7 {
            if let Some(p) = cur {
                if !roots.contains(&p.to_path_buf()) {
                    roots.push(p.to_path_buf());
                }
                cur = p.parent();
            } else {
                break;
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            if !roots.contains(&cwd) {
                roots.push(cwd);
            }
        }
        if !roots.contains(&self.data_dir) {
            roots.push(self.data_dir.clone());
        }
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            if !local_app.trim().is_empty() {
                let candidate = PathBuf::from(local_app).join("FRIDAY");
                if !roots.contains(&candidate) {
                    roots.push(candidate);
                }
            }
        }
        roots
    }

    pub fn resolve_piper(&self) -> Option<PiperPaths> {
        for root in self.search_roots() {
            let dir = root.join("models").join("piper");
            let exe = dir.join("piper.exe");
            let model = dir.join("en_GB-jenny_dioco-medium.onnx");
            if exe.exists() && model.exists() {
                let config = dir.join("en_GB-jenny_dioco-medium.onnx.json");
                return Some(PiperPaths {
                    exe,
                    model,
                    config: config.exists().then_some(config),
                });
            }
        }
        None
    }

    pub fn resolve_whisper_model(&self) -> Option<PathBuf> {
        let candidates = ["ggml-tiny.en-q5_1.bin", "ggml-tiny.en.bin", "ggml-base.en.bin"];
        for root in self.search_roots() {
            for name in candidates {
                let p = root.join("models").join(name);
                if p.exists() {
                    return Some(p);
                }
            }
        }
        None
    }

    pub fn resolve_ffmpeg(&self) -> FfmpegPaths {
        let mut ffmpeg = None;
        let mut ffprobe = None;

        for root in self.search_roots() {
            for sub in [
                root.join("tools").join("ffmpeg"),
                root.join("tools").join("ffmpeg").join("bin"),
                root.join("models").join("ffmpeg"),
                root.join("ffmpeg").join("bin"),
                root.clone(),
            ] {
                let ff = sub.join("ffmpeg.exe");
                let fp = sub.join("ffprobe.exe");
                if ffmpeg.is_none() && ff.exists() {
                    ffmpeg = Some(ff);
                }
                if ffprobe.is_none() && fp.exists() {
                    ffprobe = Some(fp);
                }
            }
        }

        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                if ffmpeg.is_none() && dir.join("ffmpeg.exe").exists() {
                    ffmpeg = Some(dir.join("ffmpeg.exe"));
                }
                if ffprobe.is_none() && dir.join("ffprobe.exe").exists() {
                    ffprobe = Some(dir.join("ffprobe.exe"));
                }
            }
        }

        FfmpegPaths { ffmpeg, ffprobe }
    }
}

#[derive(Debug, Clone)]
pub struct PiperPaths {
    pub exe: PathBuf,
    pub model: PathBuf,
    pub config: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct FfmpegPaths {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
}

fn is_dir_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".friday_write_probe");
    if std::fs::write(&probe, b"ok").is_ok() {
        let _ = std::fs::remove_file(&probe);
        true
    } else {
        false
    }
}

fn resolve_data_dir(exe_dir: &Path) -> PathBuf {
    if (exe_dir.join(".portable").exists() || exe_dir.join("friday_memory.db").exists())
        && is_dir_writable(exe_dir)
    {
        return exe_dir.to_path_buf();
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        if !local_app_data.trim().is_empty() {
            let candidate = PathBuf::from(local_app_data).join("FRIDAY");
            if is_dir_writable(&candidate) {
                return candidate;
            }
        }
    }
    if is_dir_writable(exe_dir) {
        return exe_dir.to_path_buf();
    }
    std::env::temp_dir().join("FRIDAY")
}

fn resolve_vault_path(exe_dir: &Path, data_dir: &Path) -> PathBuf {
    let user_vault = data_dir.join("assets").join("vault.zst");
    if user_vault.exists() {
        return user_vault;
    }

    let mut search = vec![exe_dir.to_path_buf()];
    if let Some(p1) = exe_dir.parent() {
        search.push(p1.to_path_buf());
        if let Some(p2) = p1.parent() {
            search.push(p2.to_path_buf());
        }
    }
    for root in search {
        let candidate = root.join("assets").join("vault.zst");
        if candidate.exists() {
            return candidate;
        }
    }
    user_vault
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_paths_resolve_produces_valid_names() {
        let paths = AppPaths::resolve();
        assert!(paths.db_path.ends_with("friday_memory.db"));
        assert!(paths.vault_path.ends_with("vault.zst"));
        assert!(paths.notes_dir.ends_with("notes"));
        assert!(!paths.search_roots().is_empty());
    }
}
