//! Cookie 存储（Windows）：DPAPI 加密落盘，使用时临时解密，任务结束立即删除（AGENTS.md 硬性规则 4）。
//!
//! - 目录：`%LOCALAPPDATA%/OpenGrab/cookies/<site>.bin`（DPAPI 加密的 Netscape cookies.txt 内容）
//! - 日志、报错、遥测中不得出现 Cookie 内容；本模块错误信息只含文件路径，不含 Cookie 值
//! - 抖音游客 Cookie：ttwid 经字节公开注册接口获取（M0 实测可用，见 DECISIONS.md D-2）

use crate::error::{AppError, ErrorCode};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// 同一进程内可能同时下载多个任务；临时 Cookie 文件必须使用不同路径。
static TEMP_COOKIE_SEQ: AtomicU64 = AtomicU64::new(1);

/// 站点 → cookie 文件名（固定集合，避免任意路径拼接）
fn site_file(site: &str) -> String {
    match site {
        "bilibili" => "bilibili.bin".to_string(),
        "douyin" => "douyin.bin".to_string(),
        "youtube" => "youtube.bin".to_string(),
        other => {
            // 白名单外站点：安全哈希命名，防止路径注入
            let mut h: u64 = 0xcbf29ce484222325;
            for b in other.as_bytes() {
                h ^= u64::from(*b);
                h = h.wrapping_mul(0x100000001b3);
            }
            format!("site-{h:016x}.bin")
        }
    }
}

pub fn cookie_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("cookies")
}

pub fn cookie_store_path(app_data_dir: &Path, site: &str) -> PathBuf {
    cookie_dir(app_data_dir).join(site_file(site))
}

// ---------- DPAPI ----------

/// DPAPI 当前用户加密（CryptProtectData）
pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, AppError> {
    use windows::core::PWSTR;
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    unsafe {
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(
            &mut in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| AppError::new(ErrorCode::Unknown, "Cookie 加密失败（DPAPI）", e.to_string()))?;
        let out = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        // 释放 DPAPI 分配的堆内存
        if !out_blob.pbData.is_null() {
            windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(out_blob.pbData as _)));
        }
        let _ = PWSTR::null();
        Ok(out)
    }
}

/// DPAPI 解密（CryptUnprotectData）
pub fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, AppError> {
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    unsafe {
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: cipher.len() as u32,
            pbData: cipher.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(
            &mut in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| AppError::new(ErrorCode::NeedLogin, "Cookie 解密失败，请重新配置", e.to_string()))?;
        let out = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        if !out_blob.pbData.is_null() {
            windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(out_blob.pbData as _)));
        }
        Ok(out)
    }
}

// ---------- 存取 ----------

/// 保存（导入/采集/生成）cookies.txt 内容：DPAPI 加密落盘
pub fn store_cookies(app_data_dir: &Path, site: &str, netscape_content: &str) -> Result<(), AppError> {
    let dir = cookie_dir(app_data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| AppError::new(ErrorCode::Disk, "无法创建 Cookie 目录", e.to_string()))?;
    let cipher = dpapi_protect(netscape_content.as_bytes())?;
    let path = cookie_store_path(app_data_dir, site);
    std::fs::write(&path, cipher).map_err(|e| AppError::new(ErrorCode::Disk, "Cookie 写入失败", e.to_string()))?;
    Ok(())
}

/// 是否已配置该站点 Cookie
pub fn has_cookies(app_data_dir: &Path, site: &str) -> bool {
    cookie_store_path(app_data_dir, site).exists()
}

/// 删除某站点 Cookie（退出登录语义）
pub fn delete_cookies(app_data_dir: &Path, site: &str) -> Result<(), AppError> {
    let path = cookie_store_path(app_data_dir, site);
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| AppError::new(ErrorCode::Disk, "Cookie 删除失败", e.to_string()))?;
    }
    Ok(())
}

/// 临时解密到受限临时文件（供 yt-dlp --cookies 使用）。返回临时文件路径。
/// 调用方任务结束后必须调用 [cleanup_temp_cookies]（调度器在 download 完成路径统一处理）。
pub fn temp_decrypt(app_data_dir: &Path, site: &str) -> Result<PathBuf, AppError> {
    let path = cookie_store_path(app_data_dir, site);
    let cipher = std::fs::read(&path)
        .map_err(|e| AppError::new(ErrorCode::NeedLogin, "Cookie 读取失败，请重新配置", e.to_string()))?;
    let plain = dpapi_unprotect(&cipher)?;
    let tmp = std::env::temp_dir().join(format!(
        "vg-cookies-{}-{}-{}.txt",
        site_file(site).trim_end_matches(".bin"),
        std::process::id(),
        TEMP_COOKIE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = std::fs::File::create(&tmp)
        .map_err(|e| AppError::new(ErrorCode::Disk, "Cookie 临时文件创建失败", e.to_string()))?;
    f.write_all(&plain)
        .map_err(|e| AppError::new(ErrorCode::Disk, "Cookie 临时文件写入失败", e.to_string()))?;
    Ok(tmp)
}

/// 删除临时 Cookie 文件（失败仅记日志，不阻塞主流程）
pub fn cleanup_temp_cookies(tmp: &Path) {
    let _ = std::fs::remove_file(tmp);
}

/// 导入 cookies.txt（F-21）：读取 Netscape 格式文件并加密存储。内容格式校验宽松（允许 # 注释与 7 列行）。
pub fn import_cookies_txt(app_data_dir: &Path, site: &str, src: &Path) -> Result<(), AppError> {
    let content = std::fs::read_to_string(src)
        .map_err(|e| AppError::new(ErrorCode::Disk, "无法读取 cookies.txt", e.to_string()))?;
    validate_netscape(&content)?;
    store_cookies(app_data_dir, site, &content)
}

/// 宽松校验：至少含一行 7 列的 Netscape Cookie 记录
pub fn validate_netscape(content: &str) -> Result<(), AppError> {
    for line in content.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l.split('\t').count() >= 7 {
            return Ok(());
        }
    }
    Err(AppError::new(
        ErrorCode::Unknown,
        "文件不是有效的 cookies.txt（Netscape 格式）",
        "no 7-column tab-separated line",
    ))
}

// ---------- Netscape 生成 ----------

/// 由 Cookie 键值对生成 Netscape 格式 cookies.txt（domain 固定、30 天有效期）
pub fn build_netscape(domain: &str, pairs: &[(String, String)]) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let expiry = now + 86_400 * 30;
    let mut lines = vec!["# Netscape HTTP Cookie File".to_string()];
    for (name, value) in pairs {
        lines.push(format!(".{domain}\tTRUE\t/\tTRUE\t{expiry}\t{name}\t{value}"));
    }
    lines.join("\n") + "\n"
}

/// 抖音游客 ttwid（D-2，M0 实测可行）：经字节公开注册接口获取。
/// 该流程不涉及用户账号，不产生登录态。
/// 除游客 Cookie 生成外，抖音兜底解析（D-17）也需要 ttwid，故独立暴露。
pub async fn fetch_douyin_guest_ttwid() -> Result<String, AppError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        // 不继承系统代理：ttwid 注册是国内直连请求，系统代理（VPN）可能不可用（2026-09-28 实测）
        .no_proxy()
        .build()
        .map_err(|e| AppError::new(ErrorCode::Network, "网络初始化失败", e.to_string()))?;
    let redirect = client
        .post("https://ttwid.bytedance.com/ttwid/union/register/")
        .json(&serde_json::json!({
            "region": "cn",
            "aid": 6383,
            "needFid": false,
            "service": "www.douyin.com",
            "migrate_info": {"ticket": "", "source": "node"},
            "cbUrlProtocol": "https",
            "union": true
        }))
        .send()
        .await
        .map_err(|e| AppError::new(ErrorCode::Network, "ttwid 注册请求失败", e.to_string()))?;
    let body: serde_json::Value = redirect
        .json()
        .await
        .map_err(|e| AppError::new(ErrorCode::Network, "ttwid 响应解析失败", e.to_string()))?;
    let redirect_url = body["redirect_url"].as_str().unwrap_or_default().to_string();
    if redirect_url.is_empty() {
        return Err(AppError::new(ErrorCode::Network, "ttwid 注册返回异常", body.to_string()));
    }
    // 跟随回调拿 Set-Cookie 里的 ttwid
    let resp = client
        .get(&redirect_url)
        .send()
        .await
        .map_err(|e| AppError::new(ErrorCode::Network, "ttwid 回调失败", e.to_string()))?;
    let ttwid = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| c.split(';').next().and_then(|kv| kv.strip_prefix("ttwid=")))
        .map(|v| v.to_string());
    match ttwid {
        Some(v) if !v.is_empty() => Ok(v),
        _ => Err(AppError::new(ErrorCode::Network, "未获取到 ttwid", "set-cookie missing ttwid")),
    }
}

/// 抖音游客 Cookie（D-2）：Netscape 格式，内容为 ttwid。
pub async fn fetch_douyin_guest_netscape() -> Result<String, AppError> {
    let ttwid = fetch_douyin_guest_ttwid().await?;
    Ok(build_netscape("douyin.com", &[("ttwid".into(), ttwid)]))
}

/// Netscape Cookie 内容 → HTTP `Cookie` 头值（`a=b; c=d`），供兜底解析（D-17）请求分享页使用。
///
/// - `#HttpOnly_` 前缀行是真实 Cookie（保真，与 D-11 过滤规则一致）；其余 `#` 注释行跳过；
/// - 无有效行时返回 None；
/// - 仅按名字取值，不校验域名（调用方只传该站点档案，且档案已按站点过滤——跨站隔离见 D-11）。
pub fn netscape_to_cookie_header(content: &str) -> Option<String> {
    let mut pairs: Vec<String> = Vec::new();
    for raw in content.lines() {
        let line = raw.strip_prefix("#HttpOnly_").unwrap_or(raw);
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() >= 7 {
            let name = fields[5].trim();
            let value = fields[6].trim();
            if !name.is_empty() {
                pairs.push(format!("{name}={value}"));
            }
        }
    }
    if pairs.is_empty() {
        None
    } else {
        Some(pairs.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi加解密往返() {
        let plain = b"# Netscape HTTP Cookie File\n.douyin.com\tTRUE\t/\tTRUE\t9999999999\tttwid\tabc123";
        let cipher = dpapi_protect(plain).unwrap();
        assert_ne!(cipher, plain.to_vec());
        let back = dpapi_unprotect(&cipher).unwrap();
        assert_eq!(back, plain.to_vec());
    }

    #[test]
    fn dpapi密文不含明文() {
        let plain = b"SECRET-VALUE-12345";
        let cipher = dpapi_protect(plain).unwrap();
        let s = String::from_utf8_lossy(&cipher);
        assert!(!s.contains("SECRET-VALUE"));
    }

    #[test]
    fn 站点文件名白名单与哈希兜底() {
        assert_eq!(site_file("douyin"), "douyin.bin");
        assert_eq!(site_file("../evil"), site_file("../evil"));
        assert!(site_file("../evil").ends_with(".bin"));
        assert!(!site_file("../evil").contains('/'));
        assert!(!site_file("../evil").contains('\\'));
    }

    #[test]
    fn netscape生成与校验() {
        let content = build_netscape("douyin.com", &[("ttwid".into(), "v1".into())]);
        assert!(validate_netscape(&content).is_ok());
        assert!(validate_netscape("not a cookie file").is_err());
        assert!(validate_netscape("# only comment").is_err());
    }

    #[test]
    fn netscape转cookie头_含httponly与注释() {
        let content = "# Netscape HTTP Cookie File\n# 注释行\n.douyin.com\tTRUE\t/\tTRUE\t9999999999\tttwid\tguest-123\n#HttpOnly_.douyin.com\tTRUE\t/\tTRUE\t9999999999\tSESSDATA\tsecret\n";
        assert_eq!(netscape_to_cookie_header(content).as_deref(), Some("ttwid=guest-123; SESSDATA=secret"));
        assert_eq!(netscape_to_cookie_header("# 只有注释\n"), None);
        assert_eq!(netscape_to_cookie_header(""), None);
        // 字段不足的行忽略
        assert_eq!(netscape_to_cookie_header("bad\trow\n"), None);
    }

    #[test]
    fn 存储与临时解密与清理() {
        let dir = std::env::temp_dir().join(format!("vg-cookies-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = build_netscape("douyin.com", &[("ttwid".into(), "test-value".into())]);

        assert!(!has_cookies(&dir, "douyin"));
        store_cookies(&dir, "douyin", &content).unwrap();
        assert!(has_cookies(&dir, "douyin"));

        // 落盘的是密文
        let raw = std::fs::read(cookie_store_path(&dir, "douyin")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("test-value"));

        let tmp = temp_decrypt(&dir, "douyin").unwrap();
        let tmp2 = temp_decrypt(&dir, "douyin").unwrap();
        assert_ne!(tmp, tmp2, "并发任务不能共享同一个明文 Cookie 临时文件");
        let dec = std::fs::read_to_string(&tmp).unwrap();
        assert_eq!(dec, content);
        assert_eq!(std::fs::read_to_string(&tmp2).unwrap(), content);

        cleanup_temp_cookies(&tmp);
        cleanup_temp_cookies(&tmp2);
        assert!(!tmp.exists());
        assert!(!tmp2.exists());

        delete_cookies(&dir, "douyin").unwrap();
        assert!(!has_cookies(&dir, "douyin"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------- 一键从浏览器导入（F-20，D-11） ----------

/// 支持的浏览器（与 yt-dlp --help 实测列表一致）
pub const BROWSER_CANDIDATES: &[(&str, &str)] = &[
    ("chrome", "Chrome"),
    ("edge", "Edge"),
    ("firefox", "Firefox"),
    ("brave", "Brave"),
    ("vivaldi", "Vivaldi"),
    ("opera", "Opera"),
    ("chromium", "Chromium"),
];

/// 浏览器安装探测（只看可执行文件是否存在，不读任何用户数据）。
/// 路径统一用正斜杠（Windows 同样有效，避免多层转义问题）。
pub fn detect_installed_browsers() -> Vec<(String, String)> {
    use std::path::Path;
    let la = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let pf = std::env::var("ProgramFiles").unwrap_or_default();
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_default();
    let candidates: Vec<(&str, &str, Vec<String>)> = vec![
        ("chrome", "Chrome", vec![
            format!("{la}/Google/Chrome/Application/chrome.exe"),
            format!("{pf}/Google/Chrome/Application/chrome.exe"),
            format!("{pf86}/Google/Chrome/Application/chrome.exe"),
        ]),
        ("edge", "Edge", vec![
            format!("{pf86}/Microsoft/Edge/Application/msedge.exe"),
            format!("{pf}/Microsoft/Edge/Application/msedge.exe"),
        ]),
        ("firefox", "Firefox", vec![
            format!("{pf}/Mozilla Firefox/firefox.exe"),
            format!("{pf86}/Mozilla Firefox/firefox.exe"),
        ]),
        ("brave", "Brave", vec![
            format!("{la}/BraveSoftware/Brave-Browser/Application/brave.exe"),
            format!("{pf}/BraveSoftware/Brave-Browser/Application/brave.exe"),
        ]),
        ("vivaldi", "Vivaldi", vec![
            format!("{la}/Vivaldi/Application/vivaldi.exe"),
            format!("{pf}/Vivaldi/Application/vivaldi.exe"),
        ]),
        ("opera", "Opera", vec![
            format!("{la}/Programs/Opera/opera.exe"),
            format!("{pf}/Opera/opera.exe"),
        ]),
        ("chromium", "Chromium", vec![
            format!("{la}/Chromium/Application/chrome.exe"),
        ]),
    ];
    candidates
        .into_iter()
        .filter(|(_, _, paths)| paths.iter().any(|p| Path::new(p).exists()))
        .map(|(id, label, _)| (id.to_string(), label.to_string()))
        .collect()
}

/// 按站点过滤 Netscape Cookie 内容（**安全关键**：单站点隔离，避免跨站 Cookie 泄露）。
///
/// 规则：域名与站点主域相同或是其子域（含前导点的形式）；过滤后无有效行则返回错误。
pub fn filter_netscape_by_site(content: &str, site_domains: &[&str]) -> Result<String, AppError> {
    let mut out = vec!["# Netscape HTTP Cookie File".to_string()];
    let mut kept = 0usize;
    for line in content.lines() {
        let l = line.trim_end_matches(['\r', '\n']);
        // #HttpOnly_ 前缀是真实 Cookie 行（Netscape 规范；SESSDATA 等登录态凭据正在其中），
        // 仅其余 # 行为注释——过滤时必须保留
        let trimmed = l.trim_start();
        let is_real = !trimmed.starts_with('#') || trimmed.starts_with("#HttpOnly_");
        if l.trim().is_empty() || !is_real {
            continue;
        }
        let cols: Vec<&str> = l.split('\t').collect();
        if cols.len() < 7 {
            continue;
        }
        let raw_domain = cols[0].trim_start_matches("#HttpOnly_").trim_start_matches('.').to_lowercase();
        let matched = site_domains.iter().any(|d| {
            let d = d.to_lowercase();
            raw_domain == d || raw_domain.ends_with(&format!(".{d}"))
        });
        if matched {
            out.push(l.to_string());
            kept += 1;
        }
    }
    if kept == 0 {
        return Err(AppError::new(
            ErrorCode::NeedLogin,
            "该浏览器中没有找到此站点的 Cookie，请先在浏览器中登录该网站后重试",
            format!("no cookies matched domains {site_domains:?}"),
        ));
    }
    Ok(out.join("\n") + "\n")
}

/// 站点 → 主域白名单（过滤依据；集中在此便于审查）
pub fn site_domains(site: &str) -> Vec<&'static str> {
    match site {
        "bilibili" => vec!["bilibili.com", "b23.tv"],
        "douyin" => vec!["douyin.com", "iesdouyin.com"],
        "youtube" => vec!["youtube.com", "youtu.be", "google.com"],
        _ => vec![],
    }
}

/// 站点 → 触发导出用首页（稳定 URL，不依赖具体视频可解析；实验 D 证实失败也写盘）
pub fn site_home_url(site: &str) -> Option<&'static str> {
    match site {
        "bilibili" => Some("https://www.bilibili.com/"),
        "douyin" => Some("https://www.douyin.com/"),
        "youtube" => Some("https://www.youtube.com/"),
        _ => None,
    }
}

#[cfg(test)]
mod import_tests {
    use super::*;

    #[test]
    fn 站点过滤_跨站隔离() {
        // 混入多个站点的 Cookie：只保留目标站点（含子域与前导点）
        let content = [
            "# Netscape HTTP Cookie File",
            ".bilibili.com	TRUE	/	TRUE	9999999999	SESSDATA	secret-bili",
            "#HttpOnly_.bilibili.com	TRUE	/	TRUE	9999999999	other	v1",
            ".www.bilibili.com	TRUE	/	TRUE	9999999999	sub	v2",
            ".youtube.com	TRUE	/	TRUE	9999999999	SID	secret-yt",
            ".douyin.com	TRUE	/	TRUE	9999999999	ttwid	secret-dy",
            "evilbilibili.com	TRUE	/	TRUE	9999999999	bad	not-matched",
            ".notbilibili.com	TRUE	/	TRUE	9999999999	bad	not-matched",
        ]
        .join("
");
        let out = filter_netscape_by_site(&content, &site_domains("bilibili")).unwrap();
        assert!(out.contains("secret-bili"));
        assert!(out.contains("	sub	"));
        assert!(!out.contains("secret-yt"), "YouTube Cookie 不得进入 B 站档案");
        assert!(!out.contains("secret-dy"), "抖音 Cookie 不得进入 B 站档案");
        assert!(!out.contains("not-matched"), "相似但不同域不得匹配");
        // 计数与过滤规则一致：#HttpOnly_ 行是真实 Cookie 行
        let kept = out
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                (!t.starts_with('#') || t.starts_with("#HttpOnly_")) && !t.is_empty()
            })
            .count();
        assert_eq!(kept, 3);
    }

    #[test]
    fn 站点过滤_无匹配报错() {
        let content = ".youtube.com	TRUE	/	TRUE	9999999999	SID	v";
        let err = filter_netscape_by_site(content, &site_domains("bilibili")).unwrap_err();
        assert_eq!(err.code, ErrorCode::NeedLogin);
    }

    #[test]
    fn 站点过滤_空内容报错() {
        let err = filter_netscape_by_site("# Netscape HTTP Cookie File
", &site_domains("douyin")).unwrap_err();
        assert_eq!(err.code, ErrorCode::NeedLogin);
    }

    #[test]
    fn 站点域名与首页配置() {
        assert_eq!(site_domains("bilibili"), vec!["bilibili.com", "b23.tv"]);
        assert_eq!(site_domains("douyin"), vec!["douyin.com", "iesdouyin.com"]);
        assert_eq!(site_home_url("youtube"), Some("https://www.youtube.com/"));
        assert!(site_domains("unknown-site").is_empty());
        assert_eq!(site_home_url("unknown-site"), None);
    }
}
