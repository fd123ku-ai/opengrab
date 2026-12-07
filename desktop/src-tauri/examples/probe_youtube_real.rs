//! YouTube 真实解析冒烟（B-1 回归用）：模拟 commands::probe_url 的真实后端链路
//! —— EngineLocator（含 deno 探测）→ temp_decrypt Cookie → 真实站点 probe。
//! 需引擎目录已装 yt-dlp/ffmpeg/deno（缺失时先跑应用内自检修复）。
//! 用法：cargo run --example probe_youtube_real -- <URL>

use opengrab_lib::engine::{EngineLocator, ENGINE_DIR};
use opengrab_lib::engine::ytdlp::{Engine, YtdlpEngine};

#[tokio::main]
async fn main() {
    let url = std::env::args().nth(1).unwrap_or_else(|| "https://www.youtube.com/watch?v=SWacjygc2Vc".into());
    let data_dir = opengrab_lib::app_data_dir().expect("数据目录");
    let locator = EngineLocator::resolve(&data_dir, None, None).expect("引擎定位");
    println!("program: {}", locator.program.display());
    println!("ffmpeg_dir: {:?}", locator.ffmpeg_dir.as_ref().map(|p| p.display().to_string()));
    println!("js_runtime: {:?}", locator.js_runtime.as_ref().map(|p| p.display().to_string()));

    let engine = YtdlpEngine::new(
        locator.program.clone(),
        locator.prepend_args.clone(),
        locator.ffmpeg_dir.clone(),
        locator.js_runtime.clone(),
    );

    // YouTube Cookie（与 commands::probe_url 相同的临时解密路径）
    let cookie_path = opengrab_lib::cookies::has_cookies(&data_dir, "youtube")
        .then(|| opengrab_lib::cookies::temp_decrypt(&data_dir, "youtube"))
        .transpose()
        .expect("Cookie 临时解密");
    println!("cookies: {:?}", cookie_path.as_ref().map(|p| p.display().to_string()));

    match engine.probe(&url, cookie_path.as_deref(), None).await {
        Ok(info) => {
            println!("标题: {}", info.title);
            println!("作者: {:?}", info.uploader);
            let df = info.display_formats();
            println!("可选清晰度 {} 档，最高 {}p", df.len(), df.first().and_then(|f| f.height).unwrap_or(0));
        }
        Err(e) => {
            eprintln!("probe 失败: code={} message={}", e.code, e.message);
            eprintln!("raw 头 300 字节: {}", &e.raw[..e.raw.len().min(300)]);
            std::process::exit(1);
        }
    }
    if let Some(p) = cookie_path {
        opengrab_lib::cookies::cleanup_temp_cookies(&p);
    }
    let _ = ENGINE_DIR;
}
