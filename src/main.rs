//! aic — share the AI coding sessions you choose (Claude Code, Codex, Cursor) with your
//! team's usage review. Secrets are masked and screenshots removed on this computer; the
//! chosen sessions go to the team's Cloudflare R2 bucket through a small upload-only Worker.

mod app;
mod config;
mod export;
mod identity;
mod pack;
mod picker;
mod redact;
mod sources;
mod state;
mod temp;
mod ui;
mod upload;

use clap::Parser;
use console::style;

fn main() {
    ui::setup_colors();
    temp::install_ctrlc();
    temp::sweep_stale();
    let cli = match app::Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            ui::pause_if_double_clicked();
            std::process::exit(e.exit_code());
        }
    };
    let code = match app::run(cli) {
        Ok(c) => c,
        Err(e) => match e.downcast_ref::<app::Exit>() {
            Some(x) if x.code == 0 => {
                println!("{}", x.msg);
                0
            }
            Some(x) => {
                eprintln!("{} {}", style("error:").red().bold(), x.msg);
                x.code
            }
            None => {
                eprintln!("{} {e:#}", style("error:").red().bold());
                1
            }
        },
    };
    ui::pause_if_double_clicked();
    std::process::exit(code);
}
