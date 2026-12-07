# OpenGrab

A free, open-source video downloader: paste a link → inspect the available quality → save it locally. Starting with v1.1 it can **extract a transcript** (spoken words in the video → TXT + SRT), and it offers a command-line interface for AI agents (`opengrab-cli`) plus an MCP interface. Development today is the **Windows desktop app** only. Target sites are YouTube, Douyin, and Bilibili; anything else is best-effort through yt-dlp.

> **Douyin support today**: Upstream yt-dlp can lag behind Douyin's newer signatures, but the app already restores Douyin with a **lightweight fallback parser**: it generates a guest `ttwid` and reads the share page (no signature, login, or browser required). Quality is selectable (1080P / 720P / 540P). The download is still a direct URL completed by yt-dlp, and **no Cookie configuration is required**. When upstream support is fixed, the primary path is used again automatically. Bilibili usually needs no Cookie; YouTube usually needs a Cookie or a proxy.

> **Core principle: do not reinvent the wheel.** Parsing and downloading are done entirely by yt-dlp (plus FFmpeg). This project is only the shell, task management, Cookies, engine updates, and the agent-facing CLI / MCP entry points.

- Current status: **Release Candidate** — real end-to-end downloads on the desktop app are working for Bilibili and Douyin; `opengrab-cli` and MCP stdio are in place.
- Known follow-ups: a full YouTube regression; finishing the license metadata fields (the root `LICENSE` is already MIT, but `license.desktop` in `shared/app-config.json` is still TBD, and `Cargo.toml` / `package.json` still have no `license` field); Windows code signing is not configured.

## 1. What it is / what it is not

**It is**: a desktop shell plus task management and the surrounding experience — yt-dlp wrapped in a graphical interface ordinary people can use. It also provides the headless CLI `opengrab-cli` and MCP stdio so AI agents and scripts can reuse the same engines, Cookies, and history. The engines (yt-dlp / FFmpeg) can be updated on their own from inside the app.

**It is not** (explicitly out of scope for v1):

- An online service or a multi-user account system
- Mobile clients (iOS / macOS / Linux / Android are outside this repository today)
- DRM circumvention, or bypassing the encryption that protects paywalled or member-only content
- A video editor or a transcoding studio
- Bulk download of a Douyin creator's profile (scheduled for a later version)
- Collection of any user data; v1 has no telemetry, no analytics, and no ad SDK

## 2. Features

### Link input and parsing

- Paste a single link; a URL is extracted automatically from a full share-text blob
- Short links are expanded: `v.douyin.com`, `b23.tv`, `youtu.be`
- Parse preview: title, thumbnail, author, duration, and selectable quality / format
- Playlists, collections, and Bilibili multi-part videos: entries are listed and can be selected for batch download

### Download

- Best quality or a chosen quality (MP4); split audio and video streams are merged automatically by FFmpeg
- Audio only (MP3 / M4A)
- Douyin prefers a watermark-free path, plus a fallback direct URL
- Live progress, speed, and time remaining; pause / resume / cancel / retry

### Transcript extraction (v1.1)

- Platform subtitles are fetched first; if there are none, local **whisper.cpp** transcribes the audio
- Output is TXT + SRT; online links and local audio/video files are supported (CLI)
- Models are not shipped in the installer; they are downloaded on first use and hash-checked

### Cookies and engines

- Cookies: detect and import from a browser, or import `cookies.txt`; on Windows they are stored encrypted with DPAPI and are **not committed to the repository**
- Engines: on first launch, or during self-check and repair, yt-dlp, FFmpeg (and dependencies such as Deno) are downloaded from the manifest, with multiple mirrors and rollback

### Agent interface

- `opengrab-cli`: status / probe / download / transcript, one JSON line on stdout
- MCP stdio: `opengrab_status` / `opengrab_probe` / `opengrab_download` / `opengrab_transcript`

## 3. Requirements

- Windows 10+ (x64)
- Development builds: Node.js 20+ (CI uses 24), Rust stable, WebView2 (usually already present on Windows 10/11)
- Runtime engine binaries are **not in the repository**; the app fetches them from `shared/engine-manifest.json` / `shared/asr-manifest.json`

## 4. Quick start (development)

```powershell
git clone <this-repo-url> opengrab
cd opengrab/desktop
npm ci
npm run tauri dev
```

Or double-click `desktop/启动开发模式.bat`.

Frontend-only build:

```powershell
cd desktop
npm ci
npm run build
```

Rust / CLI:

```powershell
cd desktop/src-tauri
cargo test
cargo build --release --bin opengrab-cli
```

CLI output: `desktop/src-tauri/target/release/opengrab-cli.exe` (add it to PATH if you want).

Installer (NSIS):

```powershell
cd desktop
npm run tauri build
```

> A full GUI installer build is heavy, and SmartScreen may warn when code signing is not configured. Engines and whisper models require a network download.

## 5. opengrab-cli and MCP

Every command returns the same JSON envelope: success is `{"ok": true, "data": ...}` (exit code 0); failure is `{"ok": false, "error": {...}}` (exit code 1).

```powershell
opengrab-cli status
opengrab-cli probe "https://www.bilibili.com/video/BV1xx411c7mD"
opengrab-cli download "<URL>" --format 1080p
opengrab-cli download "<URL>" --audio-only --output-dir "D:\\Downloads"
opengrab-cli transcript "<URL-or-local-file>" --include-text
opengrab-cli mcp
```

Example MCP config (`opengrab-cli` must already be on PATH, or change `command` to the absolute path of the local executable):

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

A more detailed agent calling guide is in [`skills/opengrab/SKILL.md`](skills/opengrab/SKILL.md).

### Data directory

By default this reuses the desktop app data directory (on Windows, the application data directory under `%LOCALAPPDATA%`, using the actual app identifier). Pass `--data-dir` to override it. Cookies and `tasks.db` live in that directory. **Do not commit them to Git.**

## 6. Layout

```
.github/workflows/   Windows CI (tag or manual dispatch)
shared/              app-config · engine-manifest · asr-manifest · error-codes · test-urls
skills/opengrab/     Agent skill (CLI / MCP)
desktop/             Tauri 2 + React/TS
  src/               frontend
  src-tauri/         Rust core (engine / scheduler / transcript / asr / cookies / agent / CLI)
tools/               License generation and batch-test helper scripts
LICENSE              MIT
THIRDPARTY-NOTICES.md
RELEASE-NOTES.md
```

## 7. Tests

```powershell
# Frontend unit tests
cd desktop
npm run test:unit

# Type check
npx tsc --noEmit

# Rust library and integration tests (including mocked transcript / agent CLI)
cd src-tauri
cargo test
```

Real-site probe / download / transcript runs depend on the network, Cookies, and whether the engines are installed. Accept those on a machine with real URLs. In-repo integration tests use fixtures and mocks and do not replace that check.

## 8. License and third parties

- Root [`LICENSE`](LICENSE): **MIT** (Copyright (c) 2026 OpenGrab)
- License metadata is not finished: `shared/app-config.json` → `license.desktop` is still TBD; `desktop/package.json` and `desktop/src-tauri/Cargo.toml` do not yet declare a `license` field. Before a public release, align them with the MIT text in `LICENSE` (a maintainer should confirm before the metadata is changed)
- Core runtime dependencies: yt-dlp (Unlicense), FFmpeg (an LGPL build for distribution), Deno (YouTube JS runtime), whisper.cpp (MIT), and ggml models (downloaded on demand, not shipped with the package)
- The inventory is [`THIRDPARTY-NOTICES.md`](THIRDPARTY-NOTICES.md) (generate or update it with `tools/gen_licenses.py`)

## 9. Project status

| Item | Status |
| --- | --- |
| Bilibili parse / download | Verified end to end on real downloads |
| Douyin parse / download | Fallback path verified end to end; the upstream primary path depends on yt-dlp |
| YouTube | Needs a Cookie or a proxy; full regression still to be accepted |
| Transcript extraction | Desktop app and CLI are in place; real-URL end-to-end depends on the environment |
| `opengrab-cli` / MCP | Implemented; local commands such as `status` can be checked |
| Deno | When it is not installed, `deno_ok` is false, which can affect some YouTube paths |
| Code signing | Not configured |
| Engines / models | Not in the repository; downloaded on first launch or during self-check as needed |

## 10. Security notes

- Do not commit Cookies, `.env`, `tasks.db`, the engine directory, or whisper models to Git
- Download only content you have the right to obtain; follow each site's terms of service and local law
- Redact secrets and personal data in issues and pull requests

## 11. Documentation index

| File | Description |
| --- | --- |
| `README.md` | This document |
| `RELEASE-NOTES.md` | Draft release notes |
| `THIRDPARTY-NOTICES.md` | Third-party license inventory |
| `skills/opengrab/SKILL.md` | `opengrab-cli` / MCP usage |
| `.github/workflows/windows.yml` | Windows build workflow |
