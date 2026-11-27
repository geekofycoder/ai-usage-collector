//! Private temp folders (masked files waiting to upload, Cursor's database copy). They are
//! removed when finished, on Ctrl-C, and — if a run was killed outright — swept by the next
//! run once they are 12 hours old.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

const PREFIX: &str = "aic-";
const STALE_AFTER: Duration = Duration::from_secs(12 * 3600);

static LIVE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

pub struct TempDir(tempfile::TempDir);

impl TempDir {
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Ok(mut live) = LIVE.lock() {
            live.retain(|p| p != self.0.path());
        }
        // tempfile::TempDir removes the folder itself.
    }
}

/// A new private temp folder named `aic-<kind>-…`.
pub fn new(kind: &str) -> io::Result<TempDir> {
    let dir = tempfile::Builder::new().prefix(&format!("{PREFIX}{kind}-")).tempdir()?;
    if let Ok(mut live) = LIVE.lock() {
        live.push(dir.path().to_path_buf());
    }
    Ok(TempDir(dir))
}

/// On Ctrl-C: delete live temp folders, say how to continue, exit 130.
pub fn install_ctrlc() {
    let _ = ctrlc::set_handler(|| {
        if let Ok(live) = LIVE.lock() {
            for p in live.iter() {
                let _ = std::fs::remove_dir_all(p);
            }
        }
        eprintln!("\nStopped. Sessions already uploaded are saved — run aic again to continue.");
        std::process::exit(130);
    });
}

/// Remove `aic-*` temp folders left by runs that were killed (older than 12 hours).
pub fn sweep_stale() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    let now = SystemTime::now();
    for e in entries.filter_map(|e| e.ok()) {
        let name = e.file_name();
        if !name.to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let Ok(meta) = e.metadata() else { continue };
        let old = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .map(|age| age > STALE_AFTER)
            .unwrap_or(false);
        if meta.is_dir() && old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_dirs_are_tracked_and_removed() {
        let d = new("test").unwrap();
        let p = d.path().to_path_buf();
        assert!(p.file_name().unwrap().to_string_lossy().starts_with("aic-test-"));
        assert!(LIVE.lock().unwrap().contains(&p));
        drop(d);
        assert!(!p.exists());
        assert!(!LIVE.lock().unwrap().contains(&p));
    }
}
