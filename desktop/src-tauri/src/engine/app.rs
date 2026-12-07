//! 组合引擎：yt-dlp 主路径 + 抖音兜底解析（BLOCKERS B-10 / DECISIONS D-17）。
//!
//! 引擎选择顺序（tech-design 3 节）：`yt-dlp` →（失败且站点为抖音）`douyin_fallback`。
//! 选择逻辑在本层；UI 与调度器不感知具体引擎。
//!
//! - probe：yt-dlp 失败且为抖音 → 分享页兜底解析（标题/作者/封面/时长 + 清晰度档位）；
//! - download：抖音任务先按主路径尝试（上游修复后自动恢复）；已知失败（风控签名等）→
//!   兜底解析出新鲜直链（直链有时效，下载前重新解析），再交给 yt-dlp（generic）完成下载——
//!   进度、暂停/恢复（.part 续传）、取消语义与主路径完全一致；
//! - download_subtitle：直接委托 yt-dlp（抖音无平台字幕，走 ASR，见 D-15）。

use crate::engine::douyin_fallback::{self, DouyinFallback, DouyinInfo};
use crate::engine::progress::OutputEvent;
use crate::engine::ytdlp::{DownloadOptions, Engine, VideoFormat, VideoInfo, YtdlpEngine};
use crate::error::{AppError, ErrorCode};
use crate::url::{site_of, Site};
use std::path::{Path, PathBuf};
use tokio::sync::watch;

/// 应用组合引擎（调度器 / 文案服务 / 命令层统一使用）
pub struct AppEngine {
    ytdlp: YtdlpEngine,
    fallback: DouyinFallback,
}

impl AppEngine {
    pub fn new(ytdlp: YtdlpEngine) -> Self {
        Self { ytdlp, fallback: DouyinFallback::new() }
    }

    /// 测试/诊断：注入兜底解析器（本地 mock 分享页）
    pub fn with_fallback(ytdlp: YtdlpEngine, fallback: DouyinFallback) -> Self {
        Self { ytdlp, fallback }
    }

    /// 底层 yt-dlp 引擎（自检/修复/更新命令使用）
    pub fn ytdlp(&self) -> &YtdlpEngine {
        &self.ytdlp
    }
}

impl Engine for AppEngine {
    async fn probe(&self, url: &str, cookies: Option<&Path>, proxy: Option<&str>) -> Result<VideoInfo, AppError> {
        match self.ytdlp.probe(url, cookies, proxy).await {
            Ok(info) => Ok(info),
            Err(e) if site_of(url) == Site::Douyin => {
                log::info!("抖音主路径解析失败（{}），改用兜底解析", e.code);
                match self.fallback.resolve(url, cookies, proxy).await {
                    Ok(info) => Ok(fallback_video_info(&info)),
                    Err(fallback_err) => {
                        // 两路原始报错都进日志；返回兜底错误（对抖音更准确），避免误导用户导入 Cookie
                        log::warn!(
                            "抖音兜底解析失败 code={} raw={}（主路径 code={} raw={}）",
                            fallback_err.code,
                            fallback_err.raw,
                            e.code,
                            e.raw
                        );
                        Err(fallback_err)
                    }
                }
            }
            Err(e) => Err(e),
        }
    }

    async fn download(
        &self,
        url: &str,
        opts: &DownloadOptions,
        on_event: &(dyn Fn(OutputEvent) + Send + Sync),
        cancel: watch::Receiver<bool>,
    ) -> Result<PathBuf, AppError> {
        if site_of(url) != Site::Douyin {
            return self.ytdlp.download(url, opts, on_event, cancel).await;
        }
        // 抖音：先按主路径尝试（上游修复后自动恢复原路径）；已知失败转兜底直链。
        // 取消/引擎损坏/磁盘类错误不重试兜底（兜底同样依赖 yt-dlp 下载与磁盘）。
        match self.ytdlp.download(url, opts, on_event, cancel.clone()).await {
            Ok(path) => Ok(path),
            Err(e) if matches!(e.code, ErrorCode::Canceled | ErrorCode::EngineBroken | ErrorCode::Disk) => Err(e),
            Err(e) => {
                log::info!("抖音主路径下载失败（{}），改用兜底直链下载", e.code);
                let info = self
                    .fallback
                    .resolve(url, opts.cookies_file.as_deref(), opts.proxy.as_deref())
                    .await?;
                if *cancel.borrow() {
                    return Err(AppError::canceled());
                }
                let quality = pick_quality(opts, &info);
                let direct = match quality {
                    Some(q) => douyin_fallback::play_url_with_ratio(&info.play_url, q),
                    None => info.play_url.clone(),
                };
                let mut direct_opts = opts.clone();
                // 直链为单流：格式选择器/格式 id 无意义；音频抽取（-x）与命名（output_stem）保持不变
                direct_opts.format_id = None;
                direct_opts.format_selector = None;
                self.ytdlp.download(&direct, &direct_opts, on_event, cancel).await
            }
        }
    }

    fn download_subtitle(
        &self,
        url: &str,
        lang: &str,
        automatic: bool,
        dest_dir: &Path,
        cookies: Option<&Path>,
        proxy: Option<&str>,
        cancel: watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = Result<PathBuf, AppError>> + Send {
        // 平台字幕能力属 yt-dlp（抖音实测无字幕轨，走 ASR；B 站/YouTube 正常委托）
        self.ytdlp.download_subtitle(url, lang, automatic, dest_dir, cookies, proxy, cancel)
    }
}

/// 选择兜底直链的清晰度档位：
/// 1) 用户显式选择（`douyin:{q}p`）→ 该档；
/// 2) ASR 音频路径（`format_selector` 指定，如 `wa/w`）→ 最低档（抖音无纯音频流，取最小合流，D-15）；
/// 3) 其他（最佳画质）→ 最高档。
fn pick_quality(opts: &DownloadOptions, info: &DouyinInfo) -> Option<u64> {
    if let Some(q) = opts.format_id.as_deref().and_then(douyin_fallback::quality_from_format_id) {
        return Some(q);
    }
    if opts.format_selector.is_some() {
        return info.quality_options().last().copied();
    }
    info.quality_options().first().copied()
}

/// 兜底解析结果 → 统一 VideoInfo（合成格式：`douyin:{quality}p`，标注「无水印」）
fn fallback_video_info(info: &DouyinInfo) -> VideoInfo {
    let formats = info
        .quality_options()
        .into_iter()
        .map(|q| VideoFormat {
            format_id: douyin_fallback::format_id_for(q),
            ext: "mp4".into(),
            height: Some(q),
            fps: None,
            vcodec: Some("h264".into()),
            acodec: Some("aac".into()),
            filesize: None,
            filesize_approx: None,
            tbr: None,
            note: Some("无水印".into()),
        })
        .collect();
    VideoInfo {
        id: info.id.clone(),
        title: info.title.clone(),
        uploader: info.uploader.clone(),
        duration: info.duration_secs,
        thumbnail: info.cover.clone(),
        webpage_url: Some(format!("https://www.douyin.com/video/{}", info.id)),
        url: None,
        formats,
        is_playlist: false,
        entries: vec![],
        subtitles: Default::default(),
        automatic_captions: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_info() -> DouyinInfo {
        DouyinInfo {
            id: "7683059861450984738".into(),
            title: "标题".into(),
            uploader: Some("作者".into()),
            cover: None,
            duration_secs: Some(60.0),
            width: Some(1922),
            height: Some(1080),
            play_url: "https://aweme.snssdk.com/aweme/v1/play/?video_id=x".into(),
            share_url: "https://www.iesdouyin.com/share/video/7683059861450984738/".into(),
        }
    }

    #[test]
    fn 兜底档位_显式选择优先() {
        let info = sample_info();
        let opts = DownloadOptions { format_id: Some("douyin:720p".into()), ..Default::default() };
        assert_eq!(pick_quality(&opts, &info), Some(720));
    }

    #[test]
    fn 兜底档位_asr取最低_默认取最高() {
        let info = sample_info();
        // 最佳画质（format_id 为 None 或非兜底格式）→ 最高档
        assert_eq!(pick_quality(&DownloadOptions::default(), &info), Some(1080));
        let stale = DownloadOptions { format_id: Some("download_addr-0".into()), ..Default::default() };
        assert_eq!(pick_quality(&stale, &info), Some(1080));
        // ASR 音频路径（format_selector 指定）→ 最低档（D-15：最低成本合流）
        let asr = DownloadOptions { format_selector: Some("wa/w".into()), ..Default::default() };
        assert_eq!(pick_quality(&asr, &info), Some(540));
    }

    #[test]
    fn 合成videoinfo_清晰度档位与元数据() {
        let info = sample_info();
        let vi = fallback_video_info(&info);
        assert_eq!(vi.id, "7683059861450984738");
        assert_eq!(vi.uploader.as_deref(), Some("作者"));
        assert_eq!(vi.webpage_url.as_deref(), Some("https://www.douyin.com/video/7683059861450984738"));
        let ids: Vec<&str> = vi.formats.iter().map(|f| f.format_id.as_str()).collect();
        assert_eq!(ids, vec!["douyin:1080p", "douyin:720p", "douyin:540p"]);
        assert!(vi.formats.iter().all(|f| f.note.as_deref() == Some("无水印")));
        assert!(vi.subtitles.is_empty() && vi.automatic_captions.is_empty());
    }
}
