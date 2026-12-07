//! 抖音兜底解析（BLOCKERS B-10 / DECISIONS D-17）。
//!
//! 背景：2026-10-08 起抖音 web detail 接口要求逐请求签名（`a_bogus`/`X-Bogus`），
//! yt-dlp 上游未适配（issue #9667），主路径一律失败。本模块走**分享页**路径：
//! 游客 ttwid + `iesdouyin.com/share/video/{id}` 的服务端渲染数据 `_ROUTER_DATA`，
//! 即可拿到标题/作者/封面/时长/无水印直链（2026-10-10 对契约链接集 10/10 实测）。
//! 不需要签名、不需要登录、不需要浏览器。
//!
//! 边界：只负责「解析出直链与元数据」；实际下载仍由 yt-dlp（generic）完成（engine/app.rs）。
//! 该路径依赖平台页面结构，失效时保持错误码 `ENGINE_OUTDATED` 可解释（不误导用户导入 Cookie）。
//!
//! 安全：只读公开分享页；Cookie 仅来自该站点已加密档案的临时解密文件或游客 ttwid；
//! 请求头内容不落日志（日志层另有脱敏兜底）。

use crate::cookies;
use crate::error::{AppError, ErrorCode};
use crate::url;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// 分享页基址（生产为 iesdouyin；测试可注入本地 mock 服务）
pub const SHARE_BASE: &str = "https://www.iesdouyin.com";

/// 移动端 UA：分享页 SSR 按 safari 分支返回（2026-10-10 实测）
const UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";

/// 可提供的标准清晰度档（按短边从源分辨率向下取；`ratio` 参数实测可用：540p/720p/1080p 产出不同码率）
const STANDARD_QUALITIES: [u64; 3] = [1080, 720, 540];

/// 兜底解析结果（单视频）
#[derive(Debug, Clone, PartialEq)]
pub struct DouyinInfo {
    pub id: String,
    pub title: String,
    pub uploader: Option<String>,
    pub cover: Option<String>,
    pub duration_secs: Option<f64>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    /// 无水印直链（`playwm` → `play`）
    pub play_url: String,
    /// 分享页 URL（诊断用）
    pub share_url: String,
}

impl DouyinInfo {
    /// 可用清晰度档位（从源分辨率短边向下取 1080/720/540，降序）
    pub fn quality_options(&self) -> Vec<u64> {
        let Some(short_side) = self.width.into_iter().chain(self.height).min() else {
            return vec![];
        };
        let mut out: Vec<u64> = STANDARD_QUALITIES.iter().copied().filter(|&q| q <= short_side).collect();
        if out.is_empty() {
            // 极小分辨率（短边 < 540）：只给源档
            out.push(short_side);
        }
        out
    }
}

/// 兜底格式 id 约定：`douyin:{quality}p`（如 `douyin:1080p`），供前端选择与下载还原档位。
pub fn format_id_for(quality: u64) -> String {
    format!("douyin:{quality}p")
}

/// 从格式 id 解析清晰度档位（非兜底格式返回 None）
pub fn quality_from_format_id(format_id: &str) -> Option<u64> {
    format_id.strip_prefix("douyin:")?.strip_suffix('p')?.parse().ok()
}

/// 在直链上替换 `ratio` 档位（缺失时追加）
pub fn play_url_with_ratio(play_url: &str, quality: u64) -> String {
    const KEY: &str = "ratio=";
    if let Some(start) = play_url.find(KEY) {
        let rest = &play_url[start + KEY.len()..];
        let end = rest.find('&').unwrap_or(rest.len());
        format!("{}{quality}p{}", &play_url[..start + KEY.len()], &rest[end..])
    } else {
        format!("{play_url}&ratio={quality}p")
    }
}

/// 分享页兜底解析器
#[derive(Debug, Clone)]
pub struct DouyinFallback {
    share_base: String,
}

impl Default for DouyinFallback {
    fn default() -> Self {
        Self::new()
    }
}

impl DouyinFallback {
    pub fn new() -> Self {
        Self { share_base: SHARE_BASE.into() }
    }

    /// 测试/诊断：注入分享页基址（本地 mock 服务）
    pub fn with_share_base(base: impl Into<String>) -> Self {
        Self { share_base: base.into().trim_end_matches('/').to_string() }
    }

    /// 解析抖音单视频：ttwid（站点档案优先，缺失自动生成游客）+ 分享页 SSR 数据。
    pub async fn resolve(
        &self,
        url: &str,
        cookies_file: Option<&Path>,
        proxy: Option<&str>,
    ) -> Result<DouyinInfo, AppError> {
        let id = url::douyin_video_id(url)
            .ok_or_else(|| AppError::new(ErrorCode::Unsupported, "无法从链接中识别抖音视频", url.to_string()))?;
        let share_url = format!("{}/share/video/{}/", self.share_base, id);
        let cookie_header = self.cookie_header(cookies_file).await?;
        let client = build_client(proxy)?;
        let resp = client
            .get(&share_url)
            .header(reqwest::header::COOKIE, cookie_header)
            .send()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network, "抖音分享页请求失败，请检查网络", e.to_string()))?;
        let status = resp.status();
        if status.as_u16() == 404 {
            return Err(AppError::new(
                ErrorCode::Unavailable,
                "该作品不存在或已删除",
                format!("share page 404: {share_url}"),
            ));
        }
        if !status.is_success() {
            return Err(AppError::new(
                ErrorCode::EngineOutdated,
                "抖音分享页访问被拒绝，请稍后重试或等待应用更新",
                format!("share page status {status}: {share_url}"),
            ));
        }
        let html = resp
            .text()
            .await
            .map_err(|e| AppError::new(ErrorCode::Network, "抖音分享页读取失败", e.to_string()))?;
        parse_share_html(&html, &id, &share_url)
    }

    /// 构造请求 Cookie 头：优先使用该站点档案（可能含登录 Cookie）；无 ttwid 时生成游客 ttwid（D-2 注册接口）。
    async fn cookie_header(&self, cookies_file: Option<&Path>) -> Result<String, AppError> {
        let from_file = match cookies_file {
            Some(p) => match std::fs::read(p) {
                Ok(bytes) => String::from_utf8(bytes)
                    .ok()
                    .and_then(|s| cookies::netscape_to_cookie_header(&s)),
                Err(e) => {
                    log::warn!("抖音兜底：Cookie 临时文件读取失败（改用游客 ttwid）: {e}");
                    None
                }
            },
            None => None,
        };
        if let Some(h) = &from_file {
            if h.contains("ttwid=") {
                return Ok(h.clone());
            }
        }
        let ttwid = cookies::fetch_douyin_guest_ttwid().await?;
        Ok(match from_file {
            Some(h) => format!("{h}; ttwid={ttwid}"),
            None => format!("ttwid={ttwid}"),
        })
    }
}

/// 与应用代理策略一致：配置了代理则使用；未配置时显式直连（抖音国内直连，系统代理可能不可用）
fn build_client(proxy: Option<&str>) -> Result<reqwest::Client, AppError> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(UA);
    builder = match proxy.filter(|p| !p.is_empty()) {
        Some(p) => builder.proxy(
            reqwest::Proxy::all(p)
                .map_err(|e| AppError::new(ErrorCode::Network, "代理配置无效", e.to_string()))?,
        ),
        None => builder.no_proxy(),
    };
    builder
        .build()
        .map_err(|e| AppError::new(ErrorCode::Network, "网络初始化失败", e.to_string()))
}

/// 解析分享页 HTML → DouyinInfo（纯函数，单测覆盖真实结构夹具）
pub fn parse_share_html(html: &str, id: &str, share_url: &str) -> Result<DouyinInfo, AppError> {
    let data = extract_router_data(html)?;
    let item = find_video_item(&data)?;
    parse_item(item, id, share_url)
}

fn engine_outdated(message: &'static str, raw: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::EngineOutdated, message, raw)
}

/// 提取 `window._ROUTER_DATA = {...};` 的 JSON 载荷
fn extract_router_data(html: &str) -> Result<Value, AppError> {
    let marker = html
        .find("_ROUTER_DATA")
        .ok_or_else(|| engine_outdated("抖音分享页结构变化，未能读取解析数据", format!("_ROUTER_DATA not found; html_len={}", html.len())))?;
    let eq = html[marker..]
        .find('=')
        .map(|i| marker + i)
        .ok_or_else(|| engine_outdated("抖音分享页结构变化，未能读取解析数据", "_ROUTER_DATA without '='"))?;
    let end = html[eq..]
        .find("</script>")
        .map(|i| eq + i)
        .ok_or_else(|| engine_outdated("抖音分享页结构变化，未能读取解析数据", "_ROUTER_DATA without </script>"))?;
    let raw = html[eq + 1..end].trim();
    let raw = raw.strip_suffix(';').map(str::trim_end).unwrap_or(raw);
    serde_json::from_str(raw).map_err(|e| {
        engine_outdated(
            "抖音分享页数据解析失败",
            format!("{e}; head: {}", &raw[..raw.len().min(120)]),
        )
    })
}

/// 在 loaderData 中找到含 videoInfoRes 的页面对象，并取出第一个作品条目
fn find_video_item(data: &Value) -> Result<&Value, AppError> {
    let page = data
        .get("loaderData")
        .and_then(|v| v.as_object())
        .and_then(|obj| obj.values().find(|v| v.get("videoInfoRes").is_some()))
        .ok_or_else(|| engine_outdated("抖音分享页未返回视频数据（可能风控收紧）", "loaderData/videoInfoRes missing"))?;
    let item = page
        .pointer("/videoInfoRes/item_list/0")
        .ok_or_else(|| AppError::new(ErrorCode::Unavailable, "该作品不存在、已删除或不可访问", "empty item_list"))?;
    if item.get("images").map(|v| !v.is_null()).unwrap_or(false) {
        return Err(AppError::new(ErrorCode::Unsupported, "暂不支持抖音图集作品", "images non-null"));
    }
    if item.pointer("/risk_infos/reflow_unplayable").and_then(|v| v.as_u64()) == Some(1) {
        return Err(AppError::new(ErrorCode::Unavailable, "该作品当前不可播放", "reflow_unplayable=1"));
    }
    Ok(item)
}

fn parse_item(item: &Value, id: &str, share_url: &str) -> Result<DouyinInfo, AppError> {
    let desc = item.get("desc").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let title = if desc.is_empty() { format!("抖音视频 {id}") } else { desc };
    let uploader = item.pointer("/author/nickname").and_then(|v| v.as_str()).map(str::to_string);
    let cover = item.pointer("/video/cover/url_list/0").and_then(|v| v.as_str()).map(str::to_string);
    let duration_secs = item.pointer("/video/duration").and_then(|v| v.as_u64()).map(|ms| ms as f64 / 1000.0);
    let width = item.pointer("/video/width").and_then(|v| v.as_u64());
    let height = item.pointer("/video/height").and_then(|v| v.as_u64());
    let raw_play = item.pointer("/video/play_addr/url_list/0").and_then(|v| v.as_str()).unwrap_or("");
    // 已删除/受限作品：url_list 为空或 video_id 为空（实测样本：`playwm/?video_id=&ratio=720p`）
    if raw_play.is_empty() || raw_play.contains("video_id=&") || raw_play.ends_with("video_id=") {
        return Err(AppError::new(
            ErrorCode::Unavailable,
            "该作品当前不可播放（可能被删除或限制）",
            format!("empty play addr; url={raw_play}"),
        ));
    }
    let play_url = raw_play.replace("/playwm/", "/play/");
    Ok(DouyinInfo {
        id: id.to_string(),
        title,
        uploader,
        cover,
        duration_secs,
        width,
        height,
        play_url,
        share_url: share_url.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // 真实分享页结构夹具（2026-10-10 抓取契约链接 1 的 SSR 数据，裁剪体积、保留字段结构）
    const OK_HTML: &str = include_str!("../../tests/fixtures/douyin_share_ok.html");
    const SHELL_HTML: &str = include_str!("../../tests/fixtures/douyin_share_shell.html");
    const EMPTY_HTML: &str = include_str!("../../tests/fixtures/douyin_share_empty.html");
    const IMAGES_HTML: &str = include_str!("../../tests/fixtures/douyin_share_images.html");

    const SHARE_URL: &str = "https://www.iesdouyin.com/share/video/7683059861450984738/";

    fn sample_info(width: Option<u64>, height: Option<u64>) -> DouyinInfo {
        DouyinInfo {
            id: "7683059861450984738".into(),
            title: "标题".into(),
            uploader: None,
            cover: None,
            duration_secs: None,
            width,
            height,
            play_url: "https://aweme.snssdk.com/aweme/v1/play/?video_id=x".into(),
            share_url: SHARE_URL.into(),
        }
    }

    #[test]
    fn 解析真实结构夹具() {
        let info = parse_share_html(OK_HTML, "7683059861450984738", SHARE_URL).unwrap();
        assert_eq!(info.id, "7683059861450984738");
        assert!(info.title.starts_with("挑战一个月"), "标题应来自 desc: {}", info.title);
        assert_eq!(info.uploader.as_deref(), Some("智鑫学长"));
        assert!(info.cover.as_deref().unwrap().starts_with("https://p11-sign.douyinpic.com/"));
        assert_eq!(info.duration_secs, Some(1959.351));
        assert_eq!((info.width, info.height), (Some(1922), Some(1080)));
        // 无水印：playwm → play
        assert!(!info.play_url.contains("/playwm/"));
        assert!(info.play_url.contains("/aweme/v1/play/"));
        assert!(info.play_url.contains("video_id=v0d00fg10000dafrauvog65k001u99b0"));
        assert_eq!(info.quality_options(), vec![1080, 720, 540]);
    }

    #[test]
    fn 无ssr数据_引擎过时() {
        let err = parse_share_html(SHELL_HTML, "7683059861450984738", SHARE_URL).unwrap_err();
        assert_eq!(err.code, ErrorCode::EngineOutdated);
    }

    #[test]
    fn 空item_list_不可用() {
        let err = parse_share_html(EMPTY_HTML, "1", SHARE_URL).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unavailable);
    }

    #[test]
    fn 图集作品_不支持() {
        let err = parse_share_html(IMAGES_HTML, "1", SHARE_URL).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
    }

    #[test]
    fn 已删除作品_空直链_不可用() {
        let html = r#"<html><body><script>window._ROUTER_DATA = {"loaderData":{"video_(id)/page":{"videoInfoRes":{"item_list":[{"desc":"x","video":{"play_addr":{"url_list":["https://aweme.snssdk.com/aweme/v1/playwm/?video_id=&ratio=720p"]}}}]}}}};</script></body></html>"#;
        let err = parse_share_html(html, "1", SHARE_URL).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unavailable);
    }

    #[test]
    fn 结构缺失_引擎过时() {
        assert_eq!(parse_share_html("<html></html>", "1", SHARE_URL).unwrap_err().code, ErrorCode::EngineOutdated);
    }

    #[test]
    fn 清晰度档位按短边() {
        // 横屏 1922x1080 与竖屏 1080x1920 都以短边 1080 为准
        assert_eq!(sample_info(Some(1922), Some(1080)).quality_options(), vec![1080, 720, 540]);
        assert_eq!(sample_info(Some(1080), Some(1920)).quality_options(), vec![1080, 720, 540]);
        // 720p 源不给 1080p 档
        assert_eq!(sample_info(Some(720), Some(1280)).quality_options(), vec![720, 540]);
        // 极小分辨率只给源档
        assert_eq!(sample_info(Some(480), Some(854)).quality_options(), vec![480]);
        // 分辨率缺失时无可选档
        assert!(sample_info(None, None).quality_options().is_empty());
    }

    #[test]
    fn 直链ratio替换与追加() {
        let u = "https://aweme.snssdk.com/aweme/v1/play/?line=0&ratio=720p&video_id=x";
        assert_eq!(
            play_url_with_ratio(u, 1080),
            "https://aweme.snssdk.com/aweme/v1/play/?line=0&ratio=1080p&video_id=x"
        );
        // ratio 在末尾
        assert_eq!(play_url_with_ratio("https://x/play/?video_id=y&ratio=540p", 720), "https://x/play/?video_id=y&ratio=720p");
        // 无 ratio 追加
        assert_eq!(play_url_with_ratio("https://x/play/?video_id=y", 540), "https://x/play/?video_id=y&ratio=540p");
    }

    #[test]
    fn 格式id往返() {
        assert_eq!(format_id_for(1080), "douyin:1080p");
        assert_eq!(quality_from_format_id("douyin:1080p"), Some(1080));
        assert_eq!(quality_from_format_id("1080p-mock"), None);
        assert_eq!(quality_from_format_id("douyin:abc"), None);
        assert_eq!(quality_from_format_id("douyin:"), None);
    }
}
