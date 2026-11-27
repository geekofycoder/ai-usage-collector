//! Finding sessions on this machine. Each tool module turns its storage into `Session`s whose
//! `parts` mirror the local layout (`.claude/...`, `.codex/...`, `.cursor/...`); that relative
//! path is also where the part lands in R2 under the person's folder.

pub mod claude;
pub mod codex;
pub mod cursor;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::state::{CachedMeta, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Claude,
    Codex,
    Cursor,
}

impl Tool {
    pub const ALL: [Tool; 3] = [Tool::Claude, Tool::Codex, Tool::Cursor];

    pub fn key(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Codex => "codex",
            Tool::Cursor => "cursor",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tool::Claude => "Claude Code",
            Tool::Codex => "Codex",
            Tool::Cursor => "Cursor",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Tool::Claude => "Claude",
            Tool::Codex => "Codex",
            Tool::Cursor => "Cursor",
        }
    }

    pub fn parse(s: &str) -> Option<Tool> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claudecode" | ".claude" => Some(Tool::Claude),
            "codex" | ".codex" => Some(Tool::Codex),
            "cursor" | ".cursor" => Some(Tool::Cursor),
            _ => None,
        }
    }
}

/// Where a part's bytes come from.
pub enum Content {
    /// A transcript file on disk (JSONL), read and masked when needed.
    File(PathBuf),
    /// JSONL lines built in memory (Cursor, whose chats live in a database).
    Lines(Vec<Vec<u8>>),
}

/// One file of a session, e.g. the main transcript or a subagent transcript.
pub struct Part {
    /// Relative path mirroring the local layout, e.g. `.claude/projects/<p>/<id>.jsonl`.
    pub remote: String,
    pub content: Content,
}

pub struct Session {
    pub tool: Tool,
    pub id: String,
    /// Short project name shown in lists (last folder of the working directory).
    pub project: String,
    /// Full project path or folder, used for exclusions.
    pub project_path: String,
    pub title: String,
    pub started: Option<DateTime<Utc>>,
    pub ended: Option<DateTime<Utc>>,
    pub msgs: u64,
    pub size: u64,
    pub parts: Vec<Part>,
    /// Changes whenever any part changes; compared with the state to find new/changed.
    pub fingerprint: String,
}

impl Session {
    /// Stable key in the local state, e.g. `claude:6f2d7b44-...`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.tool.key(), self.id)
    }

    /// Last activity, for sorting newest first.
    pub fn when(&self) -> Option<DateTime<Utc>> {
        self.ended.or(self.started)
    }
}

/// What a scan found, per tool.
pub struct ToolScan {
    pub tool: Tool,
    pub found: bool,
    pub warning: Option<String>,
}

pub struct Scan {
    pub sessions: Vec<Session>,
    pub tools: Vec<ToolScan>,
}

/// Scan the selected tools. Uses and refreshes the metadata cache in `state`.
pub fn scan(tools: &[Tool], state: &mut State) -> Scan {
    let mut sessions = Vec::new();
    let mut reports = Vec::new();
    for &tool in tools {
        let roots = roots(tool);
        let found = roots.iter().any(|r| r.exists());
        let mut warning = None;
        if found {
            let result = match tool {
                Tool::Claude => claude::scan(&roots, state),
                Tool::Codex => codex::scan(&roots, state),
                Tool::Cursor => cursor::scan(&roots),
            };
            match result {
                Ok(mut s) => sessions.append(&mut s),
                Err(e) => warning = Some(format!("{}: {:#}", tool.label(), e)),
            }
        }
        reports.push(ToolScan { tool, found, warning });
    }
    sessions.sort_by(|a, b| b.when().cmp(&a.when()).then_with(|| a.id.cmp(&b.id)));
    Scan { sessions, tools: reports }
}

/// Folders each tool keeps its sessions in, on this OS.
pub fn roots(tool: Tool) -> Vec<PathBuf> {
    let home = dirs::home_dir();
    match tool {
        Tool::Claude => {
            let base = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .or_else(|| home.map(|h| h.join(".claude")));
            base.map(|b| vec![b.join("projects")]).unwrap_or_default()
        }
        Tool::Codex => {
            let base = std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| home.map(|h| h.join(".codex")));
            base.map(|b| vec![b.join("sessions"), b.join("archived_sessions")])
                .unwrap_or_default()
        }
        Tool::Cursor => dirs::config_dir()
            .map(|c| vec![c.join("Cursor").join("User")])
            .unwrap_or_default(),
    }
}

// ---------- helpers shared by the tool modules ----------

/// Make one path segment safe for an R2 key: `[A-Za-z0-9._-]`, never `.` or `..`.
pub fn safe_segment(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' })
        .collect();
    if out.is_empty() || out == "." || out == ".." {
        out = format!("_{out}");
    }
    out.chars().take(120).collect()
}

/// Last folder name of a path written with `/` or `\`.
pub fn last_component(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_string()
}

pub fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

pub fn time_from_millis(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::<Utc>::from_timestamp_millis(ms)
}

pub fn fmt_time(t: &Option<DateTime<Utc>>) -> Option<String> {
    t.map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// Fingerprint from file paths, sizes and modification times (no reading).
pub fn stat_fingerprint(files: &[(String, &Path)]) -> (String, u64) {
    let mut h = Sha256::new();
    let mut total = 0u64;
    for (remote, path) in files {
        let (size, mtime) = std::fs::metadata(path)
            .map(|m| {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                (m.len(), mt)
            })
            .unwrap_or((0, 0));
        total += size;
        h.update(remote.as_bytes());
        h.update(size.to_le_bytes());
        h.update(mtime.to_le_bytes());
    }
    (hex(&h.finalize()[..16]), total)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Shorten a title to one line of at most `max` characters.
pub fn clean_title(s: &str, max: usize) -> String {
    let one_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        one_line.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

/// Cached metadata if the fingerprint still matches.
pub fn cached<'a>(state: &'a State, key: &str, fp: &str) -> Option<&'a CachedMeta> {
    state.cache.get(key).filter(|c| c.fp == fp)
}

pub fn to_cache(fp: &str, s: &Session) -> CachedMeta {
    CachedMeta {
        fp: fp.to_string(),
        title: s.title.clone(),
        project: s.project.clone(),
        project_path: s.project_path.clone(),
        started: fmt_time(&s.started),
        ended: fmt_time(&s.ended),
        msgs: s.msgs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_safe() {
        assert_eq!(safe_segment("project 3"), "project-3");
        assert_eq!(safe_segment(".."), "_..");
        assert_eq!(safe_segment("-Users-a-Desktop-x"), "-Users-a-Desktop-x");
        assert_eq!(safe_segment("naïve"), "na-ve");
    }

    #[test]
    fn last_component_handles_both_separators() {
        assert_eq!(last_component("/Users/a/demo_project"), "demo_project");
        assert_eq!(last_component("C:\\Users\\a\\proj\\"), "proj");
    }

    #[test]
    fn titles_are_one_line_and_short() {
        assert_eq!(clean_title("hello\n  world", 50), "hello world");
        assert_eq!(clean_title("abcdefghij", 5), "abcd…");
    }
}
