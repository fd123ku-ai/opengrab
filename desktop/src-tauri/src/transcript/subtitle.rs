//! 平台字幕选择（v1.1 提取文案 §六）。
//!
//! 优先级（产品需求）：
//!   人工中文字幕 → 自动中文字幕 → 本地 ASR
//! 中文 tag 优先级（P0）：zh-Hans > zh-CN > zh > zh-Hant > zh-TW > 其余 zh 系 tag。
//!
//! 注意：具体平台返回的 language tag 以真实 probe 数据为准（B 站可能返回 ai-zh 等
//! 平台自定义 tag，见 shared/asr-manifest.json 同目录说明与 docs/m0-transcript.md），
//! 因此判定用「语言子标签含 zh」的宽松匹配，而不是仅枚举固定字符串；
//! 但绝不因为存在英文等其他语言字幕就跳到平台字幕路径——那类视频交给 ASR。

use crate::engine::ytdlp::SubtitleTrack;
use std::collections::HashMap;

/// 选中的平台字幕轨
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleSelection {
    /// 语言 tag（原样传给 yt-dlp --sub-langs）
    pub lang: String,
    /// true = automatic_captions（平台自动字幕）
    pub automatic: bool,
}

/// tag 是否为中文（按 `-`/`_` 拆语言子标签，含 "zh" 即中文）。
/// 例：zh、zh-Hans、zh-CN、zh-Hant、zh-TW、ai-zh（B 站 AI 字幕）→ true；en、ja → false。
fn is_chinese_tag(tag: &str) -> bool {
    tag.split(['-', '_']).any(|seg| seg.eq_ignore_ascii_case("zh"))
}

/// 中文 tag 优先级（数字越小越优先）；非中文返回 None
fn chinese_rank(tag: &str) -> Option<u8> {
    if !is_chinese_tag(tag) {
        return None;
    }
    Some(match tag.to_lowercase().as_str() {
        "zh-hans" => 0,
        "zh-cn" => 1,
        "zh" => 2,
        "zh-hant" => 3,
        "zh-tw" => 4,
        _ => 5,
    })
}

/// 在单一字幕集合中选最优中文轨：优先 id 字典序保证结果确定（HashMap 顺序不稳定），
/// 返回原始 tag（大小写保留，原样传给 yt-dlp）
fn best_chinese(map: &HashMap<String, Vec<SubtitleTrack>>) -> Option<String> {
    let mut best: Option<(u8, String, String)> = None; // (rank, lower, original)
    for (tag, tracks) in map {
        if tracks.is_empty() {
            continue;
        }
        let Some(rank) = chinese_rank(tag) else { continue };
        let lower = tag.to_lowercase();
        let better = match &best {
            None => true,
            Some((r, l, _)) => (rank, lower.clone()) < (*r, l.clone()),
        };
        if better {
            best = Some((rank, lower, tag.clone()));
        }
    }
    best.map(|(_, _, original)| original)
}

/// 选择平台字幕：人工中文优先于自动中文；无中文返回 None（走 ASR）。
pub fn select_subtitle(
    subtitles: &HashMap<String, Vec<SubtitleTrack>>,
    automatic_captions: &HashMap<String, Vec<SubtitleTrack>>,
) -> Option<SubtitleSelection> {
    best_chinese(subtitles)
        .map(|lang| SubtitleSelection { lang, automatic: false })
        .or_else(|| best_chinese(automatic_captions).map(|lang| SubtitleSelection { lang, automatic: true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks() -> Vec<SubtitleTrack> {
        vec![SubtitleTrack { ext: Some("srt".into()), url: Some("https://x/1.srt".into()), name: None }]
    }

    fn map(keys: &[&str]) -> HashMap<String, Vec<SubtitleTrack>> {
        keys.iter().map(|k| (k.to_string(), tracks())).collect()
    }

    #[test]
    fn 人工中文字幕优先于自动中文字幕() {
        let sel = select_subtitle(&map(&["zh-CN"]), &map(&["zh-Hans"])).unwrap();
        assert_eq!(sel.lang, "zh-CN");
        assert!(!sel.automatic, "人工字幕必须优先于平台自动字幕");
    }

    #[test]
    fn 中文tag优先级_简中优先() {
        let sel = select_subtitle(&map(&["zh-Hant", "zh-TW", "zh", "zh-CN", "zh-Hans"]), &HashMap::new()).unwrap();
        assert_eq!(sel.lang, "zh-Hans");
        let sel = select_subtitle(&map(&["zh-Hant", "zh"]), &HashMap::new()).unwrap();
        assert_eq!(sel.lang, "zh");
        let sel = select_subtitle(&map(&["zh-Hant", "zh-TW"]), &HashMap::new()).unwrap();
        assert_eq!(sel.lang, "zh-Hant");
    }

    #[test]
    fn 平台自定义ai_zh_tag识别为中文() {
        // B 站 AI 字幕的真实 tag 形态（ai-zh）必须被识别为中文自动字幕
        let sel = select_subtitle(&HashMap::new(), &map(&["ai-zh"])).unwrap();
        assert_eq!(sel.lang, "ai-zh");
        assert!(sel.automatic);
    }

    #[test]
    fn 英文翻译字幕不覆盖中文_无中文走asr() {
        // 只有英文（哪怕同时存在英文人工+自动）→ 必须返回 None（交给 ASR），不得选英文
        let sel = select_subtitle(&map(&["en"]), &map(&["en", "ja"]));
        assert!(sel.is_none());
    }

    #[test]
    fn 空字幕集合返回none() {
        assert!(select_subtitle(&HashMap::new(), &HashMap::new()).is_none());
        // 有 key 但空列表（yt-dlp 可能返回空数组）也视为无字幕
        let empty: HashMap<String, Vec<SubtitleTrack>> = [("zh-Hans".to_string(), vec![])].into_iter().collect();
        assert!(select_subtitle(&empty, &HashMap::new()).is_none());
    }

    #[test]
    fn 弹幕与直播聊天不会被误选() {
        // B 站的 danmaku/live_chat 是特殊"字幕"轨，不是中文口播字幕
        let sel = select_subtitle(&map(&["danmaku", "live_chat"]), &HashMap::new());
        assert!(sel.is_none());
    }
}
