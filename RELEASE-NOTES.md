# Release notes (draft)

> Starting 2026-10-02 this project publishes the Windows desktop app only. Android APKs are no longer released with this project (the Android code has been moved out of this repository and is no longer published with this project).

## v0.1.0 (first public test build; the name is still to be decided before release)

### Overview
The first usable public release: a Windows installer.

### Windows
- Paste a link or Douyin share text → parse preview → choose quality → download
- Supported sites: Bilibili and Douyin (the measured pass rate is whatever you observe on your own machine); YouTube needs a proxy and is still unverified
- First launch downloads yt-dlp and FFmpeg automatically (SHA2-256 checked); no command-line steps
- Cookies: one-click generation of a Douyin guest Cookie; `cookies.txt` import (stored encrypted with DPAPI)
- In-app engine updates (multiple mirrors) and rollback; log export

### Known limitations
- The application name and icon are placeholders (the icon and brand details can be adjusted later)
- The Windows package is not code-signed, so the first run may show a SmartScreen warning (check SHA2-256, then run; code signing is still to be configured)
- YouTube verification status is in the project status notes (YouTube needs a proxy; a full regression is still pending)

### Checksums
Each release includes `release-sha256.txt`. After publication, check the hash before installing.
