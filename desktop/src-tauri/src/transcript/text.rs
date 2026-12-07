//! 字幕文本处理（v1.1 提取文案 §七）：
//! 平台字幕 / 语音识别统一产出 SRT，再由本模块生成 TXT。
//!
//! TXT 清洗**仅允许**：删除时间轴、删除字幕编号、合并必要的换行、删除连续完全相同的字幕行。
//! 禁止：改写、润色、删口头禅、总结、翻译——TXT 的定位是「原始口播文字」，不是 AI 优化稿。
//!
//! 实现口径：
//! - 去掉 ASS 定位块（`{\an8}` 等）与常见 HTML 样式标签（格式信息，不是文字内容）；
//! - 同一句内的换行合并（中文直接相接；ASCII 字母数字之间补一个空格避免粘连）；
//! - 连续两条字幕文本完全相同时只保留一条（语音识别在长静音处常见重复）；
//! - 一句话结束（。！？!?.… 等）后换行分段，形成可读的文案段落。

use regex::Regex;
use std::sync::OnceLock;

/// 解析 SRT 为逐条字幕文本（顺序与时间轴一致）
pub fn parse_srt_cues(srt: &str) -> Vec<String> {
    let normalized = srt.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let block = block.trim_matches('\n');
        if block.trim().is_empty() {
            continue;
        }
        let mut text_lines: Vec<&str> = Vec::new();
        for line in block.lines() {
            let line = line.trim_end();
            if line.trim().is_empty() {
                continue;
            }
            // 字幕编号行（纯数字）
            if text_lines.is_empty() && line.trim().chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            // 时间轴行 `00:00:00,000 --> 00:00:02,000`
            if line.contains("-->") {
                continue;
            }
            text_lines.push(line);
        }
        if !text_lines.is_empty() {
            cues.push(text_lines.join("\n"));
        }
    }
    cues
}

/// 去掉非文字内容的样式标记：ASS 定位块 {\an8}、HTML 样式标签 <i> 等。
/// 只处理明确的样式语法，不触碰正文。
fn strip_style_markers(text: &str) -> String {
    static RE_ASS: OnceLock<Regex> = OnceLock::new();
    static RE_HTML: OnceLock<Regex> = OnceLock::new();
    let ass = RE_ASS.get_or_init(|| Regex::new(r"\{\\[^}]*\}").expect("ASS 标记正则"));
    let html = RE_HTML.get_or_init(|| {
        Regex::new(r"(?i)</?(?:i|b|u|em|strong|font|ruby|rt|span|c)\b[^>]*>").expect("HTML 标签正则")
    });
    let out = ass.replace_all(text, "");
    html.replace_all(&out, "").into_owned()
}

/// 是否需要补空格：两侧都是 ASCII 字母数字（英文边界）时补一个空格，中文直接相接
fn needs_space(out: &str, next: &str) -> bool {
    !out.is_empty()
        && out.chars().last().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
        && next.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
}

/// 同一句内的换行/分段合并：中文直接相接；两侧都是 ASCII 字母数字时补空格
fn merge_pieces(pieces: &[&str]) -> String {
    let mut out = String::new();
    for piece in pieces {
        for line in piece.split('\n') {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if needs_space(&out, line) {
                out.push(' ');
            }
            out.push_str(line);
        }
    }
    out
}

/// 句末标点（用于分段；全角半角都算）
fn ends_sentence(text: &str) -> bool {
    let trimmed = text.trim_end_matches(['"', '\u{201d}', '\u{2019}', '\'', '）', '】', ')', ']']);
    trimmed.chars().last().map(|c| matches!(c, '。' | '！' | '？' | '!' | '?' | '.' | '…')).unwrap_or(false)
}

/// 无标点场景的软换行上限（字符数）：上一段没有句末标点时，累计到该长度
/// 就在下一条字幕边界分段。只调整换行位置，不改变任何文字内容（真实样本：
/// whisper 长口播常整段无句末标点，若不做软换行会得到单行上万字的 TXT）。
const PARAGRAPH_SOFT_LIMIT_CHARS: usize = 120;

/// SRT → TXT（唯一入口；平台字幕与语音识别共用）
pub fn srt_to_txt(srt: &str) -> String {
    let cues = parse_srt_cues(srt);
    let mut out = String::new();
    let mut last_kept: Option<String> = None;
    // 当前行已累计的字符数（用于无标点时的软换行）
    let mut line_chars = 0usize;
    for raw in cues {
        let cleaned = merge_pieces(&[strip_style_markers(&raw).as_str()]);
        if cleaned.is_empty() {
            continue;
        }
        // 连续完全相同的字幕行去重（识别长静音/重复语料时的常见产物）
        if last_kept.as_deref() == Some(cleaned.as_str()) {
            continue;
        }
        // 软换行：上一条没有以句末标点收尾且当前行已足够长 → 在字幕边界分段
        if !out.is_empty() && !out.ends_with('\n') && line_chars >= PARAGRAPH_SOFT_LIMIT_CHARS {
            out.push('\n');
            line_chars = 0;
        }
        if needs_space(&out, &cleaned) {
            out.push(' ');
            line_chars += 1;
        }
        out.push_str(&cleaned);
        line_chars += cleaned.chars().count();
        if ends_sentence(&cleaned) {
            out.push('\n');
            line_chars = 0;
        }
        last_kept = Some(cleaned);
    }
    // 句末标点不完整时（视频截断）也以换行收尾，保证 TXT 以完整行结束
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRT_SAMPLE: &str = "1\r\n00:00:00,000 --> 00:00:04,100\r\n意思就是按照词的方法来\r\n\r\n\
2\r\n00:00:04,100 --> 00:00:06,600\r\n比如说他在这些语料里面发现\r\n\r\n\
3\r\n00:00:06,600 --> 00:00:11,800\r\n这两个字今天他经常在一块出现\r\n\r\n\
4\r\n00:00:11,800 --> 00:00:17,800\r\n那么就可以把它作为一个整体来进行看成是一个token\r\n\r\n\
5\r\n00:00:17,800 --> 00:00:20,000\r\n然后这个天气也是\r\n";

    #[test]
    fn 删除时间轴与编号_合并成段落() {
        let txt = srt_to_txt(SRT_SAMPLE);
        assert!(!txt.contains("-->"));
        assert!(!txt.contains("00:00:00"));
        // 编号行（顶格的 1/2/3）不得残留在正文里
        assert!(!txt.lines().any(|l| l.trim() == "1" || l.trim() == "2"));
        // 无句末标点的连续字幕合并为一行
        assert!(txt.contains("意思就是按照词的方法来比如说他在这些语料里面发现这两个字今天他经常在一块出现"));
        assert!(txt.contains("token"));
        // 内容原文保留（不改写）
        assert!(txt.contains("那么就可以把它作为一个整体来进行看成是一个token"));
    }

    #[test]
    fn 连续完全相同字幕去重() {
        let srt = "1\n00:00:00,000 --> 00:00:02,000\n重复的一句话\n\n\
2\n00:00:02,000 --> 00:00:04,000\n重复的一句话\n\n\
3\n00:00:04,000 --> 00:00:06,000\n换了一句\n";
        let txt = srt_to_txt(srt);
        assert_eq!(txt, "重复的一句话换了一句\n");
    }

    #[test]
    fn 句末标点后分段() {
        let srt = "1\n00:00:00,000 --> 00:00:02,000\n第一句话。\n\n2\n00:00:02,000 --> 00:00:04,000\n第二句话！\n";
        assert_eq!(srt_to_txt(srt), "第一句话。\n第二句话！\n");
    }

    #[test]
    fn 去掉样式标记但不改文字() {
        let srt = "1\n00:00:00,000 --> 00:00:02,000\n{\\an8}<i>斜体文字</i>内容\n";
        assert_eq!(srt_to_txt(srt), "斜体文字内容\n");
    }

    #[test]
    fn 英文边界补空格_中文不补() {
        let srt = "1\n00:00:00,000 --> 00:00:02,000\nhello\n\n2\n00:00:02,000 --> 00:00:04,000\nworld\n";
        assert_eq!(srt_to_txt(srt), "hello world\n");
        let srt = "1\n00:00:00,000 --> 00:00:02,000\n你好\n\n2\n00:00:02,000 --> 00:00:04,000\n世界\n";
        assert_eq!(srt_to_txt(srt), "你好世界\n");
    }

    #[test]
    fn 空字幕与空白字幕输出空() {
        assert_eq!(srt_to_txt(""), "");
        assert_eq!(srt_to_txt("1\n00:00:00,000 --> 00:00:02,000\n   \n"), "");
    }

    #[test]
    fn 同一条内多行合并() {
        let srt = "1\n00:00:00,000 --> 00:00:02,000\n第一行\n第二行\n";
        assert_eq!(srt_to_txt(srt), "第一行第二行\n");
    }

    #[test]
    fn 解析srt逐条文本() {
        let cues = parse_srt_cues(SRT_SAMPLE);
        assert_eq!(cues.len(), 5);
        assert_eq!(cues[0], "意思就是按照词的方法来");
    }

    #[test]
    fn 无标点长口播按软上限分段且内容不丢() {
        // 模拟真实 whisper 输出：40 条无句末标点、内容各异、间隔为 0 的字幕
        let texts: Vec<String> = (1..=40).map(|i| format!("第{i}段测试内容甲乙丙丁戊己庚辛")).collect();
        let mut srt = String::new();
        for (idx, text) in texts.iter().enumerate() {
            let i = idx as u32 + 1;
            srt.push_str(&format!("{i}\n00:00:{:02},000 --> 00:00:{:02},500\n{text}\n\n", i, i + 1));
        }
        let txt = srt_to_txt(&srt);
        let lines: Vec<&str> = txt.lines().collect();
        assert!(lines.len() >= 3, "应有软换行，实际 {} 行", lines.len());
        assert!(
            lines.iter().all(|l| l.chars().count() <= 130),
            "单行不应超过软上限 + 单条长度"
        );
        let total: usize = lines.iter().map(|l| l.chars().count()).sum();
        let expected: usize = texts.iter().map(|t| t.chars().count()).sum();
        assert_eq!(total, expected, "分段不得增删文字");
    }

    #[test]
    fn 软换行不切断句末标点分段() {
        // 有标点时按标点分段，软上限不介入
        let srt = "1\n00:00:00,000 --> 00:00:02,000\n短句。\n\n2\n00:00:02,000 --> 00:00:04,000\n第二句。\n";
        assert_eq!(srt_to_txt(srt), "短句。\n第二句。\n");
    }
}
