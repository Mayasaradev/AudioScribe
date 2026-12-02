use anyhow::{bail, Context, Result};
use dialoguer::{theme::ColorfulTheme, Input, MultiSelect, Select};
use std::path::{Path, PathBuf};

use crate::config::{
    ensure_ffmpeg, ensure_model, is_supported_audio_extension, load_app_config,
    save_app_config, AppConfig, SUPPORTED_AUDIO_EXTENSIONS,
};
use crate::transcriber::{
    convert_to_wav, write_json, write_srt, write_txt, write_vtt, Transcriber,
};
use crate::ui;

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Srt,
    Vtt,
    Txt,
    Json,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Format::Srt => "srt",
            Format::Vtt => "vtt",
            Format::Txt => "txt",
            Format::Json => "json",
        }
    }
}

pub async fn run_manual_mode() -> Result<()> {
    ensure_ffmpeg()?;
    let model_path = ensure_model().await?;
    let mut app_config = load_app_config();

    loop {
        let input_path = prompt_input_path(&app_config)?;
        let files = collect_audio_files(&input_path)?;

        if files.is_empty() {
            ui::error(&format!(
                "No supported audio files found. Supported: {}.",
                SUPPORTED_AUDIO_EXTENSIONS.join(", ")
            ));
            continue;
        }

        if input_path.is_dir() {
            ui::info(&format!(
                "Found {} supported audio file(s) in folder.",
                files.len()
            ));
            for f in &files {
                ui::info(&format!("  - {}", f.file_name().unwrap_or_default().to_string_lossy()));
            }
            let proceed = Select::with_theme(&ColorfulTheme::default())
                .with_prompt("Proceed with these files?")
                .items(&["Yes", "No, choose another path"])
                .default(0)
                .interact()?;
            if proceed == 1 {
                continue;
            }
        }

        let dir_to_save = if input_path.is_dir() {
            input_path.clone()
        } else {
            input_path
                .parent()
                .unwrap_or(Path::new("."))
                .to_path_buf()
        };
        app_config.last_input_dir = Some(dir_to_save.to_string_lossy().to_string());
        save_app_config(&app_config)?;

        let output_dir = prompt_output_dir(&app_config)?;
        app_config.last_output_dir = Some(output_dir.to_string_lossy().to_string());
        save_app_config(&app_config)?;
        std::fs::create_dir_all(&output_dir)?;

        let formats = prompt_formats()?;

        let transcriber = Transcriber::new(&model_path)?;
        let mut success_count = 0;
        let mut empty_count = 0;

        for file in &files {
            let original_name = file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let stem = file
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();

            let wav_path = output_dir.join(format!(".audioscribe_{stem}.wav"));
            let spinner = ui::create_spinner(&format!("Converting {original_name}..."));

            if let Err(e) = convert_to_wav(file, &wav_path) {
                spinner.finish_and_clear();
                ui::error(&format!("Failed to convert {original_name}: {e:#}"));
                let _ = std::fs::remove_file(&wav_path);
                continue;
            }

            spinner.set_message(format!("Transcribing {original_name}..."));
            let transcript = match transcriber.transcribe(&wav_path, "id", &original_name) {
                Ok(t) => t,
                Err(e) => {
                    spinner.finish_and_clear();
                    ui::error(&format!("Transcription failed for {original_name}: {e:#}"));
                    let _ = std::fs::remove_file(&wav_path);
                    continue;
                }
            };
            spinner.finish_and_clear();
            let _ = std::fs::remove_file(&wav_path);

            if transcript.segments.is_empty() {
                ui::warn(&format!(
                    "No speech detected in {original_name} - audio may be silent or music-only."
                ));
                empty_count += 1;
            }

            for fmt in &formats {
                let out_path = output_dir.join(format!("{stem}.{}", fmt.extension()));
                let result = match fmt {
                    Format::Srt => write_srt(&transcript, &out_path),
                    Format::Vtt => write_vtt(&transcript, &out_path),
                    Format::Txt => write_txt(&transcript, &out_path),
                    Format::Json => write_json(&transcript, &out_path),
                };
                if let Err(e) = result {
                    ui::error(&format!(
                        "Failed to write {}: {e:#}",
                        out_path.display()
                    ));
                }
            }

            ui::success(&format!("Transcripts saved for {stem}"));
            success_count += 1;
        }

        let mut summary = format!("Done: {success_count} file(s) transcribed.");
        if empty_count > 0 {
            summary.push_str(&format!(" ({empty_count} had no speech)"));
        }
        ui::success(&summary);

        let again = Select::with_theme(&ColorfulTheme::default())
            .with_prompt("Transcribe another file?")
            .items(&["Yes", "Back to Main Menu"])
            .default(0)
            .interact()?;

        if again == 1 {
            break;
        }
    }

    Ok(())
}

fn prompt_input_path(config: &AppConfig) -> Result<PathBuf> {
    loop {
        let default = config.last_input_dir.clone().unwrap_or_default();
        let input: String = Input::with_theme(&ColorfulTheme::default())
            .with_prompt("Audio input path (file or folder)")
            .default(default)
            .interact_text()?;

        let path = PathBuf::from(input.trim());
        if path.exists() {
            return Ok(path);
        }

        ui::error(&format!(
            "Path does not exist: {}. Please try again.",
            path.display()
        ));
    }
}

fn prompt_output_dir(config: &AppConfig) -> Result<PathBuf> {
    let default = config
        .last_output_dir
        .clone()
        .unwrap_or_else(|| "output".to_string());

    let input: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt("Output directory")
        .default(default)
        .interact_text()?;

    let path = PathBuf::from(input.trim());
    std::fs::create_dir_all(&path)
        .with_context(|| format!("Failed to create output directory: {}", path.display()))?;
    Ok(path)
}

fn prompt_formats() -> Result<Vec<Format>> {
    let items = ["SRT", "VTT", "TXT", "JSON Word-Level"];
    let defaults = [true, false, false, false];

    let selections = MultiSelect::with_theme(&ColorfulTheme::default())
        .with_prompt("Select transcript format(s)")
        .items(&items)
        .defaults(&defaults)
        .interact()?;

    if selections.is_empty() {
        ui::warn("No format selected, defaulting to SRT.");
        return Ok(vec![Format::Srt]);
    }

    let mut formats = Vec::new();
    for idx in selections {
        formats.push(match idx {
            0 => Format::Srt,
            1 => Format::Vtt,
            2 => Format::Txt,
            3 => Format::Json,
            _ => unreachable!(),
        });
    }

    Ok(formats)
}

fn collect_audio_files(path: &Path) -> Result<Vec<PathBuf>> {
    if path.is_file() {
        if is_supported_audio_extension(path) {
            return Ok(vec![path.to_path_buf()]);
        }
        bail!(
            "Unsupported audio format for {}. Supported: {}.",
            path.display(),
            SUPPORTED_AUDIO_EXTENSIONS.join(", ")
        );
    }

    if path.is_dir() {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(path)
            .with_context(|| format!("Failed to read directory: {}", path.display()))?
        {
            let entry = entry?;
            let p = entry.path();
            if p.is_file() && is_supported_audio_extension(&p) {
                files.push(p);
            }
        }
        files.sort();
        return Ok(files);
    }

    bail!("Path is neither a file nor a directory.");
}
