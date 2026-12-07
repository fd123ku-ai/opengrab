//! 真实引擎修复冒烟：下载 yt-dlp.exe（镜像+哈希校验）与 FFmpeg（LGPL 构建）安装到引擎目录。
//! 用法：cargo run --example engine_repair_real

use opengrab_lib::updater::Updater;

#[tokio::main]
async fn main() {
    let dir = opengrab_lib::app_data_dir()
        .expect("无法确定数据目录")
        .join(opengrab_lib::engine::ENGINE_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    println!("引擎目录: {}", dir.display());
    let updater = Updater::new(dir.clone(), None);

    // yt-dlp（镜像下载 + SHA2-256 校验 + 原子替换）
    let exe = dir.join("yt-dlp.exe");
    let ver = updater.update(&exe, &[]).await.expect("yt-dlp 安装失败");
    println!("✓ yt-dlp {ver}");

    // FFmpeg（BtbN LGPL 构建 zip 提取）
    let ffdir = updater.install_ffmpeg().await.expect("FFmpeg 安装失败");
    println!("✓ FFmpeg -> {}", ffdir.display());
}
