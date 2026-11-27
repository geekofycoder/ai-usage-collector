//! Cursor: chats are not files. They live in SQLite `User/globalStorage/state.vscdb`, table
//! `cursorDiskKV`, as `composerData:<chat id>` (the chat; older chats keep their messages inline
//! in `conversation`) and `bubbleId:<chat id>:<message id>` (one message each, newer chats).
//!
//! The same database holds Cursor's login tokens (`ItemTable`: `cursorAuth/accessToken`, ...).
//! So this module copies the database to a private temp folder (Cursor may be running) and
//! reads ONLY keys starting with `composerData:` and `bubbleId:`. Chat → project comes from
//! `User/workspaceStorage/*/state.vscdb` (key `composer.composerData`) + `workspace.json`.

use anyhow::{Context, Result};
use rusqlite::{types::ValueRef, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{clean_title, hex, last_component, safe_segment, time_from_millis, Content, Part, Session, Tool};

pub fn scan(roots: &[PathBuf]) -> Result<Vec<Session>> {
    let Some(user) = roots.first() else { return Ok(vec![]) };
    let global = user.join("globalStorage").join("state.vscdb");
    if !global.is_file() {
        return Ok(vec![]);
    }
    let tmp = crate::temp::new("cursor").context("creating a temp folder")?;
    let db = copy_db(&global, tmp.path(), "global")?;
    let conn = Connection::open(&db).context("opening Cursor's chat database copy")?;
    if !has_table(&conn, "cursorDiskKV")? {
        return Ok(vec![]);
    }
    let workspaces = workspace_map(user, tmp.path());

    let mut stmt =
        conn.prepare("SELECT key, value FROM cursorDiskKV WHERE key >= 'composerData:' AND key < 'composerData;'")?;
    let rows = stmt.query_map([], |r| {
        let key: String = r.get(0)?;
        Ok((key, bytes(r.get_ref(1)?)))
    })?;

    let mut out = Vec::new();
    for row in rows {
        let (key, raw) = row?;
        let cid = key.trim_start_matches("composerData:").to_string();
        let Ok(composer) = serde_json::from_slice::<Value>(&raw) else { continue };
        if let Some(s) = build_session(&conn, &cid, composer, &workspaces)? {
            out.push(s);
        }
    }
    Ok(out)
}

fn build_session(
    conn: &Connection,
    cid: &str,
    mut composer: Value,
    workspaces: &HashMap<String, String>,
) -> Result<Option<Session>> {
    // Messages: inline (older chats) or one row per message (newer chats).
    let mut messages: Vec<Value> = composer
        .get("conversation")
        .and_then(|c| c.as_array())
        .cloned()
        .unwrap_or_default();
    if messages.is_empty() {
        let headers = composer
            .get("fullConversationHeadersOnly")
            .and_then(|h| h.as_array())
            .cloned()
            .unwrap_or_default();
        for h in headers {
            let Some(bid) = h.get("bubbleId").and_then(|b| b.as_str()) else { continue };
            let k = format!("bubbleId:{cid}:{bid}");
            let row: Option<Vec<u8>> = conn
                .query_row("SELECT value FROM cursorDiskKV WHERE key = ?1", [&k], |r| Ok(bytes(r.get_ref(0)?)))
                .optional()?;
            if let Some(v) = row.and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
                messages.push(v);
            }
        }
    }
    if messages.is_empty() {
        return Ok(None); // empty draft chat
    }

    let name = composer.get("name").and_then(|n| n.as_str()).unwrap_or("").trim().to_string();
    let created = composer.get("createdAt").and_then(|c| c.as_i64());
    let updated = composer.get("lastUpdatedAt").and_then(|c| c.as_i64()).or(created);
    let first_user = messages
        .iter()
        .filter(|m| m.get("type").and_then(|t| t.as_i64()) == Some(1))
        .filter_map(|m| m.get("text").and_then(|t| t.as_str()))
        .map(str::trim)
        .find(|t| !t.is_empty())
        .map(str::to_string);
    let title = if !name.is_empty() { Some(name) } else { first_user }
        .map(|t| clean_title(&t, 120))
        .unwrap_or_else(|| "(untitled)".into());

    let workspace = workspaces.get(cid).cloned();
    let project = workspace.as_deref().map(last_component).unwrap_or_default();
    let folder = if project.is_empty() { "no-workspace".to_string() } else { safe_segment(&project) };

    // One JSONL: a header line with the chat's own data (minus the inline messages), then
    // one line per message.
    if let Some(obj) = composer.as_object_mut() {
        obj.remove("conversation");
    }
    let mut lines: Vec<Vec<u8>> = Vec::with_capacity(messages.len() + 1);
    let header = json!({"aic": "cursor-chat", "composerId": cid, "workspace": workspace, "composer": composer});
    lines.push(jsonl(&header));
    let msgs = messages.len() as u64;
    for m in &messages {
        lines.push(jsonl(m));
    }

    let mut h = Sha256::new();
    let mut size = 0u64;
    for l in &lines {
        h.update(l);
        size += l.len() as u64;
    }
    let remote = format!(".cursor/chats/{folder}/{}.jsonl", safe_segment(cid));
    Ok(Some(Session {
        tool: Tool::Cursor,
        id: cid.to_string(),
        project: if project.is_empty() { "(no folder)".into() } else { project },
        project_path: workspace.unwrap_or_default(),
        title,
        started: created.and_then(time_from_millis),
        ended: updated.and_then(time_from_millis),
        msgs,
        size,
        parts: vec![Part { remote, content: Content::Lines(lines) }],
        fingerprint: hex(&h.finalize()[..16]),
    }))
}

fn jsonl(v: &Value) -> Vec<u8> {
    let mut b = serde_json::to_vec(v).unwrap_or_default();
    b.push(b'\n');
    b
}

fn bytes(v: ValueRef<'_>) -> Vec<u8> {
    match v {
        ValueRef::Text(t) | ValueRef::Blob(t) => t.to_vec(),
        _ => Vec::new(),
    }
}

fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1", [name], |_| Ok(()))
        .optional()?
        .is_some())
}

/// Copy a live SQLite database (and its write-ahead log) so reading never blocks or touches
/// Cursor's own files.
fn copy_db(src: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
    let dst = dir.join(format!("{name}.vscdb"));
    std::fs::copy(src, &dst).with_context(|| format!("copying {}", src.display()))?;
    let wal = PathBuf::from(format!("{}-wal", src.display()));
    if wal.is_file() {
        let _ = std::fs::copy(&wal, PathBuf::from(format!("{}-wal", dst.display())));
    }
    Ok(dst)
}

/// chat id → workspace folder path, from each workspace's own small database.
fn workspace_map(user: &Path, tmp: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir(user.join("workspaceStorage")) else { return map };
    for (i, e) in entries.filter_map(|e| e.ok()).enumerate() {
        let dir = e.path();
        let Some(folder) = workspace_folder(&dir.join("workspace.json")) else { continue };
        let db = dir.join("state.vscdb");
        if !db.is_file() {
            continue;
        }
        let ids = (|| -> Result<Vec<String>> {
            let copy = copy_db(&db, tmp, &format!("ws{i}"))?;
            let conn = Connection::open(copy)?;
            let raw: Option<Vec<u8>> = conn
                .query_row("SELECT value FROM ItemTable WHERE key = 'composer.composerData'", [], |r| {
                    Ok(bytes(r.get_ref(0)?))
                })
                .optional()?;
            let Some(raw) = raw else { return Ok(vec![]) };
            let v: Value = serde_json::from_slice(&raw)?;
            Ok(v.get("allComposers")
                .and_then(|a| a.as_array())
                .into_iter()
                .flatten()
                .filter_map(|c| c.get("composerId").and_then(|x| x.as_str()).map(str::to_string))
                .collect())
        })()
        .unwrap_or_default();
        for id in ids {
            map.insert(id, folder.clone());
        }
    }
    map
}

fn workspace_folder(path: &Path) -> Option<String> {
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let uri = v.get("folder").or_else(|| v.get("workspace"))?.as_str()?;
    Some(uri_to_path(uri))
}

/// `file:///Users/x/project%203` → `/Users/x/project 3`; `file:///c%3A/Users/x` → `c:/Users/x`.
fn uri_to_path(uri: &str) -> String {
    let rest = uri.strip_prefix("file://").unwrap_or(uri);
    let decoded = percent_decode(rest);
    let b = decoded.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        decoded[1..].to_string()
    } else {
        decoded
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hexval = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hexval(b[i + 1]), hexval(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_db(path: &Path) -> Connection {
        let c = Connection::open(path).unwrap();
        c.execute_batch(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
             CREATE TABLE cursorDiskKV (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);",
        )
        .unwrap();
        c
    }

    #[test]
    fn reads_only_chats_never_auth() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("User");
        std::fs::create_dir_all(user.join("globalStorage")).unwrap();
        let ws = user.join("workspaceStorage").join("abc");
        std::fs::create_dir_all(&ws).unwrap();

        let g = make_db(&user.join("globalStorage").join("state.vscdb"));
        g.execute("INSERT INTO ItemTable VALUES ('cursorAuth/accessToken', 'SECRET-ACCESS-TOKEN')", []).unwrap();
        // Old format: messages inline.
        g.execute(
            "INSERT INTO cursorDiskKV VALUES ('composerData:c1', ?1)",
            [json!({"composerId":"c1","name":"Refactor login","createdAt":1763000000000i64,
                    "conversation":[{"type":1,"text":"refactor the login form"},{"type":2,"text":"done"}]})
                .to_string()],
        )
        .unwrap();
        // New format: messages in bubble rows.
        g.execute(
            "INSERT INTO cursorDiskKV VALUES ('composerData:c2', ?1)",
            [json!({"composerId":"c2","createdAt":1763100000000i64,"conversation":[],
                    "fullConversationHeadersOnly":[{"bubbleId":"b1","type":1},{"bubbleId":"b2","type":2}]})
                .to_string()],
        )
        .unwrap();
        g.execute("INSERT INTO cursorDiskKV VALUES ('bubbleId:c2:b1', ?1)", [json!({"type":1,"text":"add tests"}).to_string()]).unwrap();
        g.execute("INSERT INTO cursorDiskKV VALUES ('bubbleId:c2:b2', ?1)", [json!({"type":2,"text":"added"}).to_string()]).unwrap();
        // Empty draft.
        g.execute("INSERT INTO cursorDiskKV VALUES ('composerData:c3', ?1)", [json!({"composerId":"c3","conversation":[]}).to_string()]).unwrap();
        drop(g);

        std::fs::write(ws.join("workspace.json"), r#"{"folder":"file:///Users/x/project%203"}"#).unwrap();
        let w = make_db(&ws.join("state.vscdb"));
        w.execute(
            "INSERT INTO ItemTable VALUES ('composer.composerData', ?1)",
            [json!({"allComposers":[{"composerId":"c1"}]}).to_string()],
        )
        .unwrap();
        drop(w);

        let mut s = scan(&[user]).unwrap();
        s.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(s.len(), 2, "empty draft is skipped");
        assert_eq!(s[0].title, "Refactor login");
        assert_eq!(s[0].project, "project 3");
        assert_eq!(s[0].msgs, 2);
        assert_eq!(s[0].parts[0].remote, ".cursor/chats/project-3/c1.jsonl");
        assert_eq!(s[1].title, "add tests");
        assert_eq!(s[1].msgs, 2);
        assert_eq!(s[1].parts[0].remote, ".cursor/chats/no-workspace/c2.jsonl");
        for sess in &s {
            let Content::Lines(lines) = &sess.parts[0].content else { panic!() };
            for l in lines {
                let text = String::from_utf8_lossy(l);
                assert!(!text.contains("SECRET-ACCESS-TOKEN"));
                serde_json::from_slice::<Value>(l).unwrap();
            }
        }
    }

    #[test]
    fn decodes_workspace_uris() {
        assert_eq!(uri_to_path("file:///Users/x/project%203"), "/Users/x/project 3");
        assert_eq!(uri_to_path("file:///c%3A/Users/x/app"), "c:/Users/x/app");
    }
}
