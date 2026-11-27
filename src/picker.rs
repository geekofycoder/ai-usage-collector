//! The session list: one aligned row per session, and the interactive multi-select.
//! Row building and the default ticks are plain functions so they can be unit-tested; only
//! `pick` needs a real terminal.

use anyhow::Result;
use console::{pad_str, style, Alignment};
use inquire::{InquireError, MultiSelect};
use std::fmt;

use crate::sources::Session;
use crate::state::Status;
use crate::ui;

const DATE_W: usize = 12;
const TOOL_W: usize = 6;
const MSGS_W: usize = 9;
const SIZE_W: usize = 7;
const STATUS_W: usize = 8;
const ID_W: usize = 8;
const GAP: &str = "  ";
const MIN_TITLE: usize = 24;

/// Which columns fit. Narrow terminals (80 columns is common) drop Size, then Messages, and
/// shorten Project, so a row never wraps and the title keeps a readable width.
#[derive(Debug, PartialEq)]
struct Layout {
    project_w: usize,
    msgs: bool,
    size: bool,
    title_w: usize,
}

fn layout(width: usize, with_id: bool) -> Layout {
    let g = GAP.len();
    let id = if with_id { ID_W + g } else { 0 };
    let options = [(18, true, true), (14, true, false), (12, false, false)];
    let mut fixed = 0;
    for (project_w, msgs, size) in options {
        fixed = DATE_W + g + TOOL_W + g + project_w + g + g + STATUS_W + id
            + if msgs { MSGS_W + g } else { 0 }
            + if size { SIZE_W + g } else { 0 };
        if width >= fixed + MIN_TITLE {
            return Layout { project_w, msgs, size, title_w: width - fixed };
        }
    }
    Layout { project_w: 12, msgs: false, size: false, title_w: width.saturating_sub(fixed).max(4) }
}

pub struct Row {
    text: String,
}

impl fmt::Display for Row {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

fn cell(s: &str, w: usize, right: bool) -> String {
    let align = if right { Alignment::Right } else { Alignment::Left };
    pad_str(s, w, align, Some("…")).into_owned()
}

fn build(l: &Layout, f: [&str; 8], with_id: bool) -> String {
    let [date, tool, project, title, msgs, size, status, id] = f;
    let mut cols = vec![
        cell(date, DATE_W, false),
        cell(tool, TOOL_W, false),
        cell(project, l.project_w, false),
        cell(title, l.title_w, false),
    ];
    if l.msgs {
        cols.push(cell(msgs, MSGS_W, true));
    }
    if l.size {
        cols.push(cell(size, SIZE_W, true));
    }
    cols.push(cell(status, STATUS_W, false));
    if with_id {
        cols.push(cell(id, ID_W, false));
    }
    cols.join(GAP).trim_end().to_string()
}

/// One row, at most `width` columns wide (titles are cut to fit).
pub fn row_text(s: &Session, status: Status, width: usize, with_id: bool) -> String {
    let l = layout(width, with_id);
    let id: String = s.id.chars().take(ID_W).collect();
    build(
        &l,
        [
            &ui::short_date(s.when()),
            s.tool.short(),
            &s.project,
            &s.title,
            &format!("{} msgs", s.msgs),
            &ui::human(s.size),
            status.label(),
            &id,
        ],
        with_id,
    )
}

/// Column titles matching `row_text`.
pub fn header_text(width: usize, with_id: bool) -> String {
    let l = layout(width, with_id);
    build(&l, ["Last active", "Tool", "Project", "Title", "Messages", "Size", "Status", "Id"], with_id)
}

/// Indices of rows ticked when the picker opens.
pub fn default_ticks(statuses: &[Status]) -> Vec<usize> {
    statuses
        .iter()
        .enumerate()
        .filter(|(_, s)| s.ticked_by_default())
        .map(|(i, _)| i)
        .collect()
}

/// Show the picker. `Ok(None)` means the person cancelled (Esc / Ctrl-C).
pub fn pick(items: &[(&Session, Status)]) -> Result<Option<Vec<usize>>> {
    // inquire draws "> [x] " in front of each row.
    let width = ui::term_width().saturating_sub(7);
    let rows: Vec<Row> = items
        .iter()
        .map(|(s, st)| Row { text: row_text(s, *st, width, false) })
        .collect();
    let statuses: Vec<Status> = items.iter().map(|(_, st)| *st).collect();
    let defaults = default_ticks(&statuses);
    let page = ui::term_height().saturating_sub(9).clamp(5, 20);

    println!("{}", style(format!("      {}", header_text(width, false))).dim());
    let result = MultiSelect::new("Choose sessions to share", rows)
        .with_default(&defaults)
        .with_page_size(page)
        .with_help_message("␣ toggle · → all · ← none · type to filter · ⏎ done · esc cancel")
        .with_formatter(&|sel| format!("{} selected", sel.len()))
        .raw_prompt_skippable();
    match result {
        Ok(Some(sel)) => Ok(Some(sel.into_iter().map(|o| o.index).collect())),
        Ok(None) | Err(InquireError::OperationCanceled) | Err(InquireError::OperationInterrupted) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::{Content, Part, Tool};

    fn session(title: &str) -> Session {
        Session {
            tool: Tool::Claude,
            id: "6f2d7b44-8d5f-4674-802e-a1d9a88ce9e0".into(),
            project: "demo_project".into(),
            project_path: String::new(),
            title: title.into(),
            started: None,
            ended: crate::sources::parse_time("2026-11-26T08:32:00Z"),
            msgs: 212,
            size: 48 * 1024 * 1024,
            parts: vec![Part { remote: String::new(), content: Content::Lines(vec![]) }],
            fingerprint: String::new(),
        }
    }

    #[test]
    fn rows_fit_the_width_and_keep_columns() {
        let s = session(&"A very long title that keeps going ".repeat(10));
        for w in [60usize, 73, 80, 120, 160] {
            for with_id in [false, true] {
                let r = row_text(&s, Status::New, w, with_id);
                assert!(console::measure_text_width(&r) <= w, "width {w}: {r}");
                assert!(console::measure_text_width(&header_text(w, with_id)) <= w);
                assert!(r.contains("Claude") && r.contains("new") && r.contains('…'), "{r}");
            }
        }
        // Wide terminals show everything; narrow ones drop size, then message count.
        let wide = row_text(&s, Status::New, 140, false);
        assert!(wide.contains("212 msgs") && wide.contains("48 MB"));
        let narrow = row_text(&s, Status::New, 73, false);
        assert!(!narrow.contains("48 MB") && !narrow.contains("msgs"));
        assert!(layout(73, false).title_w >= MIN_TITLE);
        let with_id = row_text(&s, Status::Uploaded, 140, true);
        assert!(with_id.ends_with("6f2d7b44"));
        let header = header_text(140, true);
        assert!(console::measure_text_width(&header) <= 140);
        // Columns line up: "Title" starts where the title does.
        let row = row_text(&session("TITLE-HERE"), Status::Uploaded, 140, true);
        assert_eq!(header.find("Title"), row.find("TITLE-HERE"));
    }

    #[test]
    fn new_and_changed_start_ticked() {
        let st = [Status::New, Status::SkippedChanged, Status::Changed];
        assert_eq!(default_ticks(&st), vec![0, 2]);
    }
}
