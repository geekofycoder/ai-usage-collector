# aic — share your AI coding sessions

`aic` finds your **Claude Code, Codex and Cursor** sessions, lets you **pick which ones to
share**, masks secrets and removes screenshots **on your computer**, and uploads the chosen
sessions to the team's central store (a Cloudflare R2 bucket).

```
$ aic
Found  Claude Code 27 · Codex 3 · Cursor 10
12 sessions to review (12 new or changed are ticked).

      Last active   Tool    Project       Title                          Status
? Choose sessions to share
> [x] Nov 26 14:02  Claude  web-app       Plan aic for R2 upload         new
  [x] Nov 25 23:46  Claude  mobile-app    Fix login redirect on mobile   new
  [ ] Nov 19 14:47  Codex   Documents     Set up Codex with a token      skipped
[␣ toggle · → all · ← none · type to filter · ⏎ done · esc cancel]

2 sessions · 54 MB → 7.0 MB to upload · 3 secrets masked · 14 images removed
? Upload 2 sessions to Priya_Sharma/? Yes
✓ 2 sessions uploaded to Priya_Sharma/.  1 skipped — not asked again unless it changes.
```

---

## For colleagues

### Run it

**Windows:** download `aic.exe` from the [latest release](../../releases/latest) and double-click
it. The first time, Windows may say "Windows protected your PC": click **More info → Run anyway**.

**Mac and Linux:** open Terminal, paste this line and press Enter:

```
curl -fsSL https://github.com/geekofycoder/ai-usage-collector/releases/latest/download/install.sh | sh
```

It downloads aic into `~/.local/bin`, checks it against the published checksum and starts it.
Next time, run the same line again: it also updates aic.

Downloaded `aic-macos` or `aic-linux` from the release page instead? A downloaded file won't
open with a double-click. In Terminal run
`cd ~/Downloads && chmod +x aic-macos && xattr -d com.apple.quarantine aic-macos 2>/dev/null; ./aic-macos`
(Mac) or `cd ~/Downloads && chmod +x aic-linux && ./aic-linux` (Linux). If macOS still says
"aic-macos" Not Opened, go to System Settings → Privacy & Security → **Open Anyway**.

The first run asks for your **work email** once. Your sessions go to a folder named after it
(`priya.sharma@…` → `Priya_Sharma/`).

### What happens

1. It lists your sessions, newest first. **New and changed ones are ticked**; untick what you
   don't want to share. Type to filter (e.g. a project name).
2. It masks secrets and removes screenshots, then shows what will be uploaded.
3. You confirm. Each session is saved as uploaded as soon as it lands, so if the Wi-Fi drops or
   you close the window, the next run carries on.
4. Sessions you untick are **skipped** and not offered again unless they change. Press **Esc**
   or answer **No** to leave without uploading or skipping anything.

Next time, only new or changed sessions are offered.

### Commands

| Command | What it does |
|---|---|
| `aic` | Pick sessions and upload them |
| `aic list` | All sessions and their status (`new`, `changed`, `uploaded`, `skipped`), with ids |
| `aic show <id>` | Print a session **exactly as it would be uploaded** (masked) |
| `aic status` | Your email, the server connection, counts per tool |
| `aic exclude add <text>` | Never offer projects whose folder contains `<text>` (`remove`, `list`) |
| `aic email [new]` | Show or change your work email |
| `aic export` | Save the chosen sessions to a zip on your Desktop instead (for blocked networks) |
| `aic paths` | Where it looks on this computer |

Filters for `aic`, `push`, `list`, `export`: `--tool claude,codex,cursor`, `--since 2026-11-01`,
`--exclude-project <text>`.

### For scripts and AI agents

Never prompts without a terminal. Choose with flags, confirm with `--yes`, read `--json`:

```
aic --json list                     # every session with id, title, project, status
aic --json push --new --yes         # upload everything new or changed
aic --json push --session 6f2d7b44 --yes
aic push --new --dry-run            # mask and measure, upload nothing
```

Exit codes: `0` ok (also nothing to do / cancelled) · `1` error · `2` wrong usage ·
`3` upload key rejected (download the latest aic) · `130` stopped with Ctrl-C.

### What is collected

| Tool | Collected | Never collected |
|---|---|---|
| Claude Code | `~/.claude/projects/<project>/<session>.jsonl` and that session's `subagents/*.jsonl` | settings, `history.jsonl`, memory files, caches, images on disk |
| Codex | `~/.codex/sessions/**/rollout-*.jsonl` (and `archived_sessions/`) | `auth.json`, `config.toml`, the SQLite databases |
| Cursor | chats only, read from Cursor's database by key (`composerData:*`, `bubbleId:*`) | Cursor's login tokens and every other setting in that database |

`CLAUDE_CONFIG_DIR` and `CODEX_HOME` are honoured. Before anything leaves your computer:

- **Secrets are masked** — Anthropic, OpenAI, AWS, GitHub, Google, Slack, Stripe, Hugging Face
  keys, JWTs, bearer tokens, private keys (whole block), passwords in URLs, and values assigned
  to names like `password`, `api_key`, `token`, `secret`. They become `[REDACTED:kind]`.
- **Screenshots and other embedded files are removed** (`[image removed]`).

Masking is pattern-based: a random-looking string with nothing around it saying it is a
secret cannot be recognised. Use `aic show <id>` to check a session, and untick anything
sensitive (client data, personal data) — masking only covers credentials.

---

## For the admin

### Architecture

```
laptop: aic ── pick ── mask ── gzip ── HTTPS PUT ──► Worker (upload-only) ──► R2 bucket
                                                         checks the key        <Folder>/.claude/projects/…/<id>.jsonl.gz
                                                                               <Folder>/.codex/sessions/…/rollout-….jsonl.gz
                                                                               <Folder>/.cursor/chats/<project>/<id>.jsonl.gz
```

- R2 credentials never leave Cloudflare; the Worker writes through a binding.
- The key built into `aic` can **only upload**. The Worker has no route that lists, reads or
  deletes anything; a leaked key lets someone upload junk, never see data.
- Each object carries metadata: email, tool, session, title, project, started, ended,
  message count, SHA-256 of the masked text, aic version, upload time.
- Uploading a session again (it grew) overwrites its object.

### One-time setup (about 5 minutes)

```
cd server
npm install
npx wrangler login                       # opens the browser
npx wrangler r2 bucket create aic-uploads
openssl rand -hex 32                     # the upload key — keep it somewhere safe
npx wrangler secret put UPLOAD_KEY       # paste it
npx wrangler deploy                      # prints the Worker URL
```

Prefer a custom domain (e.g. `aic.<company-domain>`, Workers → Settings → Domains):
`*.workers.dev` is often blocked on office networks, and a stable URL survives account moves.
To accept only company emails, set `EMAIL_DOMAIN` under `[vars]` in `server/wrangler.toml`.

### Build and release the binaries

The server URL, upload key and email domain are built into the binaries, so colleagues never
set anything.

**On GitHub (normal way).** Once, under Settings → Secrets and variables → Actions, add the
secrets `AIC_SERVER_URL` and `AIC_UPLOAD_KEY` and the variable `AIC_EMAIL_DOMAIN`. Then:

```
git tag v0.2.0 && git push origin v0.2.0
```

The `release` workflow builds `aic.exe`, `aic-macos` (Apple Silicon + Intel) and `aic-linux`
and publishes them with `SHA256SUMS` as a GitHub release. *Actions → release → Run workflow*
builds the same files without publishing (they appear under the run's Artifacts), for a
check before tagging.

**On a Mac, without GitHub:**

```
AIC_SERVER_URL=https://aic.example.com AIC_UPLOAD_KEY=<key> AIC_EMAIL_DOMAIN=company.com ./build-release.sh
```

`dist/` then holds the same four files.

### Read the data

- **Browse:** Cloudflare dashboard → R2 → `aic-uploads` → a person's folder.
- **Bulk:** create an R2 API token with *Object Read only* for admins, then
  `rclone sync r2:aic-uploads ./aic-data`. Each file is gzipped JSONL.

### Moving to another Cloudflare account

Run the setup above in the new account (reuse the same upload key if you like) and copy the
existing data across (`rclone sync oldr2:aic-uploads newr2:aic-uploads`). With a custom
domain, point it at the new Worker and nothing else changes. Otherwise update the
`AIC_SERVER_URL` secret, tag a new release, and change `UPLOAD_KEY` on the old Worker: old
copies then stop and tell people to download the latest.

### Rotating the key

`npx wrangler secret put UPLOAD_KEY` with a new value, update the `AIC_UPLOAD_KEY` GitHub
secret, tag a new release. Old copies exit with code 3 and tell people to download the latest.

---

## Development

```
cargo test                                   # masking, sources, picker, state…
cd server && cp .dev.vars.example .dev.vars && npx wrangler dev    # local Worker + local R2
AIC_SERVER_URL=http://127.0.0.1:8787 AIC_UPLOAD_KEY=<from .dev.vars> \
AIC_DATA_DIR=/tmp/aic-test cargo run -- push --new --dry-run
```

`AIC_DATA_DIR` keeps test runs away from your real record of uploads (normally in
`~/Library/Application Support/ai-usage-collector` / `%LOCALAPPDATA%\ai-usage-collector`).

| File | Role |
|---|---|
| `src/sources/{claude,codex,cursor}.rs` | Find sessions; titles, projects, dates |
| `src/redact.rs` | Secret masking and screenshot removal |
| `src/pack.rs` | Mask + gzip into a private temp folder |
| `src/picker.rs` | The session list and picker |
| `src/upload.rs` | Worker client (OS certificate store, proxies, retries) |
| `src/state.rs` | What was uploaded or skipped |
| `src/app.rs` | Commands and the main flow |
| `server/src/index.ts` | The upload-only Worker |

## License

MIT — see `LICENSE`.
