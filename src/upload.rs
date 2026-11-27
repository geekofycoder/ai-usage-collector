//! Talking to the upload Worker: `GET /v1/ping` and `PUT /v1/upload/<relative path>.gz`.
//! TLS trusts the operating system's certificates (works behind company proxies that inspect
//! traffic); proxies come from `HTTPS_PROXY`/`ALL_PROXY`, or on Windows from the system
//! settings.

use base64::Engine;
use indicatif::ProgressBar;
use serde::Serialize;
use std::fs::File;
use std::time::Duration;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, SendBody};

use crate::pack::PackedPart;

/// Largest gzipped part the Worker accepts (its request limit is 100 MB).
pub const MAX_PART_BYTES: u64 = 95 * 1024 * 1024;

#[derive(Debug)]
pub enum UpError {
    /// The server refused the upload key: this copy of aic is out of date.
    KeyRejected,
    /// Bigger than the server accepts.
    TooLarge,
    /// The server answered with an error.
    Server(u16, String),
    /// Could not reach the server (after retries).
    Network(String),
}

impl std::fmt::Display for UpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpError::KeyRejected => write!(f, "the server no longer accepts this version of aic"),
            UpError::TooLarge => write!(f, "too large to upload (over 95 MB compressed)"),
            UpError::Server(code, body) => write!(f, "server error {code}: {body}"),
            UpError::Network(msg) => write!(f, "{msg}"),
        }
    }
}

/// Metadata sent with each file (base64url JSON in `X-AIC-Meta`, so non-English titles survive).
#[derive(Serialize)]
pub struct Meta<'a> {
    pub email: &'a str,
    pub tool: &'a str,
    pub session: &'a str,
    pub title: &'a str,
    pub project: &'a str,
    pub started: Option<String>,
    pub ended: Option<String>,
    pub msgs: u64,
    pub sha256: &'a str,
    pub aic: &'a str,
}

pub fn encode_meta(meta: &Meta) -> String {
    let json = serde_json::to_vec(meta).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
}

pub struct Uploader {
    agent: Agent,
    base: String,
    key: String,
}

impl Uploader {
    pub fn new(base: &str, key: &str) -> Uploader {
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
        let mut cfg = Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(300)))
            .user_agent(format!("aic/{}", env!("CARGO_PKG_VERSION")));
        if ureq::Proxy::try_from_env().is_none() {
            if let Some(p) = system_proxy().and_then(|uri| ureq::Proxy::new(&uri).ok()) {
                cfg = cfg.proxy(Some(p));
            }
        }
        Uploader { agent: cfg.build().into(), base: base.trim_end_matches('/').to_string(), key: key.to_string() }
    }

    /// Reachability check for `aic status`.
    pub fn ping(&self) -> Result<(), UpError> {
        match self.agent.get(format!("{}/v1/ping", self.base)).call() {
            Ok(r) if r.status().is_success() => Ok(()),
            Ok(r) => Err(UpError::Server(r.status().as_u16(), "ping failed".into())),
            Err(e) => Err(UpError::Network(describe(&e))),
        }
    }

    /// Upload one gzipped part, retrying network errors and 5xx with backoff.
    pub fn put(&self, part: &PackedPart, meta_b64: &str, progress: &ProgressBar) -> Result<(), UpError> {
        if part.gz_size > MAX_PART_BYTES {
            return Err(UpError::TooLarge);
        }
        let url = format!("{}/v1/upload/{}.gz", self.base, part.remote);
        let start = progress.position();
        let mut last = String::new();
        for attempt in 0..4u32 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(3u64.pow(attempt - 1)));
                progress.set_position(start);
            }
            let file = File::open(&part.gz_path).map_err(|e| UpError::Network(e.to_string()))?;
            let body = SendBody::from_owned_reader(progress.wrap_read(file));
            let res = self
                .agent
                .put(&url)
                .header("content-type", "application/gzip")
                .header("content-length", part.gz_size.to_string())
                .header("x-aic-key", &self.key)
                .header("x-aic-meta", meta_b64)
                .send(body);
            match res {
                Ok(mut r) => {
                    let code = r.status().as_u16();
                    match code {
                        200..=299 => return Ok(()),
                        401 | 403 => return Err(UpError::KeyRejected),
                        413 => return Err(UpError::TooLarge),
                        429 | 500..=599 => last = format!("server busy or failing (HTTP {code})"),
                        _ => {
                            let text = r.body_mut().read_to_string().unwrap_or_default();
                            return Err(UpError::Server(code, text.chars().take(200).collect()));
                        }
                    }
                }
                Err(e) => last = describe(&e),
            }
        }
        progress.set_position(start);
        Err(UpError::Network(last))
    }
}

/// Plain-language reason for a connection failure. `AIC_DEBUG=1` appends the raw error.
pub fn describe(e: &ureq::Error) -> String {
    let msg = plain(e);
    if std::env::var_os("AIC_DEBUG").is_some() {
        format!("{msg} [{e:?}]")
    } else {
        msg
    }
}

const DNS_MSG: &str = "can't find the upload server (DNS lookup failed) — check your internet connection";
const CONNECT_MSG: &str = "can't connect to the upload server — the network or a firewall may be blocking it";
const TLS_MSG: &str =
    "secure connection failed (certificate not trusted) — a company proxy may be inspecting traffic; ask IT to allow the upload server";
const REFUSED_TLS_MSG: &str =
    "the upload server refused the secure connection — if it was just set up, try again in a few minutes; otherwise a firewall may be blocking it";

fn plain(e: &ureq::Error) -> String {
    use ureq::Error as E;
    match e {
        E::HostNotFound => DNS_MSG.into(),
        // Certificate and DNS failures arrive wrapped in I/O errors.
        E::Io(io) => {
            let text = io.to_string().to_lowercase();
            // The server ended the handshake itself (e.g. its certificate isn't issued yet),
            // as opposed to us rejecting a certificate a proxy presented.
            if text.contains("received fatal alert") {
                REFUSED_TLS_MSG.into()
            } else if io.kind() == std::io::ErrorKind::InvalidData || text.contains("certificate") {
                TLS_MSG.into()
            } else if ["lookup address", "no such host", "name or service not known", "nodename nor servname"]
                .iter()
                .any(|s| text.contains(s))
            {
                DNS_MSG.into()
            } else {
                CONNECT_MSG.into()
            }
        }
        E::ConnectionFailed => CONNECT_MSG.into(),
        E::Timeout(_) => "the upload server didn't respond in time".into(),
        E::Tls(_) | E::Rustls(_) => TLS_MSG.into(),
        E::ConnectProxyFailed(m) => format!("the proxy refused the connection ({m})"),
        other => other.to_string(),
    }
}

/// Windows keeps the proxy in the registry, not in environment variables.
#[cfg(windows)]
fn system_proxy() -> Option<String> {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let query = |name: &str| -> Option<String> {
        let out = std::process::Command::new("reg").args(["query", key, "/v", name]).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        text.lines()
            .find(|l| l.trim_start().starts_with(name))
            .and_then(|l| l.split_whitespace().last().map(str::to_string))
    };
    if query("ProxyEnable").as_deref() != Some("0x1") {
        return None;
    }
    let server = query("ProxyServer")?;
    let chosen = if server.contains('=') {
        let pick = |scheme: &str| {
            server
                .split(';')
                .find_map(|p| p.strip_prefix(&format!("{scheme}=")).map(str::to_string))
        };
        pick("https").or_else(|| pick("http"))?
    } else {
        server
    };
    Some(if chosen.contains("://") { chosen } else { format!("http://{chosen}") })
}

#[cfg(not(windows))]
fn system_proxy() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_failures_are_told_apart() {
        use std::io::{Error as IoError, ErrorKind};
        let io = |msg: &str| ureq::Error::Io(IoError::new(ErrorKind::InvalidData, msg.to_string()));
        assert_eq!(plain(&io("received fatal alert: HandshakeFailure")), REFUSED_TLS_MSG);
        assert_eq!(plain(&io("invalid peer certificate: UnknownIssuer")), TLS_MSG);
        let other = ureq::Error::Io(IoError::other("failed to lookup address information"));
        assert_eq!(plain(&other), DNS_MSG);
    }

    #[test]
    fn meta_is_base64url_json() {
        let m = Meta {
            email: "a.b@x.com",
            tool: "claude",
            session: "s1",
            title: "Réparer le login — 修复",
            project: "p",
            started: None,
            ended: None,
            msgs: 3,
            sha256: "00",
            aic: "0.2.0",
        };
        let enc = encode_meta(&m);
        assert!(enc.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        let dec = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(enc).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&dec).unwrap();
        assert_eq!(v["title"], "Réparer le login — 修复");
    }
}
