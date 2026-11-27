//! Small terminal helpers: sizes, dates, colours, progress bars, and keeping the window open
//! when aic was started by double-clicking.

use chrono::{DateTime, Local, Utc};
use console::style;
use indicatif::{ProgressBar, ProgressStyle};
use std::io::IsTerminal;
use std::time::Duration;

/// Both ends are a terminal, so prompts can be shown.
pub fn is_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

pub fn setup_colors() {
    if std::env::var_os("NO_COLOR").is_some() {
        console::set_colors_enabled(false);
        console::set_colors_enabled_stderr(false);
        inquire::set_global_render_config(inquire::ui::RenderConfig::empty());
    }
}

pub fn term_width() -> usize {
    let (_, w) = console::Term::stdout().size();
    (w as usize).clamp(60, 200)
}

pub fn term_height() -> usize {
    let (h, _) = console::Term::stdout().size();
    (h as usize).clamp(10, 100)
}

pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v < 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// "Nov 26 14:02" in local time this year, "Oct 03 2025" for older years.
pub fn short_date(t: Option<DateTime<Utc>>) -> String {
    use chrono::Datelike;
    let Some(d) = t.map(|d| d.with_timezone(&Local)) else { return "—".into() };
    if d.year() == Local::now().year() {
        d.format("%b %d %H:%M").to_string()
    } else {
        d.format("%b %d %Y").to_string()
    }
}

pub fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn ok(msg: &str) {
    println!("{} {msg}", style("✓").green().bold());
}

pub fn warn(msg: &str) {
    eprintln!("{} {msg}", style("!").yellow().bold());
}

pub fn spinner(msg: &str, enabled: bool) -> ProgressBar {
    if !enabled {
        return ProgressBar::hidden();
    }
    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::with_template("{spinner:.cyan} {msg}").unwrap());
    pb.set_message(msg.to_string());
    pb.enable_steady_tick(Duration::from_millis(90));
    pb
}

pub fn bytes_bar(total: u64, msg: &str, enabled: bool) -> ProgressBar {
    if !enabled {
        return ProgressBar::hidden();
    }
    let pb = ProgressBar::new(total);
    pb.set_style(
        ProgressStyle::with_template("{msg:<14} {wide_bar:.cyan/blue} {bytes:>9}/{total_bytes:<9} {bytes_per_sec:>11}")
            .unwrap()
            .progress_chars("█▉▊▋▌▍▎▏ "),
    );
    pb.set_message(msg.to_string());
    pb
}

/// On Windows, a double-clicked console program owns its console alone; its window closes as
/// soon as it exits, so we wait for Enter first.
#[cfg(windows)]
pub fn launched_by_double_click() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleProcessList;
    let mut ids = [0u32; 4];
    // SAFETY: the buffer is valid for 4 entries, as passed.
    let n = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) };
    n == 1
}

#[cfg(not(windows))]
pub fn launched_by_double_click() -> bool {
    false
}

pub fn pause_if_double_clicked() {
    if launched_by_double_click() {
        println!();
        println!("{}", style("Press Enter to close.").dim());
        let mut s = String::new();
        let _ = std::io::stdin().read_line(&mut s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(2048), "2.0 KB");
        assert_eq!(human(48 * 1024 * 1024), "48 MB");
    }
}
