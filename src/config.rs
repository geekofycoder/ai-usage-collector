//! Settings: the saved work email and project exclusions (per person), and the upload server
//! and key (fixed when the binary is built; environment variables override them for testing).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Config {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// Folder holding `config.json` and `state.json`. `AIC_DATA_DIR` overrides it (tests).
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("AIC_DATA_DIR") {
        return PathBuf::from(d);
    }
    dirs::data_local_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ai-usage-collector")
}

pub fn path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn load() -> Config {
    match std::fs::read(path()) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
        Err(_) => Config::default(),
    }
}

pub fn save(cfg: &Config) -> Result<()> {
    let p = path();
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(&p, serde_json::to_vec_pretty(cfg)?).with_context(|| format!("writing {}", p.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Environment variable if set and non-empty, else the value built into this binary.
fn setting(env_name: &str, built_in: Option<&'static str>) -> Option<String> {
    let clean = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    std::env::var(env_name)
        .ok()
        .and_then(|s| clean(&s))
        .or_else(|| built_in.and_then(clean))
}

/// Where to get the latest aic (the GitHub releases page), shown when the server rejects
/// this version. Set at build time.
pub fn download_url() -> Option<String> {
    setting("AIC_DOWNLOAD_URL", option_env!("AIC_DOWNLOAD_URL"))
}

/// Upload server base URL, e.g. `https://aic.example.com`.
pub fn server_url() -> Option<String> {
    setting("AIC_SERVER_URL", option_env!("AIC_SERVER_URL")).map(|s| s.trim_end_matches('/').to_string())
}

/// Shared upload-only key.
pub fn upload_key() -> Option<String> {
    setting("AIC_UPLOAD_KEY", option_env!("AIC_UPLOAD_KEY"))
}

/// Required email domain (e.g. `company.com`), if this build enforces one.
pub fn email_domain() -> Option<String> {
    setting("AIC_EMAIL_DOMAIN", option_env!("AIC_EMAIL_DOMAIN")).map(|d| d.trim_start_matches('@').to_ascii_lowercase())
}

/// Lowercase, every non-alphanumeric run becomes `-`, trimmed. Used on both sides of an
/// exclusion match so "Acme corp" matches Claude's `-Users-x-Acme-corp` folder names.
pub fn normalize_for_match(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut dash = false;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// True if any exclusion text appears in the project path or folder name.
pub fn is_excluded(project_fields: &[&str], excludes: &[String]) -> bool {
    let hay: Vec<String> = project_fields.iter().map(|f| normalize_for_match(f)).collect();
    excludes
        .iter()
        .map(|e| normalize_for_match(e))
        .filter(|e| !e.is_empty())
        .any(|e| hay.iter().any(|h| h.contains(&e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusion_matching_is_forgiving() {
        let ex = vec!["Acme corp".to_string()];
        assert!(is_excluded(&["-Users-me-Desktop-Acme-corp-ChatBot"], &ex));
        assert!(is_excluded(&["/Users/me/Desktop/Acme corp/ChatBot"], &ex));
        assert!(is_excluded(&["C:\\Users\\r\\Acme_Corp\\bot"], &ex));
        assert!(!is_excluded(&["-Users-me-Desktop-Other"], &ex));
        assert!(!is_excluded(&["anything"], &["  ".to_string()]));
    }
}
