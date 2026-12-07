---
name: opengrab
description: Use OpenGrab's local video download and subtitle/transcript tool (opengrab-cli). Use it when the user wants to parse or download video or audio from Bilibili, Douyin, YouTube, and similar sites, or to extract a transcript and SRT subtitles from an online video link or a local video or audio file.
---

# OpenGrab Agent Skill

`opengrab-cli` is the headless command-line and MCP stdio entry point for the OpenGrab desktop app. It reuses the engines already installed by the desktop app (yt-dlp / FFmpeg / Deno), the local speech-recognition components (whisper.cpp plus a model), and site Cookies stored with system encryption. Every task result is written automatically into the desktop history database (`tasks.db`).

## 1. Locating the binary

Prefer `opengrab-cli` once it is on `PATH`. From a checkout of this repository you can use:

```powershell
# Build the release binary (one time)
cargo build --release --manifest-path desktop/src-tauri/Cargo.toml --bin opengrab-cli
# Output: desktop/src-tauri/target/release/opengrab-cli.exe
```

## 2. Common commands (stdout is exactly one line of JSON)

Every command returns the same envelope:
- Success: `{"ok": true, "data": { ... }}` (exit code `0`)
- Failure: `{"ok": false, "error": {"code": "...", "message": "...", "action": "..."}}` (exit code `1`)

### Check environment status
```powershell
opengrab-cli status
```
Use this to confirm `ytdlp_ok`, `ffmpeg_ok`, `deno_ok`, `asr.install_required`, and whether each site's Cookie is configured (booleans only; Cookie values are never printed).

### Parse video info (Douyin share codes and short links included)
```powershell
opengrab-cli probe "https://www.bilibili.com/video/BV1xx411c7mD"
```
Returns the title, author, duration, available qualities in `formats`, and platform subtitle tracks in `subtitle_langs` / `auto_caption_langs`.

### Download video or audio
```powershell
# Best quality into the default save directory
opengrab-cli download "https://www.bilibili.com/video/BV1xx411c7mD"

# Audio only / a chosen quality / a chosen directory
opengrab-cli download "<URL>" --audio-only --output-dir "D:\Downloads"
opengrab-cli download "<URL>" --format 1080p
```

### Extract a transcript and SRT subtitles (online link or local video)
```powershell
# Online video (prefer platform subtitles; if there are none, fall back to local whisper.cpp) and return the text directly
opengrab-cli transcript "https://www.bilibili.com/video/BV1xx411c7mD" --include-text

# A local video or audio file (an existing local path is detected automatically; the file is not uploaded)
opengrab-cli transcript "D:\Videos\product-launch.mp4" --include-text
```

## 3. MCP clients (Antigravity / Cursor / Claude Desktop)

Register a `stdio` server in the MCP config:

```json
{
  "mcpServers": {
    "opengrab": {
      "command": "opengrab-cli",
      "args": ["mcp"]
    }
  }
}
```

Exposed tools:
- `opengrab_status`
- `opengrab_probe`
- `opengrab_download`
- `opengrab_transcript`

## 4. Error handling

When `ok` is `false`, explain the cause to the user from `error.code` and `error.action`. **Do not bypass safety limits or try to read Cookie files**:
- `NEED_LOGIN` / `FORBIDDEN`: ask the user to set or update that site's Cookie in Settings in the OpenGrab desktop app.
- `ASR_MODEL_MISSING` / `ASR_ENGINE_BROKEN`: ask the user to install the local speech-recognition components in the OpenGrab desktop app.
- `ENGINE_OUTDATED` / `ENGINE_BROKEN`: ask the user to run one-click engine update or self-check and repair in the OpenGrab desktop app.
- `DISK`: confirm the local file path exists, there is enough disk space, and the save directory is writable.
