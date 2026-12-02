# AudioScribe

AudioScribe is a Rust CLI that turns audio files (mp3, wav, m4a, ogg, flac, opus) into transcripts (SRT, VTT, TXT, JSON with word-level timestamps). It runs as an interactive terminal app **or** as a Telegram bot with inline buttons — same binary, no Python required.

Powered by `whisper-rs` (whisper.cpp) with the `ggml-large-v3-turbo-q5_0.bin` model. Optimized for Indonesian and English content, casual speech, mixed slang, brand names, and person names.

---

## Features

- Two modes in one binary:
  - **Manual Mode** — pretty colored terminal UI with arrow-key menus, spinners, and multi-select format picker.
  - **Telegram Server Mode** — polling bot with inline keyboard buttons, private/public access control.
- Transcription output formats:
  - `SRT` — subtitle with 7-word chunking for short-form editing.
  - `VTT` — WebVTT with the same segmentation.
  - `TXT` — plain text paragraph.
  - `JSON` — segments + word-level timestamps.
- Remembers your last input/output directories in `config.json`.
- Auto-downloads the Whisper model with a progress bar if it is missing.
- Secure token handling: `.env` file, token is masked as `1234****ABCD` in logs.
- Private mode blocks non-owner Telegram users.
- Handles multiple files in a single session and multiple Telegram users concurrently.

---

## Requirements

- Rust 2021 (stable). Install from <https://rustup.rs>.
- `ffmpeg` available in `PATH` (used for audio conversion to 16 kHz mono WAV).
  - Ubuntu/Debian: `sudo apt install ffmpeg`
  - macOS: `brew install ffmpeg`
  - Windows: <https://ffmpeg.org/download.html>
- Disk space: ~570 MB for the model.
- (Optional, Telegram mode) A Telegram bot token from [@BotFather](https://t.me/BotFather).

---

## Build & Run

```bash
git clone https://github.com/Mayasaradev/AudioScribe.git audioscribe
cd audioscribe
cargo run --release
```

On first startup you will see the banner and the main menu:

```
1. Run as Telegram Server
2. Manual Mode
3. Exit
```

After Telegram is configured, the menu grows to include `Change Telegram Token / Privacy Status`.

---

## Manual Mode

1. Pick **Manual Mode** from the main menu.
2. Enter an **input path**:
   - A single audio file, **or**
   - A folder — AudioScribe will list every supported file inside and ask for confirmation.
   - The default is the last used input directory.
3. Enter an **output directory** — created automatically if it does not exist.
4. Select one or more output formats with the checkbox menu (Space to toggle, Enter to confirm):
   - SRT
   - VTT
   - TXT
   - JSON Word-Level
5. Watch the spinner per file and the green success line when transcripts are written.
6. When finished, choose **Yes** to transcribe another file or **Back to Main Menu**.

Each audio file is converted with:

```
ffmpeg -y -i <input> -ar 16000 -ac 1 -c:a pcm_s16le <temp>.wav
```

then sent to Whisper with:

- `language = "id"`
- `temperature = 0.0`
- `token_timestamps = true`
- `word_timestamps = true`
- initial prompt: _"Transcription in Indonesian, casual, mixed slang, brand names and person names must be accurate."_

### Output examples

`demo.srt`

```
1
00:00:00,000 --> 00:00:02,340
Halo semuanya, selamat datang di

2
00:00:02,340 --> 00:00:05,120
channel ini. Hari ini kita akan bahas
```

`demo.json`

```json
{
  "file": "demo.mp3",
  "language": "id",
  "duration": 42.8,
  "segments": [
    { "start": 0.0, "end": 2.34, "text": "Halo semuanya, selamat datang di" }
  ],
  "words": [
    { "word": "Halo", "start": 0.0, "end": 0.35 },
    { "word": "semuanya,", "start": 0.35, "end": 0.78 }
  ]
}
```

---

## Telegram Bot Mode

### 1. Create a bot with @BotFather

1. Open Telegram and start a chat with [@BotFather](https://t.me/BotFather).
2. Send `/newbot`.
3. Choose a display name (e.g. `AudioScribe`) and a username ending in `bot` (e.g. `my_audioscribe_bot`).
4. Copy the token — it looks like `123456789:ABCdefGHIjklMNOpqrSTUvwxYZ`.
5. **Keep it secret.** Anyone with the token controls the bot.

### 2. Get your Telegram user ID (only if private mode)

Message [@userinfobot](https://t.me/userinfobot) — it replies with your numeric ID (e.g. `123456789`).

### 3. First-time setup

1. Run AudioScribe and choose **Run as Telegram Server**.
2. Paste the token (input is hidden).
3. Choose who can use the bot:
   - **Private – Only Me** → enter your numeric user ID.
   - **Public – Anyone** → no ID needed.
4. AudioScribe saves everything to `.env`:

```
TELEGRAM_BOT_TOKEN=123456789:ABCdef...
BOT_MODE=private
OWNER_USER_ID=123456789
```

5. The token is validated with `get_me`. On success you see:

```
✔ Token is valid.
✔ Bot is running... Press Ctrl+C to stop.
```

### 4. Using the bot

- Send `/start` → welcome message with buttons: **Transcribe Audio**, **Help**, **My Settings**.
- Send a voice message, audio file, or document (mp3, wav, m4a, ogg, flac, opus).
- The bot replies with format buttons: **SRT**, **VTT**, **TXT**, **JSON**, **All Formats**.
- Tap one. The bot shows _"Transcribing... Please wait."_ then sends the file(s) back as documents.

Private mode: any non-owner user gets _"Access denied. This bot is private."_

---

## Change Telegram Token / Privacy

From the main menu, choose **Change Telegram Token / Privacy Status**:

1. **Change Bot Token** — paste a new token; saved to `.env` immediately.
2. **Change Privacy Status** — toggle Private / Public. Switching to Private when no owner ID exists prompts for one.
3. **Change Owner User ID** (private mode only).
4. **Back to Main Menu**.

---

## Model auto-download

If `models/ggml-large-v3-turbo-q5_0.bin` is missing, AudioScribe downloads it from:

```
https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin
```

with a progress bar. To use a custom model, place any compatible `ggml-*.bin` file at that path.

---

## Project layout

```
Cargo.toml
src/
  main.rs           Entry point, banner, main menu loop
  config.rs         .env + config.json, token masking, ffmpeg check, model download
  transcriber.rs    ffmpeg conversion, Whisper wrapper, SRT/VTT/TXT/JSON writers
  manual.rs         Interactive terminal flow
  telegram_bot.rs   teloxide polling, inline keyboards, private/public gate
  ui.rs             Colored output, banner, spinners, progress bars
models/             Whisper model (auto-created)
config.json         Remembered directories
.env                Telegram token and mode
```

---

## Generated files

| File                                  | Purpose                                                                   |
| ------------------------------------- | ------------------------------------------------------------------------- |
| `.env`                                | Telegram token, mode, optional owner ID. Created on first Telegram setup. |
| `config.json`                         | `last_input_dir` and `last_output_dir` for Manual Mode.                   |
| `models/ggml-large-v3-turbo-q5_0.bin` | Whisper model weights.                                                    |

---

## Error handling

| Situation              | Behavior                                                                                  |
| ---------------------- | ----------------------------------------------------------------------------------------- |
| Audio file not found   | Red error, returns to path input.                                                         |
| Unsupported format     | Lists supported formats (mp3, wav, m4a, ogg, flac, opus).                                 |
| `ffmpeg` missing       | Prints install instructions for Linux, macOS, Windows.                                    |
| Model missing          | Auto-download with progress bar.                                                          |
| Invalid Telegram token | Shows recovery menu: **Enter New Token** / **Go to Manual Mode** / **Back to Main Menu**. |
| Network error          | Retry message; the app does not crash.                                                    |

---

## Tips

- For **short-form editing** (Reels / Shorts / TikTok), prefer the SRT output — it is split at ~7 words per cue.
- For **auto-caption pipelines**, use the JSON output — it carries both segment and word timings.
- Keep `OWNER_USER_ID` accurate; a typo in private mode locks you out until you change it from the CLI.
- The model file is ~570 MB; run the first transcription once over a short clip to warm up disk cache.

---

## License

MIT (or your preferred license). Whisper.cpp and the model are subject to their own licenses.
