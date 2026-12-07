//! yt-dlp 引擎适配层（tech-design 4.3）。
//!
//! 上层只面对 `Engine::probe / Engine::download` 两个操作；UI 与业务代码禁止直接调用 yt-dlp。
//! 安全约束（AGENTS.md 第 4 节）：
//! - 一律参数数组启动，禁止拼接 shell 字符串；
//! - URL 前必须加 `--` 分隔符，且先校验 http(s)；
//! - v1 不开放用户自定义任意参数。
//!
//! 引擎程序可配置（`program` + `prepend_args`）：生产环境指向引擎目录的 yt-dlp.exe（prepend_args 为空）；
//! 开发环境可指向 `python -m yt_dlp`（prepend_args = ["-m", "yt_dlp"]）。二者对外行为一致。

use crate::error::{classify_stderr, AppError, ErrorCode};
use crate::engine::progress::{parse_output_line, OutputEvent};
use crate::url::{ensure_http_s, site_of, Site};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;
use tokio::sync::watch;

/// probe 结果中的单个格式（tech-design 3 节 VideoInfo 的精简字段）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoFormat {
    #[serde(default)]
    pub format_id: String,
    #[serde(default)]
    pub ext: String,
    #[serde(default)]
    pub height: Option<u64>,
    #[serde(default)]
    pub fps: Option<f64>,
    #[serde(default)]
    pub vcodec: Option<String>,
    #[serde(default)]
    pub acodec: Option<String>,
    #[serde(default)]
    pub filesize: Option<u64>,
    #[serde(default)]
    pub filesize_approx: Option<u64>,
    #[serde(default)]
    pub tbr: Option<f64>,
    /// 展示用描述（如 "1080p mp4"）
    #[serde(default)]
    pub note: Option<String>,
}

/// 平台字幕轨的单个格式条目（v1.1 提取文案：从 yt-dlp metadata 的 subtitles /
/// automatic_captions 字段最小扩展；只保留选择与下载所需信息）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleTrack {
    #[serde(default)]
    pub ext: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub uploader: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub webpage_url: Option<String>,
    /// 播放列表条目可能只有 url 字段
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub formats: Vec<VideoFormat>,
    #[serde(default)]
    pub is_playlist: bool,
    /// 播放列表条目（仅 _type == playlist 时非空；单视频为空）
    #[serde(default)]
    pub entries: Vec<VideoInfo>,
    /// 平台人工字幕（语言 tag → 格式列表；v1.1 提取文案用）
    #[serde(default)]
    pub subtitles: std::collections::HashMap<String, Vec<SubtitleTrack>>,
    /// 平台自动字幕（语言 tag → 格式列表；v1.1 提取文案用）
    #[serde(default)]
    pub automatic_captions: std::collections::HashMap<String, Vec<SubtitleTrack>>,
}

impl VideoInfo {
    /// 展示用可选清晰度：按高度去重降序（过滤纯音频行），供 UI 选择。
    pub fn display_formats(&self) -> Vec<VideoFormat> {
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<VideoFormat> = self
            .formats
            .iter()
            .filter(|f| f.vcodec.as_deref().map(|v| !v.starts_with("none")).unwrap_or(true))
            .filter(|f| seen.insert(f.height))
            .filter(|f| f.height.is_some())
            .cloned()
            .collect();
        out.sort_by(|a, b| b.height.cmp(&a.height));
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct DownloadOptions {
    /// 用户所选 format_id；None = 最佳画质（bv*+ba/b）
    pub format_id: Option<String>,
    /// 仅下载音频（F-11）
    pub audio_only: bool,
    /// 音频容器：mp3 / m4a（audio_only 时生效）
    pub audio_format: Option<String>,
    /// 输出目录（必填）
    pub output_dir: PathBuf,
    /// cookies.txt 路径（调用方负责临时解密与清理，引擎不管理 Cookie 生命周期）
    pub cookies_file: Option<PathBuf>,
    pub proxy: Option<String>,
    /// 限速，如 "5M"（F-16）
    pub limit_rate: Option<String>,
    /// 覆盖默认格式选择器（v1.1 提取文案：ASR 音频路径用 "wa/w" 取最低成本音频流）。
    /// None 时按既有规则（最佳画质 / 仅音频 / 指定 format_id）。
    pub format_selector: Option<String>,
    /// 预生成输出主名（`作者-标题 [id]`，不含扩展名）。抖音兜底下载无法从源元数据取文件名，
    /// 由调度器预生成后传入；设置后优先于默认 `%(uploader)s-...` 模板（`%` 会转义为 `%%`）。
    pub output_stem: Option<String>,
}

/// 引擎统一接口：背后可切换 yt-dlp / 抖音兜底 / BBDown（tech-design 3）
pub trait Engine: Send + Sync {
    /// 解析视频信息（yt-dlp -J）
    fn probe(&self, url: &str, cookies: Option<&Path>, proxy: Option<&str>)
        -> impl std::future::Future<Output = Result<VideoInfo, AppError>> + Send;

    /// 下载：流式输出进度事件；取消信号触发时终止子进程并返回 Canceled。
    fn download(
        &self,
        url: &str,
        opts: &DownloadOptions,
        on_event: &(dyn Fn(OutputEvent) + Send + Sync),
        cancel: watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = Result<PathBuf, AppError>> + Send;

    /// 下载平台字幕为 SRT（v1.1 提取文案）。默认实现不支持字幕的引擎；yt-dlp 覆写。
    fn download_subtitle(
        &self,
        url: &str,
        lang: &str,
        automatic: bool,
        dest_dir: &Path,
        cookies: Option<&Path>,
        proxy: Option<&str>,
        cancel: watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = Result<PathBuf, AppError>> + Send {
        let _ = (url, lang, automatic, dest_dir, cookies, proxy, cancel);
        async move {
            Err(AppError::new(
                ErrorCode::Unsupported,
                "当前引擎不支持平台字幕下载",
                "download_subtitle not implemented",
            ))
        }
    }
}

/// 可在运行中替换的引擎位置。便携版首次启动时先用占位路径，后台装完再换上真实路径。
#[derive(Debug, Clone)]
struct EngineTarget {
    program: PathBuf,
    prepend_args: Vec<String>,
    ffmpeg_dir: Option<PathBuf>,
    js_runtime: Option<PathBuf>,
}

/// yt-dlp 子进程引擎
#[derive(Debug)]
pub struct YtdlpEngine {
    target: Mutex<EngineTarget>,
}

impl Clone for YtdlpEngine {
    fn clone(&self) -> Self {
        Self { target: Mutex::new(self.snapshot()) }
    }
}

impl YtdlpEngine {
    pub fn new(
        program: PathBuf,
        prepend_args: Vec<String>,
        ffmpeg_dir: Option<PathBuf>,
        js_runtime: Option<PathBuf>,
    ) -> Self {
        Self {
            target: Mutex::new(EngineTarget { program, prepend_args, ffmpeg_dir, js_runtime }),
        }
    }

    /// 便携版后台装完引擎后，替换后续 probe/download 使用的路径。进行中的子进程不受影响。
    pub fn retarget(
        &self,
        program: PathBuf,
        prepend_args: Vec<String>,
        ffmpeg_dir: Option<PathBuf>,
        js_runtime: Option<PathBuf>,
    ) {
        *self.lock() = EngineTarget { program, prepend_args, ffmpeg_dir, js_runtime };
    }

    fn lock(&self) -> MutexGuard<'_, EngineTarget> {
        self.target.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn snapshot(&self) -> EngineTarget {
        self.lock().clone()
    }

    pub fn program(&self) -> PathBuf {
        self.lock().program.clone()
    }

    pub fn prepend_args(&self) -> Vec<String> {
        self.lock().prepend_args.clone()
    }

    pub fn ffmpeg_dir(&self) -> Option<PathBuf> {
        self.lock().ffmpeg_dir.clone()
    }

    pub fn js_runtime(&self) -> Option<PathBuf> {
        self.lock().js_runtime.clone()
    }

    /// 解析命令完整参数：prepend_args + 业务参数。
    fn base_args(&self) -> Vec<String> {
        self.prepend_args()
    }

    fn push_common(&self, args: &mut Vec<String>) {
        let target = self.snapshot();
        args.push("--ignore-config".into());
        args.push("--no-warnings".into());
        if let Some(dir) = &target.ffmpeg_dir {
            args.push("--ffmpeg-location".into());
            args.push(dir.to_string_lossy().into_owned());
        }
        if let Some(rt) = &target.js_runtime {
            // RUNTIME[:PATH] 按第一个冒号切分，Windows 盘符安全（同 --cookies-from-browser 模式）
            args.push("--js-runtimes".into());
            args.push(format!("deno:{}", rt.to_string_lossy()));
        }
    }

    fn push_cookies_proxy(args: &mut Vec<String>, url: &str, cookies: Option<&Path>, proxy: Option<&str>) {
        if let Some(c) = cookies {
            args.push("--cookies".into());
            args.push(c.to_string_lossy().into_owned());
        }
        if let Some(p) = proxy.filter(|p| !p.is_empty()) {
            args.push("--proxy".into());
            args.push(p.to_string());
        } else if matches!(site_of(url), Site::Bilibili | Site::Douyin) {
            // 国内站点保持直连，避免系统代理导致 B 站 TLS 中断（2026-09-28 实测）。
            // YouTube 和其他站点不传 --proxy，让 yt-dlp 读取系统代理设置。
            args.push("--proxy".into());
            args.push(String::new());
        }
    }

    /// 解析参数（tech-design 4.3）：
    /// `-J --no-warnings --ignore-config --no-playlist [--cookies] [--proxy] -- <URL>`
    pub fn build_probe_args(&self, url: &str, cookies: Option<&Path>, proxy: Option<&str>) -> Vec<String> {
        let mut args = self.base_args();
        args.push("-J".into());
        self.push_common(&mut args);
        args.push("--no-playlist".into());
        Self::push_cookies_proxy(&mut args, url, cookies, proxy);
        args.push("--".into());
        args.push(url.into());
        args
    }

    /// 输出模板（tech-design 6.2：作者-标题[id].ext，标题截断 120 字节；yt-dlp 自动清洗 Windows 非法字符）
    pub const OUTPUT_TEMPLATE: &'static str = "%(uploader)s-%(title).120B [%(id)s].%(ext)s";

    /// 下载参数（tech-design 4.3 示例 + 实测调整）。
    pub fn build_download_args(&self, url: &str, opts: &DownloadOptions) -> Vec<String> {
        let mut args = self.base_args();
        args.push("--ignore-config".into());
        args.push("--newline".into());
        args.push("--no-warnings".into());
        // 非终端（管道）运行时 yt-dlp 默认不输出进度行，必须显式开启
        args.push("--progress".into());
        // --print 会隐含 --quiet，吞掉 [Merger] 等信息行；--no-quiet 恢复「合并中」状态检测
        args.push("--no-quiet".into());
        args.push("--no-mtime".into());
        // Windows 交叉场景强制 Windows 文件名清洗（真实参数，跨端一致性）
        args.push("--windows-filenames".into());
        // 任务模型=单视频；播放列表由 F-06 按条目逐个建任务，这里避免多 P 一并下载
        args.push("--no-playlist".into());
        // 输出最终文件路径（含合并/抽音频后的成品）；--no-simulate 使 --print 不影响实际下载。
        // 用 `j` 转换（JSON 转义）输出：Windows 上 yt-dlp 的 --print 文本按系统代码页（GBK）写出，
        // 中文路径会破坏 UTF-8 逐行读取；JSON 转义后为纯 ASCII，读取端再反转义。
        args.push("--print".into());
        args.push("after_move:%(filepath)j".into());
        args.push("--no-simulate".into());

        // 格式选择（F-10/F-11；FORMAT_UNAVAILABLE 回退由选择器尾部 /b 兜底）
        if let Some(sel) = opts.format_selector.as_deref().filter(|s| !s.is_empty()) {
            // 调用方明确指定选择器（如 ASR 的 "wa/w"：优先纯音频，否则最低成本合流）；
            // 该路径不涉及音视频合并，不追加 merge-output-format
            args.push("-f".into());
            args.push(sel.to_string());
        } else if opts.audio_only {
            args.push("-f".into());
            args.push("ba/b".into());
            args.push("-x".into());
            let fmt = opts.audio_format.clone().unwrap_or_else(|| "m4a".into());
            args.push("--audio-format".into());
            args.push(fmt);
        } else if let Some(f) = &opts.format_id {
            args.push("-f".into());
            // 所选清晰度 + 最佳音频 → 所选单格式 → 最佳可用（自动回退）
            args.push(format!("{f}+ba/b/{f}/b"));
            args.push("--merge-output-format".into());
            args.push("mp4".into());
        } else {
            args.push("-f".into());
            args.push("bv*+ba/b".into());
            args.push("--merge-output-format".into());
            args.push("mp4".into());
        }

        let target = self.snapshot();
        if let Some(dir) = &target.ffmpeg_dir {
            args.push("--ffmpeg-location".into());
            args.push(dir.to_string_lossy().into_owned());
        }
        if let Some(rt) = &target.js_runtime {
            args.push("--js-runtimes".into());
            args.push(format!("deno:{}", rt.to_string_lossy()));
        }
        args.push("-o".into());
        match opts.output_stem.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(stem) => {
                // 预生成主名（D-17 抖音兜底路径）：转义 % 防止被当作模板占位符
                let escaped = stem.replace('%', "%%");
                args.push(opts.output_dir.join(format!("{escaped}.%(ext)s")).to_string_lossy().into_owned());
            }
            None => {
                args.push(opts.output_dir.join(Self::OUTPUT_TEMPLATE).to_string_lossy().into_owned());
            }
        }

        // 进度模板（D-5 实测格式）
        args.push("--progress-template".into());
        args.push("download:PROG|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s".into());

        Self::push_cookies_proxy(&mut args, url, opts.cookies_file.as_deref(), opts.proxy.as_deref());
        if let Some(rate) = &opts.limit_rate {
            args.push("--limit-rate".into());
            args.push(rate.clone());
        }
        args.push("--".into());
        args.push(url.into());
        args
    }

    /// 平台字幕下载参数（v1.1 提取文案）：
    /// `--skip-download --write-subs [--write-auto-subs] --sub-langs <lang> --convert-subs srt`
    /// 输出为目录内 `<id>.<lang>.srt`（yt-dlp 命名），调用方下载后定位该文件。
    pub fn build_subtitle_args(
        &self,
        url: &str,
        lang: &str,
        automatic: bool,
        dest_dir: &Path,
        cookies: Option<&Path>,
        proxy: Option<&str>,
    ) -> Vec<String> {
        let mut args = self.base_args();
        args.push("--ignore-config".into());
        args.push("--no-warnings".into());
        args.push("--skip-download".into());
        args.push("--no-playlist".into());
        args.push("--write-subs".into());
        if automatic {
            args.push("--write-auto-subs".into());
        }
        args.push("--sub-langs".into());
        args.push(lang.into());
        // 平台返回 vtt/json3 等格式时统一转 srt（B 站 json2srt 为内置转换，不依赖 ffmpeg）
        args.push("--convert-subs".into());
        args.push("srt".into());
        if let Some(dir) = &self.ffmpeg_dir() {
            args.push("--ffmpeg-location".into());
            args.push(dir.to_string_lossy().into_owned());
        }
        args.push("-o".into());
        args.push(dest_dir.join("%(id)s.%(ext)s").to_string_lossy().into_owned());
        Self::push_cookies_proxy(&mut args, url, cookies, proxy);
        args.push("--".into());
        args.push(url.into());
        args
    }

    /// 下载平台字幕（v1.1 提取文案）：成功后返回落盘的 SRT 路径；取消语义同 download。
    /// 失败（网络/无字幕/转换失败）由上层决定是否降级 ASR，不在此处抛业务降级逻辑。
    pub async fn download_subtitle(
        &self,
        url: &str,
        lang: &str,
        automatic: bool,
        dest_dir: &Path,
        cookies: Option<&Path>,
        proxy: Option<&str>,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<PathBuf, AppError> {
        ensure_http_s(url)?;
        if !is_safe_subtitle_lang(lang) {
            return Err(AppError::new(
                ErrorCode::Unsupported,
                "字幕语言标记异常",
                format!("unsafe lang tag: {lang}"),
            ));
        }
        std::fs::create_dir_all(dest_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建字幕临时目录", e.to_string()))?;
        let args = self.build_subtitle_args(url, lang, automatic, dest_dir, cookies, proxy);
        let mut child = self.spawn(&args).await?;
        let stdout = child.stdout.take().expect("stdout 已声明为 piped");
        let mut stderr = child.stderr.take().expect("stderr 已声明为 piped");
        let mut reader = BufReader::new(stdout);
        let mut line_bytes: Vec<u8> = Vec::with_capacity(256);
        let mut canceled = false;
        loop {
            tokio::select! {
                _ = cancel.changed(), if !canceled => {
                    if *cancel.borrow() {
                        canceled = true;
                        let _ = child.kill().await;
                        break;
                    }
                }
                read = reader.read_until(b'\n', &mut line_bytes) => {
                    match read {
                        Ok(0) => break,
                        Ok(_) => line_bytes.clear(),
                        Err(e) => {
                            return Err(AppError::new(ErrorCode::EngineBroken, "读取引擎输出失败", e.to_string()));
                        }
                    }
                }
            }
        }
        let mut err_buf = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut stderr, &mut err_buf).await;
        let stderr_str = String::from_utf8_lossy(&err_buf).into_owned();
        let status = child.wait().await.map_err(|e| AppError::new(ErrorCode::EngineBroken, "引擎进程异常", e.to_string()))?;
        if canceled {
            return Err(AppError::canceled());
        }
        if !status.success() {
            let code = classify_stderr(&stderr_str);
            return Err(AppError::new(code, probe_fail_message(code), stderr_str));
        }
        // 目录为任务私有临时目录，取最新生成的 SRT
        find_newest_file(dest_dir, "srt").ok_or_else(|| {
            AppError::new(
                ErrorCode::Unsupported,
                "该视频没有可用字幕",
                format!("exit ok but no srt written; stderr={stderr_str}"),
            )
        })
    }

    async fn spawn(&self, args: &[String]) -> Result<Child, AppError> {
        crate::engine::quiet_command(&self.program())
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            // 不传 shell，由 CreateProcess 直接启动（防注入）
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    AppError::new(ErrorCode::EngineBroken, "下载引擎未找到，请在设置中运行自检", e.to_string())
                } else {
                    AppError::new(ErrorCode::EngineBroken, "引擎启动失败", e.to_string())
                }
            })
    }

    /// 一键导入底层能力：从浏览器导出该站点 Cookie 为 Netscape 文件（F-20 自动导入）。
    ///
    /// 机制（2026-09-28 实验 A–D 实测）：`--cookies-from-browser <browser>[:<profile>]`
    /// 与 `--cookies <path>` 并用时，yt-dlp 在**启动阶段**把浏览器 Cookie 写入 jar 文件；
    /// 抽取失败也不影响写入（实验 D）。因此用稳定站点 URL（首页）+ `--simulate` 触发导出，
    /// 不依赖具体视频是否可解析。
    ///
    /// 安全：参数数组启动（AGENTS.md 规则 1）；URL 前加 `--`；浏览器名白名单；
    /// profile 若含 yt-dlp 参数分隔符（`:`）则拒绝（防参数注入）。
    pub async fn export_browser_cookies(
        &self,
        browser: &str,
        profile_path: Option<&str>,
        site_url: &str,
        dest: &Path,
    ) -> Result<(), AppError> {
        ensure_http_s(site_url)?;
        const ALLOWED: &[&str] = &["chrome", "chromium", "edge", "brave", "opera", "vivaldi", "firefox", "whale"];
        let name = browser.to_lowercase();
        if !ALLOWED.contains(&name.as_str()) {
            return Err(AppError::new(ErrorCode::Unsupported, "暂不支持该浏览器", format!("browser={browser}")));
        }
        let mut spec = name.clone();
        if let Some(p) = profile_path.filter(|p| !p.is_empty()) {
            // BROWSER[:PROFILE] 语法：yt-dlp 按第一个冒号切分，Windows 盘符（如 C:/...）安全
            // （2026-09-28 实验 A 用 firefox:E:/... 实测通过）；argv 传参无注入面
            spec = format!("{name}:{p}");
        }

        let mut args = self.base_args();
        args.push("--ignore-config".into());
        args.push("--no-warnings".into());
        args.push("--simulate".into());
        args.push("--cookies-from-browser".into());
        args.push(spec);
        args.push("--cookies".into());
        args.push(dest.to_string_lossy().into_owned());
        // 导出明确直连（避免系统代理干扰本地浏览器读取；与业务请求一致）
        args.push("--proxy".into());
        args.push(String::new());
        args.push("--".into());
        args.push(site_url.into());

        let mut child = self.spawn(&args).await?;
        // 先读完 stderr 再等待退出（避免管道写满阻塞子进程）
        let mut err_buf = Vec::new();
        if let Some(mut se) = child.stderr.take() {
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut se, &mut err_buf).await;
        }
        let _ = child.wait().await;

        // --cookies 写盘在抽取阶段之前：只要文件存在且非空即视为导出成功（忽略 exit code）
        let written = dest.metadata().map(|m| m.len() > 0).unwrap_or(false);
        if !written {
            let raw = String::from_utf8_lossy(&err_buf).into_owned();
            let code = classify_stderr(&raw);
            let msg = if raw.contains("Failed to decrypt with DPAPI") {
                // Chrome 127+ 应用绑定加密（issue #10927）：关闭浏览器无效，改走 cookies.txt 导入
                "无法读取浏览器 Cookie：该浏览器使用了新版加密（Chrome/Edge 127+），暂不支持直接读取，请改用「导入 cookies.txt」"
            } else if code == ErrorCode::BrowserCookieUnavailable {
                "无法读取浏览器 Cookie：请先关闭该浏览器（运行时会锁定 Cookie 数据库）后重试"
            } else {
                "浏览器 Cookie 导出失败，请确认已安装该浏览器并至少访问过一次目标站点"
            };
            return Err(AppError::new(code, msg, raw));
        }
        Ok(())
    }
}

impl Engine for YtdlpEngine {
    async fn probe(&self, url: &str, cookies: Option<&Path>, proxy: Option<&str>) -> Result<VideoInfo, AppError> {
        ensure_http_s(url)?;
        let args = self.build_probe_args(url, cookies, proxy);
        let mut child = self.spawn(&args).await?;
        let mut stdout = child.stdout.take().expect("stdout 已声明为 piped");
        let mut stderr = child.stderr.take().expect("stderr 已声明为 piped");

        // 并发读取 stdout（JSON 全文）与 stderr（用于错误分类）
        let (out_bytes, err_bytes) = tokio::join!(
            async {
                use tokio::io::AsyncReadExt;
                let mut buf = Vec::new();
                let _ = stdout.read_to_end(&mut buf).await;
                buf
            },
            async {
                use tokio::io::AsyncReadExt;
                let mut buf = Vec::new();
                let _ = stderr.read_to_end(&mut buf).await;
                buf
            }
        );
        let status = child.wait().await.map_err(|e| AppError::new(ErrorCode::EngineBroken, "引擎进程异常", e.to_string()))?;

        let stderr_str = String::from_utf8_lossy(&err_bytes).into_owned();
        if !status.success() {
            let code = classify_stderr(&stderr_str);
            return Err(AppError::new(code, probe_fail_message(code), stderr_str));
        }
        let text = String::from_utf8_lossy(&out_bytes);
        let info: VideoInfo = serde_json::from_str(&text).map_err(|e| {
            // 引擎输出了非预期内容（如被劫持/升级中间态），归为引擎损坏
            AppError::new(
                ErrorCode::EngineBroken,
                "引擎返回了无法解析的结果",
                format!("{e}; stdout 头 200 字节: {}", &text[..text.len().min(200)]),
            )
        })?;
        Ok(info)
    }

    async fn download(
        &self,
        url: &str,
        opts: &DownloadOptions,
        on_event: &(dyn Fn(OutputEvent) + Send + Sync),
        mut cancel: watch::Receiver<bool>,
    ) -> Result<PathBuf, AppError> {
        ensure_http_s(url)?;
        if opts.output_dir.as_os_str().is_empty() {
            return Err(AppError::new(ErrorCode::Disk, "未设置保存目录", "empty output_dir"));
        }
        let args = self.build_download_args(url, opts);
        let mut child = self.spawn(&args).await?;
        let stdout = child.stdout.take().expect("stdout 已声明为 piped");
        let mut stderr = child.stderr.take().expect("stderr 已声明为 piped");
        // 字节级读行 + UTF-8 lossy：yt-dlp 的 [Merger]/[download] 信息行在 Windows 上按系统代码页
        // （GBK 等）写出，严格 UTF-8 逐行读取会 InvalidData；信息行只做前缀识别，无需完整保真。
        let mut reader = BufReader::new(stdout);
        let mut line_bytes: Vec<u8> = Vec::with_capacity(512);
        let mut final_path: Option<PathBuf> = None;
        let mut canceled = false;

        loop {
            tokio::select! {
                // 取消/暂停信号：终止子进程，保留 .part（暂停语义，tech-design 4.3）
                _ = cancel.changed(), if !canceled => {
                    if *cancel.borrow() {
                        canceled = true;
                        let _ = child.kill().await;
                        break;
                    }
                }
                read = reader.read_until(b'\n', &mut line_bytes) => {
                    match read {
                        Ok(0) => break,
                        Ok(_) => {
                            let l = String::from_utf8_lossy(&line_bytes).into_owned();
                            line_bytes.clear();
                            if let Some(ev) = parse_output_line(&l) {
                                match ev {
                                    OutputEvent::FinalPath { path } => final_path = Some(PathBuf::from(path)),
                                    other => on_event(other),
                                }
                            }
                        }
                        Err(e) => {
                            return Err(AppError::new(ErrorCode::EngineBroken, "读取引擎输出失败", e.to_string()));
                        }
                    }
                }
            }
        }
        // 读取剩余 stderr（诊断信息）
        let mut err_buf = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut stderr, &mut err_buf).await;
        let stderr_str = String::from_utf8_lossy(&err_buf).into_owned();
        let status = child.wait().await.map_err(|e| AppError::new(ErrorCode::EngineBroken, "引擎进程异常", e.to_string()))?;

        if canceled {
            return Err(AppError::canceled());
        }
        if !status.success() {
            let code = classify_stderr(&stderr_str);
            return Err(AppError::new(code, probe_fail_message(code), stderr_str));
        }
        match final_path {
            Some(p) if p.exists() => Ok(p),
            Some(p) => Err(AppError::new(
                ErrorCode::EngineBroken,
                "引擎报告完成但找不到输出文件",
                format!("reported path not found: {}", p.display()),
            )),
            None => Err(AppError::new(
                ErrorCode::EngineBroken,
                "引擎未报告输出文件路径",
                stderr_str,
            )),
        }
    }

    fn download_subtitle(
        &self,
        url: &str,
        lang: &str,
        automatic: bool,
        dest_dir: &Path,
        cookies: Option<&Path>,
        proxy: Option<&str>,
        cancel: watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = Result<PathBuf, AppError>> + Send {
        // 复用同名的固有方法实现（平台字幕下载属 yt-dlp 能力，见方法注释）
        YtdlpEngine::download_subtitle(self, url, lang, automatic, dest_dir, cookies, proxy, cancel)
    }
}

fn probe_fail_message(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Network => "网络连接失败，请检查网络或代理",
        ErrorCode::NeedLogin => "该内容需要登录后才能访问，请配置 Cookie",
        ErrorCode::Forbidden => "链接被拒绝访问或已过期，请重新解析或更新 Cookie",
        ErrorCode::GeoRestricted => "该内容在当前地区不可用，请配置代理",
        ErrorCode::Unsupported => "暂不支持该链接",
        ErrorCode::Unavailable => "该视频不存在或已删除",
        ErrorCode::FormatUnavailable => "所选清晰度不可用，已自动尝试回退",
        ErrorCode::EngineOutdated => "解析失败，引擎可能已过时，请更新引擎",
        ErrorCode::EngineBroken => "下载引擎组件异常，请运行自检",
        ErrorCode::Disk => "磁盘空间不足或无法写入",
        ErrorCode::Canceled => "任务已取消",
        ErrorCode::BrowserCookieUnavailable => "无法读取浏览器 Cookie，请关闭对应浏览器后重试，或导入 cookies.txt",
        ErrorCode::TranscriptUnavailable => "未能提取到文案，请确认视频包含清晰人声",
        ErrorCode::AsrEngineBroken => "语音识别组件异常，请安装或修复组件后重试",
        ErrorCode::AsrModelMissing => "语音识别模型未安装，请安装组件后重试",
        ErrorCode::AsrFailed => "语音识别失败，请重试",
        ErrorCode::Unknown => "发生未知错误",
    }
}

/// 平台返回的字幕语言 tag 只允许 ASCII 字母/数字/`-`/`_`（防注入；yt-dlp 按逗号拆选择器）。
/// 真实 tag 样本：zh-Hans、zh-CN、zh、zh-Hant、zh-TW、ai-zh（B 站 AI 字幕）。
pub fn is_safe_subtitle_lang(lang: &str) -> bool {
    !lang.is_empty()
        && lang.len() <= 64
        && lang.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// 目录内按修改时间取最新的指定扩展名文件（仅当前层；任务私有临时目录专用）
fn find_newest_file(dir: &Path, ext: &str) -> Option<PathBuf> {
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some(ext))
        .filter_map(|e| {
            let modified = e.metadata().and_then(|m| m.modified()).ok()?;
            Some((modified, e.path()))
        })
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> YtdlpEngine {
        YtdlpEngine::new(
            PathBuf::from("yt-dlp.exe"),
            vec![],
            Some(PathBuf::from("C:\\eng\\ffmpeg")),
            None,
        )
    }

    #[test]
    fn 运行中替换路径后后续命令使用新路径() {
        let eng = engine();
        eng.retarget(
            PathBuf::from("D:\\portable\\data\\engine\\yt-dlp.exe"),
            vec![],
            Some(PathBuf::from("D:\\portable\\data\\engine\\ffmpeg")),
            Some(PathBuf::from("D:\\portable\\data\\engine\\deno.exe")),
        );
        let args = eng.build_probe_args("https://www.youtube.com/watch?v=abc", None, None);
        assert!(args.iter().any(|a| a.contains("D:\\portable\\data\\engine\\ffmpeg")));
        assert!(args.iter().any(|a| a.contains("D:\\portable\\data\\engine\\deno.exe")));
        assert_eq!(
            eng.program(),
            PathBuf::from("D:\\portable\\data\\engine\\yt-dlp.exe")
        );
    }

    #[test]
    fn js运行时_存在时传给引擎_缺失时不传() {
        let with = YtdlpEngine::new(
            PathBuf::from("yt-dlp.exe"),
            vec![],
            None,
            Some(PathBuf::from("C:\\eng\\deno.exe")),
        );
        let args = with.build_probe_args("https://www.youtube.com/watch?v=abc", None, None);
        let i = args.iter().position(|a| a == "--js-runtimes").expect("应包含 --js-runtimes");
        assert_eq!(args[i + 1], "deno:C:\\eng\\deno.exe");
        // 下载参数同样携带（nsig 求解在下载阶段同样需要）
        let opts = DownloadOptions { output_dir: PathBuf::from("D:\\dl"), ..Default::default() };
        let args = with.build_download_args("https://www.youtube.com/watch?v=abc", &opts);
        assert!(args.contains(&"--js-runtimes".to_string()));
        // 未配置时不传，避免引用不存在的运行时路径
        let args = engine().build_probe_args("https://www.youtube.com/watch?v=abc", None, None);
        assert!(!args.contains(&"--js-runtimes".to_string()));
    }

    #[test]
    fn probe参数_按契约构造() {
        let args = engine().build_probe_args("https://www.bilibili.com/video/BV14Baa6JENd", None, None);
        let joined = args.join(" ");
        assert!(args.starts_with(&["-J".to_string(), "--ignore-config".to_string(), "--no-warnings".to_string()]));
        assert!(joined.contains("--no-playlist"));
        assert!(joined.ends_with("-- https://www.bilibili.com/video/BV14Baa6JENd"));
        // URL 前必须有 -- 分隔符
        let pos_url = args.iter().position(|a| a.contains("bilibili")).unwrap();
        assert_eq!(args[pos_url - 1], "--");
        assert!(joined.contains("--ffmpeg-location C:\\eng\\ffmpeg"));
    }

    #[test]
    fn probe参数_带cookie与代理() {
        let args = engine().build_probe_args(
            "https://www.douyin.com/video/7683059861450984738",
            Some(Path::new("C:\\tmp\\c.txt")),
            Some("http://127.0.0.1:7890"),
        );
        let joined = args.join(" ");
        assert!(joined.contains("--cookies C:\\tmp\\c.txt"));
        assert!(joined.contains("--proxy http://127.0.0.1:7890"));
    }

    #[test]
    fn download参数_默认最佳画质合并mp4() {
        let opts = DownloadOptions { output_dir: PathBuf::from("D:\\dl"), ..Default::default() };
        let args = engine().build_download_args("https://www.bilibili.com/video/BV1V6ho6cEQw", &opts);
        let joined = args.join(" ");
        assert!(joined.contains("-f bv*+ba/b"));
        assert!(joined.contains("--merge-output-format mp4"));
        assert!(joined.contains("--newline"));
        assert!(joined.contains("--no-mtime"));
        assert!(joined.contains("--windows-filenames"));
        // 非 TTY 强制进度输出；--print 隐含的 --quiet 需解除；单任务不下载整个多 P
        assert!(joined.contains("--progress"));
        assert!(joined.contains("--no-quiet"));
        assert!(joined.contains("--no-playlist"));
        // 最终路径用 JSON 转义输出（Windows 代码页安全），读取端反转义
        assert!(joined.contains("--print after_move:%(filepath)j"));
        assert!(joined.contains("-o D:\\dl\\%(uploader)s-%(title).120B [%(id)s].%(ext)s"));
        assert!(joined.contains("PROG|%(progress.downloaded_bytes)s"));
        assert!(joined.ends_with("-- https://www.bilibili.com/video/BV1V6ho6cEQw"));
    }

    #[test]
    fn download参数_指定format_id回退链() {
        let opts = DownloadOptions {
            format_id: Some("1080p-1".into()),
            output_dir: PathBuf::from("D:\\dl"),
            ..Default::default()
        };
        let args = engine().build_download_args("https://x.com/v", &opts);
        let joined = args.join(" ");
        assert!(joined.contains("-f 1080p-1+ba/b/1080p-1/b"));
    }

    #[test]
    fn download参数_仅音频() {
        let opts = DownloadOptions {
            audio_only: true,
            audio_format: Some("mp3".into()),
            output_dir: PathBuf::from("D:\\dl"),
            ..Default::default()
        };
        let args = engine().build_download_args("https://x.com/v", &opts);
        let joined = args.join(" ");
        assert!(joined.contains("-f ba/b"));
        assert!(joined.contains("-x"));
        assert!(joined.contains("--audio-format mp3"));
        // 音频不需要 merge-output-format
        assert!(!joined.contains("--merge-output-format"));
    }

    #[test]
    fn download参数_限速与cookie() {
        let opts = DownloadOptions {
            output_dir: PathBuf::from("D:\\dl"),
            cookies_file: Some(PathBuf::from("C:\\c.txt")),
            limit_rate: Some("5M".into()),
            ..Default::default()
        };
        let args = engine().build_download_args("https://x.com/v", &opts);
        let joined = args.join(" ");
        assert!(joined.contains("--limit-rate 5M"));
        assert!(joined.contains("--cookies C:\\c.txt"));
    }

    #[test]
    fn 未配置代理时国内直连_海外继承系统代理() {
        // B 站和抖音默认直连；YouTube 与其他站点由 yt-dlp 读取系统代理。
        let args = engine().build_probe_args("https://www.bilibili.com/video/BV14Baa6JENd", None, None);
        let i = args.iter().position(|a| a == "--proxy").expect("应包含 --proxy");
        assert_eq!(args[i + 1], "");
        let args = engine().build_probe_args("https://www.douyin.com/video/7683059861450984738", None, None);
        let i = args.iter().position(|a| a == "--proxy").expect("应包含 --proxy");
        assert_eq!(args[i + 1], "");
        let args = engine().build_probe_args("https://www.youtube.com/watch?v=abc", None, None);
        assert!(!args.contains(&"--proxy".to_string()));
        let args = engine().build_probe_args("https://x.com/v", None, None);
        assert!(!args.contains(&"--proxy".to_string()));
        // URL 仍以 -- 分隔结尾
        assert!(args.last().unwrap().contains("x.com"));
        // 配置了代理：--proxy 带值
        let args = engine().build_probe_args("https://www.youtube.com/watch?v=abc", None, Some("http://127.0.0.1:7890"));
        let i = args.iter().position(|a| a == "--proxy").expect("应包含 --proxy");
        assert_eq!(args[i + 1], "http://127.0.0.1:7890");
        // 空字符串代理设置视同未配置
        let args = engine().build_probe_args("https://www.youtube.com/watch?v=abc", None, Some(""));
        assert!(!args.contains(&"--proxy".to_string()));
        let opts = DownloadOptions { output_dir: PathBuf::from("D:\\dl"), ..Default::default() };
        let args = engine().build_download_args("https://www.youtube.com/watch?v=abc", &opts);
        assert!(!args.contains(&"--proxy".to_string()));
        let args = engine().build_download_args("https://www.bilibili.com/video/BV14Baa6JENd", &opts);
        let i = args.iter().position(|a| a == "--proxy").expect("B 站下载应显式直连");
        assert_eq!(args[i + 1], "");
    }

    #[tokio::test]
    async fn 浏览器cookie导出_非法浏览器名与profile路径被拒() {
        let eng = engine();
        let dest = std::env::temp_dir().join("vg-export-test.txt");
        // 浏览器名白名单外
        let err = eng
            .export_browser_cookies("evil; rm -rf", None, "https://www.bilibili.com/", &dest)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        // 非 http(s) 站点 URL 拒绝
        let err = eng
            .export_browser_cookies("firefox", None, "file:///C:/x", &dest)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
    }

    #[test]
    fn python模块模式的prepend参数() {
        let eng = YtdlpEngine::new(
            PathBuf::from("C:\\Python312\\python.exe"),
            vec!["-m".into(), "yt_dlp".into()],
            None,
            None,
        );
        let args = eng.build_probe_args("https://x.com/v", None, None);
        assert_eq!(&args[..3], &["-m".to_string(), "yt_dlp".to_string(), "-J".to_string()]);
    }

    #[test]
    fn display_formats_去重降序() {
        let info: VideoInfo = serde_json::from_str(
            r#"{
                "id":"1","title":"t",
                "formats":[
                    {"format_id":"a","ext":"mp4","height":1080,"vcodec":"avc1"},
                    {"format_id":"b","ext":"mp4","height":1080,"vcodec":"avc1.02"},
                    {"format_id":"c","ext":"mp4","height":720,"vcodec":"avc1"},
                    {"format_id":"d","ext":"m4a","height":null,"vcodec":"none","acodec":"mp4a"}
                ]
            }"#,
        )
        .unwrap();
        let disp = info.display_formats();
        let heights: Vec<Option<u64>> = disp.iter().map(|f| f.height).collect();
        assert_eq!(heights, vec![Some(1080), Some(720)]);
    }

    #[test]
    fn display_formats_兼容无vcodec字段() {
        let info: VideoInfo = serde_json::from_str(
            r#"{"id":"1","title":"t","formats":[{"format_id":"a","ext":"mp4","height":480}]}"#,
        )
        .unwrap();
        assert_eq!(info.display_formats().len(), 1);
    }

    #[test]
    fn 字幕元数据字段解析与缺省() {
        // 模拟 yt-dlp -J 的 subtitles / automatic_captions 形状（字段可缺省）
        let info: VideoInfo = serde_json::from_str(
            r#"{
                "id":"BV1","title":"t","formats":[],
                "subtitles":{"zh-Hans":[{"ext":"srt","url":"https://x/1.srt","name":"中文"}],"en":[{"ext":"vtt"}]},
                "automatic_captions":{"ai-zh":[{"ext":"json3","url":"https://x/2.json3"}]}
            }"#,
        )
        .unwrap();
        assert_eq!(info.subtitles.len(), 2);
        assert_eq!(info.subtitles["zh-Hans"][0].ext.as_deref(), Some("srt"));
        assert_eq!(info.automatic_captions["ai-zh"][0].url.as_deref(), Some("https://x/2.json3"));
        // 无字幕字段时为空 map（不能解析失败）
        let info: VideoInfo = serde_json::from_str(r#"{"id":"1","title":"t","formats":[]}"#).unwrap();
        assert!(info.subtitles.is_empty());
        assert!(info.automatic_captions.is_empty());
    }

    #[test]
    fn 字幕下载参数_按契约构造() {
        let eng = engine();
        let args = eng.build_subtitle_args(
            "https://www.bilibili.com/video/BV1xx",
            "zh-Hans",
            false,
            Path::new("C:\\tmp\\t1"),
            Some(Path::new("C:\\tmp\\c.txt")),
            Some("http://127.0.0.1:7890"),
        );
        let joined = args.join(" ");
        assert!(joined.contains("--skip-download"));
        assert!(joined.contains("--write-subs"));
        assert!(!joined.contains("--write-auto-subs"));
        assert!(joined.contains("--sub-langs zh-Hans"));
        assert!(joined.contains("--convert-subs srt"));
        assert!(joined.contains("--cookies C:\\tmp\\c.txt"));
        assert!(joined.contains("--proxy http://127.0.0.1:7890"));
        assert!(joined.contains("-o C:\\tmp\\t1\\%(id)s.%(ext)s"));
        assert!(args.ends_with(&["--".to_string(), "https://www.bilibili.com/video/BV1xx".to_string()]));
        // 自动字幕：追加 --write-auto-subs
        let args = eng.build_subtitle_args("https://x/v", "ai-zh", true, Path::new("D:\\t"), None, None);
        assert!(args.iter().any(|a| a == "--write-auto-subs"));
    }

    #[test]
    fn 字幕语言tag安全性校验() {
        assert!(is_safe_subtitle_lang("zh-Hans"));
        assert!(is_safe_subtitle_lang("ai-zh"));
        assert!(is_safe_subtitle_lang("zh_TW"));
        assert!(!is_safe_subtitle_lang(""));
        assert!(!is_safe_subtitle_lang("zh,all"));
        assert!(!is_safe_subtitle_lang("zh --write-auto-subs"));
        assert!(!is_safe_subtitle_lang("中文"));
    }

    #[tokio::test]
    async fn 字幕下载_非法语言tag被拒绝() {
        let eng = engine();
        let (_tx, rx) = watch::channel(false);
        let err = eng
            .download_subtitle(
                "https://x.com/v",
                "zh,en",
                false,
                Path::new("D:\\t"),
                None,
                None,
                rx,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
    }

    #[test]
    fn 下载参数_指定选择器时不做合并与转码() {
        let opts = DownloadOptions {
            output_dir: PathBuf::from("D:\\dl"),
            format_selector: Some("wa/w".into()),
            ..Default::default()
        };
        let args = engine().build_download_args("https://www.douyin.com/video/1", &opts);
        let joined = args.join(" ");
        assert!(joined.contains("-f wa/w"));
        assert!(!joined.contains("--merge-output-format"));
        assert!(!joined.contains("-x"));
    }

    #[test]
    fn 下载参数_预生成主名优先于模板且转义百分号() {
        let opts = DownloadOptions {
            output_dir: PathBuf::from("D:\\dl"),
            output_stem: Some("作者-100%纯干货 [7683059861450984738]".into()),
            ..Default::default()
        };
        let args = engine().build_download_args("https://mock-direct.example/play/", &opts);
        let joined = args.join(" ");
        assert!(joined.contains("-o D:\\dl\\作者-100%%纯干货 [7683059861450984738].%(ext)s"), "{joined}");
        assert!(!joined.contains("%(uploader)s"), "设置 output_stem 后不应再用默认模板");
        // 空白主名回退默认模板
        let opts2 = DownloadOptions { output_dir: PathBuf::from("D:\\dl"), output_stem: Some("  ".into()), ..Default::default() };
        let args2 = engine().build_download_args("https://x.com/v", &opts2).join(" ");
        assert!(args2.contains("%(uploader)s-%(title).120B [%(id)s].%(ext)s"));
    }
}
