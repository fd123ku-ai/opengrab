//! Tauri IPC 命令层（tech-design 4.2）。
//!
//! 只做参数校验与转发（AGENTS.md：Command 不承载业务逻辑）；业务在 scheduler / engine / url / db。

use crate::db::Task;
use crate::engine::app::AppEngine;
use crate::engine::ytdlp::{Engine, VideoInfo};
use crate::error::{AppError, ErrorCode};
use crate::scheduler::{NewTask, Scheduler, SchedulerEvent};
use crate::transcript::service::TranscriptService;
use crate::transcript::types::{NewLocalTranscriptTask, NewTranscriptTask, TranscriptEvent, TranscriptTask};
use crate::url::{self, Site};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

/// probe 结果：规范化 URL + 站点 + 视频信息
#[derive(Debug, Serialize)]
pub struct ProbeResult {
    pub url: String,
    pub site: Site,
    #[serde(rename = "shortLinkExpanded")]
    pub short_link_expanded: bool,
    pub info: VideoInfo,
}

/// 生产事件桥：调度器事件 → Tauri 事件（tech-design 4.2 的事件名）
pub struct TauriSink(pub AppHandle);

impl crate::scheduler::EventSink for TauriSink {
    fn emit(&self, ev: SchedulerEvent) {
        let name = match &ev {
            SchedulerEvent::State { .. } => "task://state",
            _ => "task://progress",
        };
        let _ = self.0.emit(name, &ev);
    }
}

/// 文案事件桥（v1.1）：`transcript://state`（阶段/终态）与 `transcript://progress`（百分比）
pub struct TauriTranscriptSink(pub AppHandle);

impl crate::transcript::service::TranscriptSink for TauriTranscriptSink {
    fn emit(&self, ev: TranscriptEvent) {
        let name = match &ev {
            TranscriptEvent::Progress { .. } => "transcript://progress",
            _ => "transcript://state",
        };
        let _ = self.0.emit(name, &ev);
    }
}

/// 共享应用状态
pub struct AppState {
    pub db: Arc<crate::db::Db>,
    pub scheduler: Arc<Scheduler<AppEngine, TauriSink>>,
    pub engine: Arc<AppEngine>,
    pub transcripts: Arc<TranscriptService<AppEngine, TauriTranscriptSink>>,
}

/// 从文本解析链接：提取 → 短链展开 → 归一化 → 识别站点 → yt-dlp 解析（F-01~F-04 主链路）
#[tauri::command]
pub async fn probe_url(state: State<'_, AppState>, text: String) -> Result<ProbeResult, AppError> {
    let (mut url_str, mut site) = url::parse_first(&text)?;
    let mut expanded = false;
    // youtu.be 由 yt-dlp 直接解析；跳过应用侧的短链请求，避免它在代理设置
    // 尚未交给引擎前就因直连失败而中断。B 站/抖音短链仍需应用侧展开。
    if url::needs_short_link_expansion(&url_str) {
        let final_url = url::expand_short_link(&url_str).await?;
        if final_url != url_str {
            expanded = true;
        }
        url_str = url::normalize(&final_url);
        site = url::site_of(&url_str);
    }
    let proxy = state.db.get_setting("proxy")?.filter(|s| !s.is_empty());
    // Cookie：站点已存 Cookie（游客生成/导入/浏览器一键导入）时临时解密使用，结束即删
    let mut temp_cookie: Option<std::path::PathBuf> = None;
    if let Some(root) = crate::app_data_dir() {
        let key = site_key(site);
        // 抖音公开视频的解析/下载依赖 ttwid：主路径（yt-dlp）与兜底解析（D-17 分享页）都用它。
        // 无 Cookie 时自动生成游客 ttwid 并保存；已有 Cookie（包括登录 Cookie）不覆盖。
        if site == Site::Douyin && !crate::cookies::has_cookies(&root, key) {
            let netscape = crate::cookies::fetch_douyin_guest_netscape().await?;
            crate::cookies::store_cookies(&root, key, &netscape)?;
        }
        if crate::cookies::has_cookies(&root, key) {
            temp_cookie = Some(crate::cookies::temp_decrypt(&root, key)?);
        }
    }
    let info = state
        .engine
        .probe(&url_str, temp_cookie.as_deref(), proxy.as_deref())
        .await;
    if let Some(tmp) = temp_cookie.take() {
        crate::cookies::cleanup_temp_cookies(&tmp);
    }
    let info = match info {
        Ok(i) => i,
        Err(e) => {
            // 失败细节进日志（含 yt-dlp 原始报错；日志层有脱敏），前端只收到契约错误
            log::warn!("解析失败 url={url_str} code={} raw={}", e.code, e.raw);
            return Err(e);
        }
    };
    Ok(ProbeResult { url: url_str, site, short_link_expanded: expanded, info })
}

/// 站点标识（Cookie 存储键，与设置页展示一一对应）
fn site_key(site: Site) -> &'static str {
    match site {
        Site::Bilibili => "bilibili",
        Site::Douyin => "douyin",
        Site::Youtube => "youtube",
        Site::Other => "other",
    }
}

/// 建任务入队（UI 已完成预览与清晰度选择）
#[tauri::command]
pub async fn create_task(state: State<'_, AppState>, new: NewTask) -> Result<String, AppError> {
    state.scheduler.clone().create_task(new).await
}

#[tauri::command]
pub async fn pause_task(state: State<'_, AppState>, id: String) -> Result<(), AppError> {
    state.scheduler.pause_task(&id).await
}

#[tauri::command]
pub async fn resume_task(state: State<'_, AppState>, id: String) -> Result<(), AppError> {
    state.scheduler.clone().resume_task(&id).await
}

#[tauri::command]
pub async fn cancel_task(state: State<'_, AppState>, id: String) -> Result<(), AppError> {
    state.scheduler.cancel_task(&id).await
}

#[tauri::command]
pub async fn retry_task(state: State<'_, AppState>, id: String) -> Result<(), AppError> {
    state.scheduler.clone().retry_task(&id).await
}

#[tauri::command]
pub async fn list_tasks(state: State<'_, AppState>, include_all: Option<bool>) -> Result<Vec<Task>, AppError> {
    state.db.list_tasks(include_all.unwrap_or(true))
}

#[tauri::command]
pub async fn delete_task(state: State<'_, AppState>, id: String, with_file: Option<bool>) -> Result<(), AppError> {
    state.scheduler.delete_task(&id, with_file.unwrap_or(false)).await
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<Vec<(String, String)>, AppError> {
    // 返回已知的可展示设置键（不包含引擎覆盖等内部键）
    let keys = ["save_dir", "proxy", "limit_rate", "audio_format", "theme", "clipboard_detect", "language"];
    let mut out = Vec::new();
    for k in keys {
        out.push((k.to_string(), state.db.get_setting(k)?.unwrap_or_default()));
    }
    Ok(out)
}

#[tauri::command]
pub async fn set_setting(state: State<'_, AppState>, key: String, value: String) -> Result<(), AppError> {
    // 白名单键，防止前端塞内部键
    const ALLOWED: &[&str] = &["save_dir", "proxy", "limit_rate", "audio_format", "theme", "clipboard_detect", "language"];
    if !ALLOWED.contains(&key.as_str()) {
        return Err(AppError::new(ErrorCode::Unknown, "不支持的设置项", format!("key={key}")));
    }
    state.db.set_setting(&key, &value)
}

/// 引擎自检（F-42 核心）：验证 yt-dlp 可执行并取版本，验证 ffmpeg 可执行。
#[tauri::command]
pub async fn engine_selfcheck(state: State<'_, AppState>) -> Result<crate::engine::SelfCheckReport, AppError> {
    let program = state.engine.ytdlp().program();
    let prepend = state.engine.ytdlp().prepend_args();
    let ffmpeg_dir = state.engine.ytdlp().ffmpeg_dir();
    let mut report = probe_components(&program, &prepend, ffmpeg_dir.as_deref())
    .await;
    report.message = match (report.ytdlp_ok, report.ffmpeg_ok) {
        (true, true) => "引擎自检通过".into(),
        (true, false) => "yt-dlp 可用，但缺少 FFmpeg，高清视频将无法自动合并，请运行自检修复".into(),
        (false, _) => "yt-dlp 不可用，请运行自检修复".into(),
    };
    Ok(report)
}

/// 实测探测引擎组件状态（yt-dlp --version、ffmpeg -version；D-4：必须实际验证，不能只查文件存在）
async fn probe_components(
    program: &std::path::Path,
    prepend_args: &[String],
    ffmpeg_dir: Option<&std::path::Path>,
) -> crate::engine::SelfCheckReport {
    let mut report = crate::engine::SelfCheckReport {
        ytdlp_ok: false,
        ytdlp_version: None,
        ffmpeg_ok: false,
        engine_path: Some(program.to_string_lossy().into_owned()),
        message: String::new(),
    };
    let mut cmd = crate::engine::quiet_command(program);
    cmd.args(prepend_args).arg("--version");
    if let Ok(out) = cmd.output().await {
        if out.status.success() {
            report.ytdlp_ok = true;
            report.ytdlp_version = Some(String::from_utf8_lossy(&out.stdout).trim().to_string());
        }
    }
    // ffmpeg：优先引擎目录，其次 PATH
    let ffmpeg = ffmpeg_dir
        .map(|d| d.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }))
        .unwrap_or_else(|| std::path::PathBuf::from("ffmpeg"));
    if let Ok(out) = crate::engine::quiet_command(&ffmpeg).arg("-version").output().await {
        report.ffmpeg_ok = out.status.success();
    }
    report
}

/// 开发辅助：探测 `python -m yt_dlp` 并写入引擎覆盖设置（仅 debug 构建可用）。
#[tauri::command]
pub async fn dev_setup_engine(state: State<'_, AppState>) -> Result<String, AppError> {
    if !cfg!(debug_assertions) {
        return Err(AppError::new(ErrorCode::Unknown, "仅开发模式可用", "dev command in release"));
    }
    for py in ["python", "python3"] {
        let out = crate::engine::quiet_command(py)
            .args(["-m", "yt_dlp", "--version"])
            .output()
            .await;
        if let Ok(o) = out {
            if o.status.success() {
                let ver = String::from_utf8_lossy(&o.stdout).trim().to_string();
                state.db.set_setting("engine_program", py)?;
                state.db.set_setting("engine_prepend_args", r#"["-m","yt_dlp"]"#)?;
                return Ok(format!("{py} -m yt_dlp ({ver})"));
            }
        }
    }
    Err(AppError::new(ErrorCode::EngineBroken, "未找到可用的 python -m yt_dlp", "dev_setup_engine failed"))
}

/// 自检修复（F-42）：yt-dlp 缺失 → 镜像下载官方版校验安装；ffmpeg 缺失 → LGPL 构建安装
#[tauri::command]
pub async fn engine_repair(state: State<'_, AppState>) -> Result<crate::engine::SelfCheckReport, AppError> {
    let dir = engine_dir(&state);
    let proxy = state.db.get_setting("proxy")?.filter(|s| !s.is_empty());
    let is_en = is_english_setting(&state.db);
    let updater = crate::updater::Updater::new(dir.clone(), proxy);
    let mut notes: Vec<String> = Vec::new();

    // yt-dlp：当前 program 不可用时重装
    let ytdlp_ok = {
        let program = state.engine.ytdlp().program();
        let prepend = state.engine.ytdlp().prepend_args();
        let mut cmd = crate::engine::quiet_command(&program);
        cmd.args(&prepend).arg("--version");
        matches!(cmd.output().await, Ok(o) if o.status.success())
    };
    if !ytdlp_ok {
        let prog = dir.join("yt-dlp.exe");
        let v = updater.update(&prog, &[]).await?;
        notes.push(if is_en {
            format!("yt-dlp {v} installed (takes effect after restart)")
        } else {
            format!("yt-dlp 已安装 {v}（重启应用后生效）")
        });
    }

    // ffmpeg：目录缺失或不可执行时安装
    let ffmpeg_path = dir.join("ffmpeg").join("ffmpeg.exe");
    let ffmpeg_ok = matches!(
        crate::engine::quiet_command(&ffmpeg_path).arg("-version").output().await,
        Ok(o) if o.status.success()
    );
    if !ffmpeg_ok {
        let d = updater.install_ffmpeg().await?;
        notes.push(if is_en {
            format!("FFmpeg installed to {}", d.display())
        } else {
            format!("FFmpeg 已安装到 {}", d.display())
        });
    }

    // deno（YouTube 解析所需 JS 运行时，engine-manifest js_runtime 节）：缺失或不可执行时安装
    let deno_path = dir.join("deno.exe");
    let deno_ok = matches!(
        crate::engine::quiet_command(&deno_path).arg("--version").output().await,
        Ok(o) if o.status.success()
    );
    if !deno_ok {
        let p = updater.install_deno().await?;
        notes.push(if is_en {
            format!("Deno (YouTube runtime) installed to {}", p.display())
        } else {
            format!("Deno（YouTube 运行时）已安装到 {}", p.display())
        });
    }
    if notes.is_empty() {
        notes.push(if is_en {
            "All components are healthy; no repair needed.".into()
        } else {
            "组件均正常，无需修复".into()
        });
    }

    // 修复后实测回填真实状态（此前硬编码 ytdlp_version: None 会让 UI 显示「yt-dlp: 不可用」误报）。
    // 两路探测取并集：修复目标（引擎目录，覆盖首装时启动占位符的场景）+ 启动时定位的引擎
    // （覆盖开发覆盖 python -m yt_dlp 的场景）。
    let installed = probe_components(&dir.join("yt-dlp.exe"), &[], Some(&dir.join("ffmpeg"))).await;
    let program = state.engine.ytdlp().program();
    let prepend = state.engine.ytdlp().prepend_args();
    let ffmpeg_dir = state.engine.ytdlp().ffmpeg_dir();
    let current = probe_components(&program, &prepend, ffmpeg_dir.as_deref()).await;
    let mut report = installed;
    if !report.ytdlp_ok && current.ytdlp_ok {
        report.ytdlp_ok = true;
        report.ytdlp_version = current.ytdlp_version;
        report.engine_path = current.engine_path;
    }
    report.ffmpeg_ok = report.ffmpeg_ok || current.ffmpeg_ok;
    report.message = notes.join(if is_en { "; " } else { "；" });
    Ok(report)
}

fn is_english_setting(db: &crate::db::Db) -> bool {
    db.get_setting("language")
        .ok()
        .flatten()
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case("en-US") || s.eq_ignore_ascii_case("en"))
        .unwrap_or(false)
}

/// 导出日志（F-44）
#[tauri::command]
pub async fn export_logs() -> Result<String, AppError> {
    let dir = crate::app_data_dir().unwrap_or_else(std::env::temp_dir);
    let dest = crate::logging::export_logs(&dir)?;
    Ok(dest.to_string_lossy().into_owned())
}

/// 打开文件（F-30）：用系统默认程序打开成品文件
#[tauri::command]
pub async fn open_file(path: String) -> Result<(), AppError> {
    let p = std::path::PathBuf::from(&path);
    if !p.is_file() {
        return Err(AppError::new(ErrorCode::Disk, "文件不存在或已被移动", format!("not a file: {path}")));
    }
    // open crate 走系统 ShellExecute 语义；不经 shell，无注入面
    open::that_detached(&p)
        .map_err(|e| AppError::new(ErrorCode::Unknown, "无法打开文件", e.to_string()))
}

/// 打开所在文件夹（F-30）并让资源管理器定位选中该文件。
///
/// Windows 走 `SHOpenFolderAndSelectItems`：路径经 PIDL 传入，不解析命令行字符串，
/// 中文、空格、特殊字符都可靠；该调用失败时退回仅打开父目录。
#[tauri::command]
pub async fn reveal_file(path: String) -> Result<(), AppError> {
    let p = std::path::PathBuf::from(&path);
    if !p.is_file() {
        return Err(AppError::new(ErrorCode::Disk, "文件不存在或已被移动", format!("not found: {path}")));
    }
    let absolute = std::fs::canonicalize(&p)
        .map_err(|e| AppError::new(ErrorCode::Disk, "无法解析文件位置", e.to_string()))?;

    #[cfg(target_os = "windows")]
    if shell_reveal_item(&absolute) {
        return Ok(());
    }
    // 退路：定位选中失败（或非 Windows 本地开发环境）时至少打开所在目录
    let dir = absolute
        .parent()
        .ok_or_else(|| AppError::new(ErrorCode::Disk, "无法确定所在文件夹", absolute.display().to_string()))?;
    open::that_detached(dir)
        .map_err(|e| AppError::new(ErrorCode::Unknown, "无法打开文件夹", e.to_string()))
}

/// Windows：在资源管理器中打开文件所在目录并选中该文件。
#[cfg(target_os = "windows")]
fn shell_reveal_item(file: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};

    // canonicalize 会给出 \\?\ 前缀（网络路径为 \\?\UNC\），资源管理器不认，转回常规写法
    let plain = strip_verbatim_prefix(&file.to_string_lossy());
    let wide: Vec<u16> = std::ffi::OsStr::new(&plain).encode_wide().chain(Some(0)).collect();

    // SHOpenFolderAndSelectItems 要求调用线程已初始化 COM；若线程已被初始化为其他
    // 模式（RPC_E_CHANGED_MODE）则直接复用，且不得调用 CoUninitialize
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let owns_com = com.is_ok();

    // ILCreateFromPathW 失败时返回 null
    let pidl = unsafe { ILCreateFromPathW(PCWSTR::from_raw(wide.as_ptr())) };
    let ok = if pidl.is_null() {
        log::warn!("无法解析文件路径为 PIDL，退回打开所在目录");
        false
    } else {
        let r = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
        unsafe { ILFree(Some(pidl)) };
        match r {
            Ok(()) => true,
            Err(e) => {
                log::warn!("资源管理器定位失败，退回打开所在目录：{e}");
                false
            }
        }
    };
    if owns_com {
        unsafe { CoUninitialize() };
    }
    ok
}

/// 去掉 `std::fs::canonicalize` 产生的 `\\?\` / `\\?\UNC\` 前缀。
fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

/// 前端导入文件内容的临时落盘（仅 Cookie 导入场景；内容不进日志）。
/// 文件名带序号：同进程并发导入不互相覆盖；import_cookies 无论成败都会清理。
#[tauri::command]
pub async fn write_temp_file(content: String) -> Result<String, AppError> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let path = std::env::temp_dir().join(format!(
        "vg-import-{}-{}.txt",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::write(&path, content)
        .map_err(|e| AppError::new(ErrorCode::Disk, "临时文件写入失败", e.to_string()))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 导入 cookies.txt（F-21）
#[tauri::command]
pub async fn import_cookies(
    state: State<'_, AppState>,
    site: String,
    path: String,
) -> Result<(), AppError> {
    let source = std::path::PathBuf::from(&path);
    let result = crate::cookies::import_cookies_txt(&cookies_root(&state), &site, &source);
    // 前端会先把文件内容写入临时路径；无论导入成功与否都立即清理，避免明文 Cookie 残留。
    let _ = std::fs::remove_file(&source);
    result
}

/// 生成抖音游客 Cookie（D-2：ttwid 注册接口，M0 实测可行）
#[tauri::command]
pub async fn generate_douyin_guest_cookies(state: State<'_, AppState>) -> Result<(), AppError> {
    let netscape = crate::cookies::fetch_douyin_guest_netscape().await?;
    crate::cookies::store_cookies(&cookies_root(&state), "douyin", &netscape)
}

/// 删除某站点 Cookie
#[tauri::command]
pub async fn delete_cookies(state: State<'_, AppState>, site: String) -> Result<(), AppError> {
    crate::cookies::delete_cookies(&cookies_root(&state), &site)
}

/// 检测本机已安装浏览器（一键导入的候选列表；只探测可执行文件，不读用户数据）
#[tauri::command]
pub async fn detect_browsers() -> Result<Vec<(String, String)>, AppError> {
    Ok(crate::cookies::detect_installed_browsers())
}

/// 一键从浏览器导入 Cookie（F-20，D-11）：
/// 探测/选择浏览器 → yt-dlp 导出该站点 Cookie 快照 → 按站点主域过滤（跨站隔离）→ 加密存储。
/// 之后该站点的解析与下载自动使用（不再需要任何选择）。
#[tauri::command]
pub async fn cookies_import_from_browser(
    state: State<'_, AppState>,
    site: String,
    browser: String,
) -> Result<String, AppError> {
    let root = crate::app_data_dir().unwrap_or_else(std::env::temp_dir);
    let domains = crate::cookies::site_domains(&site);
    if domains.is_empty() {
        return Err(AppError::new(ErrorCode::Unsupported, "不支持为该站点导入浏览器 Cookie", format!("site={site}")));
    }
    let home = crate::cookies::site_home_url(&site)
        .ok_or_else(|| AppError::new(ErrorCode::Unsupported, "站点缺少导出入口", format!("site={site}")))?;

    // 导出到临时文件（引擎内部忽略抽取结果，仅需快照落盘）
    let tmp = std::env::temp_dir().join(format!("vg-browser-{site}-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let result = state
        .engine
        .ytdlp()
        .export_browser_cookies(&browser, None, home, &tmp)
        .await;
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    // 读取 + 单站点过滤（安全：绝不把其他站点 Cookie 存入该站点档案）
    let raw = std::fs::read_to_string(&tmp)
        .map_err(|e| AppError::new(ErrorCode::Disk, "Cookie 快照读取失败", e.to_string()));
    let _ = std::fs::remove_file(&tmp); // 无论成败立即清理临时文件（硬性规则 4）
    let filtered = crate::cookies::filter_netscape_by_site(&raw?, &domains)?;
    let count = filtered.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).count();

    crate::cookies::store_cookies(&root, &site, &filtered)?;
    Ok(format!("已导入 {count} 条该站点 Cookie"))
}

/// Cookie 状态（设置页展示；只返回存在性，不返回任何 Cookie 内容）
#[tauri::command]
pub async fn cookie_status(state: State<'_, AppState>) -> Result<Vec<(String, bool)>, AppError> {
    let root = cookies_root(&state);
    let sites = ["bilibili", "douyin", "youtube"];
    Ok(sites.iter().map(|s| (s.to_string(), crate::cookies::has_cookies(&root, s))).collect())
}

fn cookies_root(_state: &State<'_, AppState>) -> std::path::PathBuf {
    crate::app_data_dir().unwrap_or_else(std::env::temp_dir)
}

/// 检查引擎更新（F-40）
#[tauri::command]
pub async fn engine_check_update(state: State<'_, AppState>) -> Result<crate::updater::UpdateCheck, AppError> {
    let updater = crate::updater::Updater::new(engine_dir(&state), state.db.get_setting("proxy")?.filter(|s| !s.is_empty()));
    let program = state.engine.ytdlp().program();
    let prepend = state.engine.ytdlp().prepend_args();
    let current = updater.current_version(&program, &prepend).await;
    // latest 版本号从 GitHub API（镜像路径对 API 不适用；直连失败时提示检查更新失败但可强制更新）
    let latest = fetch_latest_version(&updater).await.unwrap_or_else(|| "unknown".to_string());
    let has_update = match (&current, latest.as_str()) {
        (Some(c), l) => l != "unknown" && l != c.as_str(),
        (None, l) => l != "unknown",
    };
    Ok(crate::updater::UpdateCheck {
        current_version: current,
        latest_version: latest,
        has_update,
    })
}

async fn fetch_latest_version(updater: &crate::updater::Updater) -> Option<String> {
    let bytes = updater.fetch_json_via_mirror(
        "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest",
        "https://ghfast.top/{}",
    ).await?;
    let v = bytes.get("tag_name").and_then(|t| t.as_str())?;
    Some(v.trim_start_matches('[').trim_end_matches(']').to_string())
}

/// 一键更新引擎：下载 → 校验 → 原子替换（保留备份可回滚）
#[tauri::command]
pub async fn engine_update(state: State<'_, AppState>) -> Result<String, AppError> {
    let updater = crate::updater::Updater::new(engine_dir(&state), state.db.get_setting("proxy")?.filter(|s| !s.is_empty()));
    let program = state.engine.ytdlp().program();
    let prepend = state.engine.ytdlp().prepend_args();
    updater.update(&program, &prepend).await
}

/// 回滚到上一版引擎
#[tauri::command]
pub async fn engine_rollback(state: State<'_, AppState>) -> Result<String, AppError> {
    let updater = crate::updater::Updater::new(engine_dir(&state), None);
    updater.rollback()
}

fn engine_dir(_state: &State<'_, AppState>) -> std::path::PathBuf {
    crate::app_data_dir().unwrap_or_else(std::env::temp_dir).join(crate::engine::ENGINE_DIR)
}

// ---------- 提取文案（v1.1） ----------

/// 创建文案提取任务（平台字幕优先，无字幕自动降级本地语音识别）
#[tauri::command]
pub async fn transcript_create(state: State<'_, AppState>, new: NewTranscriptTask) -> Result<String, AppError> {
    state.transcripts.create_task(new)
}

/// 创建本地视频文案提取任务（本地音轨转码 + 语音识别，输出 TXT + SRT）
#[tauri::command]
pub async fn transcript_create_local(
    state: State<'_, AppState>,
    new: NewLocalTranscriptTask,
) -> Result<String, AppError> {
    state.transcripts.create_local_task(new)
}

/// 本地文件选择结果
#[derive(Debug, Serialize)]
pub struct PickedLocalFile {
    pub path: String,
    pub name: String,
}

/// 弹出系统原生文件选择对话框，选择一个本地视频或音频文件（用户取消返回 None）
#[tauri::command]
pub async fn pick_local_video_file(
    state: State<'_, AppState>,
    window: tauri::Window,
    lang: Option<String>,
) -> Result<Option<PickedLocalFile>, AppError> {
    let is_en = lang
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case("en-US") || s.eq_ignore_ascii_case("en"))
        .unwrap_or_else(|| is_english_setting(&state.db));
    #[cfg(target_os = "windows")]
    {
        let owner_raw: isize = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
        let picked = tokio::task::spawn_blocking(move || shell_pick_video_file(owner_raw, is_en))
            .await
            .map_err(|e| AppError::new(ErrorCode::Unknown, "文件选择对话框异常", e.to_string()))??;
        Ok(picked.map(|path| {
            let name = std::path::Path::new(&path)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            PickedLocalFile { path, name }
        }))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, is_en);
        Err(AppError::new(ErrorCode::Unsupported, "当前平台暂不支持选择本地文件", "non-windows"))
    }
}

/// Windows 原生 IFileOpenDialog：支持视频/音频格式过滤，取消返回 Ok(None)
#[cfg(target_os = "windows")]
fn shell_pick_video_file(owner_raw: isize, is_en: bool) -> Result<Option<String>, AppError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCWSTR, HRESULT};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
        SIGDN_FILESYSPATH,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let owns_com = com.is_ok();

    let result = (|| -> Result<Option<String>, AppError> {
        let dialog: IFileOpenDialog = unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| AppError::new(ErrorCode::Unknown, "无法打开文件选择框", e.to_string()))?;

        let title = to_wide(if is_en { "Select a Local Video or Audio File" } else { "选择本地视频或音频文件" });
        let name_media = to_wide(if is_en { "Video & Audio Files" } else { "视频与音频文件" });
        let spec_media = to_wide(
            "*.mp4;*.mkv;*.mov;*.webm;*.flv;*.avi;*.m4v;*.wmv;*.ts;*.mpg;*.mpeg;*.mp3;*.m4a;*.wav;*.flac;*.aac;*.ogg",
        );
        let name_all = to_wide(if is_en { "All Files" } else { "所有文件" });
        let spec_all = to_wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(name_media.as_ptr()),
                pszSpec: PCWSTR(spec_media.as_ptr()),
            },
            COMDLG_FILTERSPEC {
                pszName: PCWSTR(name_all.as_ptr()),
                pszSpec: PCWSTR(spec_all.as_ptr()),
            },
        ];

        unsafe {
            let opts = dialog
                .GetOptions()
                .map_err(|e| AppError::new(ErrorCode::Unknown, "文件选择框初始化失败", e.to_string()))?;
            dialog
                .SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
                .map_err(|e| AppError::new(ErrorCode::Unknown, "文件选择框初始化失败", e.to_string()))?;
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            let _ = dialog.SetFileTypes(&filters);
            let _ = dialog.SetFileTypeIndex(1);

            let owner = if owner_raw != 0 {
                Some(HWND(owner_raw as *mut std::ffi::c_void))
            } else {
                None
            };
            if let Err(e) = dialog.Show(owner) {
                if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                    return Ok(None);
                }
                return Err(AppError::new(ErrorCode::Unknown, "文件选择框异常关闭", e.to_string()));
            }

            let item = dialog
                .GetResult()
                .map_err(|e| AppError::new(ErrorCode::Disk, "无法读取所选文件路径", e.to_string()))?;
            let pwstr = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| AppError::new(ErrorCode::Disk, "无法解析所选文件路径", e.to_string()))?;
            let path = pwstr.to_string().map_err(|e| {
                CoTaskMemFree(Some(pwstr.0 as *const std::ffi::c_void));
                AppError::new(ErrorCode::Disk, "所选文件路径编码无效", e.to_string())
            })?;
            CoTaskMemFree(Some(pwstr.0 as *const std::ffi::c_void));
            Ok(Some(path))
        }
    })();

    if owns_com {
        unsafe { CoUninitialize() };
    }
    result
}

/// 取消文案提取（运行中终止子进程；排队中直接取消；已终态不覆盖）
#[tauri::command]
pub async fn transcript_cancel(state: State<'_, AppState>, id: String) -> Result<(), AppError> {
    state.transcripts.cancel_task(&id).await
}

/// 单个文案任务（卡片运行中的轮询兜底：事件为实时来源，数据库为事实来源）
#[tauri::command]
pub async fn transcript_get(state: State<'_, AppState>, id: String) -> Result<Option<TranscriptTask>, AppError> {
    state.db.get_transcript_task(&id)
}

/// 最近的文案任务（界面恢复「最近一次提取」结果用）
#[tauri::command]
pub async fn transcript_list_recent(state: State<'_, AppState>, limit: Option<usize>) -> Result<Vec<TranscriptTask>, AppError> {
    state.transcripts.list_recent(limit.unwrap_or(5).clamp(1, 50))
}

/// 本地语音识别组件状态（首次使用时前端据此弹出「安装组件」确认）
#[tauri::command]
pub async fn transcript_component_status(state: State<'_, AppState>) -> Result<crate::asr::manager::AsrStatus, AppError> {
    Ok(state.transcripts.component_status().await)
}

/// 安装/修复本地语音识别组件（whisper.cpp + 模型；SHA2-256 校验，失败拒绝落盘）
#[tauri::command]
pub async fn transcript_install_components(state: State<'_, AppState>) -> Result<crate::asr::manager::AsrStatus, AppError> {
    state.transcripts.install_components().await
}

/// 读取文案全文（「复制全文」用）：只允许读取该文案任务已保存的 TXT（防任意文件读取）
#[tauri::command]
pub async fn transcript_read_text(state: State<'_, AppState>, id: String) -> Result<String, AppError> {
    let task = state
        .db
        .get_transcript_task(&id)?
        .ok_or_else(|| AppError::new(ErrorCode::Unknown, "文案任务不存在", format!("no transcript task: {id}")))?;
    let path = task
        .txt_path
        .ok_or_else(|| AppError::new(ErrorCode::Unknown, "该任务还没有文案文件", "txt_path missing"))?;
    let p = std::path::PathBuf::from(&path);
    let meta = std::fs::metadata(&p)
        .map_err(|e| AppError::new(ErrorCode::Disk, "文案文件不存在或已被移动", e.to_string()))?;
    const MAX_TEXT_BYTES: u64 = 5 * 1024 * 1024;
    if meta.len() > MAX_TEXT_BYTES {
        return Err(AppError::new(ErrorCode::Disk, "文案过长，请直接打开文件查看", format!("size={}", meta.len())));
    }
    std::fs::read_to_string(&p).map_err(|e| AppError::new(ErrorCode::Disk, "文案文件读取失败", e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::strip_verbatim_prefix;

    #[test]
    fn 去掉盘符路径的verbatim前缀() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\Users\视频\下载 a.mp4"), r"C:\Users\视频\下载 a.mp4");
    }

    #[test]
    fn 去掉网络路径的verbatim前缀() {
        assert_eq!(strip_verbatim_prefix(r"\\?\UNC\server\share\视频.mp4"), r"\\server\share\视频.mp4");
    }

    #[test]
    fn 无前缀路径原样返回() {
        assert_eq!(strip_verbatim_prefix(r"C:\Users\视频\下载 a.mp4"), r"C:\Users\视频\下载 a.mp4");
    }

    /// 真机冒烟：弹出资源管理器，人工确认该文件被高亮选中（含中文与空格）。
    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "人工验证：会弹出资源管理器窗口，需肉眼确认文件被选中"]
    fn 真实环境定位选中冒烟() {
        let dir = std::env::temp_dir().join("vg-reveal-smoke");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("中文 空格 文件.txt");
        std::fs::write(&file, b"smoke").unwrap();
        assert!(super::shell_reveal_item(&file));
    }
}
