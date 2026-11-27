//! Codex: `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` (and `archived_sessions/`).
//! Titles come from `~/.codex/session_index.jsonl`, which is read but never uploaded.

use anyhow::Result;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use super::{
    cached, clean_title, last_component, parse_time, safe_segment, stat_fingerprint, to_cache, Content,
    Part, Session, Tool,
};
use crate::state::State;

pub fn scan(roots: &[PathBuf], state: &mut State) -> Result<Vec<Session>> {
    let titles = roots
        .first()
        .and_then(|r| r.parent())
        .map(|base| read_titles(&base.join("session_index.jsonl")))
        .unwrap_or_default();
    let mut out = Vec::new();
    for root in roots.iter().filter(|r| r.is_dir()) {
        let root_name = root.file_name().and_then(|s| s.to_str()).unwrap_or("sessions").to_string();
        let mut files: Vec<PathBuf> = WalkDir::new(root)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .filter(|p| {
                let n = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                n.starts_with("rollout-") && n.ends_with(".jsonl")
            })
            .collect();
        files.sort();
        for path in files {
            let rel: Vec<String> = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| safe_segment(&c.as_os_str().to_string_lossy()))
                .collect();
            let remote = format!(".codex/{}/{}", safe_segment(&root_name), rel.join("/"));
            if let Some(s) = build_session(&path, remote, &titles, state) {
                out.push(s);
            }
        }
    }
    Ok(out)
}

fn build_session(path: &Path, remote: String, titles: &HashMap<String, String>, state: &mut State) -> Option<Session> {
    let (fp, size) = stat_fingerprint(&[(remote.clone(), path)]);
    let file_id = id_from_filename(path);
    let mut session = Session {
        tool: Tool::Codex,
        id: file_id.clone(),
        project: String::new(),
        project_path: String::new(),
        title: String::new(),
        started: None,
        ended: None,
        msgs: 0,
        size,
        parts: vec![Part { remote, content: Content::File(path.to_path_buf()) }],
        fingerprint: fp.clone(),
    };
    let key = format!("codex:{file_id}");
    if let Some(c) = cached(state, &key, &fp) {
        session.title = c.title.clone();
        session.project = c.project.clone();
        session.project_path = c.project_path.clone();
        session.started = c.started.as_deref().and_then(parse_time);
        session.ended = c.ended.as_deref().and_then(parse_time);
        session.msgs = c.msgs;
    } else {
        let m = read_meta(path);
        session.msgs = m.msgs;
        session.started = m.started.as_deref().and_then(parse_time);
        session.ended = m.ended.as_deref().and_then(parse_time);
        if let Some(cwd) = m.cwd {
            session.project = last_component(&cwd);
            session.project_path = cwd;
        }
        let id_for_title = m.id.unwrap_or_else(|| file_id.clone());
        session.title = titles
            .get(&id_for_title)
            .cloned()
            .or(m.first_prompt)
            .map(|t| clean_title(&t, 120))
            .unwrap_or_else(|| "(untitled)".into());
        state.cache.insert(key, to_cache(&fp, &session));
    }
    (session.msgs > 0).then_some(session)
}

/// `rollout-2026-11-19T14-46-24-<uuid>.jsonl` → `<uuid>` (or the whole stem).
fn id_from_filename(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if stem.len() >= 36 {
        let tail = &stem[stem.len() - 36..];
        if tail.chars().filter(|c| *c == '-').count() == 4 {
            return tail.to_string();
        }
    }
    stem.trim_start_matches("rollout-").to_string()
}

fn read_titles(index: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(f) = File::open(index) else { return map };
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        if let (Some(id), Some(name)) = (
            v.get("id").and_then(|x| x.as_str()),
            v.get("thread_name").and_then(|x| x.as_str()),
        ) {
            if !name.trim().is_empty() {
                map.insert(id.to_string(), name.to_string());
            }
        }
    }
    map
}

#[derive(Default)]
struct Meta {
    id: Option<String>,
    cwd: Option<String>,
    started: Option<String>,
    ended: Option<String>,
    first_prompt: Option<String>,
    msgs: u64,
}

fn read_meta(path: &Path) -> Meta {
    let mut m = Meta::default();
    let Ok(f) = File::open(path) else { return m };
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        if let Some(ts) = v.get("timestamp").and_then(|t| t.as_str()) {
            if m.started.is_none() {
                m.started = Some(ts.to_string());
            }
            m.ended = Some(ts.to_string());
        }
        let payload = v.get("payload");
        match v.get("type").and_then(|t| t.as_str()) {
            Some("session_meta") => {
                if let Some(p) = payload {
                    m.id = p.get("id").and_then(|x| x.as_str()).map(str::to_string);
                    m.cwd = p.get("cwd").and_then(|x| x.as_str()).map(str::to_string);
                }
            }
            Some("response_item") => {
                let Some(p) = payload else { continue };
                if p.get("type").and_then(|t| t.as_str()) != Some("message") {
                    continue;
                }
                let role = p.get("role").and_then(|r| r.as_str()).unwrap_or("");
                if role != "user" && role != "assistant" {
                    continue;
                }
                m.msgs += 1;
                if role == "user" && m.first_prompt.is_none() {
                    m.first_prompt = p
                        .get("content")
                        .and_then(|c| c.as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c.get("text").and_then(|t| t.as_str()))
                        .map(str::trim)
                        .find(|t| !t.is_empty() && !t.starts_with('<'))
                        .map(str::to_string);
                }
            }
            _ => {}
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_a_fake_codex_tree() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let day = base.join("sessions/2026/11/19");
        std::fs::create_dir_all(&day).unwrap();
        let id = "01a1f30f-8266-7e12-b93b-c6cccf9e3548";
        std::fs::write(
            day.join(format!("rollout-2026-11-19T14-37-22-{id}.jsonl")),
            concat!(
                r#"{"timestamp":"2026-11-19T09:07:22Z","type":"session_meta","payload":{"id":"01a1f30f-8266-7e12-b93b-c6cccf9e3548","cwd":"/Users/x/Documents/Codex"}}"#, "\n",
                r#"{"timestamp":"2026-11-19T09:07:23Z","type":"response_item","payload":{"type":"message","role":"developer","content":[]}}"#, "\n",
                r#"{"timestamp":"2026-11-19T09:07:24Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>"},{"type":"input_text","text":"Set up a token"}]}}"#, "\n",
                r#"{"timestamp":"2026-11-19T09:08:00Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done"}]}}"#, "\n",
            ),
        )
        .unwrap();
        std::fs::write(
            base.join("session_index.jsonl"),
            format!("{{\"id\":\"{id}\",\"thread_name\":\"Set up Codex with a token\"}}\n"),
        )
        .unwrap();

        let mut st = State::default();
        let s = scan(&[base.join("sessions"), base.join("archived_sessions")], &mut st).unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].id, id);
        assert_eq!(s[0].title, "Set up Codex with a token");
        assert_eq!(s[0].project, "Codex");
        assert_eq!(s[0].msgs, 2);
        assert_eq!(
            s[0].parts[0].remote,
            format!(".codex/sessions/2026/11/19/rollout-2026-11-19T14-37-22-{id}.jsonl")
        );
    }
}
