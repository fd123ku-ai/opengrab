//! 日志（tech-design 6.3）：分级、滚动（单文件 5 MB、保留 5 个）、脱敏、可导出（F-44）。
//!
//! 脱敏为双保险：引擎原始报错本身不落用户可见文案，日志层再对 Cookie/Token 模式擦除。

use log::{LevelFilter, Log, Metadata, Record};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
const KEEP_FILES: usize = 5;

/// 擦除 Cookie/Token/代理凭证类内容（模式保守，宁可多删不误报用户文案）
pub fn sanitize(line: &str) -> String {
    use once_cell::sync::Lazy;
    static AUTH: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"(?i)(authorization[=:]\s*).*").unwrap());
    static COOKIE: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"(?i)((cookie|cookies|token)[=:]\s*)\S+").unwrap());
    static TTWID: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r#"(?i)((ttwid|sessdata|sid_tt|sessionid)=)[A-Za-z0-9%_\-]{8,}"#).unwrap());
    // authorization 携带 Bearer 等，直接吃掉整行剩余部分
    let s = AUTH.replace_all(line, "${1}<redacted>");
    let s = COOKIE.replace_all(&s, "${1}<redacted>");
    TTWID.replace_all(&s, "${1}<redacted>").into_owned()
}

pub struct FileLogger {
    file: Mutex<std::fs::File>,
    path: PathBuf,
}

impl FileLogger {
    /// 初始化全局日志；启动时做一次滚动检查
    pub fn init(logs_dir: PathBuf) -> Result<(), std::io::Error> {
        std::fs::create_dir_all(&logs_dir)?;
        let path = logs_dir.join("app.log");
        rotate_if_needed(&path)?;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        let logger = Self { file: Mutex::new(file), path };
        log::set_boxed_logger(Box::new(logger)).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        log::set_max_level(if cfg!(debug_assertions) { LevelFilter::Debug } else { LevelFilter::Info });
        Ok(())
    }

    fn rotate_if_needed(&self) {
        let _ = rotate_if_needed(&self.path);
    }
}

fn rotate_if_needed(path: &std::path::Path) -> std::io::Result<()> {
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) < MAX_FILE_BYTES {
        return Ok(());
    }
    // app.log → app.log.1 → … → app.log.5（最老删除）
    for i in (1..KEEP_FILES).rev() {
        let from = path.with_extension(format!("log.{i}"));
        let to = path.with_extension(format!("log.{}", i + 1));
        if from.exists() {
            let _ = std::fs::rename(&from, &to);
        }
    }
    std::fs::rename(path, path.with_extension("log.1"))?;
    std::fs::File::create(path)?;
    Ok(())
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        self.rotate_if_needed();
        let line = format!(
            "{} [{:<5}] [{}] {}\n",
            chrono_now(),
            record.level(),
            record.target(),
            sanitize(&record.args().to_string()),
        );
        if let Ok(mut f) = self.file.lock() {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Ok(mut f) = self.file.lock() {
            let _ = f.flush();
        }
    }
}

/// 本地时间（无额外依赖，精度到秒；ISO 风格）
fn chrono_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // 简单 UTC 格式化（避免引入 chrono；日志时间用 UTC 标注）
    let days = secs / 86400;
    let rem = secs % 86400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // 1970-01-01 起的日期换算（民用历算法）
    let (y, mo, d) = civil_from_days(days as i64);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Howard Hinnant 的 days→civil 算法（公有领域）
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 导出日志（F-44）：复制滚动日志集到用户「下载」目录的一个子文件夹，返回路径
pub fn export_logs(app_data_dir: &PathBuf) -> Result<PathBuf, crate::error::AppError> {
    let src_dir = app_data_dir.join("logs");
    let dest = dirs::download_dir()
        .or_else(dirs::home_dir)
        .ok_or_else(|| crate::error::AppError::new(crate::error::ErrorCode::Disk, "无法定位导出目录", "no download dir"))?
        .join("OpenGrab-logs");
    std::fs::create_dir_all(&dest)
        .map_err(|e| crate::error::AppError::new(crate::error::ErrorCode::Disk, "无法创建导出目录", e.to_string()))?;
    for f in ["app.log", "app.log.1", "app.log.2", "app.log.3", "app.log.4", "app.log.5"] {
        let p = src_dir.join(f);
        if p.exists() {
            let _ = std::fs::copy(&p, dest.join(f));
        }
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 脱敏_擦除cookie与token() {
        let s = sanitize("request with Cookie: SESSDATA=abcdef123456; httponly ok");
        assert!(!s.contains("abcdef123456"));
        assert!(s.contains("<redacted>"));
        let s2 = sanitize("ttwid=WWWWijklmn0123456789; path=/");
        assert!(!s2.contains("WWWWijklmn0123456789"));
        let s3 = sanitize("authorization: Bearer eyJhbGciOi");
        assert!(!s3.contains("eyJhbGciOi"));
    }

    #[test]
    fn 脱敏_不误伤普通文本() {
        let s = sanitize("下载任务 t1 完成，用时 3 秒");
        assert_eq!(s, "下载任务 t1 完成，用时 3 秒");
        let s2 = sanitize("ERROR: Unsupported URL: https://v.douyin.com/sLDScR/");
        assert!(s2.contains("https://v.douyin.com/sLDScR/")); // URL 保留（便于排查）
    }

    #[test]
    fn 日期换算已知值() {
        // 2026-09-28 UTC 对应 20624 天（1970-01-01 起）
        assert_eq!(civil_from_days(20724), (2026, 9, 28));
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }
}
