//! 真实引擎冒烟：用本机 `python -m yt_dlp` 对指定 URL 做一次 probe，验证引擎适配层端到端。
//!
//! 用法：cargo run --example probe_real -- <URL>
//! 默认（无参数）probe B 站热门中的真实视频（shared/test-urls.json 收录）。

use opengrab_lib::engine::ytdlp::{Engine, YtdlpEngine};

#[tokio::main]
async fn main() {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "https://www.bilibili.com/video/BV14Baa6JENd".to_string());
    println!("URL: {url}");

    // 开发机用 python -m yt_dlp（M0 验证过可用）；生产环境走引擎目录 exe
    let engine = YtdlpEngine::new(
        "python".into(),
        vec!["-m".into(), "yt_dlp".into()],
        Some(
            std::env::var("VG_FFMPEG_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_default(),
        )
        .filter(|p| !p.as_os_str().is_empty()),
        None,
    );

    match engine.probe(&url, None, None).await {
        Ok(info) => {
            println!("标题: {}", info.title);
            println!("作者: {}", info.uploader.as_deref().unwrap_or("—"));
            println!("时长: {:?}", info.duration);
            println!("格式数: {}", info.formats.len());
            for f in info.display_formats().iter().take(5) {
                println!("  清晰度: {:?}p {}", f.height.unwrap_or(0), f.ext);
            }
        }
        Err(e) => {
            eprintln!("probe 失败 [{}]: {}", e.code, e.message);
            eprintln!("原始报错: {}", e.raw);
            std::process::exit(1);
        }
    }
}
