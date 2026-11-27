//! Commands and the main flow: find sessions → pick → mask + compress → confirm → upload.

use anyhow::{Context, Result};
use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use clap::{Args, CommandFactory, Parser, Subcommand};
use console::style;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fmt;
use std::io::Write;
use std::path::PathBuf;

use crate::config::{self, Config};
use crate::identity;
use crate::pack::{self, Packed};
use crate::picker;
use crate::redact::{self, Counts};
use crate::sources::{self, fmt_time, Scan, Session, Tool};
use crate::state::{self, Mark, State, Status};
use crate::ui::{self, plural};
use crate::upload::{self, Meta, UpError, Uploader};
use crate::export;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Parser)]
#[command(
    name = "aic",
    version,
    about = "Share the AI coding sessions you choose (Claude Code, Codex, Cursor) with your team's usage review.",
    long_about = "Share the AI coding sessions you choose (Claude Code, Codex, Cursor) with your team's usage review.\n\
                  Run `aic` with no arguments to pick sessions and upload them. Secrets are masked and\n\
                  screenshots removed before anything leaves this computer.",
    after_help = "Exit codes: 0 ok (also: nothing to do, cancelled) · 1 error · 2 wrong usage · 3 upload key rejected (get the latest aic) · 130 stopped with Ctrl-C"
)]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
    /// Print machine-readable JSON (never prompts).
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Pick sessions and upload them (what `aic` does with no arguments).
    Push(PushArgs),
    /// List the sessions on this computer and whether you shared them.
    List(ListArgs),
    /// Print a session exactly as it would be uploaded (secrets masked).
    Show(ShowArgs),
    /// Check setup: sessions found, your email, connection to the upload server.
    Status,
    /// Save chosen sessions to a zip instead of uploading (for blocked networks).
    Export(ExportArgs),
    /// Show or change your saved work email.
    Email {
        /// New work email.
        email: Option<String>,
    },
    /// Keep projects out of the list for good.
    Exclude {
        #[command(subcommand)]
        action: Option<ExcludeCmd>,
    },
    /// Where aic looks for sessions on this computer.
    Paths,
}

#[derive(Subcommand)]
pub enum ExcludeCmd {
    /// Hide projects whose folder contains this text.
    Add { text: String },
    /// Stop hiding them.
    Remove { text: String },
    /// Show what is hidden.
    List,
}

#[derive(Args, Clone, Default)]
pub struct Filter {
    /// Only these tools: claude, codex, cursor (comma-separated).
    #[arg(long, value_delimiter = ',')]
    pub tool: Vec<String>,
    /// Only sessions active on or after this date (YYYY-MM-DD).
    #[arg(long)]
    pub since: Option<String>,
    /// Leave out projects whose folder contains this text (repeatable).
    #[arg(long = "exclude-project")]
    pub exclude_project: Vec<String>,
}

#[derive(Args, Clone, Default)]
pub struct Select {
    #[command(flatten)]
    pub filter: Filter,
    /// Choose every new or changed session, without the picker.
    #[arg(long)]
    pub new: bool,
    /// Choose sessions by id or the first characters of it (repeatable or comma-separated).
    #[arg(long, value_delimiter = ',')]
    pub session: Vec<String>,
    /// Don't ask for confirmation.
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Your work email (saved for next time).
    #[arg(long)]
    pub email: Option<String>,
}

#[derive(Args, Clone, Default)]
pub struct PushArgs {
    #[command(flatten)]
    pub select: Select,
    /// Mask and compress, show what would be uploaded, upload nothing.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Clone, Default)]
pub struct ExportArgs {
    #[command(flatten)]
    pub select: Select,
    /// Where to write the zip (default: your Desktop).
    #[arg(long)]
    pub out: Option<PathBuf>,
}

#[derive(Args, Clone, Default)]
pub struct ListArgs {
    #[command(flatten)]
    pub filter: Filter,
    /// Only sessions not yet shared (new, changed).
    #[arg(long)]
    pub new: bool,
}

#[derive(Args, Clone)]
pub struct ShowArgs {
    /// Session id, or its first characters (see `aic list`).
    pub id: String,
    /// Print everything, even in a terminal (default there: first 40 lines).
    #[arg(long)]
    pub all: bool,
}

/// An error with a specific exit code and a plain message.
#[derive(Debug)]
pub struct Exit {
    pub code: i32,
    pub msg: String,
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Exit {}

fn exit(code: i32, msg: impl Into<String>) -> anyhow::Error {
    Exit { code, msg: msg.into() }.into()
}

fn usage(msg: impl Into<String>) -> anyhow::Error {
    exit(2, msg)
}

struct Ctx {
    json: bool,
    interactive: bool,
}

pub fn run(cli: Cli) -> Result<i32> {
    let ctx = Ctx { json: cli.json, interactive: ui::is_interactive() && !cli.json };
    match cli.cmd {
        None if ctx.interactive => flow(&ctx, &PushArgs::default().select, Dest::Upload { dry_run: false }),
        None => {
            Cli::command().print_help()?;
            println!();
            Ok(2)
        }
        Some(Cmd::Push(a)) => flow(&ctx, &a.select, Dest::Upload { dry_run: a.dry_run }),
        Some(Cmd::Export(a)) => flow(&ctx, &a.select, Dest::Zip(a.out)),
        Some(Cmd::List(a)) => cmd_list(&ctx, &a),
        Some(Cmd::Show(a)) => cmd_show(&a),
        Some(Cmd::Status) => cmd_status(&ctx),
        Some(Cmd::Email { email }) => cmd_email(&ctx, email),
        Some(Cmd::Exclude { action }) => cmd_exclude(&ctx, action),
        Some(Cmd::Paths) => cmd_paths(&ctx),
    }
}

// ---------------------------------------------------------------------------------------------
// Finding sessions

struct Loaded {
    scan: Scan,
    /// Sessions that pass the filters: index into `scan.sessions` and status.
    rows: Vec<(usize, Status)>,
    hidden: usize,
}

fn parse_tools(list: &[String]) -> Result<Vec<Tool>> {
    if list.is_empty() {
        return Ok(Tool::ALL.to_vec());
    }
    list.iter()
        .map(|t| Tool::parse(t).ok_or_else(|| usage(format!("Unknown tool '{t}'. Use claude, codex or cursor."))))
        .collect()
}

fn parse_since(s: Option<&str>) -> Result<Option<DateTime<Utc>>> {
    let Some(s) = s else { return Ok(None) };
    let d = NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").map_err(|_| usage("--since must look like 2026-11-01"))?;
    let local = Local
        .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .ok_or_else(|| usage("--since is not a valid local date"))?;
    Ok(Some(local.with_timezone(&Utc)))
}

fn load(filter: &Filter, cfg: &Config, state: &mut State, show_progress: bool) -> Result<Loaded> {
    let tools = parse_tools(&filter.tool)?;
    let since = parse_since(filter.since.as_deref())?;
    let pb = ui::spinner("Looking for AI sessions…", show_progress);
    let scan = sources::scan(&tools, state);
    pb.finish_and_clear();
    let excludes: Vec<String> = cfg.exclude.iter().chain(filter.exclude_project.iter()).cloned().collect();
    let mut rows = Vec::new();
    let mut hidden = 0;
    for (i, s) in scan.sessions.iter().enumerate() {
        if let Some(since) = since {
            if s.when().map(|w| w < since).unwrap_or(true) {
                continue;
            }
        }
        if config::is_excluded(&[&s.project_path, &s.project], &excludes) {
            hidden += 1;
            continue;
        }
        rows.push((i, state.status(&s.key(), &s.fingerprint)));
    }
    let _ = state::save(state); // keeps the list cache warm; harmless if it fails
    Ok(Loaded { scan, rows, hidden })
}

fn print_found(l: &Loaded) {
    let parts: Vec<String> = l
        .scan
        .tools
        .iter()
        .map(|t| {
            if !t.found {
                format!("{} {}", t.tool.label(), style("not found").dim())
            } else {
                let n = l.scan.sessions.iter().filter(|s| s.tool == t.tool).count();
                format!("{} {}", t.tool.label(), style(n).bold())
            }
        })
        .collect();
    println!("Found  {}", parts.join(" · "));
    for t in &l.scan.tools {
        if let Some(w) = &t.warning {
            ui::warn(&format!("Couldn't read {w}"));
        }
    }
    if l.hidden > 0 {
        println!("{}", style(format!("       {} hidden by your exclusions", plural(l.hidden as u64, "session", "sessions"))).dim());
    }
}

/// Match ids or id prefixes (4+ characters) against all listed sessions.
fn resolve_ids(ids: &[String], sessions: &[Session], rows: &[(usize, Status)]) -> Result<Vec<(usize, Status)>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in ids {
        let id = raw.trim();
        if id.len() < 4 {
            return Err(usage(format!("'{id}' is too short — give at least 4 characters of the id.")));
        }
        let exact: Vec<&(usize, Status)> = rows.iter().filter(|(i, _)| sessions[*i].id == id).collect();
        let hits: Vec<&(usize, Status)> = if exact.is_empty() {
            rows.iter().filter(|(i, _)| sessions[*i].id.starts_with(id)).collect()
        } else {
            exact
        };
        match hits.len() {
            0 => return Err(usage(format!("No session matches '{id}'. Run `aic list` to see ids."))),
            1 => {
                if seen.insert(hits[0].0) {
                    out.push(*hits[0]);
                }
            }
            _ => return Err(usage(format!("'{id}' matches several sessions — type more of the id."))),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Email

fn ensure_email(ctx: &Ctx, cfg: &mut Config, flag: Option<&str>) -> Result<String> {
    let domain = config::email_domain();
    if let Some(e) = flag {
        let e = identity::validate_email(e, domain.as_deref()).map_err(usage)?;
        cfg.email = Some(e.clone());
        config::save(cfg)?;
        return Ok(e);
    }
    if let Some(e) = cfg.email.clone() {
        if identity::validate_email(&e, domain.as_deref()).is_ok() {
            return Ok(e);
        }
    }
    if !ctx.interactive {
        return Err(usage("No work email saved yet. Run `aic` once in a terminal, or pass --email you@company.com."));
    }
    println!("{}", style("Welcome to aic").bold());
    println!("It shares the AI coding sessions you choose with your team's usage review.");
    println!("Secrets are masked and screenshots removed before anything leaves this computer.\n");
    let guess = identity::guess_email(domain.as_deref());
    let d = domain.clone();
    let mut prompt = inquire::Text::new("Your work email:").with_validator(move |s: &str| {
        Ok(match identity::validate_email(s, d.as_deref()) {
            Ok(_) => inquire::validator::Validation::Valid,
            Err(m) => inquire::validator::Validation::Invalid(m.into()),
        })
    });
    if let Some(g) = guess.as_deref() {
        prompt = prompt.with_initial_value(g);
    }
    let answer = match prompt.prompt_skippable() {
        Ok(Some(a)) => a,
        Ok(None) | Err(inquire::InquireError::OperationInterrupted) | Err(inquire::InquireError::OperationCanceled) => {
            return Err(exit(0, "Cancelled. Nothing was uploaded."))
        }
        Err(e) => return Err(e.into()),
    };
    let e = identity::validate_email(&answer, domain.as_deref()).map_err(usage)?;
    cfg.email = Some(e.clone());
    config::save(cfg)?;
    println!(
        "Saved. Your sessions will go to the folder {}. Change it any time with `aic email`.\n",
        style(format!("{}/", identity::folder_name(&e))).bold()
    );
    Ok(e)
}

// ---------------------------------------------------------------------------------------------
// The main flow (push and export)

enum Dest {
    Upload { dry_run: bool },
    Zip(Option<PathBuf>),
}

fn flow(ctx: &Ctx, sel: &Select, dest: Dest) -> Result<i32> {
    let by_flags = sel.new || !sel.session.is_empty();
    let use_picker = ctx.interactive && !by_flags;
    if !use_picker && !by_flags {
        return Err(usage("Nothing chosen. Without a terminal, add --new (every new session) or --session <id>."));
    }
    if !ctx.interactive && !sel.yes && !matches!(dest, Dest::Upload { dry_run: true }) {
        return Err(usage("Add --yes to go ahead without a prompt."));
    }
    let server = match dest {
        Dest::Upload { dry_run: false } => Some(server_settings()?),
        _ => None,
    };

    let mut cfg = config::load();
    let email = ensure_email(ctx, &mut cfg, sel.email.as_deref())?;
    let folder = identity::folder_name(&email);

    let mut st = state::load();
    let loaded = load(&sel.filter, &cfg, &mut st, !ctx.json)?;
    let sessions = &loaded.scan.sessions;
    if !ctx.json {
        print_found(&loaded);
    }

    let offered: Vec<(usize, Status)> = loaded.rows.iter().copied().filter(|(_, s)| s.offerable()).collect();
    let chosen: Vec<(usize, Status)> = if !sel.session.is_empty() {
        resolve_ids(&sel.session, sessions, &loaded.rows)?
    } else if sel.new {
        offered.iter().copied().filter(|(_, s)| s.ticked_by_default()).collect()
    } else {
        if offered.is_empty() {
            return nothing_new(ctx, &st);
        }
        if !ctx.json {
            let n_new = offered.iter().filter(|(_, s)| s.ticked_by_default()).count() as u64;
            println!(
                "{} to review{}.\n",
                plural(offered.len() as u64, "session", "sessions"),
                if n_new > 0 { format!(" ({n_new} new or changed are ticked)") } else { String::new() }
            );
        }
        let items: Vec<(&Session, Status)> = offered.iter().map(|(i, s)| (&sessions[*i], *s)).collect();
        match picker::pick(&items)? {
            None => return Err(exit(0, "Cancelled. Nothing was uploaded.")),
            Some(picked) => picked.into_iter().map(|k| offered[k]).collect(),
        }
    };

    if chosen.is_empty() {
        if sel.new {
            return nothing_new(ctx, &st);
        }
        // Everything was unticked: offer to skip them all.
        let ok = inquire::Confirm::new(&format!(
            "Nothing selected. Skip these {}? They won't be offered again unless they change.",
            plural(offered.len() as u64, "session", "sessions")
        ))
        .with_default(false)
        .prompt_skippable()
        .unwrap_or(None)
        .unwrap_or(false);
        if ok {
            for (i, _) in &offered {
                st.mark(&sessions[*i].key(), &sessions[*i].fingerprint, Mark::Skipped);
            }
            state::save(&st)?;
            ui::ok(&format!("Skipped {}.", plural(offered.len() as u64, "session", "sessions")));
        } else {
            println!("Nothing was uploaded.");
        }
        return Ok(0);
    }

    // Mask + compress everything chosen, so the summary shows real numbers.
    let tmp = crate::temp::new("upload").context("creating a temp folder")?;
    let raw_total: u64 = chosen.iter().map(|(i, _)| sessions[*i].size).sum();
    let pb = ui::bytes_bar(raw_total, "Masking secrets", !ctx.json);
    let mut packed: Vec<Packed> = Vec::with_capacity(chosen.len());
    for (n, (i, _)) in chosen.iter().enumerate() {
        packed.push(pack::pack(&sessions[*i], tmp.path(), n, &pb)?);
    }
    pb.finish_and_clear();
    let mut counts = Counts::default();
    for p in &packed {
        counts.add(&p.counts);
    }
    let gz_total: u64 = packed.iter().map(|p| p.gz_size).sum();
    let skipped: Vec<(usize, Status)> = if use_picker {
        let picked: HashSet<usize> = chosen.iter().map(|(i, _)| *i).collect();
        offered.iter().copied().filter(|(i, _)| !picked.contains(i)).collect()
    } else {
        Vec::new()
    };

    if !ctx.json {
        println!(
            "\n{} · {} → {} to upload · {} · {}",
            style(plural(chosen.len() as u64, "session", "sessions")).bold(),
            ui::human(raw_total),
            ui::human(gz_total),
            plural(counts.secrets_total(), "secret masked", "secrets masked"),
            plural(counts.images, "image removed", "images removed"),
        );
    }

    if let Dest::Upload { dry_run: true } = dest {
        if ctx.json {
            print_json(&summary_json(&folder, sessions, &chosen, &[], &[], &counts, gz_total, true))?;
        } else {
            println!("Dry run: nothing was uploaded.");
        }
        return Ok(0);
    }

    // Confirm.
    let question = match &dest {
        Dest::Zip(_) => format!("Save {} to a zip?", plural(chosen.len() as u64, "session", "sessions")),
        _ => format!("Upload {} to {}/?", plural(chosen.len() as u64, "session", "sessions"), folder),
    };
    if !sel.yes && ctx.interactive {
        let ok = inquire::Confirm::new(&question).with_default(true).prompt_skippable().unwrap_or(None);
        if ok != Some(true) {
            println!("Nothing was uploaded.");
            return Ok(0);
        }
    }

    // A confirmed choice: remember what was left unticked.
    for (i, _) in &skipped {
        st.mark(&sessions[*i].key(), &sessions[*i].fingerprint, Mark::Skipped);
    }
    if !skipped.is_empty() {
        state::save(&st)?;
    }

    match dest {
        Dest::Zip(out) => export_zip(ctx, out, &folder, &email, sessions, &chosen, &packed, &counts),
        Dest::Upload { .. } => {
            let (url, key) = server.expect("checked above");
            upload_all(ctx, &url, &key, &email, &folder, &mut st, sessions, &chosen, &packed, &skipped, &counts, gz_total)
        }
    }
}

fn nothing_new(ctx: &Ctx, st: &State) -> Result<i32> {
    if ctx.json {
        print_json(&json!({"uploaded": [], "message": "nothing new"}))?;
    } else {
        let since = st
            .last_upload()
            .and_then(sources::parse_time)
            .map(|t| format!(" since your last upload ({})", ui::short_date(Some(t))))
            .unwrap_or_default();
        ui::ok(&format!("Nothing new to share{since}."));
    }
    Ok(0)
}

fn server_settings() -> Result<(String, String)> {
    match (config::server_url(), config::upload_key()) {
        (Some(u), Some(k)) => Ok((u, k)),
        _ => Err(exit(
            1,
            "This copy of aic has no upload server set. Use the official build, or set AIC_SERVER_URL and AIC_UPLOAD_KEY.",
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn upload_all(
    ctx: &Ctx,
    url: &str,
    key: &str,
    email: &str,
    folder: &str,
    st: &mut State,
    sessions: &[Session],
    chosen: &[(usize, Status)],
    packed: &[Packed],
    skipped: &[(usize, Status)],
    counts: &Counts,
    gz_total: u64,
) -> Result<i32> {
    let up = Uploader::new(url, key);
    let pb = ui::bytes_bar(gz_total, "Uploading", !ctx.json);
    let mut done: Vec<usize> = Vec::new();
    let mut failed: Vec<(usize, String)> = Vec::new();
    let mut stop: Option<UpError> = None;

    for (k, ((i, _), p)) in chosen.iter().zip(packed).enumerate() {
        let s = &sessions[*i];
        pb.set_message(format!("Uploading {}/{}", k + 1, chosen.len()));
        let mut scratch = Counts::default();
        let title = redact::redact_str(&s.title, &mut scratch);
        let mut ok = true;
        for part in &p.parts {
            let meta = Meta {
                email,
                tool: s.tool.key(),
                session: &s.id,
                title: &title,
                project: &s.project,
                started: fmt_time(&s.started),
                ended: fmt_time(&s.ended),
                msgs: s.msgs,
                sha256: &part.sha256,
                aic: VERSION,
            };
            if let Err(e) = up.put(part, &upload::encode_meta(&meta), &pb) {
                ok = false;
                match e {
                    UpError::KeyRejected | UpError::Network(_) => stop = Some(e),
                    other => failed.push((*i, other.to_string())),
                }
                break;
            }
        }
        if ok {
            st.mark(&s.key(), &s.fingerprint, Mark::Uploaded);
            state::save(st)?;
            done.push(*i);
        }
        if stop.is_some() {
            break;
        }
    }
    pb.finish_and_clear();

    if ctx.json {
        let mut v = summary_json(folder, sessions, chosen, &done, &failed, counts, gz_total, false);
        v["skipped"] = json!(skipped.len());
        if let Some(e) = &stop {
            v["error"] = json!(e.to_string());
        }
        print_json(&v)?;
    } else {
        if !done.is_empty() {
            let mut line = format!("{} uploaded to {}/.", plural(done.len() as u64, "session", "sessions"), folder);
            if !skipped.is_empty() {
                line.push_str(&format!(
                    "  {} skipped — not asked again unless it changes.",
                    skipped.len()
                ));
            }
            ui::ok(&line);
        }
        for (i, why) in &failed {
            eprintln!("{} {} — {}", style("✗").red().bold(), sessions[*i].title, why);
        }
    }

    match stop {
        Some(UpError::KeyRejected) => Err(exit(
            3,
            match config::download_url() {
                Some(url) => format!(
                    "The upload server no longer accepts this version of aic. Download the latest aic from {url} and run it again."
                ),
                None => "The upload server no longer accepts this version of aic. Download the latest aic and run it again."
                    .to_string(),
            },
        )),
        Some(e) => {
            let left = chosen.len() - done.len() - failed.len();
            Err(exit(
                1,
                format!(
                    "Couldn't reach the upload server: {e}.\n  {} uploaded, {} left — run aic again to continue, or use `aic export` to save a zip.",
                    done.len(),
                    left
                ),
            ))
        }
        None if !failed.is_empty() => Ok(1),
        None => Ok(0),
    }
}

#[allow(clippy::too_many_arguments)]
fn export_zip(
    ctx: &Ctx,
    out: Option<PathBuf>,
    folder: &str,
    email: &str,
    sessions: &[Session],
    chosen: &[(usize, Status)],
    packed: &[Packed],
    counts: &Counts,
) -> Result<i32> {
    let stamp = Local::now().format("%Y%m%d-%H%M");
    let path = out.unwrap_or_else(|| {
        dirs::desktop_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(format!("aic-{folder}-{stamp}.zip"))
    });
    let mut manifest = format!(
        "aic {VERSION} export\nEmail: {email}\nFolder: {folder}/\nCreated: {}\nSessions: {}\nSecrets masked: {}\nImages removed: {}\n\n",
        Local::now().format("%Y-%m-%d %H:%M"),
        chosen.len(),
        counts.secrets_total(),
        counts.images
    );
    for (i, _) in chosen {
        let s = &sessions[*i];
        let mut scratch = Counts::default();
        manifest.push_str(&format!(
            "{}  {}  {}  {}  ({} msgs)\n",
            ui::short_date(s.when()),
            s.tool.short(),
            s.id,
            redact::redact_str(&s.title, &mut scratch),
            s.msgs
        ));
    }
    let refs: Vec<&Packed> = packed.iter().collect();
    export::write_zip(&path, folder, &refs, &manifest)?;
    if ctx.json {
        print_json(&json!({"zip": path.to_string_lossy(), "sessions": chosen.len()}))?;
    } else {
        ui::ok(&format!("Saved {}", path.display()));
        println!("  Upload this zip to the shared folder your team gave you.");
    }
    Ok(0)
}

#[allow(clippy::too_many_arguments)]
fn summary_json(
    folder: &str,
    sessions: &[Session],
    chosen: &[(usize, Status)],
    done: &[usize],
    failed: &[(usize, String)],
    counts: &Counts,
    gz_total: u64,
    dry_run: bool,
) -> Value {
    json!({
        "folder": folder,
        "dry_run": dry_run,
        "chosen": chosen.iter().map(|(i, _)| &sessions[*i].id).collect::<Vec<_>>(),
        "uploaded": done.iter().map(|i| &sessions[*i].id).collect::<Vec<_>>(),
        "failed": failed.iter().map(|(i, why)| json!({"id": sessions[*i].id, "error": why})).collect::<Vec<_>>(),
        "secrets_masked": counts.secrets,
        "images_removed": counts.images,
        "upload_bytes": gz_total,
    })
}

fn print_json(v: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

fn session_json(s: &Session, st: Status) -> Value {
    json!({
        "tool": s.tool.key(),
        "id": s.id,
        "title": s.title,
        "project": s.project,
        "started": fmt_time(&s.started),
        "ended": fmt_time(&s.ended),
        "msgs": s.msgs,
        "size": s.size,
        "status": st,
    })
}

// ---------------------------------------------------------------------------------------------
// Other commands

fn cmd_list(ctx: &Ctx, a: &ListArgs) -> Result<i32> {
    let cfg = config::load();
    let mut st = state::load();
    let loaded = load(&a.filter, &cfg, &mut st, !ctx.json)?;
    let rows: Vec<&(usize, Status)> = loaded
        .rows
        .iter()
        .filter(|(_, s)| !a.new || s.ticked_by_default())
        .collect();
    if ctx.json {
        let v: Vec<Value> = rows.iter().map(|(i, s)| session_json(&loaded.scan.sessions[*i], *s)).collect();
        print_json(&Value::Array(v))?;
        return Ok(0);
    }
    print_found(&loaded);
    if rows.is_empty() {
        println!("No sessions to show.");
        return Ok(0);
    }
    let width = if ui::is_interactive() { ui::term_width() } else { 160 };
    println!("\n{}", style(picker::header_text(width, true)).dim());
    for (i, s) in rows {
        println!("{}", picker::row_text(&loaded.scan.sessions[*i], *s, width, true));
    }
    Ok(0)
}

/// Passes the first `max` lines through, then counts the rest.
struct LineLimit<W: Write> {
    inner: W,
    max: Option<u64>,
    lines: u64,
}

impl<W: Write> Write for LineLimit<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for chunk in buf.split_inclusive(|b| *b == b'\n') {
            if self.max.map(|m| self.lines < m).unwrap_or(true) {
                self.inner.write_all(chunk)?;
            }
            if chunk.ends_with(b"\n") {
                self.lines += 1;
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn cmd_show(a: &ShowArgs) -> Result<i32> {
    let mut st = state::load();
    let loaded = load(&Filter::default(), &Config::default(), &mut st, false)?;
    let found = resolve_ids(std::slice::from_ref(&a.id), &loaded.scan.sessions, &loaded.rows)?;
    let s = &loaded.scan.sessions[found[0].0];
    let to_terminal = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let max = if to_terminal && !a.all { Some(40) } else { None };
    let stdout = std::io::stdout();
    let mut out = LineLimit { inner: stdout.lock(), max, lines: 0 };
    let mut counts = Counts::default();
    let hidden = indicatif::ProgressBar::hidden();
    eprintln!("{}", style(format!("{} · {} · {}", s.tool.label(), s.project, s.title)).bold());
    for part in &s.parts {
        eprintln!("{}", style(format!("── {} ──", part.remote)).dim());
        pack::write_masked(part, &mut out, &mut counts, &hidden)?;
    }
    out.flush()?;
    if let Some(m) = max {
        if out.lines > m {
            eprintln!(
                "{}",
                style(format!("… {} more lines. Use --all, or save it: aic show {} > session.jsonl", out.lines - m, a.id)).dim()
            );
        }
    }
    eprintln!(
        "{}",
        style(format!(
            "Masked: {}, {}.",
            plural(counts.secrets_total(), "secret", "secrets"),
            plural(counts.images, "image", "images")
        ))
        .dim()
    );
    Ok(0)
}

fn cmd_status(ctx: &Ctx) -> Result<i32> {
    let cfg = config::load();
    let mut st = state::load();
    let loaded = load(&Filter::default(), &cfg, &mut st, !ctx.json)?;
    let server = match (config::server_url(), config::upload_key()) {
        (Some(u), Some(k)) => {
            let r = Uploader::new(&u, &k).ping();
            Some((u, r))
        }
        _ => None,
    };
    let per_tool: Vec<(Tool, bool, [usize; 5])> = loaded
        .scan
        .tools
        .iter()
        .map(|t| {
            let mut c = [0usize; 5];
            for (i, s) in &loaded.rows {
                if loaded.scan.sessions[*i].tool == t.tool {
                    let k = match s {
                        Status::New => 0,
                        Status::Changed => 1,
                        Status::Uploaded => 2,
                        Status::Skipped | Status::SkippedChanged => 3,
                    };
                    c[k] += 1;
                    c[4] += 1;
                }
            }
            (t.tool, t.found, c)
        })
        .collect();

    if ctx.json {
        print_json(&json!({
            "version": VERSION,
            "email": cfg.email,
            "folder": cfg.email.as_deref().map(identity::folder_name),
            "server": server.as_ref().map(|(u, r)| json!({"url": u, "ok": r.is_ok(), "error": r.as_ref().err().map(|e| e.to_string())})),
            "tools": per_tool.iter().map(|(t, found, c)| json!({
                "tool": t.key(), "found": found, "sessions": c[4], "new": c[0], "changed": c[1], "uploaded": c[2], "skipped": c[3]
            })).collect::<Vec<_>>(),
            "excluded_projects": cfg.exclude.len(),
            "data_dir": config::data_dir().to_string_lossy(),
        }))?;
        return Ok(0);
    }

    println!("{} {VERSION}", style("aic").bold());
    match &cfg.email {
        Some(e) => println!("Email     {e}  →  folder {}/", identity::folder_name(e)),
        None => println!("Email     not set yet (aic asks the first time you run it)"),
    }
    match &server {
        None => println!("Server    {}", style("not set in this build").yellow()),
        Some((u, Ok(()))) => println!("Server    {u}  {}", style("✓ reachable").green()),
        Some((u, Err(e))) => println!("Server    {u}  {}", style(format!("✗ {e}")).red()),
    }
    for (k, (t, found, c)) in per_tool.iter().enumerate() {
        let label = if k == 0 { "Sessions" } else { "" };
        if !found {
            println!("{label:<9} {:<12} {}", t.label(), style("not found on this computer").dim());
        } else {
            println!(
                "{label:<9} {:<12} {:>4}   {} new · {} changed · {} uploaded · {} skipped",
                t.label(),
                c[4],
                c[0],
                c[1],
                c[2],
                c[3]
            );
        }
    }
    if !cfg.exclude.is_empty() {
        println!("Excluded  {}", plural(cfg.exclude.len() as u64, "project filter", "project filters"));
    }
    println!("Data      {}", config::data_dir().display());
    Ok(0)
}

fn cmd_email(ctx: &Ctx, new: Option<String>) -> Result<i32> {
    let mut cfg = config::load();
    match new {
        None => {
            if ctx.json {
                print_json(&json!({"email": cfg.email, "folder": cfg.email.as_deref().map(identity::folder_name)}))?;
            } else {
                match &cfg.email {
                    Some(e) => println!("{e}  →  folder {}/", identity::folder_name(e)),
                    None => println!("No email saved yet. Set it with: aic email you@company.com"),
                }
            }
        }
        Some(e) => {
            let e = identity::validate_email(&e, config::email_domain().as_deref()).map_err(usage)?;
            cfg.email = Some(e.clone());
            config::save(&cfg)?;
            if ctx.json {
                print_json(&json!({"email": e, "folder": identity::folder_name(&e)}))?;
            } else {
                ui::ok(&format!("Saved {e}  →  folder {}/", identity::folder_name(&e)));
            }
        }
    }
    Ok(0)
}

fn cmd_exclude(ctx: &Ctx, action: Option<ExcludeCmd>) -> Result<i32> {
    let mut cfg = config::load();
    match action.unwrap_or(ExcludeCmd::List) {
        ExcludeCmd::Add { text } => {
            if config::normalize_for_match(&text).is_empty() {
                return Err(usage("Give some text from the project's folder name."));
            }
            if !cfg.exclude.iter().any(|e| e.eq_ignore_ascii_case(&text)) {
                cfg.exclude.push(text.clone());
                config::save(&cfg)?;
            }
            if !ctx.json {
                ui::ok(&format!("Projects matching '{text}' won't be offered any more."));
            }
        }
        ExcludeCmd::Remove { text } => {
            let before = cfg.exclude.len();
            cfg.exclude.retain(|e| !e.eq_ignore_ascii_case(&text));
            config::save(&cfg)?;
            if !ctx.json {
                if cfg.exclude.len() < before {
                    ui::ok(&format!("Projects matching '{text}' will be offered again."));
                } else {
                    println!("'{text}' wasn't in your exclusions.");
                }
            }
        }
        ExcludeCmd::List => {
            if !ctx.json {
                if cfg.exclude.is_empty() {
                    println!("No projects excluded. Add one with: aic exclude add <text>");
                }
                for e in &cfg.exclude {
                    println!("{e}");
                }
            }
        }
    }
    if ctx.json {
        print_json(&json!({"exclude": cfg.exclude}))?;
    }
    Ok(0)
}

fn cmd_paths(ctx: &Ctx) -> Result<i32> {
    let tools: Vec<(Tool, Vec<PathBuf>)> = Tool::ALL.iter().map(|t| (*t, sources::roots(*t))).collect();
    if ctx.json {
        print_json(&json!({
            "tools": tools.iter().map(|(t, roots)| json!({
                "tool": t.key(),
                "roots": roots.iter().map(|r| json!({"path": r.to_string_lossy(), "exists": r.exists()})).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "data_dir": config::data_dir().to_string_lossy(),
        }))?;
        return Ok(0);
    }
    for (t, roots) in &tools {
        println!("{}", style(t.label()).bold());
        for r in roots {
            let mark = if r.exists() { style("found").green() } else { style("  —  ").dim() };
            println!("  [{mark}] {}", r.display());
        }
    }
    println!("{}", style("aic's own files").bold());
    println!("  {}", config::data_dir().display());
    Ok(0)
}
