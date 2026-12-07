//! 任务调度器（tech-design 4.4）：队列、并发控制、暂停/恢复/取消/重试、事件广播。
//!
//! 状态机（契约）：pending → running → (paused | done | failed | canceled)；failed → pending（重试）。
//! - 暂停 = 终止子进程并保留 .part；继续 = 相同输出路径重新启动（yt-dlp 默认续传）。
//! - 自动重试：仅 NETWORK 类，最多 2 次，指数退避（2s、8s）。
//! - 并发：信号量控制，默认 3（可设 1–8）。
//! - 事件以回调形式上报（生产端桥接到 Tauri 事件，测试端收集到通道），前端不自行推断状态。

use crate::db::{Db, Task, STATE_CANCELED, STATE_DONE, STATE_FAILED, STATE_PAUSED, STATE_PENDING, STATE_RUNNING};
use crate::engine::progress::OutputEvent;
use crate::engine::ytdlp::{DownloadOptions, Engine};
use crate::error::{AppError, ErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{watch, Semaphore};

#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    pub max_concurrent: usize,
    pub retry_network_times: u32,
    /// 退避秒数序列，按重试次数取用
    pub backoff_seconds: Vec<u64>,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self { max_concurrent: 3, retry_network_times: 2, backoff_seconds: vec![2, 8] }
    }
}

/// 调度器事件（Rust → 前端，映射 tech-design 4.2 的事件名 task://progress 与 task://state）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SchedulerEvent {
    Progress {
        id: String,
        /// 0.0–100.0；无总大小时为 None（界面显示不定进度）
        percent: Option<f64>,
        speed: Option<f64>,
        eta: Option<u64>,
        downloaded: Option<u64>,
        total: Option<u64>,
    },
    /// 合并阶段（无进度行，界面显示「合并中」）
    Merging { id: String },
    State {
        id: String,
        state: String,
        error_code: Option<String>,
        error_msg: Option<String>,
    },
}

pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, ev: SchedulerEvent);
}

/// 建任务入参（前端已完成 probe，携带元数据）
#[derive(Debug, Clone, Deserialize)]
pub struct NewTask {
    pub url: String,
    pub site: String,
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub cover: Option<String>,
    pub format_id: Option<String>,
    #[serde(default)]
    pub audio_only: bool,
    #[serde(default)]
    pub output_dir: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum ControlAction {
    Pause,
    Cancel,
}

struct Control {
    cancel_tx: watch::Sender<bool>,
    action: ControlAction,
}

pub struct Scheduler<E: Engine + Send + Sync, S: EventSink> {
    engine: Arc<E>,
    db: Arc<Db>,
    config: SchedulerConfig,
    sink: Arc<S>,
    sem: Arc<Semaphore>,
    controls: Mutex<HashMap<String, Control>>,
    retries: Mutex<HashMap<String, u32>>,
    /// 防止并发 pump 重复拉起同一任务
    spawned: Mutex<std::collections::HashSet<String>>,
    task_seq: AtomicU64,
    /// 唤醒常驻 pump 循环（任务状态变化时通知，见 kick/wake）
    pump_notify: Arc<tokio::sync::Notify>,
    pump_started: AtomicBool,
    /// 应用数据目录（Cookie 临时解密用；None 则不启用 Cookie）
    cookies_root: Option<PathBuf>,
}

/// 任务站点到 Cookie 存储键的映射。下载和解析必须使用同一套映射。
fn cookie_site_key(site: Option<&str>) -> Option<&'static str> {
    match site {
        Some("bilibili") => Some("bilibili"),
        Some("douyin") => Some("douyin"),
        Some("youtube") => Some("youtube"),
        _ => None,
    }
}

impl<E: Engine + Send + Sync + 'static, S: EventSink + 'static> Scheduler<E, S> {
    pub fn new(
        engine: Arc<E>,
        db: Arc<Db>,
        config: SchedulerConfig,
        sink: Arc<S>,
        cookies_root: Option<PathBuf>,
    ) -> Self {
        let sem = Arc::new(Semaphore::new(config.max_concurrent));
        Self {
            engine,
            db,
            config,
            sink,
            sem,
            controls: Mutex::new(HashMap::new()),
            retries: Mutex::new(HashMap::new()),
            spawned: Mutex::new(std::collections::HashSet::new()),
            task_seq: AtomicU64::new(1),
            pump_notify: Arc::new(tokio::sync::Notify::new()),
            pump_started: AtomicBool::new(false),
            cookies_root,
        }
    }

    pub async fn create_task(self: Arc<Self>, new: NewTask) -> Result<String, AppError> {
        crate::url::ensure_http_s(&new.url)?;
        let id = format!("t{}-{}", now_ms(), self.task_seq.fetch_add(1, Ordering::Relaxed));
        let task = Task {
            id: id.clone(),
            url: new.url,
            site: Some(new.site),
            title: new.title,
            uploader: new.uploader,
            cover: new.cover,
            format_id: new.format_id,
            audio_only: new.audio_only,
            output_dir: new.output_dir,
            output_path: None,
            state: STATE_PENDING.into(),
            progress: 0.0,
            total_bytes: None,
            engine: Some("yt-dlp".into()),
            error_code: None,
            error_msg: None,
            created_at: now_ms(),
            finished_at: None,
        };
        self.db.insert_task(&task)?;
        self.emit_state(&id, STATE_PENDING, None, None);
        self.wake();
        Ok(id)
    }

    /// 启动常驻调度循环（幂等；多次调用只会启动一次，但都会唤醒一次）。
    /// 任务完成/重试/新任务入队都会通过 `wake` 唤醒本循环。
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

    /// 唤醒调度循环（同步、无阻塞；无循环运行时通知会在首次 kick 时被消费）
    pub fn wake(&self) {
        self.pump_notify.notify_one();
    }

    /// 拉起所有 pending 任务（受并发信号量约束）。同步方法，不引入递归 future。
    fn pump_once(self: Arc<Self>) {
        let pending: Vec<(String, Option<String>, Option<String>, bool)> = {
            let spawned = self.spawned.lock().unwrap();
            self.db
                .list_tasks(false)
                .unwrap_or_default()
                .into_iter()
                .filter(|t| t.state == STATE_PENDING && !spawned.contains(&t.id))
                .map(|t| (t.id.clone(), t.output_dir.clone(), t.format_id.clone(), t.audio_only))
                .collect()
        };
        for (id, dir, fmt, audio) in pending {
            self.spawned.lock().unwrap().insert(id.clone());
            tokio::spawn(self.clone().run_task(id, dir, fmt, audio));
        }
    }

    async fn run_task(
        self: Arc<Self>,
        id: String,
        output_dir: Option<String>,
        format_id: Option<String>,
        audio_only: bool,
    ) {
        // 等并发额度；等待期间任务可能被暂停/取消
        let _permit = self.sem.clone().acquire_owned().await;
        let task = match self.db.get_task(&id) {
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
        let dir = match output_dir.filter(|s| !s.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => PathBuf::from(self.db.get_setting("save_dir").ok().flatten().unwrap_or_default()),
        };

        // 抖音兜底下载（D-17）：直链下载无法从源元数据取文件名，按任务元数据预生成主名
        // （`作者-标题 [id]`）；非抖音任务为 None，走 yt-dlp 默认模板。
        let output_stem = crate::url::douyin_video_id(&task.url).map(|vid| {
            crate::naming::build_file_stem(task.uploader.as_deref(), task.title.as_deref().unwrap_or(""), &vid)
        });

        self.db.update_task_state(&id, STATE_RUNNING, false).ok();
        self.emit_state(&id, STATE_RUNNING, None, None);

        // Cookie（AGENTS.md 规则 4）：已配置的站点 Cookie 临时解密，任务结束立即删除。
        // 解析阶段支持多个站点，下载阶段也必须保持一致，否则登录态只在预览时生效。
        let mut temp_cookie: Option<PathBuf> = None;
        if let Some(site) = cookie_site_key(task.site.as_deref()) {
            if let Some(root) = &self.cookies_root {
                if crate::cookies::has_cookies(root, site) {
                    match crate::cookies::temp_decrypt(root, site) {
                        Ok(p) => temp_cookie = Some(p),
                        Err(e) => log::warn!("Cookie 临时解密失败（继续使用无 Cookie 请求）: {}", e.message),
                    }
                }
            }
        }

        let opts = DownloadOptions {
            format_id,
            audio_only,
            audio_format: if audio_only {
                // 空串视同未设置（默认 M4A）：设置页可能保存了空 audio_format，
                // 直接传 --audio-format "" 会让 yt-dlp 报 invalid audio format
                Some(self.db.get_setting("audio_format").ok().flatten().filter(|s| !s.is_empty()).unwrap_or_else(|| "m4a".into()))
            } else {
                None
            },
            output_dir: dir,
            cookies_file: temp_cookie.clone(),
            proxy: self.db.get_setting("proxy").ok().flatten().filter(|s| !s.is_empty()),
            limit_rate: self.db.get_setting("limit_rate").ok().flatten().filter(|s| !s.is_empty()),
            format_selector: None,
            output_stem,
        };
        log::info!(
            "任务 {id} 开始下载 site={} url={}",
            task.site.as_deref().unwrap_or("?"),
            task.url
        );

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.controls.lock().unwrap().insert(
            id.clone(),
            Control { cancel_tx, action: ControlAction::Cancel },
        );

        // 进度节流：百分比变化 >=0.5% 或距上次 >=500ms 才发事件/写库
        let throttle = Arc::new(Mutex::new(Throttle::new()));
        let sink = self.sink.clone();
        let task_id = id.clone();
        let db_for_progress = self.db.clone();
        let on_event = move |ev: OutputEvent| match ev {
            OutputEvent::Progress { task_progress: p } => {
                let percent = match (p.downloaded_bytes, p.total_bytes.or(p.total_bytes_estimate)) {
                    (Some(d), Some(t)) if t > 0 => Some((d as f64 / t as f64) * 100.0),
                    _ => None,
                };
                if throttle.lock().unwrap().should_emit(percent.as_ref().copied()) {
                    sink.emit(SchedulerEvent::Progress {
                        id: task_id.clone(),
                        percent,
                        speed: p.speed,
                        eta: p.eta,
                        downloaded: p.downloaded_bytes,
                        total: p.total_bytes.or(p.total_bytes_estimate),
                    });
                    // DB 写库节流（事件高频，落库低频）
                    db_for_progress.update_task_progress(&task_id, percent.unwrap_or(0.0), p.total_bytes.map(|b| b as i64)).ok();
                }
            }
            OutputEvent::Merging => sink.emit(SchedulerEvent::Merging { id: task_id.clone() }),
            OutputEvent::FinalPath { .. } => {}
        };

        let result = self.engine.download(&task.url, &opts, &on_event, cancel_rx).await;

        // 移除控制记录并取回动作来源：Some(Pause)=用户暂停，Some(Cancel)=用户取消，None=引擎异常终止
        let control_action = self.controls.lock().unwrap().remove(&id).map(|c| c.action);
        self.spawned.lock().unwrap().remove(&id);
        if let Some(tmp) = temp_cookie.take() {
            crate::cookies::cleanup_temp_cookies(&tmp);
        }

        match result {
            Ok(path) => {
                log::info!("任务 {id} 完成：{}", path.display());
                self.db.update_task_progress(&id, 100.0, None).ok();
                self.db.set_task_output(&id, &path.to_string_lossy()).ok();
                self.db.update_task_state(&id, STATE_DONE, true).ok();
                self.emit_state(&id, STATE_DONE, None, None);
            }
            Err(e) if e.code == ErrorCode::Canceled => {
                let target = match control_action {
                    Some(ControlAction::Cancel) => STATE_CANCELED,
                    _ => STATE_PAUSED, // 用户暂停或引擎异常终止：保留 .part，可继续
                };
                log::info!("任务 {id} 中止（{target}，保留 .part 可继续）");
                let finished = target == STATE_CANCELED;
                self.db.update_task_state(&id, target, finished).ok();
                self.emit_state(&id, target, None, None);
            }
            Err(e) if e.code.is_auto_retryable() && self.can_retry(&id) => {
                let attempt = self.bump_retry(&id);
                let delay = self
                    .config
                    .backoff_seconds
                    .get(attempt.saturating_sub(1) as usize)
                    .copied()
                    .unwrap_or(8);
                self.db.update_task_state(&id, STATE_PENDING, false).ok();
                self.emit_state(&id, STATE_PENDING, None, None);
                log::info!("任务 {id} 网络错误，{delay}s 后第 {attempt} 次自动重试");
                tokio::time::sleep(Duration::from_secs(delay)).await;
                self.wake();
            }
            Err(e) => {
                // 失败细节（含原始报错）进日志：日志层有脱敏兜底，排障不依赖 UI
                log::error!("任务 {id} 失败 code={} msg={} raw={}", e.code, e.message, e.raw);
                self.db.set_task_error(&id, e.code.as_str(), &e.message).ok();
                self.db.update_task_state(&id, STATE_FAILED, true).ok();
                self.emit_state(&id, STATE_FAILED, Some(e.code.as_str()), Some(e.message.as_str()));
            }
        }
        // 本任务结束，释放的并发额度可能让 pending 任务得以启动
        self.wake();
    }

    fn can_retry(&self, id: &str) -> bool {
        self.retries.lock().unwrap().get(id).copied().unwrap_or(0) < self.config.retry_network_times
    }

    fn bump_retry(&self, id: &str) -> u32 {
        let mut m = self.retries.lock().unwrap();
        let v = m.entry(id.to_string()).or_insert(0);
        *v += 1;
        *v
    }

    pub async fn pause_task(&self, id: &str) -> Result<(), AppError> {
        let running = {
            let mut controls = self.controls.lock().unwrap();
            match controls.get_mut(id) {
                Some(c) => {
                    // 标记目标动作（用户暂停）并终止子进程；run_task 据此落 paused
                    c.action = ControlAction::Pause;
                    c.cancel_tx.send(true).ok();
                    true
                }
                None => false,
            }
        };
        if running {
            return Ok(());
        }
        // 还在排队：直接置 paused
        self.db.update_task_state(id, STATE_PAUSED, false)?;
        self.emit_state(id, STATE_PAUSED, None, None);
        Ok(())
    }

    pub async fn resume_task(self: Arc<Self>, id: &str) -> Result<(), AppError> {
        let state = self.db.get_task(id)?.map(|t| t.state);
        match state.as_deref() {
            Some(s) if s == STATE_PAUSED || s == STATE_CANCELED || s == STATE_FAILED => {
                self.db.clear_task_error(id)?;
                self.db.update_task_state(id, STATE_PENDING, false)?;
                self.retries.lock().unwrap().remove(id);
                self.emit_state(id, STATE_PENDING, None, None);
                self.wake();
                Ok(())
            }
            other => Err(AppError::new(
                ErrorCode::Unknown,
                "任务当前状态不可继续",
                format!("resume on state {other:?}"),
            )),
        }
    }

    pub async fn cancel_task(&self, id: &str) -> Result<(), AppError> {
        let has_control = {
            let mut controls = self.controls.lock().unwrap();
            match controls.get_mut(id) {
                Some(c) => {
                    // action 保持 Cancel（默认值），run_task 落 canceled
                    c.cancel_tx.send(true).ok();
                    true
                }
                None => false,
            }
        };
        if has_control {
            return Ok(());
        }
        self.db.update_task_state(id, STATE_CANCELED, true)?;
        self.emit_state(id, STATE_CANCELED, None, None);
        Ok(())
    }

    pub async fn retry_task(self: Arc<Self>, id: &str) -> Result<(), AppError> {
        self.resume_task(id).await
    }

    pub async fn delete_task(&self, id: &str, with_file: bool) -> Result<(), AppError> {
        if let Some(task) = self.db.get_task(id)? {
            if task.state == STATE_RUNNING {
                self.pause_task(id).await?;
            }
            if with_file {
                if let Some(p) = task.output_path {
                    let _ = std::fs::remove_file(&p); // 文件不存在不算失败
                }
            }
        }
        self.db.delete_task(id)?;
        Ok(())
    }

    /// 启动恢复：running → paused（F-17）
    pub fn recover_on_startup(&self) -> usize {
        self.db.recover_running_to_paused().unwrap_or(0)
    }

    fn emit_state(&self, id: &str, state: &str, error_code: Option<&str>, error_msg: Option<&str>) {
        self.sink.emit(SchedulerEvent::State {
            id: id.to_string(),
            state: state.to_string(),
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

/// 进度节流：百分比变化 >=0.5%，或距上次上报 >=500ms（不定进度场景）
pub(crate) struct Throttle {
    last_percent: f64,
    last_ms: u128,
}

impl Throttle {
    pub(crate) fn new() -> Self {
        Self { last_percent: -1.0, last_ms: 0 }
    }

    pub(crate) fn should_emit(&mut self, percent: Option<f64>) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let emit = match percent {
            Some(p) => p - self.last_percent >= 0.5 || now.saturating_sub(self.last_ms) >= 500,
            None => now.saturating_sub(self.last_ms) >= 500,
        };
        if emit {
            if let Some(p) = percent {
                self.last_percent = p;
            }
            self.last_ms = now;
        }
        emit
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! 测试支撑：假引擎与事件收集器（单元测试与集成测试共用）。

    use super::*;
    use crate::engine::progress::Progress;
    use crate::engine::ytdlp::VideoInfo;
    use std::path::Path;

    /// 假引擎：按脚本产出结果（Clone 手写：计数字段按当前值复制）
    pub struct FakeEngine {
        /// 每次下载先发的进度行数
        pub progress_ticks: u32,
        /// 结果：Ok(final_path) 或 Err(AppError)
        pub outcome: Result<PathBuf, AppError>,
        /// 收到的下载调用次数
        pub calls: std::sync::atomic::AtomicU32,
        /// 模拟下载耗时
        pub tick_ms: u64,
        /// 最近一次下载收到的 output_stem（断言调度器预生成主名用；Clone 共享同一槽位）
        pub last_stem: Arc<Mutex<Option<String>>>,
    }

    impl Clone for FakeEngine {
        fn clone(&self) -> Self {
            use std::sync::atomic::AtomicU32;
            Self {
                progress_ticks: self.progress_ticks,
                outcome: self.outcome.clone(),
                calls: AtomicU32::new(self.calls.load(std::sync::atomic::Ordering::Relaxed)),
                tick_ms: self.tick_ms,
                last_stem: Arc::clone(&self.last_stem),
            }
        }
    }

    impl FakeEngine {
        pub fn ok() -> Self {
            Self {
                progress_ticks: 5,
                outcome: Ok(PathBuf::from("D:\\dl\\out.mp4")),
                calls: 0.into(),
                tick_ms: 10,
                last_stem: Arc::new(Mutex::new(None)),
            }
        }
        pub fn fail(code: ErrorCode, msg: &str) -> Self {
            Self {
                progress_ticks: 2,
                outcome: Err(AppError::new(code, msg.to_string(), "fake stderr")),
                calls: 0.into(),
                tick_ms: 10,
                last_stem: Arc::new(Mutex::new(None)),
            }
        }
    }

    impl Engine for FakeEngine {
        async fn probe(
            &self,
            _url: &str,
            _c: Option<&Path>,
            _p: Option<&str>,
        ) -> Result<VideoInfo, AppError> {
            Ok(serde_json::from_str(r#"{"id":"1","title":"fake","formats":[]}"#).unwrap())
        }

        async fn download(
            &self,
            _url: &str,
            opts: &DownloadOptions,
            on_event: &(dyn Fn(OutputEvent) + Send + Sync),
            cancel: watch::Receiver<bool>,
        ) -> Result<PathBuf, AppError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            *self.last_stem.lock().unwrap() = opts.output_stem.clone();
            for i in 1..=self.progress_ticks {
                if *cancel.borrow() {
                    return Err(AppError::canceled());
                }
                on_event(OutputEvent::Progress {
                    task_progress: Progress {
                        downloaded_bytes: Some(i as u64 * 100),
                        total_bytes: Some(self.progress_ticks as u64 * 100),
                        total_bytes_estimate: None,
                        speed: Some(1024.0),
                        eta: Some(3),
                    },
                });
                tokio::time::sleep(Duration::from_millis(self.tick_ms)).await;
            }
            on_event(OutputEvent::Merging);
            match &self.outcome {
                Ok(p) => Ok(p.clone()),
                Err(e) => Err(AppError::new(e.code, e.message.clone(), e.raw.clone())),
            }
        }
    }

    /// 事件收集器：测试断言用
    #[derive(Clone, Default)]
    pub struct Collector {
        pub events: Arc<Mutex<Vec<SchedulerEvent>>>,
    }

    impl Collector {
        pub fn new() -> Self {
            Self { events: Arc::new(Mutex::new(Vec::new())) }
        }
        pub fn snapshot(&self) -> Vec<SchedulerEvent> {
            self.events.lock().unwrap().clone()
        }
        pub fn states(&self, id: &str) -> Vec<String> {
            self.snapshot()
                .into_iter()
                .filter_map(|e| match e {
                    SchedulerEvent::State { id: eid, state, .. } if eid == id => Some(state),
                    _ => None,
                })
                .collect()
        }
    }

    impl EventSink for Collector {
        fn emit(&self, ev: SchedulerEvent) {
            self.events.lock().unwrap().push(ev);
        }
    }

    pub fn new_task(url: &str) -> NewTask {
        NewTask {
            url: url.into(),
            site: "bilibili".into(),
            title: Some("测试任务".into()),
            uploader: None,
            cover: None,
            format_id: None,
            audio_only: false,
            output_dir: Some("D:\\dl".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use std::time::Duration;

    #[test]
    fn 下载任务使用所有已支持站点的Cookie() {
        assert_eq!(cookie_site_key(Some("bilibili")), Some("bilibili"));
        assert_eq!(cookie_site_key(Some("douyin")), Some("douyin"));
        assert_eq!(cookie_site_key(Some("youtube")), Some("youtube"));
        assert_eq!(cookie_site_key(Some("other")), None);
        assert_eq!(cookie_site_key(None), None);
    }

    #[tokio::test]
    async fn 抖音任务预生成输出主名_其他站点不传() {
        // 抖音兜底下载无法从源元数据取名：调度器按任务元数据预生成 `作者-标题 [id]`（D-17）
        let engine = FakeEngine::ok();
        let stem_slot = engine.last_stem.clone();
        let (s, _c) = sched(engine);
        let mut nt = new_task("https://www.douyin.com/video/7683059861450984738");
        nt.site = "douyin".into();
        nt.title = Some("标题".into());
        nt.uploader = Some("作者".into());
        s.clone().create_task(nt).await.unwrap();
        settle().await;
        assert_eq!(
            stem_slot.lock().unwrap().clone().as_deref(),
            Some("作者-标题 [7683059861450984738]")
        );

        // 非抖音任务：不预生成（走 yt-dlp 默认模板）
        let engine2 = FakeEngine::ok();
        let slot2 = engine2.last_stem.clone();
        let (s2, _c2) = sched(engine2);
        s2.clone().create_task(new_task("https://www.bilibili.com/video/BV1V6ho6cEQw")).await.unwrap();
        settle().await;
        assert_eq!(slot2.lock().unwrap().clone(), None);
    }

    fn sched(engine: FakeEngine) -> (Arc<Scheduler<FakeEngine, Collector>>, Collector) {
        sched_with(engine, SchedulerConfig::default())
    }

    fn sched_with(engine: FakeEngine, config: SchedulerConfig) -> (Arc<Scheduler<FakeEngine, Collector>>, Collector) {
        let db = Arc::new(Db::open_in_memory().unwrap());
        db.set_setting("save_dir", "D:\\dl").unwrap();
        let collector = Collector::new();
        let s = Arc::new(Scheduler::new(Arc::new(engine), db, config, Arc::new(collector.clone()), None));
        // 启动常驻调度循环（kick 幂等）
        tokio::spawn(s.clone().kick());
        (s, collector)
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    #[tokio::test]
    async fn 创建任务自动完成_状态机正确() {
        let (s, collector) = sched(FakeEngine::ok());
        let id = s
            .clone()
            .create_task(new_task("https://www.bilibili.com/video/BV1V6ho6cEQw"))
            .await
            .unwrap();
        settle().await;
        let states = collector.states(&id);
        assert_eq!(states, vec!["pending", "running", "done"]);
        let t = s.db.get_task(&id).unwrap().unwrap();
        assert_eq!(t.state, "done");
        assert_eq!(t.output_path.as_deref(), Some("D:\\dl\\out.mp4"));
    }

    #[tokio::test]
    async fn 失败任务保留错误码() {
        let (s, collector) = sched(FakeEngine::fail(ErrorCode::NeedLogin, "需要登录"));
        let id = s.clone().create_task(new_task("https://www.douyin.com/video/1")).await.unwrap();
        settle().await;
        assert_eq!(collector.states(&id).last(), Some(&"failed".to_string()));
        let t = s.db.get_task(&id).unwrap().unwrap();
        assert_eq!(t.error_code.as_deref(), Some("NEED_LOGIN"));
        assert_eq!(t.error_msg.as_deref(), Some("需要登录"));
    }

    #[tokio::test]
    async fn 网络错误自动重试两次后失败() {
        let (s, collector) = sched_with(
            FakeEngine::fail(ErrorCode::Network, "网络错误"),
            SchedulerConfig { max_concurrent: 3, retry_network_times: 2, backoff_seconds: vec![0, 0] },
        );
        let id = s.clone().create_task(new_task("https://x.com/v")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(900)).await;
        // 1 次初始 + 2 次重试
        assert_eq!(s.engine.calls.load(Ordering::Relaxed), 3);
        assert_eq!(collector.states(&id).last(), Some(&"failed".to_string()));
    }

    #[tokio::test]
    async fn 非网络错误不自动重试() {
        let (s, _collector) = sched_with(
            FakeEngine::fail(ErrorCode::NeedLogin, "需要登录"),
            SchedulerConfig { max_concurrent: 3, retry_network_times: 2, backoff_seconds: vec![0, 0] },
        );
        s.clone().create_task(new_task("https://x.com/v")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(s.engine.calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn 暂停后可恢复() {
        let (s, collector) = sched(FakeEngine { progress_ticks: 1000, tick_ms: 30, ..FakeEngine::ok() });
        let id = s.clone().create_task(new_task("https://x.com/v")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await; // 进入 running
        s.pause_task(&id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(collector.states(&id).last(), Some(&"paused".to_string()));
        s.clone().resume_task(&id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let states = collector.states(&id);
        // 恢复后回到 pending → running
        assert!(states.contains(&"running".to_string()));
    }

    #[tokio::test]
    async fn 取消后状态为canceled() {
        let (s, collector) = sched(FakeEngine { progress_ticks: 1000, tick_ms: 30, ..FakeEngine::ok() });
        let id = s.clone().create_task(new_task("https://x.com/v")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        s.cancel_task(&id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(collector.states(&id).last(), Some(&"canceled".to_string()));
    }

    #[tokio::test]
    async fn 并发数受配置约束() {
        let (s, _collector) = sched_with(
            FakeEngine { progress_ticks: 50, tick_ms: 50, ..FakeEngine::ok() },
            SchedulerConfig { max_concurrent: 2, retry_network_times: 0, backoff_seconds: vec![] },
        );
        for i in 0..5 {
            s.clone().create_task(new_task(&format!("https://x.com/v{i}"))).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        let tasks = s.db.list_tasks(true).unwrap();
        let running = tasks.iter().filter(|t| t.state == "running").count();
        assert!(running <= 2, "并发超限: {running}");
        settle().await;
    }

    #[tokio::test]
    async fn 进度事件带百分比() {
        let (s, collector) = sched(FakeEngine::ok());
        let id = s.clone().create_task(new_task("https://x.com/v")).await.unwrap();
        settle().await;
        let percents = collector
            .snapshot()
            .into_iter()
            .filter_map(|e| match e {
                SchedulerEvent::Progress { id: eid, percent, .. } if eid == id => percent,
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(!percents.is_empty());
        assert!(*percents.last().unwrap() > 0.0);
    }

    #[tokio::test]
    async fn 合并事件会发出() {
        let (s, collector) = sched(FakeEngine::ok());
        s.clone().create_task(new_task("https://x.com/v")).await.unwrap();
        settle().await;
        assert!(collector.snapshot().iter().any(|e| matches!(e, SchedulerEvent::Merging { .. })));
    }

    #[tokio::test]
    async fn 非法url创建失败() {
        let (s, _collector) = sched(FakeEngine::ok());
        let r = s.clone().create_task(new_task("javascript:alert(1)")).await;
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn 启动恢复running为paused() {
        let (s, _collector) = sched(FakeEngine::ok());
        s.db
            .insert_task(&Task {
                id: "t-old".into(),
                url: "https://x.com/v".into(),
                site: None,
                title: None,
                uploader: None,
                cover: None,
                format_id: None,
                audio_only: false,
                output_dir: Some("D:\\dl".into()),
                output_path: None,
                state: "running".into(),
                progress: 30.0,
                total_bytes: None,
                engine: None,
                error_code: None,
                error_msg: None,
                created_at: 0,
                finished_at: None,
            })
            .unwrap();
        assert_eq!(s.recover_on_startup(), 1);
        assert_eq!(s.db.get_task("t-old").unwrap().unwrap().state, "paused");
    }
}
