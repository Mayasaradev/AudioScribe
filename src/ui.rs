use colored::*;
use console::Term;
use indicatif::{ProgressBar, ProgressStyle};
use std::time::Duration;

pub fn clear_screen() {
    let _ = Term::stdout().clear_screen();
}

pub fn print_banner() {
    let banner = r#"
    ___              _        _____            _          
   / _ \            (_)      /  ___|          (_)         
  / /_\ \_   _  ___  _  ___  \ `--.  ___ _ __  _  ___  ___ 
  |  _  | | | |/ _ \| |/ __|  `--. \/ __| '__|| |/ _ \/ __|
  | | | | |_| | (_) | | (__  /\__/ / (__| |  | |  __/ (__ 
  \_| |_/\__,_|\___/|_|\___| \____/ \___|_|  |_|\___|\___|
"#;
    println!("{}", banner.cyan().bold());
    println!(
        "{}",
        "  AudioScribe - Audio to Transcript CLI + Telegram Bot"
            .bright_white()
            .bold()
    );
    println!(
        "{}",
        "  =====================================================".bright_black()
    );
    println!();
}

pub fn success(msg: &str) {
    println!("{} {}", "✔".green().bold(), msg.green());
}

pub fn error(msg: &str) {
    eprintln!("{} {}", "✖".red().bold(), msg.red());
}

pub fn warn(msg: &str) {
    println!("{} {}", "⚠".yellow().bold(), msg.yellow());
}

pub fn info(msg: &str) {
    println!("{} {}", "ℹ".blue().bold(), msg.blue());
}

pub fn create_spinner(msg: &str) -> ProgressBar {
    let pb = ProgressBar::new_spinner();
    pb.set_style(ProgressStyle::with_template("{spinner:.green} {msg}").unwrap());
    pb.set_message(msg.to_string());
    pb.enable_steady_tick(Duration::from_millis(100));
    pb
}

#[allow(dead_code)]
pub fn create_progress_bar(len: u64) -> ProgressBar {
    let pb = ProgressBar::new(len);
    pb.set_style(
        ProgressStyle::with_template("{bar:40.cyan/blue} {pos}/{len} ({eta})")
            .unwrap()
            .progress_chars("##-"),
    );
    pb
}
