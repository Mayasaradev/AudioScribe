use anyhow::{bail, Context, Result};
use colored::Colorize;
use dialoguer::{theme::ColorfulTheme, Input, Password, Select};
use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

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
    ensure_ffmpeg, ensure_model, infer_extension_from_mime, is_supported_audio_extension,
    load_env_config, mask_token, save_env_config, BotMode, EnvConfig,
    SUPPORTED_AUDIO_EXTENSIONS,
};
use crate::transcriber::{
    convert_to_wav, write_json, write_srt, write_txt, write_vtt, Transcriber, Transcript,
};
use crate::ui;

type HandlerResult = Result<(), Box<dyn Error + Send + Sync>>;

const PENDING_TTL: Duration = Duration::from_secs(600);
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(900);
const MIN_FILE_SIZE: u64 = 100;

#[derive(Clone)]
struct PendingAudio {
    path: PathBuf,
    file_name: String,
    received_at: Instant,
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
            "🎤 Transcribe Audio",
            "menu:transcribe",
        )],
        vec![InlineKeyboardButton::callback("ℹ️ Help", "menu:help")],
        vec![InlineKeyboardButton::callback("⚙️ My Settings", "menu:settings")],
    ]);

    bot.send_message(
        msg.chat.id,
        "Welcome to AudioScribe!\n\n\
         Send me an audio file (voice, audio, or document) and I will transcribe it.\n\n\
         Supported formats: mp3, wav, m4a, ogg, flac, opus.",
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
        bot.send_message(msg.chat.id, "🚫 Access denied. This bot is private.")
            .await?;
        return Ok(());
    }

    let (file_id, file_name) = match extract_file_info(&msg) {
        Ok(v) => v,
        Err(e) => {
            bot.send_message(msg.chat.id, format!("❌ {e}")).await?;
            return Ok(());
        }
    };

    let file = match bot.get_file(file_id).await {
        Ok(f) => f,
        Err(e) => {
            bot.send_message(
                msg.chat.id,
                format!("❌ Failed to get file info from Telegram: {e}"),
            )
            .await?;
            return Ok(());
        }
    };

    let tmp_dir = std::env::temp_dir();
    let path = tmp_dir.join(format!("audioscribe_{}_{}", msg.chat.id.0, file_name));

    let download_result: Result<(), anyhow::Error> = async {
        let mut dst = tokio::fs::File::create(&path)
            .await
            .context("failed to create temp file")?;
        bot.download_file(&file.path, &mut dst)
            .await
            .context("failed to download from Telegram")?;
        Ok(())
    }
    .await;

    if let Err(e) = download_result {
        let _ = tokio::fs::remove_file(&path).await;
        bot.send_message(
            msg.chat.id,
            format!("❌ Download failed: {e:#}\nPlease try sending the file again."),
        )
        .await?;
        return Ok(());
    }

    let downloaded_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if downloaded_size < MIN_FILE_SIZE {
        let _ = tokio::fs::remove_file(&path).await;
        bot.send_message(
            msg.chat.id,
            "❌ File is empty or too small to transcribe. Please check the file and try again.",
        )
        .await?;
        return Ok(());
    }

    let mut pending_lock = pending.lock().await;
    if let Some(old) = pending_lock.remove(&msg.chat.id) {
        let _ = tokio::fs::remove_file(&old.path).await;
        bot.send_message(
            msg.chat.id,
            format!(
                "ℹ️ Replaced previous pending file \"{}\" with the new one.",
                old.file_name
            ),
        )
        .await?;
    }
    pending_lock.insert(
        msg.chat.id,
        PendingAudio {
            path,
            file_name: file_name.clone(),
            received_at: Instant::now(),
        },
    );
    drop(pending_lock);

    bot.send_message(
        msg.chat.id,
        format!("✅ Received \"{}\". Choose transcript format:", file_name),
    )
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
    let chat_id = q
        .message
        .as_ref()
        .map(|m| m.chat().id)
        .unwrap_or(ChatId(user_id));

    bot.answer_callback_query(q.id.clone()).await?;

    match data.as_str() {
        "menu:transcribe" => {
            bot.send_message(
                chat_id,
                "Send me a voice message, audio file, or document \
                 (mp3, wav, m4a, ogg, flac, opus).",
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
                format!("⚙️ Settings\n\nMode: {mode_str}\nOwner ID: {owner}"),
            )
            .await?;
        }
        "fmt:cancel" => {
            let removed = pending.lock().await.remove(&chat_id);
            if let Some(audio) = removed {
                let _ = tokio::fs::remove_file(&audio.path).await;
                bot.send_message(
                    chat_id,
                    format!("❌ Cancelled \"{}\". Send a new audio file anytime.", audio.file_name),
                )
                .await?;
            } else {
                bot.send_message(chat_id, "Nothing to cancel.").await?;
            }
        }
        _ if data.starts_with("fmt:") => {
            let fmt = data[4..].to_string();
            let audio = pending.lock().await.remove(&chat_id);

            let Some(audio) = audio else {
                bot.send_message(
                    chat_id,
                    "⏱️ No pending audio. Please send an audio file first.",
                )
                .await?;
                return Ok(());
            };

            if audio.received_at.elapsed() > PENDING_TTL {
                let _ = tokio::fs::remove_file(&audio.path).await;
                bot.send_message(
                    chat_id,
                    "⏱️ Selection expired (over 10 minutes). Please send the audio file again.",
                )
                .await?;
                return Ok(());
            }

            bot.send_message(
                chat_id,
                format!(
                    "⏳ Transcribing \"{}\"... Please wait, this may take several minutes.",
                    audio.file_name
                ),
            )
            .await?;

            let transcriber_clone = transcriber.clone();
            let file_name = audio.file_name.clone();
            let src_path = audio.path.clone();

            let task = tokio::task::spawn_blocking(move || -> anyhow::Result<Transcript> {
                let wav_path = src_path.with_extension("audioscribe.wav");
                let conv_result = convert_to_wav(&src_path, &wav_path);
                if let Err(e) = conv_result {
                    let _ = std::fs::remove_file(&wav_path);
                    return Err(e);
                }
                let t = transcriber_clone.lock().unwrap();
                let result = t.transcribe(&wav_path, "id", &file_name);
                let _ = std::fs::remove_file(&wav_path);
                result
            });

            let result = tokio::time::timeout(TRANSCRIBE_TIMEOUT, task).await;

            let _ = tokio::fs::remove_file(&audio.path).await;

            let transcript = match result {
                Err(_elapsed) => {
                    bot.send_message(
                        chat_id,
                        "⏱️ Transcription timed out (15 minute limit). \
                         The audio may be too long. Please try a shorter clip.",
                    )
                    .await?;
                    return Ok(());
                }
                Ok(Err(join_err)) => {
                    bot.send_message(
                        chat_id,
                        format!("❌ Internal error during transcription: {join_err}"),
                    )
                    .await?;
                    return Ok(());
                }
                Ok(Ok(Err(e))) => {
                    bot.send_message(
                        chat_id,
                        format!("❌ Transcription failed: {e:#}\nPlease try another file."),
                    )
                    .await?;
                    return Ok(());
                }
                Ok(Ok(Ok(t))) => t,
            };

            if transcript.segments.is_empty() {
                bot.send_message(
                    chat_id,
                    "⚠️ No speech detected. The audio may be silent, music-only, \
                     or of poor quality. Sending empty transcript files anyway.",
                )
                .await?;
            }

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

            if !transcript.segments.is_empty() {
                bot.send_message(
                    chat_id,
                    format!(
                        "✅ Transcription complete! Sending {} file(s)...",
                        formats.len()
                    ),
                )
                .await?;
            }

            let mut sent_count = 0;
            for ext in &formats {
                let out_path = tmp_dir.join(format!("{stem}.{ext}"));

                let write_result = match ext.as_str() {
                    "srt" => write_srt(&transcript, &out_path),
                    "vtt" => write_vtt(&transcript, &out_path),
                    "txt" => write_txt(&transcript, &out_path),
                    "json" => write_json(&transcript, &out_path),
                    _ => continue,
                };

                if let Err(e) = write_result {
                    bot.send_message(
                        chat_id,
                        format!("❌ Failed to write .{ext}: {e:#}"),
                    )
                    .await?;
                    continue;
                }

                match bot
                    .send_document(chat_id, InputFile::file(&out_path))
                    .await
                {
                    Ok(_) => sent_count += 1,
                    Err(e) => {
                        bot.send_message(
                            chat_id,
                            format!("❌ Failed to send .{ext}: {e}"),
                        )
                        .await?;
                    }
                }
                let _ = tokio::fs::remove_file(&out_path).await;
            }

            if sent_count == 0 {
                bot.send_message(chat_id, "❌ Could not send any transcript files.")
                    .await?;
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
            .or_else(|| {
                audio
                    .mime_type
                    .as_ref()
                    .and_then(|m| infer_extension_from_mime(&m.to_string()))
                    .map(|ext| format!("audio.{ext}"))
            })
            .unwrap_or_else(|| "audio.mp3".to_string());

        if !is_supported_audio_extension(Path::new(&name)) {
            bail!(
                "Unsupported audio format for \"{name}\". Supported: {}.",
                SUPPORTED_AUDIO_EXTENSIONS.join(", ")
            );
        }

        return Ok((audio.file.id.clone(), name));
    }

    if let Some(doc) = msg.document() {
        let raw_name = doc
            .file_name
            .clone()
            .unwrap_or_else(|| "document".to_string());

        let final_name = if is_supported_audio_extension(Path::new(&raw_name)) {
            raw_name
        } else if let Some(mime) = doc.mime_type.as_ref() {
            match infer_extension_from_mime(&mime.to_string()) {
                Some(ext) => {
                    let stem = Path::new(&raw_name)
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    format!("{stem}.{ext}")
                }
                None => bail!(
                    "Unsupported file type \"{raw_name}\". Supported: {}.",
                    SUPPORTED_AUDIO_EXTENSIONS.join(", ")
                ),
            }
        } else {
            bail!(
                "Unsupported file type \"{raw_name}\". Supported: {}.",
                SUPPORTED_AUDIO_EXTENSIONS.join(", ")
            );
        };

        return Ok((doc.file.id.clone(), final_name));
    }

    bail!(
        "No audio file found. Please send a voice message, audio, or document. \
         Supported: {}.",
        SUPPORTED_AUDIO_EXTENSIONS.join(", ")
    )
}

fn format_keyboard() -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new(vec![
        vec![
            InlineKeyboardButton::callback("📄 SRT", "fmt:SRT"),
            InlineKeyboardButton::callback("🌐 VTT", "fmt:VTT"),
        ],
        vec![
            InlineKeyboardButton::callback("📝 TXT", "fmt:TXT"),
            InlineKeyboardButton::callback("🔤 JSON", "fmt:JSON"),
        ],
        vec![
            InlineKeyboardButton::callback("📦 All Formats", "fmt:ALL"),
            InlineKeyboardButton::callback("❌ Cancel", "fmt:cancel"),
        ],
    ])
}

const HELP_TEXT: &str = "\
📖 AudioScribe Help

1. Send a voice message, audio file, or document.
   Supported formats: mp3, wav, m4a, ogg, flac, opus.
2. Tap a format button: SRT, VTT, TXT, JSON, or All Formats.
3. Wait for transcription (usually 30 sec - 5 minutes depending on length).
4. The bot will send the transcript file(s) back as documents.

Notes:
- If a selection is left for more than 10 minutes, it expires.
- Sending a new audio while one is pending replaces the old one.
- Transcription is limited to 15 minutes per file.

Commands:
/start - Show the welcome menu
";
