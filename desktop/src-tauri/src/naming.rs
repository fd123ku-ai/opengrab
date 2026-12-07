//! 文件命名（tech-design 6.2）：`作者-标题 [id]`——标题截断约 120 字节、
//! Windows 非法字符替换、重名自动加序号。
//!
//! 用途：
//! - 文案输出（v1.1）：TXT/SRT 由本程序直接写出，使用 `build_file_stem` / `unique_pair`；
//! - 抖音兜底下载（D-17）：直链下载无法从源元数据取文件名，调度器用 `build_file_stem`
//!   预生成主名（`DownloadOptions.output_stem`）。
//!
//! 说明：常规下载路径的命名由 yt-dlp 模板完成（`%(title).120B` 等）；本模块是 Rust 侧
//! 唯一一套命名实现（不重复第二套），与下载模板的截断/清洗规则保持一致。

use std::path::{Path, PathBuf};

/// 标题截断上限（字节；与下载模板 `%(title).120B` 一致）
const TITLE_MAX_BYTES: usize = 120;

/// 按 UTF-8 字节截断（不截断多字节字符）
fn truncate_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    s[..end].to_string()
}

/// Windows 文件名非法字符替换 + 行尾点/空格去除（与 yt-dlp `--windows-filenames` 行为对齐）
fn sanitize_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            c if (c as u32) < 0x20 => out.push('_'),
            c => out.push(c),
        }
    }
    // Windows 不允许文件名以点或空格结尾
    let trimmed = out.trim_end_matches([' ', '.']);
    if trimmed.is_empty() {
        "NA".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Windows 保留设备名（写法完全一致时写盘会失败，加前缀规避）
fn is_reserved_name(stem: &str) -> bool {
    let upper = stem.trim().to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    matches!(base, "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit()
            && base.as_bytes()[3] != b'0')
}

/// 由 probe 元数据构造文件主名：`{作者}-{标题} [{id}]`
pub fn build_file_stem(uploader: Option<&str>, title: &str, id: &str) -> String {
    let uploader = uploader.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("NA");
    let title = title.trim();
    let title = if title.is_empty() { "NA".to_string() } else { truncate_bytes(title, TITLE_MAX_BYTES) };
    let stem = format!("{}-{} [{}]", sanitize_component(uploader), sanitize_component(&title), sanitize_component(id));
    if is_reserved_name(&stem) {
        format!("_{stem}")
    } else {
        stem
    }
}

/// 由本地视频路径构造输出文件主名：保留原文件名主干、截断 120 字节并清洗非法字符
pub fn build_local_file_stem(file_path: &Path) -> String {
    let raw = file_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let trimmed = raw.trim();
    let title = if trimmed.is_empty() {
        "local-video".to_string()
    } else {
        truncate_bytes(trimmed, TITLE_MAX_BYTES)
    };
    let stem = sanitize_component(&title);
    if is_reserved_name(&stem) {
        format!("_{stem}")
    } else {
        stem
    }
}

/// 为一对 TXT/SRT 找不重名的输出路径（重名在同一序号下成对递增，保证两份文件主名一致）。
/// 只在本程序生成文件时使用；下载文件名重复由 yt-dlp 处理。
pub fn unique_pair(dir: &Path, stem: &str) -> (PathBuf, PathBuf) {
    let candidate = |suffix: &str| (dir.join(format!("{stem}{suffix}.txt")), dir.join(format!("{stem}{suffix}.srt")));
    let (txt, srt) = candidate("");
    if !txt.exists() && !srt.exists() {
        return (txt, srt);
    }
    for i in 1..10_000 {
        let (txt, srt) = candidate(&format!(" ({i})"));
        if !txt.exists() && !srt.exists() {
            return (txt, srt);
        }
    }
    // 极端兜底：带时间戳，避免覆盖
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    candidate(&format!(" ({ts})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 命名规则_作者标题id() {
        assert_eq!(build_file_stem(Some("马鹿blyat"), "《坦克模拟器-增强版》", "BV1V6ho6cEQw"), "马鹿blyat-《坦克模拟器-增强版》 [BV1V6ho6cEQw]");
        // 作者缺失与标题缺失 → NA（与 yt-dlp 模板缺省行为一致）
        assert_eq!(build_file_stem(None, "标题", "id1"), "NA-标题 [id1]");
        assert_eq!(build_file_stem(Some("作者"), "", "id1"), "作者-NA [id1]");
    }

    #[test]
    fn 非法字符替换与行尾点去除() {
        // 7 个非法字符 → 7 个下划线（: ? * " < > |）
        assert_eq!(build_file_stem(Some("a/b"), "c:d?*\"<>|e", "id"), "a_b-c_d______e [id]");
        // 行尾点与空格去除（Windows 限制）
        assert_eq!(build_file_stem(Some("作者 "), "标题... ", "id"), "作者-标题 [id]");
    }

    #[test]
    fn 标题按字节截断且不切断多字节字符() {
        let long = "中".repeat(100); // 300 字节
        let stem = build_file_stem(Some("u"), &long, "id");
        // 120 字节 = 40 个汉字
        assert!(stem.contains(&"中".repeat(40)));
        assert!(!stem.contains(&"中".repeat(41)));
        assert!(stem.ends_with(" [id]"));
    }

    #[test]
    fn windows保留名规避() {
        // 保留名判定本身（实际命名格式 `作者-标题 [id]` 不会恰好等于保留名，此逻辑为兜底）
        assert!(is_reserved_name("CON"));
        assert!(is_reserved_name("com1"));
        assert!(is_reserved_name("NUL.txt"));
        assert!(!is_reserved_name("COM0"));
        assert!(!is_reserved_name("CON-x [1]"));
        // 常规命名不受影响
        assert_eq!(build_file_stem(Some("CON"), "x", "1"), "CON-x [1]");
    }

    #[test]
    fn 重名成对加序号() {
        let dir = std::env::temp_dir().join(format!("vg-name-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (txt, srt) = unique_pair(&dir, "作者-标题 [id]");
        assert_eq!(txt.file_name().unwrap().to_string_lossy(), "作者-标题 [id].txt");
        assert_eq!(srt.file_name().unwrap().to_string_lossy(), "作者-标题 [id].srt");
        std::fs::write(&txt, b"a").unwrap();
        // 只占用 txt：下一对仍要整对改名，保证主名一致
        let (txt2, srt2) = unique_pair(&dir, "作者-标题 [id]");
        assert_eq!(txt2.file_name().unwrap().to_string_lossy(), "作者-标题 [id] (1).txt");
        assert_eq!(srt2.file_name().unwrap().to_string_lossy(), "作者-标题 [id] (1).srt");
        std::fs::write(&srt, b"b").unwrap();
        let (txt3, _) = unique_pair(&dir, "作者-标题 [id]");
        assert_eq!(txt3.file_name().unwrap().to_string_lossy(), "作者-标题 [id] (1).txt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 本地视频文件名主干提取与清洗() {
        assert_eq!(build_local_file_stem(Path::new(r"D:\Videos\产品发布会.mp4")), "产品发布会");
        assert_eq!(build_local_file_stem(Path::new(r"C:\tmp\a:b*c?.mkv")), "a_b_c_");
        assert_eq!(build_local_file_stem(Path::new(r"C:\tmp\CON.mp4")), "_CON");
        let long = format!("D:\\{}.mp4", "中".repeat(80));
        let stem = build_local_file_stem(Path::new(&long));
        assert_eq!(stem, "中".repeat(40));
    }
}
