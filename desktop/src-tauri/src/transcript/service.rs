//! TranscriptService（v1.1 提取文案 §十四）：平台字幕优先、失败自动降级本地 ASR，
//! 统一产出 TXT + SRT。
//!
//! 状态流转：
//!   pending → running → done | failed | canceled（不做暂停/恢复，取消后重新提取）
//! 并发（§十六）：ASR 全流程（音频下载 → 转 WAV → 识别）最大并发 = 1，排队执行；
//! 平台字幕路径不占用 ASR 信号量。
//! 临时资源（§九/§十七）：`app_data/temp/transcript/<id>/` 下的音频/WAV/中间字幕
//! 在成功、失败、取消、异常退出时都尽力清理；最终 TXT/SRT 保存在默认下载目录。

use crate::asr::manager::AsrManager;
use crate::asr::whisper::{TranscribeOptions, WhisperCli};
use crate::db::{Db, STATE_CANCELED, STATE_DONE, STATE_FAILED, STATE_PENDING, STATE_RUNNING};
use crate::engine::progress::OutputEvent;
use crate::engine::ytdlp::{DownloadOptions, Engine, VideoInfo};
use crate::error::{AppError, ErrorCode};
use crate::scheduler::Throttle;
use crate::naming::{build_file_stem, build_local_file_stem, unique_pair};
use crate::transcript::subtitle::select_subtitle;
use crate::transcript::text::srt_to_txt;
use crate::transcript::types::{
    NewLocalTranscriptTask, NewTranscriptTask, TranscriptEvent, TranscriptSource, TranscriptStage,
    TranscriptTask, LOCAL_SITE,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Semaphore};

/// 事件出口（生产桥接 Tauri 事件，测试收集断言）
pub trait TranscriptSink: Send + Sync + 'static {
    fn emit(&self, ev: TranscriptEvent);
}

#[derive(Debug, Clone)]
pub struct TranscriptConfig {
    /// 识别线程数（默认 min(可用核数, 8)）
    pub transcribe_threads: u32,
}

impl Default for TranscriptConfig {
    fn default() -> Self {
        Self { transcribe_threads: TranscribeOptions::default_threads() }
    }
}

struct TranscriptOutcome {
    txt_path: PathBuf,
    srt_path: PathBuf,
    source: TranscriptSource,
}

/// 站点 → Cookie 存储键（与下载调度器同一套映射）
fn cookie_site_key(site: Option<&str>) -> Option<&'static str> {
    match site {
        Some("bilibili") => Some("bilibili"),
        Some("douyin") => Some("douyin"),
        Some("youtube") => Some("youtube"),
        _ => None,
    }
}

pub struct TranscriptService<E: Engine + Send + Sync + 'static, S: TranscriptSink + 'static> {
    engine: Arc<E>,
    db: Arc<Db>,
    sink: Arc<S>,
    asr: AsrManager,
    /// ffmpeg 可执行（`<dir>/ffmpeg.exe` 或 PATH 上的 ffmpeg）与其前置参数（测试用）
    ffmpeg_program: PathBuf,
    ffmpeg_prepend_args: Vec<String>,
    /// 应用数据目录（临时文件根）
    data_dir: PathBuf,
    /// Cookie 根目录（None 则不启用 Cookie）
    cookies_root: Option<PathBuf>,
    config: TranscriptConfig,
    /// ASR 并发信号量（固定 1，§十六）
    asr_sem: Arc<Semaphore>,
    controls: Mutex<HashMap<String, watch::Sender<bool>>>,
    spawned: Mutex<HashSet<String>>,
    pump_notify: Arc<tokio::sync::Notify>,
    pump_started: AtomicBool,
    seq: AtomicU64,
}

impl<E: Engine + Send + Sync + 'static, S: TranscriptSink + 'static> TranscriptService<E, S> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        engine: Arc<E>,
        db: Arc<Db>,
        sink: Arc<S>,
        asr: AsrManager,
        ffmpeg_program: PathBuf,
        ffmpeg_prepend_args: Vec<String>,
        data_dir: PathBuf,
        cookies_root: Option<PathBuf>,
        config: TranscriptConfig,
    ) -> Self {
        Self {
            engine,
            db,
            sink,
            asr,
            ffmpeg_program,
            ffmpeg_prepend_args,
            data_dir,
            cookies_root,
            config,
            asr_sem: Arc::new(Semaphore::new(1)),
            controls: Mutex::new(HashMap::new()),
            spawned: Mutex::new(HashSet::new()),
            pump_notify: Arc::new(tokio::sync::Notify::new()),
            pump_started: AtomicBool::new(false),
            seq: AtomicU64::new(1),
        }
    }

    pub fn create_task(&self, new: NewTranscriptTask) -> Result<String, AppError> {
        crate::url::ensure_http_s(&new.url)?;
        let id = format!("tr{}-{}", now_ms(), self.seq.fetch_add(1, Ordering::Relaxed));
        let task = TranscriptTask {
            id: id.clone(),
            url: new.url,
            site: Some(new.site),
            title: new.title,
            uploader: new.uploader,
            duration: new.duration,
            state: STATE_PENDING.into(),
            stage: None,
            source: None,
            txt_path: None,
            srt_path: None,
            error_code: None,
            error_msg: None,
            created_at: now_ms(),
            finished_at: None,
        };
        self.db.insert_transcript_task(&task)?;
        self.emit_state(&id, STATE_PENDING, None, None, None, None, None, None);
        self.wake();
        Ok(id)
    }

    /// 创建本地视频文案提取任务（跳过平台字幕探测与音频下载，直接本地转码 + 语音识别）
    pub fn create_local_task(&self, new: NewLocalTranscriptTask) -> Result<String, AppError> {
        let trimmed = new.file_path.trim();
        let path = PathBuf::from(trimmed);
        if trimmed.is_empty() || !path.is_file() {
            return Err(AppError::new(
                ErrorCode::Disk,
                "所选视频文件不存在或无法访问",
                format!("local file not found: {trimmed}"),
            ));
        }
        let stem = build_local_file_stem(&path);
        let id = format!("tr{}-{}", now_ms(), self.seq.fetch_add(1, Ordering::Relaxed));
        let task = TranscriptTask {
            id: id.clone(),
            url: trimmed.to_string(),
            site: Some(LOCAL_SITE.into()),
            title: Some(stem),
            uploader: None,
            duration: None,
            state: STATE_PENDING.into(),
            stage: None,
            source: None,
            txt_path: None,
            srt_path: None,
            error_code: None,
            error_msg: None,
            created_at: now_ms(),
            finished_at: None,
        };
        self.db.insert_transcript_task(&task)?;
        self.emit_state(&id, STATE_PENDING, None, None, None, None, None, None);
        self.wake();
        Ok(id)
    }

    /// 最近任务（界面恢复用）
    pub fn list_recent(&self, limit: usize) -> Result<Vec<TranscriptTask>, AppError> {
        self.db.list_transcript_tasks(limit)
    }

    /// 启动常驻调度循环（幂等，同 Scheduler.kick）
    pub async fn kick(self: Arc<Self>) {
        if self.pump_started.swap(true, Ordering::SeqCst) {
            self.wake();
            return;
        }
        loop {
            self.clone().pump_once();
            self.pump_notify.notified().await;
        }
    }

    pub fn wake(&self) {
        self.pump_notify.notify_one();
    }

    /// 同步执行单个指定文案任务（CLI / MCP 无头调用用）：
    /// 不扫描数据库里其他 pending 任务，避免与桌面 GUI 正在排队的任务互相抢占。
    pub async fn run_single_task(self: Arc<Self>, id: String) -> Result<TranscriptTask, AppError> {
        {
            let mut spawned = self.spawned.lock().unwrap();
            if !spawned.insert(id.clone()) {
                return Err(AppError::new(
                    ErrorCode::Unknown,
                    "该文案任务已在执行中",
                    format!("duplicate run_single_task: {id}"),
                ));
            }
        }
        self.clone().run_task(id.clone()).await;
        self.db
            .get_transcript_task(&id)?
            .ok_or_else(|| AppError::new(ErrorCode::Unknown, "文案任务记录丢失", format!("missing task: {id}")))
    }

    fn pump_once(self: Arc<Self>) {
        let pending: Vec<String> = {
            let spawned = self.spawned.lock().unwrap();
            self.db
                .list_pending_transcript_tasks()
                .unwrap_or_default()
                .into_iter()
                .filter(|t| !spawned.contains(&t.id))
                .map(|t| t.id)
                .collect()
        };
        for id in pending {
            self.spawned.lock().unwrap().insert(id.clone());
            tokio::spawn(self.clone().run_task(id));
        }
    }

    async fn run_task(self: Arc<Self>, id: String) {
        let task = match self.db.get_transcript_task(&id) {
            Ok(Some(t)) => t,
            _ => {
                self.spawned.lock().unwrap().remove(&id);
                return;
            }
        };
        if task.state != STATE_PENDING {
            self.spawned.lock().unwrap().remove(&id);
            return;
        }
        self.db.update_transcript_state(&id, STATE_RUNNING, None, false).ok();
        log::info!("文案任务 {id} 开始 url={}", task.url);

        let (tx, rx) = watch::channel(false);
        self.controls.lock().unwrap().insert(id.clone(), tx);

        let temp_dir = self.data_dir.join("temp").join("transcript").join(&id);
        let _ = std::fs::remove_dir_all(&temp_dir); // 上次异常残留
        if let Err(e) = std::fs::create_dir_all(&temp_dir) {
            let err = AppError::new(ErrorCode::Disk, "无法创建临时目录", e.to_string());
            self.finish_failed(&id, &err);
            self.controls.lock().unwrap().remove(&id);
            self.spawned.lock().unwrap().remove(&id);
            self.wake();
            return;
        }

        let result = self.clone().execute(&id, &task, &temp_dir, rx).await;

        // 临时资源清理：成功/失败/取消都执行；最终 TXT/SRT 在保存目录，不在此目录（§九）
        if let Err(e) = std::fs::remove_dir_all(&temp_dir) {
            log::warn!("文案任务 {id} 临时目录清理失败（不阻塞）: {e}");
        }
        self.controls.lock().unwrap().remove(&id);
        self.spawned.lock().unwrap().remove(&id);

        match result {
            Ok(outcome) => {
                let (txt, srt) = (outcome.txt_path.to_string_lossy().into_owned(), outcome.srt_path.to_string_lossy().into_owned());
                self.db.update_transcript_result(&id, outcome.source.as_str(), &txt, &srt).ok();
                self.db.update_transcript_state(&id, STATE_DONE, Some(TranscriptStage::Completed.as_str()), true).ok();
                self.emit_state(
                    &id,
                    STATE_DONE,
                    Some(TranscriptStage::Completed.as_str()),
                    Some(outcome.source.as_str()),
                    Some(&txt),
                    Some(&srt),
                    None,
                    None,
                );
                log::info!("文案任务 {id} 完成（来源 {}）：{}", outcome.source.as_str(), txt);
            }
            Err(e) if e.code == ErrorCode::Canceled => {
                self.db.update_transcript_state(&id, STATE_CANCELED, Some(TranscriptStage::Canceled.as_str()), true).ok();
                self.emit_state(&id, STATE_CANCELED, Some(TranscriptStage::Canceled.as_str()), None, None, None, None, None);
                log::info!("文案任务 {id} 已取消（临时文件已清理）");
            }
            Err(e) => self.finish_failed(&id, &e),
        }
        self.wake();
    }

    fn finish_failed(&self, id: &str, e: &AppError) {
        log::error!("文案任务 {id} 失败 code={} msg={} raw={}", e.code, e.message, e.raw);
        self.db.set_transcript_error(id, e.code.as_str(), &e.message).ok();
        self.db.update_transcript_state(id, STATE_FAILED, Some(TranscriptStage::Failed.as_str()), true).ok();
        self.emit_state(
            id,
            STATE_FAILED,
            Some(TranscriptStage::Failed.as_str()),
            None,
            None,
            None,
            Some(e.code.as_str()),
            Some(&e.message),
        );
    }

    /// ASR 组件状态（前端在用户点击「提取文案」前查询，缺组件时先引导安装）
    pub async fn component_status(&self) -> crate::asr::manager::AsrStatus {
        self.asr.status().await
    }

    /// 安装/修复 ASR 组件（whisper.cpp + 模型；强制 SHA2-256 校验）
    pub async fn install_components(&self) -> Result<crate::asr::manager::AsrStatus, AppError> {
        self.asr.install().await
    }

    /// 用户取消：运行中终止子进程；排队中直接置取消；已终态一律不覆盖
    /// （实机 bug：卡住界面上的「取消」会把已完成的记录改写成 canceled）
    pub async fn cancel_task(&self, id: &str) -> Result<(), AppError> {
        if let Some(t) = self.db.get_transcript_task(id)? {
            if matches!(t.state.as_str(), STATE_DONE | STATE_FAILED | STATE_CANCELED) {
                return Ok(());
            }
        }
        let running = {
            let controls = self.controls.lock().unwrap();
            match controls.get(id) {
                Some(tx) => {
                    tx.send(true).ok();
                    true
                }
                None => false,
            }
        };
        if running {
            return Ok(());
        }
        self.db.update_transcript_state(id, STATE_CANCELED, Some(TranscriptStage::Canceled.as_str()), true)?;
        self.emit_state(id, STATE_CANCELED, Some(TranscriptStage::Canceled.as_str()), None, None, None, None, None);
        Ok(())
    }

    /// 执行主流程：本地视频走直连 ASR；在线链接由本函数统一管理 Cookie 生命周期（用后即删）
    async fn execute(
        self: Arc<Self>,
        id: &str,
        task: &TranscriptTask,
        temp_dir: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<TranscriptOutcome, AppError> {
        if task.site.as_deref() == Some(LOCAL_SITE) {
            return self.execute_local(id, task, temp_dir, cancel).await;
        }
        let mut temp_cookie: Option<PathBuf> = None;
        if let Some(site) = cookie_site_key(task.site.as_deref()) {
            if let Some(root) = &self.cookies_root {
                if crate::cookies::has_cookies(root, site) {
                    match crate::cookies::temp_decrypt(root, site) {
                        Ok(p) => temp_cookie = Some(p),
                        Err(e) => log::warn!("Cookie 临时解密失败（继续无 Cookie 请求）: {}", e.message),
                    }
                }
            }
        }
        let result = self.clone().execute_with_cookie(id, task, temp_dir, temp_cookie.as_deref(), cancel).await;
        if let Some(tmp) = temp_cookie.take() {
            crate::cookies::cleanup_temp_cookies(&tmp);
        }
        result
    }

    /// 本地视频提取流程：校验文件 → 占 ASR 信号量 → FFmpeg 抽 16kHz WAV → whisper.cpp 识别 → 保存 TXT/SRT
    async fn execute_local(
        self: Arc<Self>,
        id: &str,
        task: &TranscriptTask,
        temp_dir: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<TranscriptOutcome, AppError> {
        let local_path = PathBuf::from(&task.url);
        if !local_path.is_file() {
            return Err(AppError::new(
                ErrorCode::Disk,
                "所选视频文件不存在或已被移动",
                format!("local file missing: {}", local_path.display()),
            ));
        }

        // ASR 全流程并发固定为 1（排队执行，支持取消）
        let mut cancel_wait = cancel.clone();
        let permit = tokio::select! {
            p = self.asr_sem.clone().acquire_owned() => {
                p.map_err(|e| AppError::new(ErrorCode::Unknown, "识别排队异常", e.to_string()))?
            }
            _ = wait_cancel(&mut cancel_wait) => return Err(AppError::canceled()),
        };
        // 组件就绪兜底检查（正常路径由前端先引导安装；缺失时给出可处理错误码）
        self.asr.ensure_ready().await?;

        // 1) FFmpeg 直接从本地视频抽取 16kHz 单声道 PCM WAV
        self.set_stage(id, TranscriptStage::PreparingAudio);
        let wav = temp_dir.join("asr.wav");
        self.convert_to_wav(&local_path, &wav, cancel.clone()).await?;

        // 2) whisper.cpp 识别
        self.set_stage(id, TranscriptStage::Transcribing);
        let srt_src = self.run_whisper(id, &wav, temp_dir, cancel).await?;
        drop(permit);

        // 3) 保存 TXT + SRT 到默认保存目录
        self.set_stage(id, TranscriptStage::Saving);
        let stem = build_local_file_stem(&local_path);
        self.save_srt_with_stem(id, &stem, &srt_src, TranscriptSource::SpeechRecognition)
    }

    /// 调用 whisper.cpp 识别 WAV 并推送进度事件（在线降级与本地视频共用）
    async fn run_whisper(
        &self,
        id: &str,
        wav: &Path,
        temp_dir: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<PathBuf, AppError> {
        let cli = WhisperCli::with_prepend(
            self.asr.cli_path(),
            self.asr.model_path(),
            self.asr.cli_prepend_args().to_vec(),
        );
        let mut opts = TranscribeOptions::for_chinese(temp_dir.join("asr"));
        opts.threads = self.config.transcribe_threads;
        let sink = self.sink.clone();
        let tid = id.to_string();
        let throttle = Arc::new(Mutex::new(Throttle::new()));
        let on_progress = move |p: f64| {
            if throttle.lock().unwrap().should_emit(Some(p)) {
                sink.emit(TranscriptEvent::Progress {
                    id: tid.clone(),
                    stage: TranscriptStage::Transcribing.as_str().into(),
                    percent: Some(p),
                    downloaded: None,
                    total: None,
                });
            }
        };
        cli.transcribe(wav, &opts, &on_progress, cancel).await
    }

    async fn execute_with_cookie(
        self: Arc<Self>,
        id: &str,
        task: &TranscriptTask,
        temp_dir: &Path,
        cookie: Option<&Path>,
        cancel: watch::Receiver<bool>,
    ) -> Result<TranscriptOutcome, AppError> {
        self.set_stage(id, TranscriptStage::CheckingSubtitle);
        let proxy = self.db.get_setting("proxy").ok().flatten().filter(|s| !s.is_empty());
        // 一次 probe 完成：元数据（标题/作者/时长）+ 字幕轨判断（§六：不额外启动子进程）
        let info = self.engine.probe(&task.url, cookie, proxy.as_deref()).await?;

        // —— 平台字幕路径（不占用 ASR 信号量）——
        if let Some(sel) = select_subtitle(&info.subtitles, &info.automatic_captions) {
            log::info!(
                "文案任务 {id} 发现平台字幕 lang={} automatic={}",
                sel.lang,
                sel.automatic
            );
            self.set_stage(id, TranscriptStage::DownloadingSubtitle);
            let sub_dir = temp_dir.join("subtitle");
            match self
                .engine
                .download_subtitle(&task.url, &sel.lang, sel.automatic, &sub_dir, cookie, proxy.as_deref(), cancel.clone())
                .await
            {
                Ok(srt_src) => {
                    self.set_stage(id, TranscriptStage::Saving);
                    match self.save_from_srt(id, &info, &srt_src, TranscriptSource::PlatformSubtitle) {
                        Ok(outcome) => return Ok(outcome),
                        // 字幕为空（无有效文本）时同样降级 ASR（§六：平台字幕失败不终止任务）
                        Err(e) if e.code == ErrorCode::TranscriptUnavailable => {
                            log::warn!("文案任务 {id} 平台字幕为空，降级语音识别");
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(e) if e.code == ErrorCode::Canceled => return Err(e),
                Err(e) => {
                    // 平台字幕下载失败 → 自动降级 ASR，不终止任务（§六）
                    log::warn!("文案任务 {id} 平台字幕获取失败（降级语音识别）: {}", e.message);
                }
            }
        } else {
            log::info!("文案任务 {id} 未发现可用中文字幕轨，进入本地语音识别");
        }

        // —— ASR 路径：全程占用信号量（最大并发 1，排队执行）——
        let mut cancel_wait = cancel.clone();
        let permit = tokio::select! {
            p = self.asr_sem.clone().acquire_owned() => {
                p.map_err(|e| AppError::new(ErrorCode::Unknown, "识别排队异常", e.to_string()))?
            }
            _ = wait_cancel(&mut cancel_wait) => return Err(AppError::canceled()),
        };
        // 组件就绪兜底检查（正常路径由前端先引导安装；这里给出可处理错误码）
        self.asr.ensure_ready().await?;

        // 1) 下载最低成本音频（抖音无纯音频流 → 退化为最小合流；B 站取纯音频）
        self.set_stage(id, TranscriptStage::DownloadingAudio);
        let audio_dir = temp_dir.join("audio");
        std::fs::create_dir_all(&audio_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建音频临时目录", e.to_string()))?;
        let sink = self.sink.clone();
        let tid = id.to_string();
        let throttle = Arc::new(Mutex::new(Throttle::new()));
        let on_event = move |ev: OutputEvent| {
            if let OutputEvent::Progress { task_progress: p } = ev {
                let percent = match (p.downloaded_bytes, p.total_bytes.or(p.total_bytes_estimate)) {
                    (Some(d), Some(t)) if t > 0 => Some((d as f64 / t as f64) * 100.0),
                    _ => None,
                };
                if throttle.lock().unwrap().should_emit(percent) {
                    sink.emit(TranscriptEvent::Progress {
                        id: tid.clone(),
                        stage: TranscriptStage::DownloadingAudio.as_str().into(),
                        percent,
                        downloaded: p.downloaded_bytes,
                        total: p.total_bytes.or(p.total_bytes_estimate),
                    });
                }
            }
        };
        let dl_opts = DownloadOptions {
            format_selector: Some("wa/w".into()),
            output_dir: audio_dir,
            cookies_file: cookie.map(Path::to_path_buf),
            proxy: proxy.clone(),
            ..Default::default()
        };
        let audio_path = self.engine.download(&task.url, &dl_opts, &on_event, cancel.clone()).await?;

        // 2) 转 16kHz 单声道 PCM WAV（FFmpeg）
        self.set_stage(id, TranscriptStage::PreparingAudio);
        let wav = temp_dir.join("asr.wav");
        self.convert_to_wav(&audio_path, &wav, cancel.clone()).await?;

        // 3) whisper.cpp 识别（进度映射为界面百分比）
        self.set_stage(id, TranscriptStage::Transcribing);
        let srt_src = self.run_whisper(id, &wav, temp_dir, cancel).await?;
        drop(permit); // 识别完成即释放（保存文件不占识别额度）

        // 4) 保存 TXT + SRT
        self.set_stage(id, TranscriptStage::Saving);
        self.save_from_srt(id, &info, &srt_src, TranscriptSource::SpeechRecognition)
    }

    /// SRT → 保存目录的 TXT + SRT（最终文件；TXT 由 SRT 内容清洗生成，§七）
    fn save_from_srt(
        &self,
        id: &str,
        info: &VideoInfo,
        srt_src: &Path,
        source: TranscriptSource,
    ) -> Result<TranscriptOutcome, AppError> {
        let stem = build_file_stem(info.uploader.as_deref(), &info.title, &info.id);
        self.save_srt_with_stem(id, &stem, srt_src, source)
    }

    fn save_srt_with_stem(
        &self,
        id: &str,
        stem: &str,
        srt_src: &Path,
        source: TranscriptSource,
    ) -> Result<TranscriptOutcome, AppError> {
        let raw = std::fs::read(srt_src)
            .map_err(|e| AppError::new(ErrorCode::Disk, "字幕文件读取失败", e.to_string()))?;
        let srt_text = String::from_utf8_lossy(&raw).into_owned();
        let txt = srt_to_txt(&srt_text);
        if txt.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::TranscriptUnavailable,
                "未能提取到文案，请确认视频包含清晰人声后重试",
                format!("empty transcript from {}", srt_src.display()),
            ));
        }
        let dir = self.output_dir()?;
        let (txt_path, srt_path) = unique_pair(&dir, stem);
        std::fs::write(&txt_path, txt.as_bytes())
            .map_err(|e| AppError::new(ErrorCode::Disk, "文案 TXT 保存失败", e.to_string()))?;
        std::fs::write(&srt_path, srt_text.as_bytes())
            .map_err(|e| AppError::new(ErrorCode::Disk, "字幕 SRT 保存失败", e.to_string()))?;
        log::info!("文案任务 {id} 已保存 {} / {}", txt_path.display(), srt_path.display());
        Ok(TranscriptOutcome { txt_path, srt_path, source })
    }

    /// 转码用的 ffmpeg。便携版首次启动后才会把 ffmpeg 下到 data/engine，
    /// 所以不能只用构造时记下的路径。
    fn ffmpeg_program(&self) -> PathBuf {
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

    /// 默认保存目录 = 设置中的默认下载目录（§十九：只提取文案也使用下载目录）
    fn output_dir(&self) -> Result<PathBuf, AppError> {
        let dir = self
            .db
            .get_setting("save_dir")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::download_dir)
            .ok_or_else(|| AppError::new(ErrorCode::Disk, "未设置保存目录", "save_dir empty"))?;
        std::fs::create_dir_all(&dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "保存目录不可用，请更换保存位置", e.to_string()))?;
        Ok(dir)
    }

    /// FFmpeg 转码：16kHz / mono / PCM s16le（§九）
    async fn convert_to_wav(&self, input: &Path, output: &Path, mut cancel: watch::Receiver<bool>) -> Result<(), AppError> {
        let ffmpeg = self.ffmpeg_program();
        let mut cmd = crate::engine::quiet_command(&ffmpeg);
        cmd.args(&self.ffmpeg_prepend_args)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                &input.to_string_lossy(),
                "-ar",
                "16000",
                "-ac",
                "1",
                "-c:a",
                "pcm_s16le",
                &output.to_string_lossy(),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                AppError::new(ErrorCode::EngineBroken, "缺少 FFmpeg，请运行自检修复", e.to_string())
            } else {
                AppError::new(ErrorCode::EngineBroken, "FFmpeg 启动失败", e.to_string())
            }
        })?;
        let mut stderr = child.stderr.take().expect("stderr 已声明为 piped");
        let err_task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf).await;
            buf
        });
        let status = tokio::select! {
            s = child.wait() => s.map_err(|e| AppError::new(ErrorCode::EngineBroken, "FFmpeg 进程异常", e.to_string()))?,
            _ = wait_cancel(&mut cancel) => {
                let _ = child.kill().await;
                let _ = err_task.await;
                return Err(AppError::canceled());
            }
        };
        let err_buf = err_task.await.unwrap_or_default();
        if !status.success() {
            return Err(AppError::new(
                ErrorCode::AsrFailed,
                "音频准备失败，请重试",
                format!("ffmpeg exit={:?}: {}", status.code(), String::from_utf8_lossy(&err_buf)),
            ));
        }
        Ok(())
    }

    fn set_stage(&self, id: &str, stage: TranscriptStage) {
        self.db.update_transcript_stage(id, stage.as_str()).ok();
        self.sink.emit(TranscriptEvent::Stage { id: id.to_string(), stage: stage.as_str().into() });
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_state(
        &self,
        id: &str,
        state: &str,
        stage: Option<&str>,
        source: Option<&str>,
        txt_path: Option<&str>,
        srt_path: Option<&str>,
        error_code: Option<&str>,
        error_msg: Option<&str>,
    ) {
        self.sink.emit(TranscriptEvent::State {
            id: id.to_string(),
            state: state.to_string(),
            stage: stage.map(str::to_string),
            source: source.map(str::to_string),
            txt_path: txt_path.map(str::to_string),
            srt_path: srt_path.map(str::to_string),
            error_code: error_code.map(str::to_string),
            error_msg: error_msg.map(str::to_string),
        });
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 等待取消信号（含「已为 true」的即时返回；发送端消失视为不取消）
async fn wait_cancel(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! 测试支撑：事件收集器（集成测试与单测共用）

    use super::*;

    #[derive(Clone, Default)]
    pub struct TranscriptCollector {
        pub events: Arc<Mutex<Vec<TranscriptEvent>>>,
    }

    impl TranscriptCollector {
        pub fn new() -> Self {
            Self { events: Arc::new(Mutex::new(Vec::new())) }
        }

        pub fn snapshot(&self) -> Vec<TranscriptEvent> {
            self.events.lock().unwrap().clone()
        }

        /// 终态状态序列（pending/running 由 Stage/State 事件体现）
        pub fn terminal_states(&self) -> Vec<String> {
            self.snapshot()
                .into_iter()
                .filter_map(|e| match e {
                    TranscriptEvent::State { state, .. } if state == STATE_DONE || state == STATE_FAILED || state == STATE_CANCELED => Some(state),
                    _ => None,
                })
                .collect()
        }

        /// 收到的阶段序列（去重相邻重复）
        pub fn stages(&self) -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for e in self.snapshot() {
                if let TranscriptEvent::Stage { stage, .. } = e {
                    if out.last() != Some(&stage) {
                        out.push(stage);
                    }
                }
            }
            out
        }
    }

    impl TranscriptSink for TranscriptCollector {
        fn emit(&self, ev: TranscriptEvent) {
            self.events.lock().unwrap().push(ev);
        }
    }
}
