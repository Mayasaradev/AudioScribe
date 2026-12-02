use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use std::path::Path;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
};

#[derive(Clone, Debug, Serialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Word {
    pub word: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Transcript {
    pub file: String,
    pub language: String,
    pub duration: f64,
    pub segments: Vec<Segment>,
    pub words: Vec<Word>,
}

pub struct Transcriber {
    ctx: WhisperContext,
}

impl Transcriber {
    pub fn new(model_path: &Path) -> Result<Self> {
        let ctx = WhisperContext::new_with_params(
            model_path
                .to_str()
                .ok_or_else(|| anyhow!("Model path is not valid UTF-8"))?,
            WhisperContextParameters::default(),
        )
        .map_err(|e| anyhow!("Failed to load Whisper model: {e}"))?;
        Ok(Self { ctx })
    }

    pub fn transcribe(
        &self,
        wav_path: &Path,
        language: &str,
        original_file: &str,
    ) -> Result<Transcript> {
        let (audio, duration) = read_wav(wav_path)?;

        if audio.is_empty() {
            bail!("Audio contains no samples - file may be empty or silent");
        }

        let mut state = self
            .ctx
            .create_state()
            .map_err(|e| anyhow!("Failed to create Whisper state: {e}"))?;

        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(language));
        params.set_translate(false);
        params.set_temperature(0.0);
        params.set_print_progress(false);
        params.set_token_timestamps(true);
        params.set_initial_prompt(
            "Transcription in Indonesian, casual, mixed slang, brand names and person names must be accurate.",
        );

        state
            .full(params, &audio)
            .map_err(|e| anyhow!("Whisper transcription failed: {e}"))?;

        let n_segments = state
            .full_n_segments()
            .map_err(|e| anyhow!("Failed to get segment count: {e}"))?;

        let mut segments = Vec::new();

        for i in 0..n_segments {
            let text = state
                .full_get_segment_text(i)
                .map_err(|e| anyhow!("Failed to get segment text: {e}"))?;
            let t0 = state
                .full_get_segment_t0(i)
                .map_err(|e| anyhow!("Failed to get segment start: {e}"))?;
            let t1 = state
                .full_get_segment_t1(i)
                .map_err(|e| anyhow!("Failed to get segment end: {e}"))?;

            let start = t0 as f64 / 100.0;
            let end = t1 as f64 / 100.0;
            let text = text.trim().to_string();

            if !text.is_empty() {
                segments.push(Segment { start, end, text });
            }
        }

        let words = build_words(&segments);

        Ok(Transcript {
            file: original_file.to_string(),
            language: language.to_string(),
            duration,
            segments,
            words,
        })
    }
}

pub fn convert_to_wav(input: &Path, output: &Path) -> Result<()> {
    if !input.exists() {
        bail!("Input file does not exist: {}", input.display());
    }

    let input_size = std::fs::metadata(input)?.len();
    if input_size == 0 {
        bail!("Input file is empty: {}", input.display());
    }

    let result = std::process::Command::new("ffmpeg")
        .arg("-nostdin")
        .arg("-y")
        .arg("-i")
        .arg(input)
        .arg("-vn")
        .arg("-ar")
        .arg("16000")
        .arg("-ac")
        .arg("1")
        .arg("-c:a")
        .arg("pcm_s16le")
        .arg(output)
        .output()
        .context("Failed to spawn ffmpeg. Is it installed and in PATH?")?;

    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let lines: Vec<&str> = stderr
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect();
        let tail = lines
            .iter()
            .rev()
            .take(3)
            .rev()
            .copied()
            .collect::<Vec<_>>()
            .join(" | ");
        let reason = if tail.is_empty() {
            "no diagnostics".to_string()
        } else {
            tail
        };
        bail!(
            "ffmpeg could not convert the audio ({}). {} - The file may be corrupted or in an unsupported container.",
            result.status,
            reason
        );
    }

    if !output.exists() {
        bail!("ffmpeg reported success but did not produce an output file");
    }

    let out_size = std::fs::metadata(output)?.len();
    if out_size < 100 {
        bail!("ffmpeg produced an empty/near-empty file - the input contains no audio stream");
    }

    Ok(())
}

fn read_wav(path: &Path) -> Result<(Vec<f32>, f64)> {
    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("Failed to open WAV file: {}", path.display()))?;

    let spec = reader.spec();

    if spec.channels != 1 {
        bail!("Expected mono WAV, got {} channels", spec.channels);
    }
    if spec.sample_rate != 16000 {
        bail!("Expected 16 kHz WAV, got {} Hz", spec.sample_rate);
    }

    let samples: Vec<i16> = reader
        .samples::<i16>()
        .collect::<Result<Vec<_>, _>>()
        .context("Failed to read WAV samples")?;

    let mut audio = vec![0.0_f32; samples.len()];
    whisper_rs::convert_integer_to_float_audio(&samples, &mut audio)
        .map_err(|e| anyhow!("Failed to convert audio samples: {e}"))?;

    let duration = samples.len() as f64 / spec.sample_rate as f64;
    Ok((audio, duration))
}

fn build_words(segments: &[Segment]) -> Vec<Word> {
    let mut words = Vec::new();

    for seg in segments {
        let tokens: Vec<&str> = seg.text.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }

        let duration = (seg.end - seg.start).max(0.01);
        let step = duration / tokens.len() as f64;

        for (i, token) in tokens.iter().enumerate() {
            words.push(Word {
                word: token.to_string(),
                start: seg.start + step * i as f64,
                end: seg.start + step * (i + 1) as f64,
            });
        }
    }

    words
}

fn chunk_segments(segments: &[Segment], max_words: usize) -> Vec<Segment> {
    let mut out = Vec::new();

    for seg in segments {
        let words: Vec<&str> = seg.text.split_whitespace().collect();
        if words.len() <= max_words {
            out.push(seg.clone());
            continue;
        }

        let duration = (seg.end - seg.start).max(0.01);
        let step = duration / words.len() as f64;
        let mut idx = 0;

        while idx < words.len() {
            let end_idx = (idx + max_words).min(words.len());
            let chunk = &words[idx..end_idx];
            out.push(Segment {
                start: seg.start + step * idx as f64,
                end: seg.start + step * end_idx as f64,
                text: chunk.join(" "),
            });
            idx = end_idx;
        }
    }

    out
}

fn format_srt_time(seconds: f64) -> String {
    let h = (seconds / 3600.0).floor() as u32;
    let m = ((seconds % 3600.0) / 60.0).floor() as u32;
    let s = (seconds % 60.0).floor() as u32;
    let ms = ((seconds - seconds.floor()) * 1000.0).round() as u32;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

fn format_vtt_time(seconds: f64) -> String {
    let h = (seconds / 3600.0).floor() as u32;
    let m = ((seconds % 3600.0) / 60.0).floor() as u32;
    let s = (seconds % 60.0).floor() as u32;
    let ms = ((seconds - seconds.floor()) * 1000.0).round() as u32;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

pub fn write_srt(transcript: &Transcript, path: &Path) -> Result<()> {
    let segments = chunk_segments(&transcript.segments, 7);
    let mut out = String::new();

    for (i, seg) in segments.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            i + 1,
            format_srt_time(seg.start),
            format_srt_time(seg.end),
            seg.text.trim()
        ));
    }

    std::fs::write(path, out)
        .with_context(|| format!("Failed to write SRT: {}", path.display()))?;
    Ok(())
}

pub fn write_vtt(transcript: &Transcript, path: &Path) -> Result<()> {
    let segments = chunk_segments(&transcript.segments, 7);
    let mut out = String::from("WEBVTT\n\n");

    for seg in &segments {
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_vtt_time(seg.start),
            format_vtt_time(seg.end),
            seg.text.trim()
        ));
    }

    std::fs::write(path, out)
        .with_context(|| format!("Failed to write VTT: {}", path.display()))?;
    Ok(())
}

pub fn write_txt(transcript: &Transcript, path: &Path) -> Result<()> {
    let text = transcript
        .segments
        .iter()
        .map(|s| s.text.trim())
        .collect::<Vec<_>>()
        .join(" ");

    std::fs::write(path, text)
        .with_context(|| format!("Failed to write TXT: {}", path.display()))?;
    Ok(())
}

pub fn write_json(transcript: &Transcript, path: &Path) -> Result<()> {
    let json = serde_json::to_string_pretty(transcript)?;
    std::fs::write(path, json)
        .with_context(|| format!("Failed to write JSON: {}", path.display()))?;
    Ok(())
}
