//! Claude Code: `~/.claude/projects/<project>/<session>.jsonl`, plus that session's subagent
//! transcripts in `<project>/<session>/subagents/*.jsonl`. Only `.jsonl` transcripts are
//! taken (no memory files, tool-output spill files or images).

use anyhow::Result;
use serde::Deserialize;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use super::{
    cached, clean_title, last_component, parse_time, safe_segment, stat_fingerprint, to_cache, Content,
    Part, Session, Tool,
};
use crate::state::State;

pub fn scan(roots: &[PathBuf], state: &mut State) -> Result<Vec<Session>> {
    let mut out = Vec::new();
    for root in roots.iter().filter(|r| r.is_dir()) {
        for proj in sorted_entries(root).into_iter().filter(|p| p.is_dir()) {
            let proj_name = file_name(&proj);
            for main in sorted_entries(&proj) {
                if !main.is_file() || !is_jsonl(&main) {
                    continue;
                }
                let id = main.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
                if id.is_empty() {
                    continue;
                }
                if let Some(s) = build_session(&proj, &proj_name, &main, &id, state) {
                    out.push(s);
                }
            }
        }
    }
    Ok(out)
}

fn build_session(proj: &Path, proj_name: &str, main: &Path, id: &str, state: &mut State) -> Option<Session> {
    let base = format!(".claude/projects/{}", safe_segment(proj_name));
    let mut files: Vec<(String, PathBuf)> = vec![(format!("{base}/{}.jsonl", safe_segment(id)), main.to_path_buf())];
    let sub_dir = proj.join(id).join("subagents");
    if sub_dir.is_dir() {
        for f in sorted_entries(&sub_dir) {
            if f.is_file() && is_jsonl(&f) {
                files.push((
                    format!("{base}/{}/subagents/{}", safe_segment(id), safe_segment(&file_name(&f))),
                    f,
                ));
            }
        }
    }
    let refs: Vec<(String, &Path)> = files.iter().map(|(r, p)| (r.clone(), p.as_path())).collect();
    let (fp, size) = stat_fingerprint(&refs);
    let key = format!("claude:{id}");

    let mut session = Session {
        tool: Tool::Claude,
        id: id.to_string(),
        project: String::new(),
        project_path: proj_name.to_string(),
        title: String::new(),
        started: None,
        ended: None,
        msgs: 0,
        size,
        parts: files
            .into_iter()
            .map(|(remote, path)| {
                Part { remote, content: Content::File(path) }
            })
            .collect(),
        fingerprint: fp.clone(),
    };

    if let Some(c) = cached(state, &key, &fp) {
        session.title = c.title.clone();
        session.project = c.project.clone();
        session.project_path = c.project_path.clone();
        session.started = c.started.as_deref().and_then(parse_time);
        session.ended = c.ended.as_deref().and_then(parse_time);
        session.msgs = c.msgs;
    } else {
        let m = read_meta(main);
        session.msgs = m.msgs;
        session.started = m.started.as_deref().and_then(parse_time);
        session.ended = m.ended.as_deref().and_then(parse_time);
        match m.cwd {
            Some(cwd) => {
                session.project = last_component(&cwd);
                session.project_path = format!("{cwd} {proj_name}");
            }
            None => session.project = proj_name.trim_start_matches('-').to_string(),
        }
        session.title = m
            .title
            .or(m.first_prompt)
            .map(|t| clean_title(&t, 120))
            .unwrap_or_else(|| "(untitled)".into());
        state.cache.insert(key, to_cache(&fp, &session));
    }
    // A file with no conversation in it (only settings lines) is not a session worth listing.
    (session.msgs > 0).then_some(session)
}

#[derive(Default)]
struct Meta {
    title: Option<String>,
    first_prompt: Option<String>,
    cwd: Option<String>,
    started: Option<String>,
    ended: Option<String>,
    msgs: u64,
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "aiTitle")]
    ai_title: Option<String>,
}

fn read_meta(path: &Path) -> Meta {
    let mut m = Meta::default();
    let Ok(f) = File::open(path) else { return m };
    let mut reader = BufReader::with_capacity(256 * 1024, f);
    let mut buf = Vec::new();
    let mut prompt_tries = 0;
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(line) = serde_json::from_slice::<Line>(&buf) else { continue };
        match line.kind.as_deref() {
            Some("ai-title") => {
                if let Some(t) = line.ai_title.filter(|t| !t.trim().is_empty()) {
                    m.title = Some(t);
                }
            }
            Some(k @ ("user" | "assistant")) => {
                m.msgs += 1;
                if let Some(ts) = line.timestamp {
                    if m.started.is_none() {
                        m.started = Some(ts.clone());
                    }
                    m.ended = Some(ts);
                }
                if m.cwd.is_none() {
                    m.cwd = line.cwd.filter(|c| !c.is_empty());
                }
                if k == "user" && m.first_prompt.is_none() && prompt_tries < 20 {
                    prompt_tries += 1;
                    m.first_prompt = first_prompt(&buf);
                }
            }
            _ => {}
        }
    }
    m
}

/// The text a person typed, from a `user` line (skips tool results and command wrappers).
fn first_prompt(line: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(line).ok()?;
    let content = v.get("message")?.get("content")?;
    let text = match content {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .find(|i| i.get("type").and_then(|t| t.as_str()) == Some("text"))
            .and_then(|i| i.get("text"))
            .and_then(|t| t.as_str())?
            .to_string(),
        _ => return None,
    };
    let t = text.trim();
    (!t.is_empty() && !t.starts_with('<') && !t.starts_with("Caveat:")).then(|| t.to_string())
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn file_name(p: &Path) -> String {
    p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string()
}

fn is_jsonl(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("jsonl")).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_a_fake_claude_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("projects");
        let proj = root.join("-Users-x-Desktop-demo");
        std::fs::create_dir_all(proj.join("abc-123").join("subagents")).unwrap();
        std::fs::write(
            proj.join("abc-123.jsonl"),
            concat!(
                r#"{"type":"mode","mode":"normal"}"#, "\n",
                r#"{"type":"user","timestamp":"2026-11-20T10:00:00Z","cwd":"/Users/x/Desktop/demo","message":{"role":"user","content":"Fix the login bug"}}"#, "\n",
                r#"{"type":"assistant","timestamp":"2026-11-20T10:01:00Z","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}"#, "\n",
                r#"{"type":"ai-title","aiTitle":"Fixing login"}"#, "\n",
            ),
        )
        .unwrap();
        std::fs::write(proj.join("abc-123").join("subagents").join("agent-1.jsonl"), "{}\n").unwrap();
        std::fs::write(proj.join("empty.jsonl"), r#"{"type":"mode"}"#).unwrap();
        std::fs::write(proj.join("notes.md"), "ignored").unwrap();

        let mut st = State::default();
        let sessions = scan(std::slice::from_ref(&root), &mut st).unwrap();
        assert_eq!(sessions.len(), 1, "empty and non-jsonl files are not sessions");
        let s = &sessions[0];
        assert_eq!(s.id, "abc-123");
        assert_eq!(s.title, "Fixing login");
        assert_eq!(s.project, "demo");
        assert_eq!(s.msgs, 2);
        assert_eq!(s.parts.len(), 2);
        assert_eq!(s.parts[0].remote, ".claude/projects/-Users-x-Desktop-demo/abc-123.jsonl");
        assert_eq!(s.parts[1].remote, ".claude/projects/-Users-x-Desktop-demo/abc-123/subagents/agent-1.jsonl");

        // Second scan uses the cache and gives the same answer.
        let again = scan(&[root], &mut st).unwrap();
        assert_eq!(again[0].title, "Fixing login");
        assert_eq!(again[0].fingerprint, s.fingerprint);
    }
}
