//! The person's work email: a best guess to pre-fill the first-run prompt, validation, and
//! the R2 folder name derived from it (the Worker applies the same rule).

use std::process::Command;

/// Best guess for the work email. Windows domain accounts expose it via `whoami /upn`;
/// otherwise git's configured email. Only offered if it matches the required domain.
pub fn guess_email(domain: Option<&str>) -> Option<String> {
    let mut candidates = Vec::new();
    if cfg!(windows) {
        if let Some(s) = run("whoami", &["/upn"]) {
            candidates.push(s);
        }
    }
    if let Some(s) = run("git", &["config", "--global", "user.email"]) {
        candidates.push(s);
    }
    candidates
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .find(|s| validate_email(s, domain).is_ok())
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// `Ok(normalized)` or a message saying what is wrong.
pub fn validate_email(raw: &str, domain: Option<&str>) -> Result<String, String> {
    let e = raw.trim().to_ascii_lowercase();
    let Some((local, host)) = e.split_once('@') else {
        return Err("Enter your work email, like firstname.lastname@company.com".into());
    };
    let ok_local = !local.is_empty() && local.chars().all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c));
    let ok_host = host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
    if !ok_local || !ok_host || folder_name(&e).is_empty() {
        return Err("That doesn't look like an email address".into());
    }
    if let Some(d) = domain {
        if host != d {
            return Err(format!("Use your @{d} work email"));
        }
    }
    Ok(e)
}

/// `priya.sharma@x.com` → `Priya_Sharma`. Same rule as the Worker's `folderName`.
pub fn folder_name(email: &str) -> String {
    let local = email.split('@').next().unwrap_or("");
    local
        .split(['.', '_', '-'])
        .map(|p| p.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>())
        .filter(|p| !p.is_empty())
        .map(|p| {
            let lower = p.to_ascii_lowercase();
            let mut cs = lower.chars();
            match cs.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + cs.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names() {
        assert_eq!(folder_name("priya.sharma@company.com"), "Priya_Sharma");
        assert_eq!(folder_name("PRIYA.SHARMA@company.com"), "Priya_Sharma");
        assert_eq!(folder_name("rahul_k-sharma@x.com"), "Rahul_K_Sharma");
        assert_eq!(folder_name("priya+ai@x.com"), "Priyaai");
        assert_eq!(folder_name("a..b@x.com"), "A_B");
    }

    #[test]
    fn email_validation() {
        assert_eq!(validate_email(" Priya.Sharma@Company.com ", None).unwrap(), "priya.sharma@company.com");
        assert!(validate_email("not-an-email", None).is_err());
        assert!(validate_email("a@b", None).is_err());
        assert!(validate_email("x@gmail.com", Some("company.com")).is_err());
        assert!(validate_email("x.y@company.com", Some("company.com")).is_ok());
    }
}
