//! Secret masking and screenshot stripping.
//!
//! Every line of every transcript goes through `redact_line` before it is written anywhere
//! (upload, export, `aic show`). Transcripts are JSONL, so the patterns run on raw JSON text:
//! replacements never contain `"` or `\`, and no pattern can consume a quote or a backslash
//! escape other than `\n`/`\r`/`\t` inside a private key. Every output line stays valid JSON.

use regex::bytes::{Captures, Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::sync::OnceLock;

pub const IMAGE_PLACEHOLDER: &str = "[image removed]";

/// What was masked: secrets per kind, and how many embedded images were removed.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Counts {
    pub secrets: BTreeMap<String, u64>,
    pub images: u64,
}

impl Counts {
    pub fn add(&mut self, other: &Counts) {
        for (k, v) in &other.secrets {
            *self.secrets.entry(k.clone()).or_insert(0) += v;
        }
        self.images += other.images;
    }

    pub fn secrets_total(&self) -> u64 {
        self.secrets.values().sum()
    }
}

/// Which part of a match is replaced.
#[derive(Clone, Copy)]
enum Target {
    /// The whole match becomes `[REDACTED:kind]`.
    Whole,
    /// Only this capture group is replaced; the rest of the match is kept.
    Group(usize),
}

struct Rule {
    kind: &'static str,
    re: Regex,
    target: Target,
    image: bool,
    /// Extra check on the replaced text; `false` keeps the original (used to skip
    /// code-like values such as `process.env.API_KEY`).
    accept: fn(&[u8]) -> bool,
}

fn always(_: &[u8]) -> bool {
    true
}

/// A value assigned to a secret-looking name is masked only if it looks like a credential:
/// not a plain number, not a dotted identifier (`process.env.X`), not an ALL_CAPS name,
/// and either has a digit (8+ chars) or is long (16+ chars).
fn looks_like_secret_value(v: &[u8]) -> bool {
    if v.iter().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let is_ident_part = |p: &[u8]| {
        !p.is_empty()
            && (p[0].is_ascii_alphabetic() || p[0] == b'_')
            && p.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    };
    if v.contains(&b'.') && v.split(|b| *b == b'.').all(is_ident_part) {
        return false;
    }
    if v.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_') {
        return false;
    }
    let has_digit = v.iter().any(|b| b.is_ascii_digit());
    (has_digit && v.len() >= 8) || v.len() >= 16
}

const PATTERNS: &[(&str, &str, Target, bool)] = &[
    // --- embedded screenshots / files (base64), removed first: they are big and noisy ---
    (
        "image",
        r#"(\\*"data\\*"\s*:\s*\\*")([A-Za-z0-9+/=]{200,})"#,
        Target::Group(2),
        true,
    ),
    (
        "image",
        r"(data:[a-z]+/[a-z0-9.+-]+;base64,)([A-Za-z0-9+/=]{100,})",
        Target::Group(2),
        true,
    ),
    // --- private keys: header, body (with literal \n escapes) and footer ---
    (
        "private_key",
        r"-----BEGIN [A-Z0-9 ]{0,40}PRIVATE KEY-----(?:[A-Za-z0-9+/=\s]|\\+[nrt])*(?:-----END [A-Z0-9 ]{0,40}PRIVATE KEY-----)?",
        Target::Whole,
        false,
    ),
    // --- provider keys and tokens ---
    // A token must start at a word boundary, but in raw JSON a line break is the two
    // characters `\n` (and `\t`, `\r`, `'`...), whose last character is a letter, so
    // `\b` alone would miss a key at the start of a line. Each pattern therefore starts with
    // `(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)` and only capture group 1 (the token) is replaced.
    ("anthropic_key", r"(sk-ant-[A-Za-z0-9_-]{20,})", Target::Group(1), false),
    (
        "openai_key",
        r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)(sk-(?:(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}|[A-Za-z0-9]{32,}))",
        Target::Group(1),
        false,
    ),
    (
        "aws_key",
        r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)((?:AKIA|ASIA)[0-9A-Z]{16})\b",
        Target::Group(1),
        false,
    ),
    (
        "github_token",
        r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,})",
        Target::Group(1),
        false,
    ),
    ("google_key", r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)(AIza[0-9A-Za-z_-]{35})", Target::Group(1), false),
    ("google_oauth", r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)(ya29\.[0-9A-Za-z_-]{20,})", Target::Group(1), false),
    ("slack_token", r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)(xox[abposr]-[0-9A-Za-z-]{10,})", Target::Group(1), false),
    (
        "slack_webhook",
        r"https://hooks\.slack\.com/services/[A-Za-z0-9/_-]{20,}",
        Target::Whole,
        false,
    ),
    (
        "stripe_key",
        r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)((?:sk|rk)_(?:live|test)_[0-9A-Za-z]{16,})",
        Target::Group(1),
        false,
    ),
    ("huggingface_token", r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)(hf_[A-Za-z0-9]{30,})", Target::Group(1), false),
    (
        "jwt",
        r"(?:\\[nrt]|\\u[0-9a-fA-F]{4}|\b)(eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,})",
        Target::Group(1),
        false,
    ),
    (
        "bearer_token",
        r"(?i)(?:\\[nrt]|\\u[0-9a-f]{4}|\b)(bearer\s+)([A-Za-z0-9_.=+/-]{20,})",
        Target::Group(2),
        false,
    ),
    // --- passwords inside URLs: scheme://user:PASSWORD@host ---
    (
        "url_password",
        r#"(?i)\b([a-z][a-z0-9+.-]{1,20}://)([^\s:/@"'\\]{1,100}):([^\s/@"'\\]{1,200})@"#,
        Target::Group(3),
        false,
    ),
    // --- name = value / "name": "value", plain or JSON-escaped (\"...\") ---
    (
        "assigned_secret",
        r#"(?i)([A-Za-z0-9_.-]*(?:api[_-]?key|apikey|secret|token|passw(?:or)?d|pwd|access[_-]?key|auth[_-]?key|credentials?)s?(?:\\*["'])?\s*[:=]\s*(?:\\*["'])?)([^\s"'\\,;<>(){}\[\]`]{8,})"#,
        Target::Group(2),
        false,
    ),
];

struct Engine {
    rules: Vec<Rule>,
}

fn engine() -> &'static Engine {
    static E: OnceLock<Engine> = OnceLock::new();
    E.get_or_init(|| {
        let build = |p: &str| {
            RegexBuilder::new(p)
                .unicode(false)
                .size_limit(50 << 20)
                .build()
                .expect("valid redaction regex")
        };
        let rules = PATTERNS
            .iter()
            .map(|(kind, pat, target, image)| Rule {
                kind,
                re: build(pat),
                target: *target,
                image: *image,
                accept: if *kind == "assigned_secret" {
                    looks_like_secret_value
                } else {
                    always
                },
            })
            .collect();
        Engine { rules }
    })
}

/// Mask one line (or any text). Each pattern is a fast DFA scan; nothing is copied unless a
/// pattern actually replaces something. (A combined RegexSet was 60x slower on long lines.)
pub fn redact_line<'a>(line: &'a [u8], counts: &mut Counts) -> Cow<'a, [u8]> {
    let mut cur: Cow<'a, [u8]> = Cow::Borrowed(line);
    for rule in &engine().rules {
        if !rule.re.is_match(&cur) {
            continue;
        }
        let mut n = 0u64;
        let hay: &[u8] = &cur;
        let replaced = rule.re.replace_all(hay, |c: &Captures| -> Vec<u8> {
            let whole = c.get(0).unwrap();
            let (start, end) = match rule.target {
                Target::Whole => (whole.start(), whole.end()),
                Target::Group(g) => match c.get(g) {
                    Some(m) => (m.start(), m.end()),
                    None => return whole.as_bytes().to_vec(),
                },
            };
            let original = &hay[start..end];
            if !(rule.accept)(original) {
                return whole.as_bytes().to_vec();
            }
            n += 1;
            let placeholder: Vec<u8> = if rule.image {
                IMAGE_PLACEHOLDER.as_bytes().to_vec()
            } else {
                format!("[REDACTED:{}]", rule.kind).into_bytes()
            };
            let mut out = Vec::with_capacity(whole.len());
            out.extend_from_slice(&hay[whole.start()..start]);
            out.extend_from_slice(&placeholder);
            out.extend_from_slice(&hay[end..whole.end()]);
            out
        });
        if n > 0 {
            let next = replaced.into_owned();
            cur = Cow::Owned(next);
            if rule.image {
                counts.images += n;
            } else {
                *counts.secrets.entry(rule.kind.to_string()).or_insert(0) += n;
            }
        }
    }
    cur
}

/// Mask a short string such as a title.
pub fn redact_str(s: &str, counts: &mut Counts) -> String {
    String::from_utf8_lossy(&redact_line(s.as_bytes(), counts)).into_owned()
}

/// Stream a JSONL source into `out`, masking line by line. Returns bytes written.
pub fn redact_stream(mut src: impl BufRead, mut out: impl Write, counts: &mut Counts) -> io::Result<u64> {
    let mut buf = Vec::with_capacity(64 * 1024);
    let mut written = 0u64;
    loop {
        buf.clear();
        let n = src.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        let red = redact_line(&buf, counts);
        out.write_all(&red)?;
        written += red.len() as u64;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red(s: &str) -> (String, Counts) {
        let mut c = Counts::default();
        let out = redact_str(s, &mut c);
        (out, c)
    }

    /// Wrap text the way a transcript stores it: inside a JSON string on one JSONL line.
    fn as_jsonl(text: &str) -> String {
        serde_json::json!({"type": "user", "message": {"content": text}}).to_string()
    }

    fn assert_masks(text: &str, secret: &str, kind: &str) {
        for input in [text.to_string(), as_jsonl(text)] {
            let (out, c) = red(&input);
            assert!(!out.contains(secret), "{kind}: secret survived in {out}");
            assert!(out.contains(&format!("[REDACTED:{kind}]")), "{kind}: no marker in {out}");
            assert!(c.secrets.get(kind).copied().unwrap_or(0) >= 1, "{kind}: not counted");
            if input.starts_with('{') {
                serde_json::from_str::<serde_json::Value>(&out)
                    .unwrap_or_else(|e| panic!("{kind}: output is not valid JSON ({e}): {out}"));
            }
        }
    }

    #[test]
    // Synthetic keys are split with concat! so no full token literal sits in the source
    // (keeps secret scanners on public repos quiet).
    fn masks_provider_keys() {
        let ant = concat!("sk-ant-", "api03-AbCdEf0123456789_AbCdEf0123456789-xyzXYZ");
        assert_masks(&format!("my key is {ant} ok"), ant, "anthropic_key");
        let proj = concat!("sk-proj-", "Ab12Cd34Ef56Gh78Ij90Kl12Mn34Op56Qr78");
        assert_masks(&format!("OPENAI={proj}"), proj, "openai_key");
        let legacy = concat!("sk-", "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcd");
        assert_masks(&format!("key {legacy}"), legacy, "openai_key");
        assert_masks("aws AKIAIOSFODNN7EXAMPLE here", "AKIAIOSFODNN7EXAMPLE", "aws_key");
        let gh = concat!("ghp_", "0123456789abcdefghijABCDEFGHIJ012345");
        assert_masks(&format!("token {gh}"), gh, "github_token");
        let g = concat!("AIza", "SyA1234567890abcdefghijklmnopqrstuv");
        assert_masks(&format!("g={g}"), g, "google_key");
        let hf = concat!("hf_", "abcdefghijklmnopqrstuvwxyz0123456789");
        assert_masks(&format!("hf {hf}"), hf, "huggingface_token");
        let sl = concat!("xoxb-", "123456789012-abcdefABCDEF");
        assert_masks(&format!("slack {sl}"), sl, "slack_token");
        let st = concat!("sk_", "live_abcdefghijklmnop1234");
        assert_masks(&format!("stripe {st}"), st, "stripe_key");
    }

    #[test]
    fn masks_keys_at_the_start_of_a_line_inside_json() {
        // In raw JSONL a line break is the two characters `\n`; a key right after it must
        // still be caught (found on a real transcript).
        for (key, kind) in [
            ("AKIAIOSFODNN7EXAMPLE", "aws_key"),
            ("ghp_0123456789abcdefghijABCDEFGHIJ012345", "github_token"),
            ("sk-proj-Ab12Cd34Ef56Gh78Ij90Kl12Mn34Op56Qr78", "openai_key"),
            ("AIzaSyA1234567890abcdefghijklmnopqrstuv", "google_key"),
            ("hf_abcdefghijklmnopqrstuvwxyz0123456789", "huggingface_token"),
            ("xoxb-123456789012-abcdefABCDEF", "slack_token"),
            ("sk_live_abcdefghijklmnop1234", "stripe_key"),
        ] {
            for sep in ["\n", "\t", "\r\n", "'"] {
                let line = as_jsonl(&format!("first line{sep}{key} trailing"));
                let (out, c) = red(&line);
                assert!(!out.contains(key), "{kind} after {sep:?} survived: {out}");
                assert_eq!(c.secrets.get(kind).copied(), Some(1), "{kind} after {sep:?}");
                serde_json::from_str::<serde_json::Value>(&out).unwrap();
            }
        }
        // `'` (an escaped apostrophe) right before a key.
        let (out, _) = red(r#"{"t":"key='AKIAIOSFODNN7EXAMPLE'"}"#);
        assert!(!out.contains("AKIAIOSFODNN7EXAMPLE"), "{out}");
        // Inside a longer word is not a key (base64 blobs contain such runs).
        let (out, c) = red("xxDAKIAAAAABBBBCCCCDDDDyy");
        assert_eq!(c.secrets_total(), 0, "{out}");
    }

    #[test]
    fn masks_jwt_bearer_and_url_password() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        assert_masks(&format!("Authorization: {jwt}"), jwt, "jwt");
        let tok = "abcdefABCDEF0123456789xyz";
        assert_masks(&format!("Authorization: Bearer {tok}"), tok, "bearer_token");
        assert_masks(
            "DATABASE_URL=postgres://admin:S3cretPassw0rd@db.example.com:5432/app",
            "S3cretPassw0rd",
            "url_password",
        );
    }

    #[test]
    fn masks_assignments_plain_and_json_escaped() {
        assert_masks(r#"api_key = "ABCD1234abcd5678""#, "ABCD1234abcd5678", "assigned_secret");
        assert_masks("password: hunter2hunter2", "hunter2hunter2", "assigned_secret");
        assert_masks(r#"{"client_secret": "x9Yz8Wv7Ut6Sr5Qp"}"#, "x9Yz8Wv7Ut6Sr5Qp", "assigned_secret");
        // A JSON object key at the top level of the line (not inside a string).
        let line = r#"{"type":"x","accessToken":"tok_9f8e7d6c5b4a3210"}"#;
        let (out, _) = red(line);
        assert!(!out.contains("tok_9f8e7d6c5b4a3210"), "{out}");
        serde_json::from_str::<serde_json::Value>(&out).unwrap();
    }

    #[test]
    fn masks_whole_private_key_including_body() {
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAvery0secret1body2line\nAnotherSecretBodyLine0123456789==\n-----END RSA PRIVATE KEY-----";
        assert_masks(pem, "very0secret1body2line", "private_key");
        let (out, _) = red(&as_jsonl(pem));
        assert!(!out.contains("AnotherSecretBodyLine"), "{out}");
        assert!(!out.contains("END RSA"), "footer should be masked too: {out}");
    }

    #[test]
    fn strips_images_and_keeps_json_valid() {
        let b64 = "iVBORw0KGgo".repeat(40);
        let claude = serde_json::json!({"type":"user","message":{"content":[
            {"type":"image","source":{"type":"base64","media_type":"image/png","data": b64}}]}})
        .to_string();
        let mut c = Counts::default();
        let out = String::from_utf8(redact_line(claude.as_bytes(), &mut c).into_owned()).unwrap();
        assert!(!out.contains(&b64[..50]));
        assert!(out.contains(IMAGE_PLACEHOLDER));
        assert_eq!(c.images, 1);
        serde_json::from_str::<serde_json::Value>(&out).unwrap();

        let codex = serde_json::json!({"type":"input_image","image_url": format!("data:image/png;base64,{b64}")}).to_string();
        let mut c = Counts::default();
        let out = String::from_utf8(redact_line(codex.as_bytes(), &mut c).into_owned()).unwrap();
        assert!(out.contains("data:image/png;base64,[image removed]"), "{out}");
        assert_eq!(c.images, 1);
        serde_json::from_str::<serde_json::Value>(&out).unwrap();
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for s in [
            "just a normal prompt about padding and layout",
            r#"{"max_tokens": 4096, "input_tokens":12345678, "tokenizer":"cl100k_base"}"#,
            "const apiKey = process.env.OPENAI_API_KEY;",
            "api_key = OPENAI_API_KEY",
            r#"{"token_type":"Bearer","grant_type":"refresh_token"}"#,
            "pip install sk-learn-integration-test-suite",
            r#"{"type":"thinking","signature":"EqoBCkYIBxgCKkB"}"#,
            "git@github.com:org/repo.git and https://example.com/path",
        ] {
            let (out, c) = red(s);
            assert_eq!(out, s, "changed: {s}");
            assert_eq!(c.secrets_total(), 0);
        }
    }

    #[test]
    fn already_masked_values_are_not_masked_twice() {
        let (out, c) = red(concat!("OPENAI_API_KEY=sk-", "proj-Ab12Cd34Ef56Gh78Ij90Kl12Mn34Op56Qr78"));
        assert_eq!(out, "OPENAI_API_KEY=[REDACTED:openai_key]");
        assert_eq!(c.secrets_total(), 1);
    }

    #[test]
    fn stream_redacts_every_line() {
        let src = "{\"a\":\"AKIAIOSFODNN7EXAMPLE\"}\n{\"b\":\"clean\"}\n";
        let mut out = Vec::new();
        let mut c = Counts::default();
        redact_stream(src.as_bytes(), &mut out, &mut c).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s, "{\"a\":\"[REDACTED:aws_key]\"}\n{\"b\":\"clean\"}\n");
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::time::Instant;

    /// `AIC_BENCH_FILE=<jsonl> cargo test --release bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn per_rule_timing() {
        let Ok(path) = std::env::var("AIC_BENCH_FILE") else { return };
        let data = std::fs::read(path).unwrap();
        let lines: Vec<&[u8]> = data.split_inclusive(|b| *b == b'\n').collect();
        let e = engine();
        for r in &e.rules {
            let t = Instant::now();
            let mut n = 0;
            for l in &lines {
                n += r.re.find_iter(l).count();
            }
            println!("{:<18} find: {:>10.2?}  matches {}", r.kind, t.elapsed(), n);
        }
        let t = Instant::now();
        let mut c = Counts::default();
        for l in &lines {
            let _ = redact_line(l, &mut c);
        }
        println!("redact_line total: {:?}", t.elapsed());
    }
}
