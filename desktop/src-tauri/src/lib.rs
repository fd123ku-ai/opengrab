//! 应用装配：初始化数据库、引擎、调度器，注册命令（Tauri Command 只做校验转发，AGENTS.md）。

pub mod commands;
pub mod logging;
pub mod cookies;
pub mod db;
pub mod engine;
pub mod error;
pub mod naming;
pub mod scheduler;
pub mod url;
pub mod migrate;
pub mod updater;
pub mod asr;
pub mod transcript;
pub mod agent;

use commands::{AppState, TauriSink, TauriTranscriptSink};
use engine::app::AppEngine;
use engine::ytdlp::YtdlpEngine;
use crate::error::AppError;
use scheduler::{Scheduler, SchedulerConfig};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::Manager;
use transcript::service::{TranscriptConfig, TranscriptService};

/// 便携版标记：与 exe 同目录存在该文件时，数据、日志、引擎都放在 exe 旁边的 data/ 下。
/// 没有该文件的安装版仍用 %LOCALAPPDATA%/OpenGrab。
pub const PORTABLE_MARKER: &str = "portable.txt";

/// 应用数据目录。
/// 便携版：`<exe 目录>/data`；安装版：%LOCALAPPDATA%/OpenGrab（名称唯一事实来源见 shared/app-config.json）。
pub fn app_data_dir() -> Option<PathBuf> {
    portable_data_dir().or_else(|| dirs::data_local_dir().map(|d| d.join("OpenGrab")))
}

/// exe 旁有 portable.txt 时返回便携数据目录；否则 None。
fn portable_data_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    portable_data_dir_at(exe.parent()?)
}

fn portable_data_dir_at(dir: &std::path::Path) -> Option<PathBuf> {
    if dir.join(PORTABLE_MARKER).is_file() {
        Some(dir.join("data"))
    } else {
        None
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 子进程生命周期绑定（AGENTS.md 规则 15）：把自身进程放进 Kill-on-Job-Close 的 Job，
    // 主程序崩溃/退出时子进程（yt-dlp/ffmpeg）随之结束，不遗留孤儿进程。
    #[cfg(windows)]
    setup_job_object();

    tauri::Builder::default()
        .setup(|app| {
            // 数据目录唯一事实来源：%LOCALAPPDATA%/OpenGrab（tech-design 4.1；
            // 与 commands/cookies/engine 各命令一致）。不使用 Tauri 默认的
            // %APPDATA%/<identifier>（Roaming），避免两套目录分裂。
            let data_dir = app_data_dir().expect("无法确定应用数据目录");
            std::fs::create_dir_all(&data_dir).expect("无法创建应用数据目录");
            // 一次性迁移：早期版本曾用 Tauri 默认目录（Roaming）/ 旧代号目录
            // （%LOCALAPPDATA%/VideoGrabber），把既有数据搬过来。
            // 返回 legacy tasks.db 是否因安全原因（如 WAL 视图冲突）未完成迁移
            #[cfg(windows)]
            let legacy_db_pending = migrate_legacy_data_dir(&data_dir);
            #[cfg(not(windows))]
            let legacy_db_pending = false;
            // 日志初始化（tech-design 6.3）：分级/滚动/脱敏；失败不阻塞启动
            if let Err(e) = logging::FileLogger::init(data_dir.join("logs")) {
                eprintln!("日志初始化失败: {e}");
            }
            log::info!("应用启动，数据目录 {}", data_dir.display());

            // 数据库与启动恢复（F-17）：running → paused。
            // 迁移被安全停止时 fail closed：不创建/不打开任何磁盘任务库，错误向上返回，
            // 应用不进入可写工作流（本次会话不会产生“退出即丢”的新数据）；目标位置保持
            // 空缺，下次启动仍先重试迁移。
            let db = Arc::new(open_app_db(&data_dir, legacy_db_pending)?);
            db.recover_running_to_paused()?;
            // v1.1：上次运行中被中断的文案任务标记为已取消（不做 ASR 断点续传，需用户重新提取）
            let _ = db.recover_transcripts_on_startup();
            seed_default_settings(&db);

            // 引擎定位（设置覆盖优先，其次 engine/yt-dlp.exe）
            let locator = engine::EngineLocator::resolve(
                &data_dir,
                db.get_setting("engine_program")?,
                db.get_setting("engine_prepend_args")?,
            )
            .unwrap_or_else(|_| {
                // 引擎缺失不阻塞启动：定位失败时留占位，自检命令（F-42）会给用户明确提示
                engine::EngineLocator {
                    program: PathBuf::from("yt-dlp"),
                    prepend_args: vec![],
                    ffmpeg_dir: None,
                    js_runtime: None,
                }
            });

            // 组合引擎（yt-dlp 主路径 + 抖音兜底解析，D-17）：调度器 / 文案服务 / 命令层共享同一实例
            let engine = Arc::new(AppEngine::new(YtdlpEngine::new(
                locator.program.clone(),
                locator.prepend_args.clone(),
                locator.ffmpeg_dir.clone(),
                locator.js_runtime.clone(),
            )));
            let scheduler = Arc::new(Scheduler::new(
                engine.clone(),
                db.clone(),
                SchedulerConfig::default(),
                Arc::new(TauriSink(app.handle().clone())),
                Some(data_dir.clone()),
            ));

            // 拉起上次未完成的排队任务
            let kick = scheduler.clone();
            tauri::async_runtime::spawn(async move { kick.kick().await });

            // 提取文案（v1.1）：ASR 组件管理 + 文案任务调度（ASR 最大并发 1）
            let proxy = db.get_setting("proxy")?.filter(|s| !s.is_empty());
            let asr = crate::asr::manager::AsrManager::new(&data_dir, proxy);
            let ffmpeg_program = locator
                .ffmpeg_dir
                .as_ref()
                .map(|d| d.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }))
                .unwrap_or_else(|| PathBuf::from("ffmpeg"));
            let transcripts = Arc::new(TranscriptService::new(
                engine.clone(),
                db.clone(),
                Arc::new(TauriTranscriptSink(app.handle().clone())),
                asr,
                ffmpeg_program,
                vec![],
                data_dir.clone(),
                Some(data_dir.clone()),
                TranscriptConfig::default(),
            ));
            let kick_transcripts = transcripts.clone();
            tauri::async_runtime::spawn(async move { kick_transcripts.kick().await });

            // 便携版第一次打开时 data/engine 是空的。后台补齐后热替换进已启动的引擎，
            // 不必等下载完才显示窗口，也不必再手动重启一次。
            if portable_data_dir().is_some() {
                let repair_dir = data_dir.clone();
                let repair_engine = engine.clone();
                let repair_proxy = db.get_setting("proxy")?.filter(|s| !s.is_empty());
                tauri::async_runtime::spawn(async move {
                    ensure_portable_engine(&repair_dir, repair_proxy, &repair_engine).await;
                });
            }

            app.manage(AppState { db, scheduler, engine, transcripts });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::probe_url,
            commands::create_task,
            commands::pause_task,
            commands::resume_task,
            commands::cancel_task,
            commands::retry_task,
            commands::list_tasks,
            commands::delete_task,
            commands::get_settings,
            commands::set_setting,
            commands::engine_selfcheck,
            commands::engine_check_update,
            commands::engine_update,
            commands::engine_rollback,
            commands::engine_repair,
            commands::export_logs,
            commands::open_file,
            commands::reveal_file,
            commands::write_temp_file,
            commands::import_cookies,
            commands::detect_browsers,
            commands::cookies_import_from_browser,
            commands::generate_douyin_guest_cookies,
            commands::delete_cookies,
            commands::cookie_status,
            commands::dev_setup_engine,
            commands::transcript_create,
            commands::transcript_create_local,
            commands::pick_local_video_file,
            commands::transcript_cancel,
            commands::transcript_get,
            commands::transcript_list_recent,
            commands::transcript_component_status,
            commands::transcript_install_components,
            commands::transcript_read_text,
        ])
        .run(tauri::generate_context!())
        .expect("应用启动失败");
}

/// 便携版缺哪个引擎组件就装哪个。已可用的不重复下载；装完热替换进当前进程。
/// 失败只记日志，窗口照常打开，设置页仍可手动修复。
async fn ensure_portable_engine(
    data_dir: &std::path::Path,
    proxy: Option<String>,
    engine: &AppEngine,
) {
    let dir = data_dir.join(crate::engine::ENGINE_DIR);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("便携版无法创建引擎目录: {e}");
        return;
    }
    let updater = updater::Updater::new(dir.clone(), proxy);
    let mut changed = false;

    let ytdlp = dir.join("yt-dlp.exe");
    if !component_runs(&ytdlp, &["--version"]).await {
        match updater.update(&ytdlp, &[]).await {
            Ok(v) => {
                log::info!("便携版已安装 yt-dlp {v}");
                changed = true;
            }
            Err(e) => log::warn!("便携版安装 yt-dlp 失败: {} / {}", e.message, e.raw),
        }
    }

    let ffmpeg_dir = dir.join("ffmpeg");
    let ffmpeg = ffmpeg_dir.join("ffmpeg.exe");
    if !component_runs(&ffmpeg, &["-version"]).await {
        match updater.install_ffmpeg().await {
            Ok(p) => {
                log::info!("便携版已安装 FFmpeg 到 {}", p.display());
                changed = true;
            }
            Err(e) => log::warn!("便携版安装 FFmpeg 失败: {} / {}", e.message, e.raw),
        }
    }

    let deno = dir.join("deno.exe");
    if !component_runs(&deno, &["--version"]).await {
        match updater.install_deno().await {
            Ok(p) => {
                log::info!("便携版已安装 Deno 到 {}", p.display());
                changed = true;
            }
            Err(e) => log::warn!("便携版安装 Deno 失败: {} / {}", e.message, e.raw),
        }
    }

    if changed {
        if let Ok(locator) = crate::engine::EngineLocator::resolve(data_dir, None, None) {
            engine.ytdlp().retarget(
                locator.program,
                locator.prepend_args,
                locator.ffmpeg_dir,
                locator.js_runtime,
            );
            log::info!("便携版引擎已切换到 data/engine");
        }
    }
}

async fn component_runs(program: &std::path::Path, args: &[&str]) -> bool {
    matches!(
        engine::quiet_command(program).args(args).output().await,
        Ok(out) if out.status.success()
    )
}

/// 默认设置（仅在缺省时写入；save_dir 默认用户「下载」目录）
fn seed_default_settings(db: &Arc<db::Db>) {
    if db.get_setting("save_dir").ok().flatten().is_none() {
        let default_dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let _ = db.set_setting("save_dir", &default_dir);
    }
}

/// Windows Job Object：主进程退出/崩溃时终止全部子进程（tech-design 4.4）。
/// 打开任务数据库；legacy 迁移被安全停止时 **fail closed**：
/// 不创建、不打开任何磁盘任务库，错误向上返回使应用启动失败——
/// 阻止任务库进入可写工作流（避免会话新数据落在退出即丢的载体上，
/// 也避免空库挡住下次迁移重试）。
fn open_app_db(data_dir: &std::path::Path, legacy_db_pending: bool) -> Result<db::Db, AppError> {
    if legacy_db_pending {
        return Err(AppError::new(
            crate::error::ErrorCode::Disk,
            "Legacy SQLite database requires manual recovery; automatic migration stopped to avoid data loss.",
            format!(
                "legacy 数据目录含未完成迁移的 tasks.db；目标位置 {} 保持空缺，未创建任何磁盘任务库",
                data_dir.join("tasks.db").display()
            ),
        ));
    }
    db::Db::open(&data_dir.join("tasks.db"))
}

#[cfg(windows)]
pub fn setup_job_object() {
    use win32job::{ExtendedLimitInfo, Job};
    // Kill-on-Job-Close：本进程句柄泄漏式保持 + 进程退出时内核回收，子进程一并终止
    match Job::create() {
        Ok(job) => {
            let mut info = ExtendedLimitInfo::new();
            info.limit_kill_on_job_close();
            let _ = job.set_extended_limit_info(&info);
            let _ = job.assign_current_process();
            std::mem::forget(job);
        }
        Err(_) => { /* Job 创建失败不阻塞启动；子进程仍有 kill_on_drop 兜底 */ }
    }
}

/// 一次性迁移：老目录 → 新目录（%LOCALAPPDATA%/OpenGrab）。只搬运，不删除；任一步失败仅记日志，不阻塞启动。
/// 老目录有两代：Tauri 默认 %APPDATA%/<旧identifier>（com.videograbber.desktop）、
/// 旧代号数据目录 %LOCALAPPDATA%/VideoGrabber（2026-09-29 定名 OpenGrab 前）。
/// 返回值：legacy 的 tasks.db 是否仍存在且未完成迁移（调用方据此避免落空库、保证下次可重试）。
#[cfg(windows)]
fn migrate_legacy_data_dir(new_dir: &std::path::Path) -> bool {
    let Some(local) = dirs::data_local_dir() else { return false };
    let Some(roaming) = dirs::config_dir() else { return false };
    let legacies = [
        roaming.join("com.videograbber.desktop"),
        local.join("VideoGrabber"),
    ];
    let mut legacy_db_pending = false;
    for legacy in legacies {
        if !legacy.exists() || legacy == new_dir {
            continue;
        }
        // tasks.db 安全迁移（backlog §3.8）：经暂存副本 + VACUUM INTO 生成自包含单库，
        // 不复制 -wal/-shm，避免陈旧 WAL 遮蔽新库；engine、cookies 目录仍是新位置缺失才搬
        match crate::migrate::migrate_tasks_db(&legacy, new_dir) {
            Ok(crate::migrate::TasksDbMigration::Migrated) => {
                log::info!("已迁移 tasks.db（自旧数据目录，已合并 sidecar 并校验完整性）");
            }
            Ok(crate::migrate::TasksDbMigration::DestinationExists) => {}
            Ok(crate::migrate::TasksDbMigration::NoLegacyDb) => {}
            Ok(crate::migrate::TasksDbMigration::SameDir) => {}
            Err(e) => {
                log::warn!("迁移 tasks.db 停止（不阻塞启动）: {} / {}", e.message, e.raw);
                if legacy.join("tasks.db").is_file() {
                    legacy_db_pending = true;
                }
            }
        }
        for dir_name in ["engine", "cookies"] {
            let from = legacy.join(dir_name);
            let to = new_dir.join(dir_name);
            if from.is_dir() && !to.exists() {
                if let Err(e) = copy_dir_all(&from, &to) {
                    log::warn!("迁移 {dir_name} 目录失败: {e}");
                } else {
                    log::info!("已迁移 {dir_name} 目录（自旧数据目录）");
                }
            }
        }
    }
    legacy_db_pending
}

#[cfg(windows)]
fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod open_app_db_tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "opengrab-open-db-test-{}-{}-{tag}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn 有便携标记时数据目录在exe旁() {
        let dir = temp_dir("portable");
        fs::write(dir.join(PORTABLE_MARKER), "portable").unwrap();
        assert_eq!(portable_data_dir_at(&dir), Some(dir.join("data")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 没有便携标记时不走便携目录() {
        let dir = temp_dir("installed");
        assert_eq!(portable_data_dir_at(&dir), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 迁移停止时fail_closed不创建目标库() {
        let dir = temp_dir("fail-closed");
        // Db 未实现 Debug，用 match 而非 unwrap_err
        let err = match open_app_db(&dir, true) {
            Err(e) => e,
            Ok(_) => panic!("迁移被停止时必须 fail closed，不得打开任何任务库"),
        };
        assert!(
            err.message.contains("manual recovery"),
            "错误信息必须明确要求人工恢复：{err:?}"
        );
        // 关键断言：不创建任何磁盘任务库，目标位置保持空缺（下次启动仍可重试迁移）
        assert!(!dir.join("tasks.db").exists());
        assert!(!dir.join("tasks.db-wal").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn 正常路径创建磁盘任务库() {
        let dir = temp_dir("normal");
        let db = open_app_db(&dir, false).unwrap();
        assert!(dir.join("tasks.db").is_file());
        // 可正常写入（进入可写工作流的对照组）
        let t = crate::db::Task {
            id: "t-test".into(),
            url: "https://example.com/v".into(),
            site: None,
            title: None,
            uploader: None,
            cover: None,
            format_id: None,
            audio_only: false,
            output_dir: None,
            output_path: None,
            state: "pending".into(),
            progress: 0.0,
            total_bytes: None,
            engine: None,
            error_code: None,
            error_msg: None,
            created_at: 0,
            finished_at: None,
        };
        db.insert_task(&t).unwrap();
        drop(db);
        fs::remove_dir_all(&dir).unwrap();
    }
}
