//! 集成测试：抖音兜底解析（D-17）——本地 mock 分享页 + mock yt-dlp 真实子进程。
//!
//! 覆盖：主路径失败 → 分享页兜底解析 → 合成清晰度档位 → 直链下载（进度 / 预生成主名 / 产出文件）；
//! 兜底同样失败时的错误码；非抖音链接不触发兜底。
//! 依赖系统 python（与 integration.rs 相同）。

#![cfg(windows)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

use opengrab_lib::engine::app::AppEngine;
use opengrab_lib::engine::douyin_fallback::DouyinFallback;
use opengrab_lib::engine::progress::OutputEvent;
use opengrab_lib::engine::ytdlp::{DownloadOptions, Engine, YtdlpEngine};
use opengrab_lib::error::ErrorCode;

const OK_HTML: &str = include_str!("fixtures/douyin_share_ok.html");
const SHELL_HTML: &str = include_str!("fixtures/douyin_share_shell.html");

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

fn mock_ytdlp() -> YtdlpEngine {
    let py = python().expect("集成测试需要 python");
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock_ytdlp.py");
    YtdlpEngine::new(PathBuf::from(py), vec![script.to_string_lossy().into_owned()], None, None)
}

/// 本地 mock 分享页服务（只处理请求头部，固定返回给定 HTML）
fn spawn_share_server(body: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 8192];
            let _ = s.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });
    port
}

fn engine_with_share(port: u16) -> AppEngine {
    AppEngine::with_fallback(
        mock_ytdlp(),
        DouyinFallback::with_share_base(format!("http://127.0.0.1:{port}")),
    )
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("opengrab-dy-fb-{tag}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// 主路径失败（mock-error-login → ENGINE_OUTDATED）且 id 可被兜底解析提取
const DOUYIN_URL: &str = "https://www.douyin.com/video/7683059861450984738?mock-error-login";

#[tokio::test]
async fn probe_抖音主路径失败_兜底解析成功() {
    let port = spawn_share_server(OK_HTML);
    let eng = engine_with_share(port);
    let info = eng.probe(DOUYIN_URL, None, None).await.unwrap();
    assert_eq!(info.id, "7683059861450984738");
    assert!(info.title.starts_with("挑战一个月"), "标题应来自分享页: {}", info.title);
    assert_eq!(info.uploader.as_deref(), Some("智鑫学长"));
    assert_eq!(info.duration, Some(1959.351));
    // 合成清晰度档位（短边 1080 → 1080/720/540）
    let ids: Vec<&str> = info.formats.iter().map(|f| f.format_id.as_str()).collect();
    assert_eq!(ids, vec!["douyin:1080p", "douyin:720p", "douyin:540p"]);
    assert_eq!(info.display_formats().first().unwrap().height, Some(1080));
    assert!(info.thumbnail.is_some(), "封面应来自分享页");
}

#[tokio::test]
async fn download_抖音主路径失败_兜底直链下载产出文件() {
    let port = spawn_share_server(OK_HTML);
    let eng = engine_with_share(port);
    let out_dir = tmp_dir("ok");
    let opts = DownloadOptions {
        output_dir: out_dir.clone(),
        output_stem: Some("智鑫学长-网络课第一集 [7683059861450984738]".into()),
        format_id: Some("douyin:720p".into()),
        ..Default::default()
    };
    let events: Arc<Mutex<Vec<OutputEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let on_event = move |ev: OutputEvent| {
        sink.lock().unwrap().push(ev);
    };
    let (_tx, rx) = watch::channel(false);
    let path = eng.download(DOUYIN_URL, &opts, &on_event, rx).await.unwrap();
    assert!(path.exists(), "兜底下载必须产出真实文件: {}", path.display());
    assert!(
        path.to_string_lossy().contains("网络课第一集"),
        "应使用预生成主名（output_stem）: {}",
        path.display()
    );
    let evs = events.lock().unwrap();
    assert!(
        evs.iter().any(|e| matches!(e, OutputEvent::Progress { .. })),
        "兜底直链下载也应上报进度"
    );
}

#[tokio::test]
async fn probe_抖音兜底也失败_返回引擎过时() {
    let port = spawn_share_server(SHELL_HTML);
    let eng = engine_with_share(port);
    let err = eng.probe(DOUYIN_URL, None, None).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::EngineOutdated);
}

#[tokio::test]
async fn 非抖音链接不触发兜底() {
    let port = spawn_share_server(OK_HTML);
    let eng = engine_with_share(port);
    // 非抖音成功：走主路径
    let info = eng.probe("https://example.com/video/mockid001", None, None).await.unwrap();
    assert_eq!(info.title, "Mock 测试视频");
    // 非抖音失败：直接返回主路径错误，不触发兜底
    let err = eng
        .probe("https://example.com/video/mock-error-network", None, None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Network);
}
