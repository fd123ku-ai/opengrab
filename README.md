# OpenGrab

免费、开源的视频下载工具：粘贴链接 → 解析清晰度 → 下载到本地；v1.1 起支持**提取文案**（视频口播文字 → TXT + SRT），并提供面向 AI Agent 的命令行（`opengrab-cli`）与 MCP 接口。当前仅开发 **Windows 桌面端**，目标站点 YouTube / 抖音 / B 站，其余交给 yt-dlp 尽力支持。

> **抖音支持现状**：yt-dlp 上游对抖音新签名的适配可能滞后，但应用内已通过**轻量兜底解析**恢复抖音：自动生成游客 ttwid + 只读分享页解析（无需签名 / 登录 / 浏览器），清晰度可选（1080P / 720P / 540P），下载仍由 yt-dlp 直链完成，**不需要配置任何 Cookie**；上游修复后自动恢复主路径。B 站通常无需 Cookie；YouTube 通常需要 Cookie 或代理。

> **核心原则：不重复造轮子。** 解析与下载全部由 yt-dlp（+ FFmpeg）完成，本项目只做外壳、任务管理、Cookie、引擎更新，以及面向 Agent 的命令行 / MCP 入口。

- 当前状态：**Release Candidate**——桌面端 B 站 / 抖音全链路真实下载已走通；`opengrab-cli` 与 MCP stdio 已落地。
- 已知待办：YouTube 完整回归、许可证元数据字段收尾（根目录 `LICENSE` 已是 MIT，但 `shared/app-config.json` 的 `license.desktop` 仍为 TBD，`Cargo.toml` / `package.json` 尚缺 `license` 字段）、Windows 代码签名未配置。

## 1. 它是什么 / 不是什么

**是**：一个「桌面壳 + 任务管理 + 体验」——把 yt-dlp 的能力包装成普通人可用的图形界面；同时也提供无头命令行 `opengrab-cli` 和 MCP stdio，供 AI Agent 与脚本复用同一套引擎、Cookie 和历史记录。引擎（yt-dlp / FFmpeg）可在应用内独立更新。

**不是**（v1 明确不做）：

- 不做在线服务 / 多用户账号体系
- 不做移动端（iOS / macOS / Linux / Android 当前不在本仓库范围内）
- 不做 DRM 破解，不支持绕过付费墙 / 会员内容的加密保护
- 不做视频编辑、转码工作室
- 不做抖音「博主主页批量下载」（已定为后续版本）
- 不收集任何用户数据；v1 无遥测、无统计、无广告 SDK

## 2. 功能特性

### 链接输入与解析

- 粘贴单个链接；支持从整段分享文本中自动提取 URL
- 短链自动展开：`v.douyin.com`、`b23.tv`、`youtu.be`
- 解析预览：标题、封面、作者、时长、可选清晰度 / 格式
- 播放列表 / 合集 / B 站分 P：列出条目，可勾选批量下载

### 下载

- 最佳画质或指定清晰度（MP4）；音视频分离流由 FFmpeg 自动合并
- 仅音频下载（MP3 / M4A）
- 抖音无水印优先路径 + 兜底直链
- 实时进度、速度、剩余时间；暂停 / 继续 / 取消 / 重试

### 提取文案（v1.1）

- 优先拉取平台字幕；无字幕时用本地 **whisper.cpp** 识别
- 输出 TXT + SRT；支持在线链接与本机音视频文件（命令行）
- 模型不随安装包分发，首次使用按需下载并校验哈希

### Cookie 与引擎

- Cookie：浏览器检测导入或 cookies.txt；Windows 下 DPAPI 加密存放，**不入库**
- 引擎：首启 / 自检修复按 manifest 下载 yt-dlp、FFmpeg（及 Deno 等依赖），支持多镜像与回滚

### Agent 接口

- `opengrab-cli`：status / probe / download / transcript，stdout 单行 JSON
- MCP stdio：`opengrab_status` / `opengrab_probe` / `opengrab_download` / `opengrab_transcript`

## 3. 环境要求

- Windows 10+（x64）
- 开发构建：Node.js 20+（CI 使用 24）、Rust stable、WebView2（Win10/11 通常已具备）
- 运行时引擎二进制**不进仓库**，由应用按 `shared/engine-manifest.json` / `shared/asr-manifest.json` 拉取

## 4. 快速开始（开发）

```powershell
git clone <this-repo-url> opengrab
cd opengrab/desktop
npm ci
npm run tauri dev
```

或双击 `desktop/启动开发模式.bat`。

前端单独构建：

```powershell
cd desktop
npm ci
npm run build
```

Rust / CLI：

```powershell
cd desktop/src-tauri
cargo test
cargo build --release --bin opengrab-cli
```

CLI 产出：`desktop/src-tauri/target/release/opengrab-cli.exe`（可加入 PATH）。

安装包（NSIS）：

```powershell
cd desktop
npm run tauri build
```

> 完整 GUI 安装包构建较重，且未配置代码签名时 SmartScreen 可能提示。引擎与 whisper 模型需网络下载。

## 5. opengrab-cli 与 MCP

所有命令返回统一 JSON 信封：成功 `{"ok": true, "data": ...}`（退出码 0）；失败 `{"ok": false, "error": {...}}`（退出码 1）。

```powershell
opengrab-cli status
opengrab-cli probe "https://www.bilibili.com/video/BV1xx411c7mD"
opengrab-cli download "<URL>" --format 1080p
opengrab-cli download "<URL>" --audio-only --output-dir "D:\\Downloads"
opengrab-cli transcript "<URL-or-local-file>" --include-text
opengrab-cli mcp
```

MCP 配置示例（需已将 `opengrab-cli` 加入 PATH，或把 `command` 改成本机可执行文件绝对路径）：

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

更细的 Agent 调用说明见 [`skills/opengrab/SKILL.md`](skills/opengrab/SKILL.md)。

### 数据目录

默认复用桌面端数据目录（Windows：`%LOCALAPPDATA%` 下的应用数据目录，以实际应用标识为准）。可用 `--data-dir` 指定；Cookie 与 `tasks.db` 位于该目录下，**请勿提交到 Git**。

## 6. 目录结构

```
.github/workflows/   Windows CI（tag / 手动触发）
shared/              app-config · engine-manifest · asr-manifest · error-codes · test-urls
skills/opengrab/     Agent Skill（CLI / MCP）
desktop/             Tauri 2 + React/TS
  src/               前端
  src-tauri/         Rust 核心（engine / scheduler / transcript / asr / cookies / agent / CLI）
tools/               许可证生成与批测辅助脚本
LICENSE              MIT
THIRDPARTY-NOTICES.md
RELEASE-NOTES.md
```

## 7. 测试

```powershell
# 前端单测
cd desktop
npm run test:unit

# 类型检查
npx tsc --noEmit

# Rust 库与集成测试（含 mock 的 transcript / agent CLI 等）
cd src-tauri
cargo test
```

真实站点 probe / download / transcript 依赖网络、Cookie 与引擎安装状态，需在本机用真实 URL 验收；仓库内集成测试使用 fixture / mock，不替代真机验证。

## 8. 许可证与第三方

- 本仓库根目录 [`LICENSE`](LICENSE)：**MIT**（Copyright (c) 2026 OpenGrab）
- 元数据收尾未完成：`shared/app-config.json` → `license.desktop` 仍为 TBD；`desktop/package.json` 与 `desktop/src-tauri/Cargo.toml` 尚未声明 `license` 字段。公开发布前建议统一为与 `LICENSE` 一致的 MIT（需维护者确认后改元数据）
- 核心运行时依赖：yt-dlp（Unlicense）、FFmpeg（分发用 LGPL 构建）、Deno（YouTube JS 运行时）、whisper.cpp（MIT）与 ggml 模型（按需下载，不随包分发）
- 清单见 [`THIRDPARTY-NOTICES.md`](THIRDPARTY-NOTICES.md)（可由 `tools/gen_licenses.py` 生成 / 更新）

## 9. 项目状态（诚实说明）

| 项 | 状态 |
| --- | --- |
| B 站解析 / 下载 | 已真实走通 |
| 抖音解析 / 下载 | 兜底路径已真实走通；上游主路径视 yt-dlp 而定 |
| YouTube | 需 Cookie / 代理；完整回归待验收 |
| 提取文案 | 桌面端 + CLI 已落地；真实 URL 端到端视环境而定 |
| `opengrab-cli` / MCP | 已实现；`status` 等本地命令可验证 |
| Deno | 未安装时 `deno_ok` 为 false，可能影响部分 YouTube 路径 |
| 代码签名 | 未配置 |
| 引擎 / 模型 | 不入库；首启或自检按需下载 |

## 10. 安全提示

- 不要将 Cookie、`.env`、`tasks.db`、引擎目录或 whisper 模型提交到 Git
- 仅下载你有权获取的内容；遵守各站点服务条款与当地法律
- Issue / PR 中请打码密钥与个人数据

## 11. 文档索引

| 文件 | 说明 |
| --- | --- |
| `README.md` | 本说明 |
| `RELEASE-NOTES.md` | 发布说明草稿 |
| `THIRDPARTY-NOTICES.md` | 第三方许可证清单 |
| `skills/opengrab/SKILL.md` | `opengrab-cli` / MCP 调用说明 |
| `.github/workflows/windows.yml` | Windows 构建工作流 |
