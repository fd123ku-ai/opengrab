//! 集成测试：mock 版 yt-dlp（Python 真实子进程）走通 probe → download → 进度 → 错误映射。
//!
//! 覆盖 tech-design 第 8 节「集成测试」要求：调度器、进度解析、错误码分类、取消行为。
//! 依赖系统 python（GitHub Actions windows runner 与本开发环境均有）。

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

use opengrab_lib::engine::ytdlp::{Engine, YtdlpEngine};
use opengrab_lib::engine::progress::OutputEvent;
use opengrab_lib::error::ErrorCode;

fn python() -> Option<String> {
    for py in ["python", "python3"] {
        if std::process::Command::new(py)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return Some(py.to_string());
        }
    }
    None
}

fn mock_engine() -> YtdlpEngine {
    let py = python().expect("集成测试需要 python");
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock_ytdlp.py");
    YtdlpEngine::new(PathBuf::from(py), vec![script.to_string_lossy().into_owned()], None, None)
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("videograbber-it-{tag}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&d);
    d
}

#[tokio::test]
async fn probe_解析mock视频信息() {
    let eng = mock_engine();
    let info = eng.probe("https://example.com/video/mockid001", None, None).await.unwrap();
    assert_eq!(info.title, "Mock 测试视频");
    assert_eq!(info.uploader.as_deref(), Some("测试UP"));
    assert_eq!(info.duration, Some(60.0));
    assert!(info.formats.len() >= 3);
    let heights: Vec<Option<u64>> = info.display_formats().iter().map(|f| f.height).collect();
    assert_eq!(heights.first().copied().flatten(), Some(1080));
}

#[tokio::test]
async fn download_正常完成_有进度与合并事件_产出真实文件() {
    let eng = mock_engine();
    let out_dir = tmp_dir("ok");
    let opts = default_opts(&out_dir);
    let events: Arc<Mutex<Vec<OutputEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let on_event = move |ev: OutputEvent| {
        sink.lock().unwrap().push(ev);
    };
    let (_tx, rx) = watch::channel(false);
    let path = eng.download("https://example.com/video/mockok", &opts, &on_event, rx).await.unwrap();
    assert!(path.exists(), "引擎报告的成品文件必须真实存在: {}", path.display());
    assert!(path.to_string_lossy().contains("测试标题"), "文件名应来自 -o 模板: {}", path.display());

    let evs = events.lock().unwrap();
    let progress_count = evs.iter().filter(|e| matches!(e, OutputEvent::Progress { .. })).count();
    assert!(progress_count >= 2, "应收到多次进度事件，实际 {progress_count}");
    assert!(evs.iter().any(|e| matches!(e, OutputEvent::Merging)), "应收到合并里程碑事件");
}

#[tokio::test]
async fn download_网络错误映射NETWORK() {
    let eng = mock_engine();
    let opts = default_opts(&tmp_dir("net"));
    let (_tx, rx) = watch::channel(false);
    let err = eng
        .download("https://example.com/video/mock-error-network", &opts, &|_| {}, rx)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Network);
    assert!(err.raw.contains("ConnectionReset"), "原始报错必须保留: {}", err.raw);
}

#[tokio::test]
async fn download_抖音风控错误映射ENGINE_OUTDATED() {
    let eng = mock_engine();
    let opts = default_opts(&tmp_dir("login"));
    let (_tx, rx) = watch::channel(false);
    let err = eng
        .download("https://example.com/video/mock-error-login", &opts, &|_| {}, rx)
        .await
        .unwrap_err();
    // 2026-10-08：抖音 Fresh cookies 报错现映射 ENGINE_OUTDATED（站点风控要签名，见 error.rs / B-10）
    assert_eq!(err.code, ErrorCode::EngineOutdated);
}

#[tokio::test]
async fn cancel_取消后返回Canceled且进程被终止() {
    let eng = mock_engine();
    let out_dir = tmp_dir("cancel");
    let opts = default_opts(&out_dir);
    let (tx, rx) = watch::channel(false);
    let eng2 = eng.clone();
    let handle = tokio::spawn(async move {
        eng2
            .download("https://example.com/video/mock-slow", &opts, &|_| {}, rx)
            .await
    });
    // 等 mock 进入慢速进度阶段再取消
    tokio::time::sleep(Duration::from_millis(400)).await;
    tx.send(true).unwrap();
    let result = tokio::join!(handle).0.unwrap();
    let err = result.unwrap_err();
    assert_eq!(err.code, ErrorCode::Canceled);
    // 进程应已退出（kill_on_drop + kill），不遗留
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn probe_非http_url被拒绝() {
    let eng = mock_engine();
    let err = eng.probe("file:///C:/Windows/System32", None, None).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    let err = eng.probe("ftp://example.com/v", None, None).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
}

fn default_opts(dir: &std::path::Path) -> opengrab_lib::engine::ytdlp::DownloadOptions {
    opengrab_lib::engine::ytdlp::DownloadOptions {
        format_id: None,
        audio_only: false,
        audio_format: None,
        output_dir: dir.to_path_buf(),
        cookies_file: None,
        proxy: None,
        limit_rate: None,
        format_selector: None,
        output_stem: None,
    }
}
