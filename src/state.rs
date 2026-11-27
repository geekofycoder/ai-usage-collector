//! Local memory of what this person already uploaded or chose to skip, plus a cache of list
//! metadata so unchanged transcripts are not re-read on every run.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mark {
    Uploaded,
    Skipped,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Record {
    /// Fingerprint of the session when it was marked.
    pub fp: String,
    pub mark: Mark,
    /// When it was marked (RFC 3339).
    pub at: String,
}

/// Cached list metadata for a session, valid while its fingerprint is unchanged.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct CachedMeta {
    pub fp: String,
    pub title: String,
    pub project: String,
    pub project_path: String,
    pub started: Option<String>,
    pub ended: Option<String>,
    pub msgs: u64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct State {
    #[serde(default)]
    pub sessions: BTreeMap<String, Record>,
    #[serde(default)]
    pub cache: BTreeMap<String, CachedMeta>,
}

/// Where a session stands for this person.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Never uploaded or skipped.
    New,
    /// Uploaded before, and has grown or changed since.
    Changed,
    /// Uploaded and unchanged.
    Uploaded,
    /// Skipped and unchanged.
    Skipped,
    /// Skipped before, and has changed since.
    SkippedChanged,
}

impl Status {
    /// Shown in the picker at all.
    pub fn offerable(self) -> bool {
        matches!(self, Status::New | Status::Changed | Status::SkippedChanged)
    }

    /// Ticked when the picker opens.
    pub fn ticked_by_default(self) -> bool {
        matches!(self, Status::New | Status::Changed)
    }

    pub fn label(self) -> &'static str {
        match self {
            Status::New => "new",
            Status::Changed => "changed",
            Status::Uploaded => "uploaded",
            Status::Skipped => "skipped",
            Status::SkippedChanged => "skipped",
        }
    }
}

impl State {
    pub fn status(&self, key: &str, fp: &str) -> Status {
        match self.sessions.get(key) {
            None => Status::New,
            Some(r) => match (r.mark, r.fp == fp) {
                (Mark::Uploaded, true) => Status::Uploaded,
                (Mark::Uploaded, false) => Status::Changed,
                (Mark::Skipped, true) => Status::Skipped,
                (Mark::Skipped, false) => Status::SkippedChanged,
            },
        }
    }

    pub fn mark(&mut self, key: &str, fp: &str, mark: Mark) {
        self.sessions.insert(
            key.to_string(),
            Record {
                fp: fp.to_string(),
                mark,
                at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            },
        );
    }

    /// When the most recent upload happened, if any.
    pub fn last_upload(&self) -> Option<&str> {
        self.sessions
            .values()
            .filter(|r| r.mark == Mark::Uploaded)
            .map(|r| r.at.as_str())
            .max()
    }
}

pub fn path() -> PathBuf {
    config::data_dir().join("state.json")
}

pub fn load() -> State {
    load_from(&path())
}

pub fn load_from(p: &Path) -> State {
    match std::fs::read(p) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => State::default(),
    }
}

/// Atomic save: write a sibling temp file, then rename over the old one.
pub fn save(state: &State) -> Result<()> {
    save_to(&path(), state)
}

pub fn save_to(p: &Path, state: &State) -> Result<()> {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(state)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, p).with_context(|| format!("saving {}", p.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_follows_marks_and_fingerprints() {
        let mut s = State::default();
        assert_eq!(s.status("claude:a", "fp1"), Status::New);
        s.mark("claude:a", "fp1", Mark::Uploaded);
        assert_eq!(s.status("claude:a", "fp1"), Status::Uploaded);
        assert_eq!(s.status("claude:a", "fp2"), Status::Changed);
        s.mark("claude:b", "fp1", Mark::Skipped);
        assert_eq!(s.status("claude:b", "fp1"), Status::Skipped);
        assert_eq!(s.status("claude:b", "fp9"), Status::SkippedChanged);
    }

    #[test]
    fn picker_rules() {
        assert!(Status::New.offerable() && Status::New.ticked_by_default());
        assert!(Status::Changed.offerable() && Status::Changed.ticked_by_default());
        assert!(Status::SkippedChanged.offerable() && !Status::SkippedChanged.ticked_by_default());
        assert!(!Status::Uploaded.offerable());
        assert!(!Status::Skipped.offerable());
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.json");
        let mut s = State::default();
        s.mark("codex:x", "fp", Mark::Uploaded);
        save_to(&p, &s).unwrap();
        let back = load_from(&p);
        assert_eq!(back.status("codex:x", "fp"), Status::Uploaded);
        assert!(back.last_upload().is_some());
    }
}
