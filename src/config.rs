use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use indicatif::{ProgressBar, ProgressStyle};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use tokio::io::AsyncWriteExt;

pub const SUPPORTED_AUDIO_EXTENSIONS: &[&str] =
    &["mp3", "wav", "m4a", "ogg", "flac", "opus"];

pub fn is_supported_audio_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_AUDIO_EXTENSIONS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn infer_extension_from_mime(mime: &str) -> Option<&'static str> {
    match mime.to_lowercase().as_str() {
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Some("m4a"),
        "audio/ogg" | "audio/opus" | "audio/x-opus+ogg" => Some("ogg"),
        "audio/flac" | "audio/x-flac" => Some("flac"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BotMode {
    Private,
    Public,
}

#[derive(Clone, Debug)]
pub struct EnvConfig {
    pub token: String,
    pub mode: BotMode,
    pub owner_user_id: Option<i64>,
}

impl EnvConfig {
    pub fn is_configured(&self) -> bool {
        !self.token.trim().is_empty()
    }
}

pub fn load_env_config() -> EnvConfig {
    dotenvy::from_filename_override(".env").ok();

    let token = std::env::var("TELEGRAM_BOT_TOKEN").unwrap_or_default();

    let mode = match std::env::var("BOT_MODE")
        .unwrap_or_default()
        .to_lowercase()
        .as_str()
    {
        "public" => BotMode::Public,
        _ => BotMode::Private,
    };

    let owner_user_id = std::env::var("OWNER_USER_ID")
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok());

    EnvConfig {
        token,
        mode,
        owner_user_id,
    }
}

pub fn save_env_config(config: &EnvConfig) -> Result<()> {
    let mut content = String::new();
    content.push_str(&format!("TELEGRAM_BOT_TOKEN={}\n", config.token.trim()));

    match config.mode {
        BotMode::Private => {
            content.push_str("BOT_MODE=private\n");
            if let Some(id) = config.owner_user_id {
                content.push_str(&format!("OWNER_USER_ID={id}\n"));
            }
        }
        BotMode::Public => {
            content.push_str("BOT_MODE=public\n");
        }
    }

    std::fs::write(".env", content).context("Failed to write .env")?;
    Ok(())
}

pub fn mask_token(token: &str) -> String {
    let t = token.trim();
    if t.len() <= 8 {
        return "****".to_string();
    }
    format!("{}****{}", &t[..4], &t[t.len() - 4..])
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct AppConfig {
    pub last_input_dir: Option<String>,
    pub last_output_dir: Option<String>,
}

pub fn load_app_config() -> AppConfig {
    std::fs::read_to_string("config.json")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_app_config(config: &AppConfig) -> Result<()> {
    let json = serde_json::to_string_pretty(config)?;
    std::fs::write("config.json", json).context("Failed to write config.json")?;
    Ok(())
}

pub fn model_path() -> PathBuf {
    PathBuf::from("models").join("ggml-large-v3-turbo-q5_0.bin")
}

pub fn ensure_ffmpeg() -> Result<()> {
    let output = Command::new("ffmpeg").arg("-version").output();
    match output {
        Ok(o) if o.status.success() => Ok(()),
        _ => bail!(
            "ffmpeg not found. Please install it first:\n\
             Ubuntu/Debian: sudo apt install ffmpeg\n\
             macOS: brew install ffmpeg\n\
             Windows: https://ffmpeg.org/download.html"
        ),
    }
}

pub async fn ensure_model() -> Result<PathBuf> {
    let path = model_path();

    if path.exists() {
        let metadata = std::fs::metadata(&path)?;
        if metadata.len() > 0 {
            return Ok(path);
        }
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let url = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin";
    let client = reqwest::Client::new();
    let response = client
        .get(url)
        .send()
        .await
        .context("Failed to start model download")?;

    if !response.status().is_success() {
        bail!("Model download failed with status: {}", response.status());
    }

    let total = response.content_length().unwrap_or(0);
    let pb = if total > 0 {
        let pb = ProgressBar::new(total);
        pb.set_style(
            ProgressStyle::with_template("{bar:40.cyan/blue} {bytes}/{total_bytes} ({eta})")
                .unwrap()
                .progress_chars("##-"),
        );
        pb.set_message("Downloading model...");
        pb
    } else {
        let pb = ProgressBar::new_spinner();
        pb.set_message("Downloading model...");
        pb
    };

    let mut file = tokio::fs::File::create(&path).await?;
    let mut stream = response.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("Model download stream error")?;
        file.write_all(&chunk).await?;
        pb.inc(chunk.len() as u64);
    }

    file.flush().await?;
    pb.finish_with_message("Model downloaded");
    Ok(path)
}
