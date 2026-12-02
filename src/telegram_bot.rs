use anyhow::{bail, Context, Result};
use colored::Colorize;
use dialoguer::{theme::ColorfulTheme, Input, Password, Select};
use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use teloxide::{
    dptree,
    net::Download,
    prelude::*,
    types::{
        CallbackQuery, ChatId, FileId, InlineKeyboardButton, InlineKeyboardMarkup,
        InputFile, Message,
    },
};
use tokio::sync::Mutex as AsyncMutex;

use crate::config::{
    ensure_ffmpeg, ensure_model, load_env_config, mask_token, save_env_config, BotMode,
    EnvConfig,
};
use crate::transcriber::{
    write_json, write_srt, write_txt, write_vtt, Transcriber,
};
use crate::ui;

type HandlerResult = Result<(), Box<dyn Error + Send + Sync>>;

#[derive(Clone)]
struct PendingAudio {
    path: PathBuf,
    file_name: String,
}

pub fn first_time_setup() -> Result<EnvConfig> {
    ui::info("First-time Telegram setup");

    let token = Password::with_theme(&ColorfulTheme::default())
        .with_prompt("Telegram Bot Token")
        .interact()
        .context("Failed to read token")?;

    if token.trim().is_empty() {
        bail!("Token cannot be empty.");
    }

    let mode_choice = Select::with_theme(&ColorfulTheme::default())
        .with_prompt("Who can use this bot?")
        .items(&["Private - Only Me", "Public - Anyone"])
        .default(0)
        .interact()?;

    let mode = if mode_choice == 0 {
        BotMode::Private
    } else {
        BotMode::Public
    };

    let owner_user_id = if mode == BotMode::Private {
        ui::info("Get your numeric user ID from @userinfobot on Telegram.");
        let id_str: String = Input::with_theme(&ColorfulTheme::default())
            .with_prompt("Your Telegram User ID (numeric)")
            .interact_text()?;

        Some(
            id_str
                .trim()
                .parse::<i64>()
                .context("User ID must be a numeric value")?,
        )
    } else {
        None
    };

    let env = EnvConfig {
        token: token.trim().to_string(),
        mode,
        owner_user_id,
    };

    save_env_config(&env)?;
    ui::success("Telegram setup saved to .env");
    ui::info(&format!("Token: {}", mask_token(&env.token)));

    Ok(env)
}

pub fn prompt_new_token(existing: &EnvConfig) -> Result<EnvConfig> {
    let token = Password::with_theme(&ColorfulTheme::default())
        .with_prompt("Enter new Telegram Bot Token")
        .interact()
        .context("Failed to read token")?;

    if token.trim().is_empty() {
        bail!("Token cannot be empty.");
    }

    let mut env = existing.clone();
    env.token = token.trim().to_string();
    save_env_config(&env)?;
    ui::success("Token saved.");
    Ok(env)
}

pub fn change_settings(current: &EnvConfig) -> Result<EnvConfig> {
    loop {
        ui::clear_screen();
        ui::print_banner();
        println!("{}", "Telegram Settings".cyan().bold());

        let options = if current.mode == BotMode::Private {
            vec![
                "Change Bot Token",
                "Change Privacy Status (Private / Public)",
                "Change Owner User ID",
                "Back to Main Menu",
            ]
        } else {
            vec![
                "Change Bot Token",
                "Change Privacy Status (Private / Public)",
                "Back to Main Menu",
            ]
        };

        let choice = Select::with_theme(&ColorfulTheme::default())
            .with_prompt("Choose an option")
            .items(&options)
            .default(0)
            .interact()?;

        match choice {
            0 => {
                let mut env = load_env_config();
                let token = Password::with_theme(&ColorfulTheme::default())
                    .with_prompt("Enter new Telegram Bot Token")
                    .interact()?;
                if token.trim().is_empty() {
                    ui::error("Token cannot be empty.");
                    continue;
                }
                env.token = token.trim().to_string();
                save_env_config(&env)?;
                ui::success("Token updated.");
            }
            1 => {
                let mut env = load_env_config();
                let mode_choice = Select::with_theme(&ColorfulTheme::default())
                    .with_prompt("Select privacy status")
                    .items(&["Private - Only Me", "Public - Anyone"])
                    .default(if env.mode == BotMode::Private { 0 } else { 1 })
                    .interact()?;

                env.mode = if mode_choice == 0 {
                    BotMode::Private
                } else {
                    BotMode::Public
                };

                if env.mode == BotMode::Private && env.owner_user_id.is_none() {
                    let id_str: String = Input::with_theme(&ColorfulTheme::default())
                        .with_prompt("Owner Telegram User ID (numeric)")
                        .interact_text()?;
                    env.owner_user_id = Some(
                        id_str
                            .trim()
                            .parse::<i64>()
                            .context("User ID must be numeric")?,
                    );
                }

                save_env_config(&env)?;
                ui::success("Privacy status updated.");
            }
            2 if current.mode == BotMode::Private => {
                let mut env = load_env_config();
                let id_str: String = Input::with_theme(&ColorfulTheme::default())
                    .with_prompt("Owner Telegram User ID (numeric)")
                    .interact_text()?;
                env.owner_user_id = Some(
                    id_str
                        .trim()
                        .parse::<i64>()
                        .context("User ID must be numeric")?,
                );
                save_env_config(&env)?;
                ui::success("Owner user ID updated.");
            }
            _ => return Ok(load_env_config()),
        }
    }
}

pub async fn validate_token(token: &str) -> bool {
    let bot = Bot::new(token);
    bot.get_me().await.is_ok()
}

pub async fn run_telegram_bot(env: EnvConfig) -> Result<()> {
    ensure_ffmpeg()?;
    let model_path = ensure_model().await?;

    let bot = Bot::new(env.token.trim());
    let transcriber = Arc::new(StdMutex::new(Transcriber::new(&model_path)?));
    let pending: Arc<AsyncMutex<HashMap<ChatId, PendingAudio>>> =
        Arc::new(AsyncMutex::new(HashMap::new()));

    let handler = dptree::entry()
        .branch(
            Update::filter_message()
                .branch(
                    dptree::filter(|msg: Message| {
                        msg.text().map(|t| t == "/start").unwrap_or(false)
                    })
                    .endpoint(start_handler),
                )
                .branch(
                    dptree::filter(|msg: Message| has_any_audio(&msg))
                        .endpoint(audio_handler),
                ),
        )
        .branch(Update::filter_callback_query().endpoint(callback_handler));

    Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![env, pending, transcriber])
        .build()
        .dispatch()
        .await;

    Ok(())
}

fn has_any_audio(msg: &Message) -> bool {
    msg.voice().is_some() || msg.audio().is_some() || msg.document().is_some()
}

async fn start_handler(bot: Bot, msg: Message) -> HandlerResult {
    let keyboard = InlineKeyboardMarkup::new(vec![
        vec![InlineKeyboardButton::callback(
            "Transcribe Audio",
            "menu:transcribe",
        )],
        vec![InlineKeyboardButton::callback("Help", "menu:help")],
        vec![InlineKeyboardButton::callback("My Settings", "menu:settings")],
    ]);

    bot.send_message(
        msg.chat.id,
        "Welcome to AudioScribe!\n\nSend me an audio file (voice, audio, or document) and I will transcribe it.",
    )
    .reply_markup(keyboard)
    .await?;

    Ok(())
}

async fn audio_handler(
    bot: Bot,
    msg: Message,
    env: EnvConfig,
    pending: Arc<AsyncMutex<HashMap<ChatId, PendingAudio>>>,
) -> HandlerResult {
    let user_id = msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0);

    if !is_allowed(&env, user_id) {
        bot.send_message(msg.chat.id, "Access denied. This bot is private.")
            .await?;
        return Ok(());
    }

    let (file_id, file_name) = match extract_file_info(&msg) {
        Ok(v) => v,
        Err(e) => {
            bot.send_message(msg.chat.id, format!("{e}")).await?;
            return Ok(());
        }
    };

    let file = bot.get_file(file_id).await?;
    let tmp_dir = std::env::temp_dir();
    let path = tmp_dir.join(format!("audioscribe_{}_{}", msg.chat.id.0, file_name));

    let mut dst = tokio::fs::File::create(&path).await?;
    bot.download_file(&file.path, &mut dst).await?;

    pending
        .lock()
        .await
        .insert(msg.chat.id, PendingAudio { path, file_name });

    bot.send_message(msg.chat.id, "Audio received. Choose transcript format:")
        .reply_markup(format_keyboard())
        .await?;

    Ok(())
}

async fn callback_handler(
    bot: Bot,
    q: CallbackQuery,
    env: EnvConfig,
    pending: Arc<AsyncMutex<HashMap<ChatId, PendingAudio>>>,
    transcriber: Arc<StdMutex<Transcriber>>,
) -> HandlerResult {
    let user_id = q.from.id.0 as i64;

    if !is_allowed(&env, user_id) {
        bot.answer_callback_query(q.id.clone())
            .text("Access denied. This bot is private.")
            .await?;
        return Ok(());
    }

    let data = q.data.clone().unwrap_or_default();
    let chat_id = q.message.as_ref().map(|m| m.chat().id).unwrap_or(ChatId(user_id));

    bot.answer_callback_query(q.id.clone()).await?;

    match data.as_str() {
        "menu:transcribe" => {
            bot.send_message(
                chat_id,
                "Send me a voice message, audio file, or document (mp3, wav, m4a, ogg, flac, opus).",
            )
            .await?;
        }
        "menu:help" => {
            bot.send_message(chat_id, HELP_TEXT).await?;
        }
        "menu:settings" => {
            let mode_str = match env.mode {
                BotMode::Private => "Private",
                BotMode::Public => "Public",
            };
            let owner = env
                .owner_user_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "N/A".to_string());

            bot.send_message(
                chat_id,
                format!("Settings\n\nMode: {mode_str}\nOwner ID: {owner}"),
            )
            .await?;
        }
        _ if data.starts_with("fmt:") => {
            let fmt = data[4..].to_string();
            let audio = pending.lock().await.remove(&chat_id);

            let Some(audio) = audio else {
                bot.send_message(
                    chat_id,
                    "No pending audio. Please send an audio file first.",
                )
                .await?;
                return Ok(());
            };

            bot.send_message(chat_id, "Transcribing... Please wait.")
                .await?;

            let transcriber = transcriber.clone();
            let path = audio.path.clone();
            let file_name = audio.file_name.clone();

            let transcript = tokio::task::spawn_blocking(move || {
                let t = transcriber.lock().unwrap();
                t.transcribe(&path, "id", &file_name)
            })
            .await??;

            let _ = tokio::fs::remove_file(&audio.path).await;

            let tmp_dir = std::env::temp_dir();
            let stem = Path::new(&audio.file_name)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();

            let formats: Vec<String> = if fmt == "ALL" {
                vec![
                    "srt".to_string(),
                    "vtt".to_string(),
                    "txt".to_string(),
                    "json".to_string(),
                ]
            } else {
                vec![fmt.to_lowercase()]
            };

            for ext in formats {
                let out_path = tmp_dir.join(format!("{stem}.{ext}"));

                let result = match ext.as_str() {
                    "srt" => write_srt(&transcript, &out_path),
                    "vtt" => write_vtt(&transcript, &out_path),
                    "txt" => write_txt(&transcript, &out_path),
                    "json" => write_json(&transcript, &out_path),
                    _ => continue,
                };

                if let Err(e) = result {
                    bot.send_message(chat_id, format!("Failed to write {ext}: {e}"))
                        .await?;
                    continue;
                }

                bot.send_document(chat_id, InputFile::file(&out_path))
                    .await?;
                let _ = tokio::fs::remove_file(&out_path).await;
            }
        }
        _ => {}
    }

    Ok(())
}

fn is_allowed(env: &EnvConfig, user_id: i64) -> bool {
    match env.mode {
        BotMode::Public => true,
        BotMode::Private => env.owner_user_id == Some(user_id),
    }
}

fn extract_file_info(msg: &Message) -> Result<(FileId, String)> {
    if let Some(voice) = msg.voice() {
        return Ok((voice.file.id.clone(), "voice.ogg".to_string()));
    }

    if let Some(audio) = msg.audio() {
        let name = audio
            .file_name
            .clone()
            .unwrap_or_else(|| "audio.mp3".to_string());
        return Ok((audio.file.id.clone(), name));
    }

    if let Some(doc) = msg.document() {
        let name = doc
            .file_name
            .clone()
            .unwrap_or_else(|| "document.bin".to_string());

        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();

        if !matches!(
            ext.as_str(),
            "mp3" | "wav" | "m4a" | "ogg" | "flac" | "opus"
        ) {
            bail!(
                "Unsupported audio format. Supported: mp3, wav, m4a, ogg, flac, opus."
            );
        }

        return Ok((doc.file.id.clone(), name));
    }

    bail!("No audio file found. Please send a voice message, audio file, or document.")
}

fn format_keyboard() -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new(vec![
        vec![
            InlineKeyboardButton::callback("SRT", "fmt:SRT"),
            InlineKeyboardButton::callback("VTT", "fmt:VTT"),
        ],
        vec![
            InlineKeyboardButton::callback("TXT", "fmt:TXT"),
            InlineKeyboardButton::callback("JSON", "fmt:JSON"),
        ],
        vec![InlineKeyboardButton::callback("All Formats", "fmt:ALL")],
    ])
}

const HELP_TEXT: &str = "\
AudioScribe Help

1. Send a voice message, audio file, or document.
   Supported formats: mp3, wav, m4a, ogg, flac, opus.
2. Tap a format button: SRT, VTT, TXT, JSON, or All Formats.
3. Wait for transcription. The bot will send the transcript file(s).

Commands:
/start - Show the welcome menu
";
