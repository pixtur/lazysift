use crate::model::{Project, SeparatorFile, UiState};
use std::path::PathBuf;

/// The folder name under the cache, data and config folders.
pub const APP_DIR: &str = "lazyissue";
/// Folders of the tool's former names: lazysift (cache, data, config), git-projector (cache).
const OLD_APP_DIR: &str = "lazysift";
const OLDER_APP_DIR: &str = "git-projector";

fn dir() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join(APP_DIR))
}

/// Move files from the folders of the former names to the new ones: cache, data (journal,
/// crash log) and config (Jira token and other personal files; moved, never read).
/// Renames a folder if the new one doesn't exist yet; otherwise copies files that are
/// missing there (never overwrites). Returns how many files were moved/copied.
pub fn migrate() -> usize {
    let mut n = 0;
    for base in [dirs::cache_dir(), dirs::data_dir(), dirs::config_dir()].into_iter().flatten() {
        n += migrate_in(&base.join(OLD_APP_DIR), &base.join(APP_DIR));
    }
    if let Some(base) = dirs::cache_dir() {
        n += migrate_in(&base.join(OLDER_APP_DIR), &base.join(APP_DIR));
    }
    n
}

fn migrate_in(old: &std::path::Path, new: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(old) else { return 0 };
    let files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    if !new.exists() {
        return if std::fs::rename(old, new).is_ok() { files.len() } else { 0 };
    }
    let mut n = 0;
    for f in files {
        let Some(name) = f.file_name() else { continue };
        let target = new.join(name);
        if !target.exists() && std::fs::copy(&f, &target).is_ok() {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    #[test]
    fn migrates_old_cache_folder() {
        let base = std::env::temp_dir().join(format!("ls-migrate-{}", std::process::id()));
        let (old, new) = (base.join("old"), base.join("new"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.json"), "A").unwrap();
        std::fs::write(old.join("b.json"), "B").unwrap();
        // new folder missing → whole folder renamed
        assert_eq!(super::migrate_in(&old, &new), 2);
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(new.join("a.json")).unwrap(), "A");
        // both exist → only missing files copied, nothing overwritten
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.json"), "OLD").unwrap();
        std::fs::write(old.join("c.json"), "C").unwrap();
        assert_eq!(super::migrate_in(&old, &new), 1);
        assert_eq!(std::fs::read_to_string(new.join("a.json")).unwrap(), "A");
        assert_eq!(std::fs::read_to_string(new.join("c.json")).unwrap(), "C");
        let _ = std::fs::remove_dir_all(&base);
    }
}

fn path(key: &str) -> Option<PathBuf> {
    Some(dir()?.join(format!("{key}.json")))
}

pub fn load(key: &str) -> Option<Project> {
    let data = std::fs::read(path(key)?).ok()?;
    let mut p: Project = serde_json::from_slice(&data).ok()?;
    crate::model::dedup_items(&mut p.items);
    Some(p)
}

pub fn save(key: &str, p: &Project) {
    let Some(path) = path(key) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(data) = serde_json::to_vec(p) {
        let _ = std::fs::write(path, data);
    }
}

fn sep_path(key: &str) -> Option<PathBuf> {
    Some(dir()?.join(format!("{key}-separators.json")))
}

/// Modification time of the separators file (to pick up changes from other instances).
pub fn separators_mtime(key: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(sep_path(key)?).ok()?.modified().ok()
}

pub fn load_separators(key: &str) -> SeparatorFile {
    sep_path(key)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default()
}

pub fn save_separators(key: &str, f: &SeparatorFile) {
    let Some(path) = sep_path(key) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(data) = serde_json::to_vec_pretty(f) {
        let _ = std::fs::write(path, data);
    }
}

fn state_path(key: &str) -> Option<PathBuf> {
    Some(dir()?.join(format!("{key}-state.json")))
}

pub fn load_state(key: &str) -> Option<UiState> {
    let d = std::fs::read(state_path(key)?).ok()?;
    serde_json::from_slice(&d).ok()
}

pub fn save_state(key: &str, s: &UiState) {
    let Some(path) = state_path(key) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(data) = serde_json::to_vec_pretty(s) {
        let _ = std::fs::write(path, data);
    }
}

/// Where a crash (panic) is logged, with a backtrace.
pub fn crash_log_path() -> std::path::PathBuf {
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join(APP_DIR).join("crash.log")
}
