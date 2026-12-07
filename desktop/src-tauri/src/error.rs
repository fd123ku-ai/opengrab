//! 统一错误码与错误分类。
//!
//! 错误码与 `shared/error-codes.json` 保持一致（两端契约）；修改该枚举必须同步契约文件（只能追加）。
//! stderr 关键字规则集中在本文件，禁止散落到其他模块；规则用真实的 yt-dlp 报错样本做单测。

use serde::{Deserialize, Serialize};
use std::fmt;

/// 契约错误码（shared/error-codes.json）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    Network,
    NeedLogin,
    Forbidden,
    GeoRestricted,
    Unsupported,
    Unavailable,
    FormatUnavailable,
    EngineOutdated,
    EngineBroken,
    Disk,
    Canceled,
    BrowserCookieUnavailable,
    /// 提取文案：无可用的平台字幕，且本地语音识别未产出内容（v1.1）
    TranscriptUnavailable,
    /// 语音识别组件（whisper.cpp）缺失或损坏（v1.1）
    AsrEngineBroken,
    /// 语音识别模型未安装/缺失/校验失败（v1.1）
    AsrModelMissing,
    /// 语音识别执行失败（v1.1）
    AsrFailed,
    Unknown,
}

impl ErrorCode {
    /// 契约文件中的错误码字符串（如 "NEED_LOGIN"）
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorCode::Network => "NETWORK",
            ErrorCode::NeedLogin => "NEED_LOGIN",
            ErrorCode::Forbidden => "FORBIDDEN",
            ErrorCode::GeoRestricted => "GEO_RESTRICTED",
            ErrorCode::Unsupported => "UNSUPPORTED",
            ErrorCode::Unavailable => "UNAVAILABLE",
            ErrorCode::FormatUnavailable => "FORMAT_UNAVAILABLE",
            ErrorCode::EngineOutdated => "ENGINE_OUTDATED",
            ErrorCode::EngineBroken => "ENGINE_BROKEN",
            ErrorCode::Disk => "DISK",
            ErrorCode::Canceled => "CANCELED",
            ErrorCode::BrowserCookieUnavailable => "BROWSER_COOKIE_UNAVAILABLE",
            ErrorCode::TranscriptUnavailable => "TRANSCRIPT_UNAVAILABLE",
            ErrorCode::AsrEngineBroken => "ASR_ENGINE_BROKEN",
            ErrorCode::AsrModelMissing => "ASR_MODEL_MISSING",
            ErrorCode::AsrFailed => "ASR_FAILED",
            ErrorCode::Unknown => "UNKNOWN",
        }
    }
}

// IPC 错误序列化：只暴露契约错误码与用户提示；raw 原始报错仅进日志，不出现在前端载荷
impl serde::Serialize for AppError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("AppError", 2)?;
        s.serialize_field("code", self.code.as_str())?;
        s.serialize_field("message", &self.message)?;
        s.end()
    }
}

impl ErrorCode {
    /// 是否属于可自动重试的网络类错误（契约字段 auto_retry）
    pub fn is_auto_retryable(&self) -> bool {
        matches!(self, ErrorCode::Network)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 应用统一错误类型：携带契约错误码、面向用户的提示、以及原始日志（永不丢原始报错）。
#[derive(Debug, Clone, thiserror::Error)]
#[error("{code}: {message} (原始报错: {raw})")]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
    /// yt-dlp / 系统原始报错，仅入日志，不得原样展示给用户
    pub raw: String,
}

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>, raw: impl Into<String>) -> Self {
        Self { code, message: message.into(), raw: raw.into() }
    }

    pub fn canceled() -> Self {
        Self::new(ErrorCode::Canceled, "任务已取消", "canceled by user")
    }
}

/// 按 stderr 关键字把 yt-dlp 报错映射到契约错误码。
///
/// 规则顺序即匹配优先级：先具体后一般。关键字均为真实报错样本（M0 验证采集或 yt-dlp 源码/文档确认），
/// 标注「文档样本」的暂未在本环境复现，待回归时补充实测样本。
pub fn classify_stderr(stderr: &str) -> ErrorCode {
    let s = stderr;

    // —— 浏览器 Cookie 不可读（--cookies-from-browser 场景）——
    // 2026-09-28 实测样本：ERROR: Could not copy Chrome cookie database（Chrome/Edge 运行中锁库，issue #7271）
    // 2026-09-28 实测样本：ERROR: could not find firefox cookies database（浏览器未安装/无 Profile；注意 yt-dlp 此处用复数 cookies）
    // 2026-09-28 实测样本：ERROR: Failed to decrypt with DPAPI（Chrome 127+ 应用绑定加密，关闭浏览器无效，issue #10927）
    if s.contains("cookie database") || s.contains("cookies database") || s.contains("Failed to decrypt with DPAPI") {
        return ErrorCode::BrowserCookieUnavailable;
    }

    // —— 抖音风控（站点拒绝请求，非用户 Cookie 问题）——
    // M0（2026-09-28）实测样本：ERROR: [Douyin] 6792...: Fresh cookies (not necessarily logged in) are needed
    // 当时语义=游客 Cookie 缺失/过期，映射 NEED_LOGIN（提示配置 Cookie）。
    // 2026-10-08 复测：抖音风控升级，detail 接口改为要求逐请求签名（a_bogus / X-Bogus），
    // 新鲜 ttwid 游客 Cookie 与浏览器会话 Cookie 均被拒（HTTP 403；yt-dlp issue #9667，
    // 见 BLOCKERS.md B-10）。同一条报错已与用户 Cookie 无关，改判 ENGINE_OUTDATED
    // （站点改版/风控 → 等 yt-dlp 上游修复，引擎更新后即可恢复），避免误导用户反复导入 Cookie。
    if s.contains("Fresh cookies (not necessarily logged in)") {
        return ErrorCode::EngineOutdated;
    }
    // 2026-09-29 实测样本：YouTube 反爬。注意撇号是弯引号 U+2019，且 stderr 经 GBK 管道后
    // 变成两个 U+FFFD（本机日志实测），任何含引号的精确匹配都会失配——只用引号两侧的 ASCII 子串。
    if s.contains("Sign in to confirm you") && s.contains("re not a bot")
        || s.contains("Sign in to confirm your age")
    {
        return ErrorCode::NeedLogin;
    }
    // 2026-09-29 实测样本：YouTube 服务端对过旧 player client 返回 UNPLAYABLE 的原因文案
    // （yt-dlp 源码中不存在该字符串，系原样转发；社区处置=更新 yt-dlp，issue #17389/#17405）
    if s.contains("The page needs to be reloaded") {
        return ErrorCode::EngineOutdated;
    }
    // 文档样本：需要会员/登录
    if s.contains("This video is available to Members only")
        || s.contains("Join this channel to get access")
        || s.contains("login is required")
    {
        return ErrorCode::NeedLogin;
    }

    // —— 不支持 ——
    // M0 实测样本：ERROR: Unsupported URL: https://www.douyin.com/share/forward/...
    if s.contains("Unsupported URL") || s.contains("No video formats found") {
        return ErrorCode::Unsupported;
    }

    // —— 视频不可用 ——
    // 文档样本：YouTube/通用 "Private video. Sign in if you've been granted access"
    if s.contains("Private video")
        || s.contains("This video is unavailable")
        || s.contains("Video unavailable")
        || s.contains("has been removed")
        || s.contains("does not exist")
    {
        return ErrorCode::Unavailable;
    }

    // —— 地区限制 ——
    // 文档样本：The uploader has not made this video available in your country
    if s.contains("available in your country")
        || s.contains("blocked it in your country")
        || s.contains("geo-restricted")
    {
        return ErrorCode::GeoRestricted;
    }

    // —— 清晰度不存在 ——
    // 文档样本：Requested format is not available
    if s.contains("Requested format is not available")
        || s.contains("format is not available")
    {
        return ErrorCode::FormatUnavailable;
    }

    // —— 磁盘 ——
    if s.contains("No space left on device") || s.contains("Permission denied") {
        return ErrorCode::Disk;
    }

    // —— 引擎组件损坏 ——
    // 文档样本：PostprocessorMerger 报 "ffmpeg not found"；M0 实测存在「缺 ffmpeg 静默跳过合并」模式（D-4）
    if s.contains("ffmpeg not found") || s.contains("ffprobe not found") || s.contains("ffprobe and ffmpeg not found") {
        return ErrorCode::EngineBroken;
    }

    // —— 引擎过时（站点改版导致抽取失败）——
    // 文档样本：ERROR: ...: Unable to extract ...
    if s.contains("Unable to extract") || s.contains("Unable to download webpage") && s.contains("HTTP Error 404") {
        return ErrorCode::EngineOutdated;
    }

    // —— 403 / 过期 ——
    // 文档样本：HTTP Error 403: Forbidden
    if s.contains("HTTP Error 403") || s.contains("403 Forbidden") || s.contains("link has expired") {
        return ErrorCode::Forbidden;
    }

    // —— 网络（放在 403 之后，避免把网络细节误判；404 归引擎过时已处理）——
    if s.contains("timed out")
        || s.contains("Temporary failure in name resolution")
        || s.contains("getaddrinfo failed")
        || s.contains("Name or service not known")
        || s.contains("Connection reset by peer")
        || s.contains("Connection refused")
        || s.contains("unable to download video data")
        || s.contains("URLError")
        || s.contains("Network is unreachable")
        || s.contains("giving up after")
        // 2026-09-28 实测样本：B 站限流时 TLS 握手被对端中断（SSL EOF），属可重试网络错误
        || s.contains("SSLError")
        || s.contains("Connection aborted")
    {
        return ErrorCode::Network;
    }

    ErrorCode::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_of(stderr: &str) -> ErrorCode {
        classify_stderr(stderr)
    }

    #[test]
    fn 抖音风控样本映射为引擎过时() {
        // 2026-10-08 复测：抖音风控升级（逐请求签名），游客/浏览器 Cookie 均 403
        // （yt-dlp #9667，见 BLOCKERS.md B-10）；同一条报错不再代表「用户需要登录」，
        // 改判 ENGINE_OUTDATED（等引擎上游修复），不再误导用户导入 Cookie。
        let raw = "ERROR: [Douyin] 6792858421352729859: Fresh cookies (not necessarily logged in) are needed; please report this issue";
        assert_eq!(code_of(raw), ErrorCode::EngineOutdated);
    }

    #[test]
    fn ssl被中断_实测样本映射为网络错误() {
        // 2026-09-28 B 站限流实测：TLS 握手 EOF，应归 Network（可自动重试）而非 Unknown
        let raw = "ERROR: [BiliBili] 14Baa6JENd: Unable to download webpage: EOF occurred in violation of protocol (_ssl.c:1007) (caused by SSLError('EOF occurred in violation of protocol (_ssl.c:1007)')); please report this issue";
        assert_eq!(code_of(raw), ErrorCode::Network);
    }

    #[test]
    fn 不支持的url_实测样本() {
        let raw = "ERROR: Unsupported URL: https://www.douyin.com/share/forward/6792858421352729859/?region=CN&timestamp=1581585608";
        assert_eq!(code_of(raw), ErrorCode::Unsupported);
    }

    #[test]
    fn 文档样本各类映射() {
        assert_eq!(code_of("ERROR: HTTP Error 403: Forbidden"), ErrorCode::Forbidden);
        assert_eq!(
            code_of("ERROR: The uploader has not made this video available in your country"),
            ErrorCode::GeoRestricted
        );
        assert_eq!(code_of("ERROR: Requested format is not available"), ErrorCode::FormatUnavailable);
        assert_eq!(code_of("ERROR: Private video. Sign in if you've been granted access"), ErrorCode::Unavailable);
        assert_eq!(code_of("ERROR: Video unavailable"), ErrorCode::Unavailable);
        assert_eq!(
            code_of("ERROR: unable to download video data: ConnectionResetError(10054)"),
            ErrorCode::Network
        );
        assert_eq!(code_of("ERROR: Unable to download webpage: <urlopen error timed out>"), ErrorCode::Network);
        assert_eq!(code_of("ERROR: [youtube] xyz: Unable to extract player js"), ErrorCode::EngineOutdated);
        assert_eq!(code_of("ERROR: ffprobe and ffmpeg not found. Please download or provide via --ffmpeg-location"), ErrorCode::EngineBroken);
        assert_eq!(code_of("OSError: No space left on device"), ErrorCode::Disk);
        assert_eq!(code_of("ERROR: something totally new"), ErrorCode::Unknown);
    }

    #[test]
    fn 浏览器cookie不可读_实测样本() {
        // Chrome/Edge 运行中锁库（Edge 也报 Chrome 字样，实测确认）
        let raw = "ERROR: Could not copy Chrome cookie database. See  https://github.com/yt-dlp/yt-dlp/issues/7271  for more info";
        assert_eq!(code_of(raw), ErrorCode::BrowserCookieUnavailable);
        // Firefox 未安装
        let raw = "ERROR: could not find firefox cookies database in 'C:\\Users\\x\\AppData\\Roaming\\Mozilla\\Firefox\\Profiles'";
        assert_eq!(code_of(raw), ErrorCode::BrowserCookieUnavailable);
        // Chrome 127+ 应用绑定加密（2026-09-28 本机实测，关闭 Chrome 后依旧报此错）
        let raw = "ERROR: Failed to decrypt with DPAPI. See  https://github.com/yt-dlp/yt-dlp/issues/10927  for more info";
        assert_eq!(code_of(raw), ErrorCode::BrowserCookieUnavailable);
    }

    #[test]
    fn 登录优先于403() {
        // 风控常伴随 403，应优先归为需要登录
        let raw = "ERROR: HTTP Error 403: Forbidden - Sign in to confirm you're not a bot";
        assert_eq!(code_of(raw), ErrorCode::NeedLogin);
    }

    #[test]
    fn youtube反爬_实测样本映射为需要登录() {
        // 2026-09-29 应用日志实测：stderr 经 GBK 管道后弯引号 U+2019 变成两个 U+FFFD，
        // 含撇号的精确匹配失配落 UNKNOWN——规则必须只用引号两侧 ASCII 子串
        let raw = "ERROR: [youtube] SWacjygc2Vc: Sign in to confirm you\u{FFFD}\u{FFFD}re not a bot. Use --cookies-from-browser or --cookies for the authentication. See  https://github.com/yt-dlp/yt-dlp/wiki/FAQ#how-do-i-pass-cookies-to-yt-dlp";
        assert_eq!(code_of(raw), ErrorCode::NeedLogin);
        // 同日终端直跑实测：合法 UTF-8 弯引号（U+2019）
        let raw = "ERROR: [youtube] SWacjygc2Vc: Sign in to confirm you\u{2019}re not a bot.";
        assert_eq!(code_of(raw), ErrorCode::NeedLogin);
    }

    #[test]
    fn youtube页面需重载_实测样本映射为引擎过时() {
        // 2026-09-29 实测（2026.08.19 稳定版 + 有效登录 Cookie）：
        // YouTube 服务端对过旧 player client 返回 UNPLAYABLE，yt-dlp 原样转发；
        // 该字符串不在 yt-dlp 源码中，社区处置=更新 yt-dlp（issue #17389/#17405）
        let raw = "ERROR: [youtube] SWacjygc2Vc: The page needs to be reloaded.";
        assert_eq!(code_of(raw), ErrorCode::EngineOutdated);
    }

    #[test]
    fn 错误码字符串与契约一致() {
        assert_eq!(ErrorCode::NeedLogin.as_str(), "NEED_LOGIN");
        assert_eq!(ErrorCode::EngineOutdated.as_str(), "ENGINE_OUTDATED");
        assert_eq!(ErrorCode::FormatUnavailable.as_str(), "FORMAT_UNAVAILABLE");
        assert_eq!(ErrorCode::GeoRestricted.as_str(), "GEO_RESTRICTED");
        assert_eq!(ErrorCode::EngineBroken.as_str(), "ENGINE_BROKEN");
        assert_eq!(ErrorCode::Canceled.as_str(), "CANCELED");
    }
}
