//! 引擎适配层入口。上层（commands/scheduler）只使用组合引擎 `app::AppEngine`。

pub mod app;
pub mod douyin_fallback;
pub mod progress;
pub mod ytdlp;

use crate::error::{AppError, ErrorCode};
use serde::Serialize;
use std::path::PathBuf;

/// 引擎目录名（相对应用数据目录，见 shared/app-config.json engine_dir_name）
pub const ENGINE_DIR: &str = "engine";

/// Windows 下隐藏子进程控制台窗口的标志位（CREATE_NO_WINDOW）。
/// release 主程序是 GUI 子系统，直接启动控制台程序（yt-dlp/ffmpeg/deno）会弹出黑色控制台窗口。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 构造不弹出控制台窗口的子进程命令。所有引擎相关子进程必须经此函数启动。
pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// 引擎自检报告（F-42）
#[derive(Debug, Serialize)]
pub struct SelfCheckReport {
    pub ytdlp_ok: bool,
    pub ytdlp_version: Option<String>,
    pub ffmpeg_ok: bool,
    pub engine_path: Option<String>,
    pub message: String,
}

/// 定位 yt-dlp 可执行配置：
/// 1) 设置覆盖（开发模式：python -m yt_dlp）
/// 2) 应用数据目录 engine/yt-dlp.exe（生产）
pub struct EngineLocator {
    pub program: PathBuf,
    pub prepend_args: Vec<String>,
    pub ffmpeg_dir: Option<PathBuf>,
    /// JS 运行时（engine/deno.exe，YouTube web 客户端必需；缺失时为 None，自检修复可安装）
    pub js_runtime: Option<PathBuf>,
}

impl EngineLocator {
    /// 根据设置解析引擎配置；缺设置时回退引擎目录，再缺则报 ENGINE_BROKEN。
    pub fn resolve(
        app_data_dir: &std::path::Path,
        engine_program: Option<String>,
        engine_prepend_args: Option<String>,
    ) -> Result<Self, AppError> {
        let deno = {
            let p = app_data_dir.join(ENGINE_DIR).join("deno.exe");
            Some(p).filter(|p| p.exists())
        };
        if let Some(prog) = engine_program.filter(|s| !s.is_empty()) {
            let args = engine_prepend_args
                .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
                .unwrap_or_default();
            let ffmpeg_dir = Some(app_data_dir.join(ENGINE_DIR).join("ffmpeg"));
            return Ok(Self {
                program: PathBuf::from(prog),
                prepend_args: args,
                ffmpeg_dir: ffmpeg_dir.filter(|p| p.exists()),
                js_runtime: deno,
            });
        }
        let exe = app_data_dir.join(ENGINE_DIR).join("yt-dlp.exe");
        if exe.exists() {
            let ffmpeg_dir = app_data_dir.join(ENGINE_DIR).join("ffmpeg");
            return Ok(Self {
                program: exe,
                prepend_args: vec![],
                ffmpeg_dir: Some(ffmpeg_dir).filter(|p| p.exists()),
                js_runtime: deno,
            });
        }
        Err(AppError::new(
            ErrorCode::EngineBroken,
            "未找到下载引擎，请在设置中运行自检修复",
            format!("no yt-dlp at {}", exe.display()),
        ))
    }
}
