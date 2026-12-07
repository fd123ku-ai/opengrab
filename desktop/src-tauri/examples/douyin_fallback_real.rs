//! 真实站点冒烟：抖音兜底解析（D-17）——分享页 + ttwid → 元数据/无水印直链；
//! 可选走完整下载（兜底直链由 yt-dlp generic 下载）。
//!
//! 用法：
//!   cargo run --example douyin_fallback_real -- <URL>                 # probe（主路径失败→兜底），打印元数据与清晰度
//!   cargo run --example douyin_fallback_real -- --download <URL>      # 真实下载到临时目录（需要 yt-dlp）
//!   cargo run --example douyin_fallback_real -- --fallback <URL>      # 只跑分享页兜底解析（不需要 yt-dlp）
//!   cargo run --example douyin_fallback_real -- --batch               # 遍历 shared/test-urls.json 抖音契约链接，输出兜底成功率（发布前回归）
//!
//! 说明：解析不需要任何 Cookie 配置（内部自动生成游客 ttwid）；下载需要本机引擎目录有 yt-dlp.exe，
//! 或设置 VG_YTDLP_PY=1 用 `python -m yt_dlp`（开发机）。

use opengrab_lib::engine::app::AppEngine;
use opengrab_lib::engine::douyin_fallback::DouyinFallback;
use opengrab_lib::engine::ytdlp::{DownloadOptions, Engine, YtdlpEngine};
use opengrab_lib::naming::build_file_stem;
use opengrab_lib::url;

fn default_url() -> String {
    // shared/test-urls.json 契约链接 1（长口播，用于 ASR 回归）
    "https://www.douyin.com/video/7683059861450984738".to_string()
}

fn ytdlp_engine() -> YtdlpEngine {
    // 开发机优先 python -m yt_dlp（VG_YTDLP_PY=1）；否则找引擎目录 exe；再不行给占位（仅 --fallback 可用）
    if std::env::var("VG_YTDLP_PY").map(|v| v == "1").unwrap_or(false) {
        return YtdlpEngine::new("python".into(), vec!["-m".into(), "yt_dlp".into()], None, None);
    }
    let exe = dirs_data_local().join("OpenGrab").join("engine").join("yt-dlp.exe");
    if exe.exists() {
        let ffmpeg = dirs_data_local().join("OpenGrab").join("engine").join("ffmpeg");
        return YtdlpEngine::new(exe, vec![], Some(ffmpeg).filter(|p| p.exists()), None);
    }
    eprintln!("提示：未找到引擎 yt-dlp.exe（可设 VG_YTDLP_PY=1 用 python -m yt_dlp）；仅 --fallback 模式可跑");
    YtdlpEngine::new("yt-dlp".into(), vec![], None, None)
}

fn dirs_data_local() -> std::path::PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mode, url) = match args.as_slice() {
        [mode] if mode == "--batch" => ("batch", String::new()),
        [mode, url] if mode == "--download" || mode == "--fallback" => (mode.as_str(), url.clone()),
        [url] => ("probe", url.clone()),
        [] => ("probe", default_url()),
        _ => {
            eprintln!("用法：cargo run --example douyin_fallback_real -- [--download|--fallback] <URL> | --batch");
            std::process::exit(2);
        }
    };
    if mode != "batch" {
        println!("URL: {url}（模式 {mode}）");
    }

    // --batch：遍历 shared/test-urls.json 的抖音契约链接，输出兜底解析成功率（发布前回归用）
    if mode == "batch" {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../shared/test-urls.json");
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("读取契约链接集失败 {}: {e}", path.display());
                std::process::exit(2);
            }
        };
        let v: serde_json::Value = serde_json::from_str(&text).expect("test-urls.json 解析失败");
        let urls: Vec<String> = v["sites"]["douyin"]["base_urls"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        if urls.is_empty() {
            eprintln!("契约链接集为空");
            std::process::exit(2);
        }
        let fallback = DouyinFallback::new();
        let mut ok = 0usize;
        for u in &urls {
            match fallback.resolve(u, None, None).await {
                Ok(info) => {
                    ok += 1;
                    let t: String = info.title.chars().take(24).collect();
                    println!("OK   {u}  {t}  档位={:?}", info.quality_options());
                }
                Err(e) => println!("FAIL {u}  [{}] {}", e.code, e.message),
            }
            // 礼貌间隔，避免高频请求
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        println!("兜底解析成功率: {ok}/{}", urls.len());
        std::process::exit(if ok * 100 >= urls.len() * 80 { 0 } else { 1 });
    }

    // --fallback：只验证分享页解析（不经过引擎）
    if mode == "--fallback" {
        match DouyinFallback::new().resolve(&url, None, None).await {
            Ok(info) => {
                println!("[兜底] id: {}", info.id);
                println!("[兜底] 标题: {}", info.title);
                println!("[兜底] 作者: {}", info.uploader.as_deref().unwrap_or("—"));
                println!("[兜底] 时长: {:?}s", info.duration_secs);
                println!("[兜底] 分辨率: {:?}x{:?}", info.width, info.height);
                println!("[兜底] 清晰度档: {:?}", info.quality_options());
                println!("[兜底] 封面: {}", info.cover.as_deref().unwrap_or("—"));
                println!("[兜底] 直链: {}", info.play_url);
                return;
            }
            Err(e) => {
                eprintln!("兜底解析失败 [{}]: {}", e.code, e.message);
                eprintln!("原始报错: {}", e.raw);
                std::process::exit(1);
            }
        }
    }

    let engine = AppEngine::new(ytdlp_engine());
    let info = match engine.probe(&url, None, None).await {
        Ok(i) => i,
        Err(e) => {
            eprintln!("probe 失败 [{}]: {}", e.code, e.message);
            eprintln!("原始报错: {}", e.raw);
            std::process::exit(1);
        }
    };
    println!("标题: {}", info.title);
    println!("作者: {}", info.uploader.as_deref().unwrap_or("—"));
    println!("时长: {:?}", info.duration);
    println!("格式数: {}", info.formats.len());
    for f in info.display_formats().iter().take(6) {
        println!("  清晰度: {:?}p {}（{}）", f.height.unwrap_or(0), f.ext, f.format_id);
    }

    if mode == "--download" {
        let dir = std::env::temp_dir().join("opengrab-douyin-real");
        std::fs::create_dir_all(&dir).expect("创建临时目录失败");
        let vid = url::douyin_video_id(&url).unwrap_or_default();
        let stem = build_file_stem(info.uploader.as_deref(), &info.title, &vid);
        let opts = DownloadOptions {
            output_dir: dir.clone(),
            output_stem: Some(stem),
            format_id: info.formats.first().map(|f| f.format_id.clone()),
            ..Default::default()
        };
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let on_event = |ev: opengrab_lib::engine::progress::OutputEvent| {
            if let opengrab_lib::engine::progress::OutputEvent::Progress { task_progress: p } = ev {
                if let (Some(d), Some(t)) = (p.downloaded_bytes, p.total_bytes) {
                    if t > 0 {
                        print!("\r进度: {:.1}%", d as f64 / t as f64 * 100.0);
                    }
                }
            }
        };
        match engine.download(&url, &opts, &on_event, rx).await {
            Ok(path) => {
                println!();
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                println!("下载完成: {}（{} 字节）", path.display(), size);
            }
            Err(e) => {
                eprintln!("\n下载失败 [{}]: {}", e.code, e.message);
                eprintln!("原始报错: {}", e.raw);
                std::process::exit(1);
            }
        }
    }
}
