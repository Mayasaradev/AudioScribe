mod config;
mod manual;
mod telegram_bot;
mod transcriber;
mod ui;

use anyhow::Result;
use config::{load_env_config, BotMode};
use dialoguer::{theme::ColorfulTheme, Select};
use std::path::Path;

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        ui::error(&format!("Fatal error: {e:#}"));
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    loop {
        ui::clear_screen();
        ui::print_banner();

        let env = load_env_config();
        let configured = env.is_configured();

        let options: Vec<&str> = if configured {
            vec![
                "Run as Telegram Server",
                "Manual Mode",
                "Change Telegram Token / Privacy Status",
                "Exit",
            ]
        } else {
            vec!["Run as Telegram Server", "Manual Mode", "Exit"]
        };

        let choice = Select::with_theme(&ColorfulTheme::default())
            .with_prompt("Main Menu")
            .items(&options)
            .default(0)
            .interact()?;

        if configured {
            match choice {
                0 => handle_telegram(env).await?,
                1 => manual::run_manual_mode().await?,
                2 => {
                    telegram_bot::change_settings(&env)?;
                }
                3 => break,
                _ => {}
            }
        } else {
            match choice {
                0 => {
                    let new_env = telegram_bot::first_time_setup()?;
                    handle_telegram(new_env).await?;
                }
                1 => manual::run_manual_mode().await?,
                2 => break,
                _ => {}
            }
        }
    }
    Ok(())
}

async fn handle_telegram(env: config::EnvConfig) -> Result<()> {
    ui::info(&format!(
        "Using token: {}",
        config::mask_token(&env.token)
    ));

    if telegram_bot::validate_token(&env.token).await {
        ui::success("Token is valid.");
        ui::success("Bot is running... Press Ctrl+C to stop.");
        telegram_bot::run_telegram_bot(env).await?;
    } else {
        ui::error("Invalid token. Your token may be expired or revoked.");
        let action = Select::with_theme(&ColorfulTheme::default())
            .with_prompt("What would you like to do?")
            .items(&[
                "Enter New Token",
                "Go to Manual Mode",
                "Back to Main Menu",
            ])
            .default(0)
            .interact()?;

        match action {
            0 => {
                let new_env = telegram_bot::prompt_new_token(&env)?;
                ui::success("Token updated.");
                if telegram_bot::validate_token(&new_env.token).await {
                    ui::success("Bot is running... Press Ctrl+C to stop.");
                    telegram_bot::run_telegram_bot(new_env).await?;
                } else {
                    ui::error("The new token is also invalid.");
                }
            }
            1 => manual::run_manual_mode().await?,
            _ => {}
        }
    }
    Ok(())
}

#[allow(dead_code)]
fn _assert_path(_p: &Path) {}
