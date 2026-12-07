---
name: opengrab
description: 使用 OpenGrab 本地视频下载与字幕/文案提取工具（opengrab-cli）。当用户要求解析或下载 B 站、抖音、YouTube 等视频或音频，或从在线视频链接、本机视频/音频文件中提取文案与 SRT 字幕时使用。
---

# OpenGrab Agent Skill

`opengrab-cli` 是 OpenGrab 桌面端的无头命令行与 MCP stdio 入口，复用桌面端已安装的引擎（yt-dlp / FFmpeg / Deno）、本地语音识别组件（whisper.cpp + 模型）以及系统加密存储的站点 Cookie，所有任务结果自动写入桌面端历史记录库（`tasks.db`）。

## 1. 环境定位

优先使用已加入 `PATH` 的 `opengrab-cli`；若在项目源码仓库内调用，可使用：

```powershell
# 编译 Release 版本（一次性）
cargo build --release --manifest-path desktop/src-tauri/Cargo.toml --bin opengrab-cli
# 产出位置：desktop/src-tauri/target/release/opengrab-cli.exe
```

## 2. 常用命令（stdout 严格输出单行 JSON）

所有命令均返回统一信封：
- 成功：`{"ok": true, "data": { ... }}`（退出码 `0`）
- 失败：`{"ok": false, "error": {"code": "...", "message": "...", "action": "..."}}`（退出码 `1`）

### 检查环境状态
```powershell
opengrab-cli status
```
用于确认 `ytdlp_ok`、`ffmpeg_ok`、`deno_ok`、`asr.install_required` 以及各站点 Cookie 是否已配置（只报布尔值，不输出 Cookie 明文）。

### 解析视频信息（支持抖音分享口令与短链）
```powershell
opengrab-cli probe "https://www.bilibili.com/video/BV1xx411c7mD"
```
返回标题、作者、时长、可用清晰度 `formats`、平台字幕轨 `subtitle_langs` / `auto_caption_langs`。

### 下载视频或音频
```powershell
# 最佳画质下载到默认保存目录
opengrab-cli download "https://www.bilibili.com/video/BV1xx411c7mD"

# 仅下载音频 / 指定清晰度 / 指定目录
opengrab-cli download "<URL>" --audio-only --output-dir "D:\Downloads"
opengrab-cli download "<URL>" --format 1080p
```

### 提取视频文案与 SRT 字幕（在线链接或本地视频）
```powershell
# 在线视频（自动优先平台字幕，无字幕自动降级本地 whisper.cpp 识别），并直接返回正文
opengrab-cli transcript "https://www.bilibili.com/video/BV1xx411c7mD" --include-text

# 本机视频或音频文件（自动识别存在的本地路径，不上传文件）
opengrab-cli transcript "D:\Videos\产品发布会.mp4" --include-text
```

## 3. MCP 客户端接入（Antigravity / Cursor / Claude Desktop）

在 MCP 配置文件中注册 `stdio` 服务器：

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

暴露工具：
- `opengrab_status`
- `opengrab_probe`
- `opengrab_download`
- `opengrab_transcript`

## 4. 错误处理规范

当 `ok` 为 `false` 时，直接参考 `error.code` 与 `error.action` 向用户说明原因，**不要绕过安全限制或试图读取 Cookie 文件**：
- `NEED_LOGIN` / `FORBIDDEN`：提示用户在 OpenGrab 桌面端「设置」中配置或更新该站点 Cookie。
- `ASR_MODEL_MISSING` / `ASR_ENGINE_BROKEN`：提示用户在 OpenGrab 桌面端安装本地语音识别组件。
- `ENGINE_OUTDATED` / `ENGINE_BROKEN`：提示用户在 OpenGrab 桌面端运行「一键更新引擎」或「自检修复」。
- `DISK`：确认本地文件路径存在、磁盘空间充足且保存目录可写。
