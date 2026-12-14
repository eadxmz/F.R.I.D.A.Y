use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, UNIX_EPOCH};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, ReadDirectoryChangesW, FILE_ACTION_ADDED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

const DRIVE_FIXED: u32 = 3;
const MAX_INDEXED_ENTRIES: usize = 250_000;

#[derive(Debug, Clone)]
struct FileEntry {
    name: Box<str>,
    lower_name: Box<str>,
    dir_id: u32,
    size_kb: u32,
    modified_epoch: u32,
}

#[derive(Debug, Clone)]
pub struct FastSearchHit {
    pub file_name: String,
    pub full_path: PathBuf,
    pub size_kb: u32,
    #[allow(dead_code)]
    pub score: i32,
}

struct IndexArena {
    dirs: Vec<Box<str>>,
    dir_map: HashMap<String, u32>,
    entries: Vec<FileEntry>,
    seen_full_keys: HashSet<u64>,
    indexed_roots: HashSet<String>,
}

impl IndexArena {
    fn new() -> Self {
        Self {
            dirs: Vec::new(),
            dir_map: HashMap::new(),
            entries: Vec::new(),
            seen_full_keys: HashSet::new(),
            indexed_roots: HashSet::new(),
        }
    }

    fn intern_dir(&mut self, dir: &str) -> u32 {
        if let Some(&id) = self.dir_map.get(dir) {
            return id;
        }
        let id = self.dirs.len() as u32;
        self.dirs.push(dir.to_string().into_boxed_str());
        self.dir_map.insert(dir.to_string(), id);
        id
    }

    fn insert(&mut self, dir_str: &str, name: &str, size_kb: u32, mod_sec: u32) {
        if self.entries.len() >= MAX_INDEXED_ENTRIES {
            return;
        }
        let key = fast_path_hash(dir_str, name);
        if !self.seen_full_keys.insert(key) {
            return;
        }
        let dir_id = self.intern_dir(dir_str);
        let lower = name.to_lowercase();
        self.entries.push(FileEntry {
            name: name.to_string().into_boxed_str(),
            lower_name: lower.into_boxed_str(),
            dir_id,
            size_kb,
            modified_epoch: mod_sec,
        });
    }
}

pub struct FastFileIndex {
    arena: Arc<Mutex<IndexArena>>,
}

impl Default for FastFileIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl FastFileIndex {
    pub fn new() -> Self {
        Self {
            arena: Arc::new(Mutex::new(IndexArena::new())),
        }
    }

    /// Indexes common user libraries cleanly (< 150 ms) and starts low-overhead
    /// kernel ReadDirectoryChangesW watcher threads (0% polling CPU).
    pub fn warm_user_roots_async(&self) {
        let arena_arc = self.arena.clone();
        let _ = thread::Builder::new()
            .name("friday-fast-index".into())
            .spawn(move || {
                let mut roots = user_priority_roots();
                if let Ok(cwd) = std::env::current_dir() {
                    roots.push(cwd);
                }
                index_roots_into(&arena_arc, &roots, 10);
                start_directory_watchers(arena_arc, user_priority_roots());
            });
    }

    pub fn indexed_count(&self) -> usize {
        self.arena.lock().map(|a| a.entries.len()).unwrap_or(0)
    }

    pub fn ensure_scope_indexed(&self, scope: Option<&Path>, max_depth: usize) {
        if let Some(root) = scope {
            let norm = root.to_string_lossy().to_lowercase();
            let already = self
                .arena
                .lock()
                .map(|a| {
                    a.indexed_roots
                        .iter()
                        .any(|r| norm == *r || norm.starts_with(r))
                })
                .unwrap_or(false);
            if !already && root.exists() {
                index_roots_into(&self.arena, &[root.to_path_buf()], max_depth);
            }
            return;
        }

        // Default: ensure user priority roots are indexed synchronously if still empty
        let is_empty = self.indexed_count() == 0;
        if is_empty {
            index_roots_into(&self.arena, &user_priority_roots(), 10);
        }
    }

    pub fn ensure_all_drives_indexed(&self) {
        let mut to_index = Vec::new();
        let drives = list_fixed_drives();
        if let Ok(a) = self.arena.lock() {
            for d in drives {
                let key = d.to_string_lossy().to_lowercase();
                if !a.indexed_roots.contains(&key) {
                    to_index.push(d);
                }
            }
        }
        if !to_index.is_empty() {
            index_roots_into(&self.arena, &to_index, 9);
        }
    }

    /// Parses natural commands like:
    /// - "find report.pdf"
    /// - "find *.mp4 in Videos"
    /// - "find kinematics in D:"
    /// - "find physics notes on machine"
    pub fn search_natural(&self, raw_query: &str, limit: usize) -> Result<(Vec<FastSearchHit>, f64)> {
        let (pattern, scope_path, whole_machine) = parse_find_request(raw_query);
        if pattern.trim().is_empty() {
            bail!("Specify a filename or pattern to search");
        }

        if whole_machine {
            self.ensure_all_drives_indexed();
        } else if let Some(ref sp) = scope_path {
            self.ensure_scope_indexed(Some(sp), 12);
        } else {
            self.ensure_scope_indexed(None, 10);
            // If zero hits in fast user profile roots, widen automatically to fixed drives
            let (first_hits, first_ms) = self.query(&pattern, None, limit);
            if !first_hits.is_empty() {
                return Ok((first_hits, first_ms));
            }
            self.ensure_all_drives_indexed();
        }

        Ok(self.query(&pattern, scope_path.as_deref(), limit))
    }

    pub fn query(
        &self,
        raw_pattern: &str,
        scope_prefix: Option<&Path>,
        limit: usize,
    ) -> (Vec<FastSearchHit>, f64) {
        let t0 = Instant::now();
        let pat_low = raw_pattern.trim().to_lowercase();
        let ext_filter = pat_low
            .strip_prefix("*.")
            .or_else(|| pat_low.strip_prefix('.'))
            .map(str::to_string)
            .filter(|e| !e.contains(' ') && !e.is_empty());

        let words: Vec<&str> = pat_low
            .split_whitespace()
            .filter(|w| !w.is_empty())
            .collect();
        let scope_low = scope_prefix.map(|p| p.to_string_lossy().to_lowercase());

        let Ok(arena) = self.arena.lock() else {
            return (Vec::new(), 0.0);
        };

        let mut scored: Vec<(i32, u32, usize)> = Vec::new();
        for (idx, ent) in arena.entries.iter().enumerate() {
            if let Some(ref sp) = scope_low {
                let dir_low = arena.dirs[ent.dir_id as usize].to_lowercase();
                if !dir_low.starts_with(sp.as_str()) {
                    continue;
                }
            }

            let matched_score = if let Some(ref ext) = ext_filter {
                if ent.lower_name.ends_with(&format!(".{}", ext)) {
                    80
                } else {
                    0
                }
            } else if words.len() == 1 && !pat_low.contains('*') {
                let q = words[0];
                if ent.lower_name.as_ref() == q {
                    120
                } else if ent.lower_name.starts_with(q) {
                    95
                } else if ent.lower_name.contains(q) {
                    70
                } else {
                    0
                }
            } else if pat_low.contains('*') {
                if simple_glob_match(&pat_low, &ent.lower_name) {
                    85
                } else {
                    0
                }
            } else if words.iter().all(|w| ent.lower_name.contains(w)) {
                80
            } else {
                // Allow partial match on directory + filename combined
                let dir_low = arena.dirs[ent.dir_id as usize].to_lowercase();
                if words.iter().all(|w| ent.lower_name.contains(w) || dir_low.contains(w)) {
                    55
                } else {
                    0
                }
            };

            if matched_score > 0 {
                scored.push((matched_score, ent.modified_epoch, idx));
            }
        }

        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        let hits = scored
            .into_iter()
            .take(limit)
            .map(|(sc, _, idx)| {
                let ent = &arena.entries[idx];
                let dir = &arena.dirs[ent.dir_id as usize];
                FastSearchHit {
                    file_name: ent.name.to_string(),
                    full_path: Path::new(dir.as_ref()).join(ent.name.as_ref()),
                    size_kb: ent.size_kb,
                    score: sc,
                }
            })
            .collect();

        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        (hits, elapsed_ms)
    }

    pub fn trim_if_large(&self) {
        if let Ok(mut arena) = self.arena.lock() {
            if arena.entries.len() > 160_000 {
                arena.entries.truncate(120_000);
                arena.entries.shrink_to_fit();
            }
        }
    }
}

pub fn user_priority_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let base = PathBuf::from(&profile);
        for sub in ["Desktop", "Downloads", "Documents", "Videos", "Pictures", "Music"] {
            let p = base.join(sub);
            if p.exists() {
                out.push(p);
            }
        }
    }
    out
}

pub fn list_fixed_drives() -> Vec<PathBuf> {
    let mut drives = Vec::new();
    for letter in b'C'..=b'Z' {
        let root_str = format!("{}:\\", letter as char);
        let wide: Vec<u16> = root_str.encode_utf16().chain(std::iter::once(0)).collect();
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        if dtype == DRIVE_FIXED && Path::new(&root_str).exists() {
            drives.push(PathBuf::from(root_str));
        }
    }
    drives
}

fn should_skip_dir(name_low: &str) -> bool {
    matches!(
        name_low,
        "$recycle.bin"
            | "system volume information"
            | "winsxs"
            | "node_modules"
            | ".git"
            | "target"
            | "appdata"
            | "programdata"
            | "windows"
            | "recovery"
    )
}

fn index_roots_into(arena_arc: &Arc<Mutex<IndexArena>>, roots: &[PathBuf], max_depth: usize) {
    let collected = Mutex::new(Vec::<(String, String, u32, u32)>::new());

    thread::scope(|s| {
        for root in roots {
            let collected_ref = &collected;
            let r_clone = root.clone();
            s.spawn(move || {
                let mut stack = vec![(r_clone, 0usize)];
                let mut local_batch = Vec::with_capacity(1024);
                while let Some((dir, depth)) = stack.pop() {
                    if depth > max_depth {
                        continue;
                    }
                    let Ok(rd) = std::fs::read_dir(&dir) else { continue; };
                    let dir_str = dir.to_string_lossy().into_owned();
                    for ent in rd.flatten() {
                        let fname = ent.file_name();
                        let fname_str = fname.to_string_lossy();
                        let Ok(ft) = ent.file_type() else { continue; };
                        if ft.is_dir() {
                            if !should_skip_dir(&fname_str.to_lowercase()) {
                                stack.push((ent.path(), depth + 1));
                            }
                        } else if ft.is_file() {
                            let meta = ent.metadata().ok();
                            let sz_kb = meta
                                .as_ref()
                                .map(|m| ((m.len() + 1023) / 1024).min(u32::MAX as u64) as u32)
                                .unwrap_or(0);
                            let mod_sec = meta
                                .as_ref()
                                .and_then(|m| m.modified().ok())
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .map(|d| d.as_secs().min(u32::MAX as u64) as u32)
                                .unwrap_or(0);
                            local_batch.push((dir_str.clone(), fname_str.into_owned(), sz_kb, mod_sec));
                        }
                    }
                    if local_batch.len() >= 2000 {
                        if let Ok(mut g) = collected_ref.lock() {
                            g.append(&mut local_batch);
                        }
                    }
                }
                if !local_batch.is_empty() {
                    if let Ok(mut g) = collected_ref.lock() {
                        g.append(&mut local_batch);
                    }
                }
            });
        }
    });

    if let Ok(mut items) = collected.into_inner() {
        if let Ok(mut arena) = arena_arc.lock() {
            for r in roots {
                arena
                    .indexed_roots
                    .insert(r.to_string_lossy().to_lowercase());
            }
            for (d, n, s, m) in items.drain(..) {
                arena.insert(&d, &n, s, m);
            }
        }
    }
}

fn start_directory_watchers(arena_arc: Arc<Mutex<IndexArena>>, dirs: Vec<PathBuf>) {
    for dir in dirs.into_iter().take(4) {
        let a_clone = arena_arc.clone();
        let _ = thread::Builder::new()
            .name("friday-dir-watch".into())
            .spawn(move || unsafe {
                let wide: Vec<u16> = dir
                    .to_string_lossy()
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let Ok(handle) = CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    FILE_LIST_DIRECTORY.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_BACKUP_SEMANTICS.0),
                    None,
                ) else {
                    return;
                };
                if handle == INVALID_HANDLE_VALUE {
                    return;
                }

                let mut buf = vec![0u8; 8192];
                let mut returned = 0u32;
                loop {
                    let ok = ReadDirectoryChangesW(
                        handle,
                        buf.as_mut_ptr() as *mut core::ffi::c_void,
                        buf.len() as u32,
                        true,
                        FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
                        Some(&mut returned),
                        None,
                        None,
                    );
                    if ok.is_err() || returned == 0 {
                        break;
                    }
                    let mut offset = 0usize;
                    while offset + std::mem::size_of::<FILE_NOTIFY_INFORMATION>() <= buf.len() {
                        let info = &*(buf.as_ptr().add(offset) as *const FILE_NOTIFY_INFORMATION);
                        if matches!(
                            info.Action,
                            FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME
                        ) {
                            let name_chars = (info.FileNameLength as usize) / 2;
                            let name_slice =
                                std::slice::from_raw_parts(info.FileName.as_ptr(), name_chars);
                            let rel = String::from_utf16_lossy(name_slice);
                            let full = dir.join(&rel);
                            if full.is_file() {
                                if let (Some(parent), Some(fname)) =
                                    (full.parent(), full.file_name().and_then(|s| s.to_str()))
                                {
                                    let pstr = parent.to_string_lossy().into_owned();
                                    let sz = full
                                        .metadata()
                                        .map(|m| ((m.len() + 1023) / 1024) as u32)
                                        .unwrap_or(0);
                                    if let Ok(mut g) = a_clone.lock() {
                                        g.insert(&pstr, fname, sz, u32::MAX / 2);
                                    }
                                }
                            }
                        }
                        if info.NextEntryOffset == 0 {
                            break;
                        }
                        offset += info.NextEntryOffset as usize;
                    }
                }
                let _ = CloseHandle(handle);
            });
    }
}

pub fn parse_find_request(raw: &str) -> (String, Option<PathBuf>, bool) {
    let mut trimmed = raw.trim().to_string();
    let low = trimmed.to_lowercase();
    for p in ["find file ", "locate file ", "open file ", "find ", "locate ", "where is "] {
        if low.starts_with(p) {
            trimmed = trimmed[p.len()..].trim().to_string();
            break;
        }
    }

    let low2 = trimmed.to_lowercase();
    if low2.contains(" on machine") || low2.contains(" everywhere") || low2.contains(" all drives") {
        let cleaned = trimmed
            .replace("on machine", "")
            .replace("everywhere", "")
            .replace("all drives", "")
            .trim()
            .to_string();
        return (cleaned, None, true);
    }

    for prep in [" in ", " on ", " from "] {
        if let Some(pos) = low2.rfind(prep) {
            let pat = trimmed[..pos].trim().to_string();
            let loc = trimmed[pos + prep.len()..].trim();
            if let Some(resolved) = resolve_scope_folder_or_drive(loc) {
                return (pat, Some(resolved), false);
            }
        }
    }

    (trimmed, None, false)
}

pub fn resolve_scope_folder_or_drive(loc: &str) -> Option<PathBuf> {
    let clean = loc.trim().trim_matches('"');
    let low = clean.to_lowercase();
    if clean.len() == 2 && clean.as_bytes()[1] == b':' {
        let p = PathBuf::from(format!("{}\\", clean.to_uppercase()));
        if p.exists() {
            return Some(p);
        }
    }
    if clean.len() >= 3 && clean.as_bytes()[1] == b':' && Path::new(clean).exists() {
        return Some(PathBuf::from(clean));
    }
    if let Ok(prof) = std::env::var("USERPROFILE") {
        let base = PathBuf::from(prof);
        for known in ["Desktop", "Downloads", "Documents", "Videos", "Pictures", "Music"] {
            if low == known.to_lowercase() {
                return Some(base.join(known));
            }
        }
    }
    None
}

fn simple_glob_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti, mut star, mut match_ti) = (0usize, 0usize, None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn fast_path_hash(dir: &str, name: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in dir.bytes().chain([b'\\']).chain(name.bytes()) {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fast_index_search_latency_and_scope() {
        let idx = FastFileIndex::new();
        let cwd = std::env::current_dir().unwrap();
        let t0 = Instant::now();
        idx.ensure_scope_indexed(Some(&cwd.join("src")), 3);
        let (hits, ms) = idx.query("solver.rs", None, 5);
        assert!(!hits.is_empty(), "Expected fast_search to locate solver.rs");
        assert!(hits[0].file_name.eq_ignore_ascii_case("solver.rs"));
        assert!(ms < 50.0, "Search took {:.2} ms", ms);
        assert!(t0.elapsed().as_millis() < 2000);

        let (glob_hits, _) = idx.query("*.rs", None, 20);
        assert!(glob_hits.len() >= 10);
    }

    #[test]
    fn test_parse_find_request_drive_and_folder() {
        let (p, scope, all) = parse_find_request("find *.mp4 in Videos");
        assert_eq!(p, "*.mp4");
        assert!(!all);
        if let Some(s) = scope {
            assert!(s.to_string_lossy().to_lowercase().contains("videos"));
        }

        let (p2, _, all2) = parse_find_request("find lecture notes on machine");
        assert_eq!(p2, "lecture notes");
        assert!(all2);
    }
}
