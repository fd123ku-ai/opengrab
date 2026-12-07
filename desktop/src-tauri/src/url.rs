//! 链接提取与站点识别（PRD F-01/F-02/F-03，tech-design 6.1）。
//!
//! 职责：从文本提取 URL → 规范化（抖音 share/forward 归一化，见 DECISIONS.md D-3）
//! → 识别站点 → 短链展开（v.douyin.com、b23.tv、youtu.be）。
//! 展开只允许 http(s)、最多 5 跳、总超时限制。

use crate::error::{AppError, ErrorCode};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Duration;

const MAX_REDIRECTS: usize = 5;
const EXPAND_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Site {
    Bilibili,
    Douyin,
    Youtube,
    Other,
}

/// 从一段文本中提取全部 http(s) URL（PRD F-02：抖音分享文本整段粘贴）。
pub fn extract_urls(text: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"https?://[^\s\x{4e00}-\x{9fff}\x{3000}-\x{303f}\x{ff00}-\x{ffef}]+").unwrap());
    re.find_iter(text)
        .map(|m| trim_trailing_punctuation(m.as_str()))
        .filter(|s| !s.is_empty())
        .collect()
}

/// 去除 URL 末尾的中英文标点与未配对括号。
fn trim_trailing_punctuation(url: &str) -> String {
    let mut s = url.trim_end_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | '"' | '\'' | ')' | ']' | '}' | '》' | '」' | '』' | '，' | '。' | '；' | '！' | '？' | '）' | '【' | '、'
        )
    })
    .to_string();
    // 「复制此链接，打开抖音」类文本常用中文全角引号包裹；上面已处理右括号，这里处理配对括号内嵌 URL
    while s.ends_with('(') || s.ends_with('【') {
        s.pop();
    }
    s
}

/// URL 必须是 http(s)（AGENTS.md 硬性规则 2：传给 yt-dlp 前校验）。
pub fn ensure_http_s(url: &str) -> Result<(), AppError> {
    let ok = url.starts_with("http://") || url.starts_with("https://");
    if ok {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::Unsupported,
            "仅支持 http(s) 链接",
            format!("invalid scheme: {url}"),
        ))
    }
}

/// 识别站点（按域名，tech-design 6.1）。
pub fn site_of(url: &str) -> Site {
    let host = host_of(url).to_lowercase();
    let h = host.as_str();
    if h == "bilibili.com" || h.ends_with(".bilibili.com") || h == "b23.tv" || h.ends_with(".b23.tv") {
        Site::Bilibili
    } else if h == "douyin.com"
        || h.ends_with(".douyin.com")
        || h == "iesdouyin.com"
        || h.ends_with(".iesdouyin.com")
    {
        Site::Douyin
    } else if h == "youtube.com" || h.ends_with(".youtube.com") || h == "youtu.be" || h.ends_with(".youtu.be") {
        Site::Youtube
    } else {
        Site::Other
    }
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..host_end];
    host.split('@').next_back().unwrap_or(host)
}

/// 是否为已知短链域名。
pub fn is_short_link(url: &str) -> bool {
    let host = host_of(url).to_lowercase();
    matches!(
        host.as_str(),
        "v.douyin.com" | "b23.tv" | "youtu.be"
    )
}

/// youtu.be 由 yt-dlp 直接解析，避免应用在尚未设置引擎代理时先发网络请求。
pub fn needs_short_link_expansion(url: &str) -> bool {
    is_short_link(url) && site_of(url) != Site::Youtube
}

/// 规范化 URL：抖音分享路径归一化 + 去除追踪参数（保留站点必需参数）。
///
/// 实测依据（M0）：`v.douyin.com/{code}` 展开后为
/// `https://www.douyin.com/share/forward/{id}/?region=CN&...`，yt-dlp 不支持该路径，
/// 必须归一化为 `https://www.douyin.com/video/{id}`（DECISIONS.md D-3）。
/// `iesdouyin.com/share/video/{id}` 同理。
pub fn normalize(url: &str) -> String {
    let mut url = url.to_string();

    // iesdouyin 分享页 → www.douyin.com/video/{id}
    if let Some(id) = capture_id(&url, r"iesdouyin\.com/share/video/(\d{15,20})") {
        url = format!("https://www.douyin.com/video/{id}");
    }
    // share/forward/{id} → video/{id}
    if let Some(id) = capture_id(&url, r"douyin\.com/share/forward/(\d{15,20})") {
        url = format!("https://www.douyin.com/video/{id}");
    }
    // youtu.be/{id} 保留原样（yt-dlp 支持）；b23.tv 交由展开处理
    url
}

fn capture_id(url: &str, pattern: &str) -> Option<String> {
    static CACHE: OnceLock<Regex> = OnceLock::new();
    let _ = &CACHE; // 动态 pattern 无法缓存单个 Regex；小函数每调用编译一次代价可接受
    Regex::new(pattern).ok()?.captures(url)?.get(1).map(|m| m.as_str().to_string())
}

/// 抖音视频 id（15–20 位数字）。用于抖音兜底解析（D-17）与下载文件名主名构造。
///
/// 兼容三种真实路径形态（规范化前/后）：
/// - `https://www.douyin.com/video/{id}`（规范化后的标准形态）
/// - `https://www.iesdouyin.com/share/video/{id}`
/// - `https://www.douyin.com/share/forward/{id}`
pub fn douyin_video_id(url: &str) -> Option<String> {
    capture_id(url, r"douyin\.com/video/(\d{15,20})")
        .or_else(|| capture_id(url, r"douyin\.com/share/video/(\d{15,20})"))
        .or_else(|| capture_id(url, r"douyin\.com/share/forward/(\d{15,20})"))
}

/// 展开短链（HEAD 优先，失败退 GET；最多 5 跳；5s 超时；仅 http(s)）。
pub async fn expand_short_link(url: &str) -> Result<String, AppError> {
    ensure_http_s(url)?;
    if !is_short_link(url) {
        return Ok(url.to_string());
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(MAX_REDIRECTS))
        .timeout(EXPAND_TIMEOUT)
        .connect_timeout(EXPAND_TIMEOUT)
        // 短链服务对无 UA 请求可能返回 403，用常规浏览器 UA
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36")
        .build()
        .map_err(|e| AppError::new(ErrorCode::Network, "网络初始化失败", e.to_string()))?;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| AppError::new(ErrorCode::Network, "短链展开失败，请检查网络", e.to_string()))?;

    // 请求链经过重定向后，最终 URL 即展开结果
    let final_url = resp.url().to_string();
    // 某些短链 200 返回跳转页而非重定向，此时用最终 URL 兜底
    Ok(normalize(&final_url))
}

/// 高层入口：从文本提取第一个 URL → 规范化。返回 (规范化后的 url, 站点)。
pub fn parse_first(text: &str) -> Result<(String, Site), AppError> {
    let url = extract_urls(text)
        .into_iter()
        .next()
        .ok_or_else(|| AppError::new(ErrorCode::Unsupported, "未在输入中找到链接", text.to_string()))?;
    ensure_http_s(&url)?;
    let normalized = normalize(&url);
    let site = site_of(&normalized);
    Ok((normalized, site))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 从抖音分享文本提取链接_真实样本() {
        let text = "8.47 复制打开抖音，看看【XXX的作品】真的会谢 https://v.douyin.com/sLDScR/ 复制此链接，打开抖音，直接观看视频！";
        let urls = extract_urls(text);
        assert_eq!(urls, vec!["https://v.douyin.com/sLDScR/"]);
    }

    #[test]
    fn 提取时去除中文标点与句尾标点() {
        assert_eq!(extract_urls("看这个 https://www.bilibili.com/video/BV14Baa6JENd，很好看"), vec!["https://www.bilibili.com/video/BV14Baa6JENd"]);
        assert_eq!(extract_urls("https://youtu.be/abc123。"), vec!["https://youtu.be/abc123"]);
        assert_eq!(extract_urls("（https://example.com/x）"), vec!["https://example.com/x"]);
    }

    #[test]
    fn 多行多链接全部提取() {
        let text = "https://www.bilibili.com/video/BV1V6ho6cEQw\nhttps://youtu.be/xyz789";
        assert_eq!(extract_urls(text).len(), 2);
    }

    #[test]
    fn 非链接文本提取为空() {
        assert!(extract_urls("这不是链接，纯属一段文本").is_empty());
    }

    #[test]
    fn 站点识别() {
        assert_eq!(site_of("https://www.bilibili.com/video/BV14Baa6JENd"), Site::Bilibili);
        assert_eq!(site_of("https://b23.tv/abc"), Site::Bilibili);
        assert_eq!(site_of("https://www.douyin.com/video/7683059861450984738"), Site::Douyin);
        assert_eq!(site_of("https://v.douyin.com/sLDScR"), Site::Douyin);
        assert_eq!(site_of("https://www.iesdouyin.com/share/video/1234567890123456789"), Site::Douyin);
        assert_eq!(site_of("https://youtu.be/abc"), Site::Youtube);
        assert_eq!(site_of("https://www.youtube.com/watch?v=abc"), Site::Youtube);
        assert_eq!(site_of("https://example.com/video/1"), Site::Other);
    }

    #[test]
    fn 抖音share_forward归一化_实测样本() {
        let url = "https://www.douyin.com/share/forward/6792858421352729859/?region=CN&timestamp=1581585608&utm_campaign=client_share&app=aweme";
        assert_eq!(normalize(url), "https://www.douyin.com/video/6792858421352729859");
    }

    #[test]
    fn iesdouyin分享页归一化() {
        let url = "https://www.iesdouyin.com/share/video/7683059861450984738/?region=CN";
        assert_eq!(normalize(url), "https://www.douyin.com/video/7683059861450984738");
    }

    #[test]
    fn 普通链接归一化不变() {
        let url = "https://www.bilibili.com/video/BV14Baa6JENd?p=2";
        assert_eq!(normalize(url), url);
    }

    #[test]
    fn 短链域名判断() {
        assert!(is_short_link("https://v.douyin.com/sLDScR"));
        assert!(is_short_link("https://b23.tv/BV14Baa6JENd"));
        assert!(is_short_link("https://youtu.be/abc123"));
        assert!(!is_short_link("https://www.bilibili.com/video/BV14Baa6JENd"));
    }

    #[test]
    fn youtube短链交给引擎_国内短链由应用展开() {
        assert!(!needs_short_link_expansion("https://youtu.be/abc123"));
        assert!(needs_short_link_expansion("https://b23.tv/abc123"));
        assert!(needs_short_link_expansion("https://v.douyin.com/abc123"));
    }

    #[test]
    fn http_s校验() {
        assert!(ensure_http_s("https://a.com").is_ok());
        assert!(ensure_http_s("http://a.com").is_ok());
        assert!(ensure_http_s("ftp://a.com").is_err());
        assert!(ensure_http_s("file:///c:/x").is_err());
    }

    #[test]
    fn parse_first_整段分享文本() {
        let (url, site) = parse_first("6.66 Kfx:/ 复制此链接，打开抖音，直接观看视频！ https://v.douyin.com/i2qja/ 链接在文末").unwrap();
        assert_eq!(url, "https://v.douyin.com/i2qja/");
        assert_eq!(site, Site::Douyin);
    }

    #[test]
    fn 抖音视频id提取_三种路径形态() {
        assert_eq!(douyin_video_id("https://www.douyin.com/video/7683059861450984738").as_deref(), Some("7683059861450984738"));
        assert_eq!(douyin_video_id("https://www.douyin.com/video/7683059861450984738?mock-error-login").as_deref(), Some("7683059861450984738"));
        assert_eq!(douyin_video_id("https://www.iesdouyin.com/share/video/7683059861450984738/").as_deref(), Some("7683059861450984738"));
        assert_eq!(douyin_video_id("https://www.douyin.com/share/forward/6792858421352729859/?region=CN").as_deref(), Some("6792858421352729859"));
        // 非抖音链接与非法 id 不匹配
        assert_eq!(douyin_video_id("https://www.bilibili.com/video/BV14Baa6JENd"), None);
        assert_eq!(douyin_video_id("https://www.douyin.com/video/123"), None);
    }
}
