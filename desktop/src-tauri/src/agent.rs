//! 面向 AI Agent 的无头调用门面（CLI + MCP stdio 共用）。
//!
//! 职责：
//! - 复用桌面端同一份数据目录（`%LOCALAPPDATA%/OpenGrab` 或便携版 `data/`）、加密 Cookie、
//!   引擎（yt-dlp/FFmpeg/Deno）与本地语音识别组件（whisper.cpp + 模型）；
//! - 所有下载与文案提取任务均写入桌面端 `tasks.db`，在 GUI「历史」页与「最近一次提取」可见，
//!   且仅执行本次创建的单个任务，绝不抢占 GUI 队列中其他 pending 任务；
//! - 严守安全红线：不泄露 Cookie 明文或代理凭据，不开放任意 yt-dlp 参数，URL 必须经 http(s) 校验。

use crate::asr::manager::{AsrManager, AsrStatus};
use crate::db::{Db, Task, STATE_DONE, STATE_FAILED, STATE_RUNNING};
use crate::engine::app::AppEngine;
use crate::engine::progress::OutputEvent;
use crate::engine::ytdlp::{DownloadOptions, Engine, VideoFormat, VideoInfo, YtdlpEngine};
use crate::error::{AppError, ErrorCode};
use crate::naming::build_file_stem;
use crate::transcript::service::{TranscriptConfig, TranscriptService, TranscriptSink};
use crate::transcript::types::{NewLocalTranscriptTask, NewTranscriptTask, TranscriptEvent, LOCAL_SITE};
use crate::url::{self, Site};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::watch;

/// 正文返回上限（256 KB，防超大字幕撑爆 Agent 上下文；完整内容始终保存在 txt_path）
const MAX_INLINE_TEXT_BYTES: usize = 256 * 1024;

/// Agent 统一 JSON 响应外层信封
#[derive(Debug, Serialize)]
pub struct AgentEnvelope<T: Serialize> {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentErrorBody>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentErrorBody {
    pub code: String,
    pub message: String,
    pub action: String,
}

impl<T: Serialize> AgentEnvelope<T> {
    pub fn success(data: T) -> Self {
        Self { ok: true, data: Some(data), error: None }
    }

    pub fn failure(err: &AppError) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(AgentErrorBody {
                code: err.code.as_str().to_string(),
                message: err.message.clone(),
                action: user_action_for(err.code).to_string(),
            }),
        }
    }
}

/// 对应 `shared/error-codes.json` 的下一步动作提示
pub fn user_action_for(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Network => "请检查网络连接或代理设置后重试",
        ErrorCode::NeedLogin => "请在 OpenGrab 设置中配置该站点的 Cookie",
        ErrorCode::Forbidden => "请重新解析一次；仍失败请更新该站点 Cookie",
        ErrorCode::GeoRestricted => "请在 OpenGrab 设置中配置代理后重试",
        ErrorCode::Unsupported => "请确认链接来自受支持的视频站点",
        ErrorCode::Unavailable => "请确认链接是否正确或视频是否公开",
        ErrorCode::FormatUnavailable => "请改用最佳画质或重新解析可选清晰度",
        ErrorCode::EngineOutdated => "请在 OpenGrab 设置中一键更新引擎后重试",
        ErrorCode::EngineBroken => "请在 OpenGrab 设置中运行自检修复",
        ErrorCode::Disk => "请更换保存目录或检查文件与磁盘权限",
        ErrorCode::Canceled => "",
        ErrorCode::BrowserCookieUnavailable => "请关闭对应浏览器后重试，或导入 cookies.txt",
        ErrorCode::TranscriptUnavailable => "请确认视频包含清晰人声后重试",
        ErrorCode::AsrEngineBroken => "请在 OpenGrab 中安装或修复本地语音识别组件",
        ErrorCode::AsrModelMissing => "请在 OpenGrab 中下载本地语音识别模型后重试",
        ErrorCode::AsrFailed => "请重试；若反复失败请在设置中导出日志反馈",
        ErrorCode::Unknown => "请检查日志或重试",
    }
}

// ---------- 输出模型 ----------

#[derive(Debug, Serialize)]
pub struct AgentStatusOutput {
    pub data_dir: String,
    pub save_dir: String,
    pub ytdlp_ok: bool,
    pub ytdlp_version: Option<String>,
    pub ffmpeg_ok: bool,
    pub deno_ok: bool,
    pub asr: AsrStatus,
    pub cookies: CookieStatusSummary,
}

#[derive(Debug, Serialize)]
pub struct CookieStatusSummary {
    pub bilibili: bool,
    pub douyin: bool,
    pub youtube: bool,
}

#[derive(Debug, Serialize)]
pub struct AgentProbeFormat {
    pub format_id: String,
    pub ext: String,
    pub height: Option<u64>,
    pub fps: Option<f64>,
    pub filesize_approx: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct AgentProbeOutput {
    pub url: String,
    pub site: String,
    pub short_link_expanded: bool,
    pub id: String,
    pub title: String,
    pub uploader: Option<String>,
    pub duration: Option<f64>,
    pub is_playlist: bool,
    pub entry_count: usize,
    pub subtitle_langs: Vec<String>,
    pub auto_caption_langs: Vec<String>,
    pub formats: Vec<AgentProbeFormat>,
}

#[derive(Debug, Deserialize)]
pub struct AgentDownloadRequest {
    pub url: String,
    #[serde(default)]
    pub audio_only: bool,
    #[serde(default)]
    pub format_id: Option<String>,
    #[serde(default)]
    pub output_dir: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AgentDownloadOutput {
    pub task_id: String,
    pub url: String,
    pub site: String,
    pub title: String,
    pub uploader: Option<String>,
    pub audio_only: bool,
    pub output_path: String,
    pub file_size: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct AgentTranscriptRequest {
    /// 视频链接、抖音分享文本，或本机视频/音频文件绝对路径
    pub target: String,
    /// 显式按本地文件处理（省略时若 target 为已存在的本地文件则自动按本地处理）
    #[serde(default)]
    pub local: bool,
    /// 是否在 JSON 中内嵌文案正文（超过 256 KB 会截断并标记 text_truncated=true）
    #[serde(default)]
    pub include_text: bool,
}

#[derive(Debug, Serialize)]
pub struct AgentTranscriptOutput {
    pub task_id: String,
    pub site: String,
    pub title: Option<String>,
    pub source: String,
    pub txt_path: String,
    pub srt_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_truncated: Option<bool>,
}

// ---------- 运行时 ----------

/// 把进度/阶段日志路由到 stderr（绝不污染 stdout 的 JSON 帧）
pub struct StderrTranscriptSink;

impl TranscriptSink for StderrTranscriptSink {
    fn emit(&self, ev: TranscriptEvent) {
        match ev {
            TranscriptEvent::Stage { stage, .. } => eprintln!("[opengrab] stage={stage}"),
            TranscriptEvent::Progress { stage, percent: Some(p), .. } => {
                eprintln!("[opengrab] progress stage={stage} percent={p:.0}%");
            }
            _ => {}
        }
    }
}

pub struct AgentRuntime {
    data_dir: PathBuf,
    db: Arc<Db>,
    engine: Arc<AppEngine>,
    transcripts: Arc<TranscriptService<AppEngine, StderrTranscriptSink>>,
    ffmpeg_program: PathBuf,
}

impl AgentRuntime {
    /// 使用桌面端默认数据目录（或 `--data-dir` 指定目录）初始化运行时
    pub fn open(data_dir_override: Option<PathBuf>) -> Result<Self, AppError> {
        let data_dir = match data_dir_override {
            Some(d) => d,
            None => crate::app_data_dir()
                .ok_or_else(|| AppError::new(ErrorCode::Disk, "无法确定应用数据目录", "app_data_dir none"))?,
        };
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建应用数据目录", e.to_string()))?;

        let db = Arc::new(Db::open(&data_dir.join("tasks.db"))?);
        let locator = crate::engine::EngineLocator::resolve(
            &data_dir,
            db.get_setting("engine_program")?,
            db.get_setting("engine_prepend_args")?,
        )
        .unwrap_or_else(|_| crate::engine::EngineLocator {
            program: PathBuf::from("yt-dlp"),
            prepend_args: vec![],
            ffmpeg_dir: None,
            js_runtime: None,
        });

        let engine = Arc::new(AppEngine::new(YtdlpEngine::new(
            locator.program,
            locator.prepend_args,
            locator.ffmpeg_dir.clone(),
            locator.js_runtime,
        )));

        let proxy = db.get_setting("proxy")?.filter(|s| !s.is_empty());
        let asr = AsrManager::new(&data_dir, proxy);
        let ffmpeg_program = locator
            .ffmpeg_dir
            .as_ref()
            .map(|d| d.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }))
            .unwrap_or_else(|| PathBuf::from("ffmpeg"));

        Ok(Self::with_components(data_dir, db, engine, asr, ffmpeg_program, vec![]))
    }

    /// 测试构造：允许注入 mock 引擎、mock ffmpeg 与 mock ASR
    pub fn with_components(
        data_dir: PathBuf,
        db: Arc<Db>,
        engine: Arc<AppEngine>,
        asr: AsrManager,
        ffmpeg_program: PathBuf,
        ffmpeg_prepend_args: Vec<String>,
    ) -> Self {
        let transcripts = Arc::new(TranscriptService::new(
            engine.clone(),
            db.clone(),
            Arc::new(StderrTranscriptSink),
            asr,
            ffmpeg_program.clone(),
            ffmpeg_prepend_args,
            data_dir.clone(),
            Some(data_dir.clone()),
            TranscriptConfig::default(),
        ));
        Self { data_dir, db, engine, transcripts, ffmpeg_program }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    /// 1) 状态自检（只返回组件就绪状态与 Cookie 存在性，绝不返回 Cookie 明文）
    pub async fn status(&self) -> Result<AgentStatusOutput, AppError> {
        let program = self.engine.ytdlp().program();
        let prepend = self.engine.ytdlp().prepend_args();
        let mut ytdlp_ok = false;
        let mut ytdlp_version = None;
        if let Ok(out) = crate::engine::quiet_command(&program)
            .args(&prepend)
            .arg("--version")
            .output()
            .await
        {
            if out.status.success() {
                ytdlp_ok = true;
                ytdlp_version = Some(String::from_utf8_lossy(&out.stdout).trim().to_string());
            }
        }

        let ffmpeg = self.resolve_ffmpeg();
        let ffmpeg_ok = matches!(
            crate::engine::quiet_command(&ffmpeg).arg("-version").output().await,
            Ok(o) if o.status.success()
        );

        let deno_path = self.data_dir.join(crate::engine::ENGINE_DIR).join("deno.exe");
        let deno_ok = matches!(
            crate::engine::quiet_command(&deno_path).arg("--version").output().await,
            Ok(o) if o.status.success()
        );

        let asr = self.transcripts.component_status().await;
        let save_dir = self.default_save_dir()?.to_string_lossy().into_owned();
        let cookies = CookieStatusSummary {
            bilibili: crate::cookies::has_cookies(&self.data_dir, "bilibili"),
            douyin: crate::cookies::has_cookies(&self.data_dir, "douyin"),
            youtube: crate::cookies::has_cookies(&self.data_dir, "youtube"),
        };

        Ok(AgentStatusOutput {
            data_dir: self.data_dir.to_string_lossy().into_owned(),
            save_dir,
            ytdlp_ok,
            ytdlp_version,
            ffmpeg_ok,
            deno_ok,
            asr,
            cookies,
        })
    }

    /// 2) 解析视频链接或抖音分享文本
    pub async fn probe(&self, text: &str) -> Result<AgentProbeOutput, AppError> {
        let (url_str, site, expanded, info) = self.probe_internal(text).await?;
        Ok(build_probe_output(url_str, site, expanded, info))
    }

    /// 3) 下载视频或音频（写入桌面端 `tasks.db`，不干扰 GUI 队列中的其他任务）
    pub async fn download(&self, req: AgentDownloadRequest) -> Result<AgentDownloadOutput, AppError> {
        let (url_str, site, _expanded, info) = self.probe_internal(&req.url).await?;
        let site_str = site_key(site).to_string();

        let out_dir = match req.output_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => self.default_save_dir()?,
        };
        std::fs::create_dir_all(&out_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建保存目录", e.to_string()))?;

        let id = format!("cli-{}", now_ms());
        let task = Task {
            id: id.clone(),
            url: url_str.clone(),
            site: Some(site_str.clone()),
            title: Some(info.title.clone()),
            uploader: info.uploader.clone(),
            cover: info.thumbnail.clone(),
            format_id: if req.audio_only { None } else { req.format_id.clone() },
            audio_only: req.audio_only,
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            output_path: None,
            state: STATE_RUNNING.into(),
            progress: 0.0,
            total_bytes: None,
            engine: Some("yt-dlp".into()),
            error_code: None,
            error_msg: None,
            created_at: now_ms(),
            finished_at: None,
        };
        self.db.insert_task(&task)?;

        let proxy = self.db.get_setting("proxy")?.filter(|s| !s.is_empty());
        let limit_rate = self.db.get_setting("limit_rate")?.filter(|s| !s.is_empty());
        let audio_format = self
            .db
            .get_setting("audio_format")?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "m4a".into());

        let temp_cookie = self.prepare_cookie(site).await?;
        let output_stem = if site == Site::Douyin {
            Some(build_file_stem(info.uploader.as_deref(), &info.title, &info.id))
        } else {
            None
        };

        let opts = DownloadOptions {
            format_id: if req.audio_only { None } else { req.format_id },
            format_selector: None,
            audio_only: req.audio_only,
            audio_format: Some(audio_format),
            output_dir: out_dir,
            cookies_file: temp_cookie.clone(),
            proxy,
            limit_rate,
            output_stem,
        };

        let (_tx, cancel) = watch::channel(false);
        let on_event = |ev: OutputEvent| match ev {
            OutputEvent::Progress { task_progress: p } => {
                if let (Some(d), Some(t)) = (p.downloaded_bytes, p.total_bytes.or(p.total_bytes_estimate)) {
                    if t > 0 {
                        eprintln!("[opengrab] download {:.0}%", (d as f64 / t as f64) * 100.0);
                    }
                }
            }
            OutputEvent::Merging => eprintln!("[opengrab] merging"),
            _ => {}
        };

        let dl_res = self.engine.download(&url_str, &opts, &on_event, cancel).await;
        if let Some(tmp) = temp_cookie {
            crate::cookies::cleanup_temp_cookies(&tmp);
        }

        match dl_res {
            Ok(path) => {
                let path_str = path.to_string_lossy().into_owned();
                let size = std::fs::metadata(&path).ok().map(|m| m.len());
                self.db.set_task_output(&id, &path_str).ok();
                self.db.update_task_progress(&id, 100.0, size.map(|s| s as i64)).ok();
                self.db.update_task_state(&id, STATE_DONE, true).ok();
                Ok(AgentDownloadOutput {
                    task_id: id,
                    url: url_str,
                    site: site_str,
                    title: info.title,
                    uploader: info.uploader,
                    audio_only: req.audio_only,
                    output_path: path_str,
                    file_size: size,
                })
            }
            Err(e) => {
                self.db.set_task_error(&id, e.code.as_str(), &e.message).ok();
                self.db.update_task_state(&id, STATE_FAILED, true).ok();
                Err(e)
            }
        }
    }

    /// 4) 提取在线链接或本地视频的字幕/文案（写入桌面端 `tasks.db` 的 `transcript_tasks` 表）
    pub async fn transcript(&self, req: AgentTranscriptRequest) -> Result<AgentTranscriptOutput, AppError> {
        let target = req.target.trim();
        if target.is_empty() {
            return Err(AppError::new(
                ErrorCode::Unsupported,
                "请提供视频链接或本地视频文件路径",
                "empty transcript target",
            ));
        }

        let treat_as_local = req.local || is_existing_local_file(target);
        let task_id = if treat_as_local {
            self.transcripts.create_local_task(NewLocalTranscriptTask {
                file_path: target.to_string(),
            })?
        } else {
            let (url_str, site, _expanded, info) = self.probe_internal(target).await?;
            self.transcripts.create_task(NewTranscriptTask {
                url: url_str,
                site: site_key(site).to_string(),
                title: Some(info.title),
                uploader: info.uploader,
                duration: info.duration,
            })?
        };

        let final_task = self.transcripts.clone().run_single_task(task_id).await?;
        if final_task.state != STATE_DONE {
            let code = final_task
                .error_code
                .as_deref()
                .and_then(parse_error_code)
                .unwrap_or(ErrorCode::Unknown);
            let msg = final_task.error_msg.unwrap_or_else(|| "文案提取失败".into());
            return Err(AppError::new(code, msg, "transcript task did not complete"));
        }

        let txt_path = final_task
            .txt_path
            .ok_or_else(|| AppError::new(ErrorCode::Unknown, "未产出文案文件路径", "txt_path missing"))?;
        let srt_path = final_task
            .srt_path
            .ok_or_else(|| AppError::new(ErrorCode::Unknown, "未产出字幕文件路径", "srt_path missing"))?;

        let (text, text_truncated) = if req.include_text {
            let content = std::fs::read_to_string(&txt_path)
                .map_err(|e| AppError::new(ErrorCode::Disk, "读取文案文件失败", e.to_string()))?;
            let (snippet, truncated) = truncate_utf8(&content, MAX_INLINE_TEXT_BYTES);
            (Some(snippet), Some(truncated))
        } else {
            (None, None)
        };

        Ok(AgentTranscriptOutput {
            task_id: final_task.id,
            site: final_task.site.unwrap_or_else(|| LOCAL_SITE.to_string()),
            title: final_task.title,
            source: final_task.source.unwrap_or_else(|| "speech_recognition".to_string()),
            txt_path,
            srt_path,
            text,
            text_truncated,
        })
    }

    async fn probe_internal(&self, text: &str) -> Result<(String, Site, bool, VideoInfo), AppError> {
        let (mut url_str, mut site) = url::parse_first(text)?;
        let mut expanded = false;
        if url::needs_short_link_expansion(&url_str) {
            let final_url = url::expand_short_link(&url_str).await?;
            if final_url != url_str {
                expanded = true;
            }
            url_str = url::normalize(&final_url);
            site = url::site_of(&url_str);
        }
        let proxy = self.db.get_setting("proxy")?.filter(|s| !s.is_empty());
        let temp_cookie = self.prepare_cookie(site).await?;
        let res = self.engine.probe(&url_str, temp_cookie.as_deref(), proxy.as_deref()).await;
        if let Some(tmp) = temp_cookie {
            crate::cookies::cleanup_temp_cookies(&tmp);
        }
        let info = res?;
        Ok((url_str, site, expanded, info))
    }

    async fn prepare_cookie(&self, site: Site) -> Result<Option<PathBuf>, AppError> {
        let key = site_key(site);
        if key == "other" {
            return Ok(None);
        }
        if site == Site::Douyin && !crate::cookies::has_cookies(&self.data_dir, key) {
            if let Ok(netscape) = crate::cookies::fetch_douyin_guest_netscape().await {
                let _ = crate::cookies::store_cookies(&self.data_dir, key, &netscape);
            }
        }
        if crate::cookies::has_cookies(&self.data_dir, key) {
            match crate::cookies::temp_decrypt(&self.data_dir, key) {
                Ok(p) => return Ok(Some(p)),
                Err(e) => eprintln!("[opengrab] Cookie 临时解密失败（继续无 Cookie 请求）: {}", e.message),
            }
        }
        Ok(None)
    }

    fn resolve_ffmpeg(&self) -> PathBuf {
        let bundled = self
            .data_dir
            .join(crate::engine::ENGINE_DIR)
            .join("ffmpeg")
            .join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
        if bundled.is_file() {
            bundled
        } else {
            self.ffmpeg_program.clone()
        }
    }

    fn default_save_dir(&self) -> Result<PathBuf, AppError> {
        self.db
            .get_setting("save_dir")?
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::download_dir)
            .ok_or_else(|| AppError::new(ErrorCode::Disk, "未设置保存目录", "save_dir empty"))
    }
}

fn site_key(site: Site) -> &'static str {
    match site {
        Site::Bilibili => "bilibili",
        Site::Douyin => "douyin",
        Site::Youtube => "youtube",
        Site::Other => "other",
    }
}

fn is_existing_local_file(target: &str) -> bool {
    if target.starts_with("http://") || target.starts_with("https://") {
        return false;
    }
    Path::new(target).is_file()
}

fn build_probe_output(url: String, site: Site, short_link_expanded: bool, info: VideoInfo) -> AgentProbeOutput {
    let mut subtitle_langs: Vec<String> = info.subtitles.keys().cloned().collect();
    subtitle_langs.sort();
    let mut auto_caption_langs: Vec<String> = info.automatic_captions.keys().cloned().collect();
    auto_caption_langs.sort();

    let formats = info
        .formats
        .into_iter()
        .filter(|f: &VideoFormat| !f.vcodec.as_deref().unwrap_or("").starts_with("none"))
        .take(15)
        .map(|f| AgentProbeFormat {
            format_id: f.format_id,
            ext: f.ext,
            height: f.height,
            fps: f.fps,
            filesize_approx: f.filesize_approx.or(f.filesize),
        })
        .collect();

    AgentProbeOutput {
        url,
        site: site_key(site).to_string(),
        short_link_expanded,
        id: info.id,
        title: info.title,
        uploader: info.uploader,
        duration: info.duration,
        is_playlist: info.is_playlist,
        entry_count: info.entries.len(),
        subtitle_langs,
        auto_caption_langs,
        formats,
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        if idx + ch.len_utf8() > max_bytes {
            break;
        }
        end = idx + ch.len_utf8();
    }
    (s[..end].to_string(), true)
}

fn parse_error_code(code: &str) -> Option<ErrorCode> {
    Some(match code {
        "NETWORK" => ErrorCode::Network,
        "NEED_LOGIN" => ErrorCode::NeedLogin,
        "FORBIDDEN" => ErrorCode::Forbidden,
        "GEO_RESTRICTED" => ErrorCode::GeoRestricted,
        "UNSUPPORTED" => ErrorCode::Unsupported,
        "UNAVAILABLE" => ErrorCode::Unavailable,
        "FORMAT_UNAVAILABLE" => ErrorCode::FormatUnavailable,
        "ENGINE_OUTDATED" => ErrorCode::EngineOutdated,
        "ENGINE_BROKEN" => ErrorCode::EngineBroken,
        "DISK" => ErrorCode::Disk,
        "CANCELED" => ErrorCode::Canceled,
        "BROWSER_COOKIE_UNAVAILABLE" => ErrorCode::BrowserCookieUnavailable,
        "TRANSCRIPT_UNAVAILABLE" => ErrorCode::TranscriptUnavailable,
        "ASR_ENGINE_BROKEN" => ErrorCode::AsrEngineBroken,
        "ASR_MODEL_MISSING" => ErrorCode::AsrModelMissing,
        "ASR_FAILED" => ErrorCode::AsrFailed,
        "UNKNOWN" => ErrorCode::Unknown,
        _ => return None,
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 统一信封序列化_成功与失败契约() {
        let ok = serde_json::to_value(AgentEnvelope::success(serde_json::json!({"x": 1}))).unwrap();
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["data"]["x"], 1);
        assert!(ok.get("error").is_none());

        let err = AppError::new(ErrorCode::NeedLogin, "需要登录", "secret raw cookie=abc");
        let fail = serde_json::to_value(AgentEnvelope::<()>::failure(&err)).unwrap();
        assert_eq!(fail["ok"], false);
        assert_eq!(fail["error"]["code"], "NEED_LOGIN");
        assert_eq!(fail["error"]["message"], "需要登录");
        assert!(fail["error"]["action"].as_str().unwrap().contains("Cookie"));
        // 原始报错不得泄露到 JSON 输出
        assert!(!fail.to_string().contains("secret raw"));
    }

    #[test]
    fn utf8安全截断_不切断多字节中文() {
        let s = "你好世界"; // 12 bytes
        let (out, trunc) = truncate_utf8(s, 7);
        assert_eq!(out, "你好");
        assert!(trunc);
        let (out2, trunc2) = truncate_utf8(s, 12);
        assert_eq!(out2, "你好世界");
        assert!(!trunc2);
    }

    #[test]
    fn 本地文件识别_http链接不误判为本地() {
        assert!(!is_existing_local_file("https://example.com/a.mp4"));
        assert!(!is_existing_local_file("http://127.0.0.1/a.mp4"));
        assert!(!is_existing_local_file("C:\\definitely-missing-opengrab-test.mp4"));
    }
}
