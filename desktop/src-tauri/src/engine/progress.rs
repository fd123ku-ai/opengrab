//! yt-dlp 进度行解析。
//!
//! 格式来自真实下载输出（DECISIONS.md D-5，M0 实测样本）：
//!   PROG|1024|4669753|NA|116164.96621859194|40
//!   PROG|2870035|2870035|NA|11931560.66448344|NA
//! 字段：downloaded_bytes|total_bytes|total_bytes_estimate|speed|eta，`NA` 表示未知。
//! 合并阶段无 PROG 行；出现 `[Merger]` 行表示进入合并（界面显示「合并中」）。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub downloaded_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub total_bytes_estimate: Option<u64>,
    pub speed: Option<f64>,
    pub eta: Option<u64>,
}

/// 一行引擎输出 → 结构化事件。None 表示该行不是进度/里程碑行。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutputEvent {
    Progress { task_progress: Progress },
    Merging,
    /// `--print after_move:%(filepath)j` 输出的最终文件路径（已反转义）
    FinalPath { path: String },
}

fn parse_num(s: &str) -> Option<u64> {
    if s.is_empty() || s == "NA" {
        return None;
    }
    s.parse().ok()
}

fn parse_float(s: &str) -> Option<f64> {
    if s.is_empty() || s == "NA" {
        return None;
    }
    s.parse().ok()
}

pub fn parse_output_line(line: &str) -> Option<OutputEvent> {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.strip_prefix("PROG|") {
        let parts: Vec<&str> = rest.split('|').collect();
        if parts.len() != 5 {
            return None;
        }
        return Some(OutputEvent::Progress {
            task_progress: Progress {
                downloaded_bytes: parse_num(parts[0]),
                total_bytes: parse_num(parts[1]),
                total_bytes_estimate: parse_num(parts[2]),
                speed: parse_float(parts[3]),
                eta: parse_num(parts[4]),
            },
        });
    }
    if line.starts_with("[Merger]") {
        return Some(OutputEvent::Merging);
    }
    // after_move:%(filepath)j 输出：JSON 转义的路径字符串（纯 ASCII，跨系统代码页安全），
    // 如 "C:\\video\\\u539f\u795e...mp4"；读取端反转义还原真实路径
    if line.starts_with('"') {
        if let Ok(p) = serde_json::from_str::<String>(line) {
            return Some(OutputEvent::FinalPath { path: p });
        }
    }
    // 兼容：after_move:filepath（非转义）输出。仅接受不含 "ERROR"/"WARNING" 且非 [tag] 行的路径行
    if line.starts_with('[') || line.starts_with("ERROR") || line.starts_with("WARNING") {
        return None;
    }
    if looks_like_path(line) {
        return Some(OutputEvent::FinalPath { path: line.to_string() });
    }
    None
}

fn looks_like_path(s: &str) -> bool {
    if s.len() < 2 || !s.contains(['\\', '/']) {
        return false;
    }
    // Windows 盘符路径或以 .ext 结尾的输出路径
    (s.as_bytes().get(1) == Some(&b':') && s.as_bytes().get(2) == Some(&b'\\')) || s.contains('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析真实进度样本() {
        let ev = parse_output_line("PROG|1024|4669753|NA|116164.96621859194|40").unwrap();
        match ev {
            OutputEvent::Progress { task_progress: p } => {
                assert_eq!(p.downloaded_bytes, Some(1024));
                assert_eq!(p.total_bytes, Some(4669753));
                assert_eq!(p.total_bytes_estimate, None);
                assert_eq!(p.speed, Some(116164.96621859194));
                assert_eq!(p.eta, Some(40));
            }
            _ => panic!("应为 Progress"),
        }
    }

    #[test]
    fn 全NA与末段样本() {
        let ev = parse_output_line("PROG|NA|NA|4669753|NA|NA").unwrap();
        match ev {
            OutputEvent::Progress { task_progress: p } => {
                assert_eq!(p.downloaded_bytes, None);
                assert_eq!(p.total_bytes_estimate, Some(4669753));
            }
            _ => panic!(),
        }
        // speed 可为极大浮点
        let ev2 = parse_output_line("PROG|2870035|2870035|NA|11931560.66448344|NA").unwrap();
        assert!(matches!(ev2, OutputEvent::Progress { .. }));
    }

    #[test]
    fn 合并行与诊断行() {
        assert_eq!(
            parse_output_line("[Merger] Merging formats into \"dl\\out.mp4\""),
            Some(OutputEvent::Merging)
        );
        assert_eq!(parse_output_line("[download] Destination: dl\\out.f100023.mp4"), None);
        assert_eq!(parse_output_line("ERROR: something"), None);
        assert_eq!(parse_output_line("WARNING: something"), None);
    }

    #[test]
    fn 坏格式不崩溃() {
        // 字段数不对 → 忽略
        assert_eq!(parse_output_line("PROG|bad|row"), None);
        assert_eq!(parse_output_line(""), None);
        // 5 个空字段（全 NA）：格式合法但无数据，解析为全 None（节流层会挡住高频空事件）
        assert_eq!(
            parse_output_line("PROG|||||"),
            Some(OutputEvent::Progress {
                task_progress: Progress {
                    downloaded_bytes: None,
                    total_bytes: None,
                    total_bytes_estimate: None,
                    speed: None,
                    eta: None
                }
            })
        );
    }

    #[test]
    fn 最终路径识别() {
        assert_eq!(
            parse_output_line("E:\\video\\马鹿blyat-《坦克模拟器-增强版》 [BV1V6ho6cEQw].mp4"),
            Some(OutputEvent::FinalPath { path: "E:\\video\\马鹿blyat-《坦克模拟器-增强版》 [BV1V6ho6cEQw].mp4".into() })
        );
        assert_eq!(parse_output_line("dl/马鹿blyat-x.mp4"), Some(OutputEvent::FinalPath { path: "dl/马鹿blyat-x.mp4".into() }));
        // 普通文本不识别
        assert_eq!(parse_output_line("hello world"), None);
    }

    #[test]
    fn 最终路径_json转义行反转义() {
        // %(filepath)j 真实输出样本：JSON 转义、纯 ASCII（\uXXXX），Windows 盘符反斜杠成对转义
        let line = r#""C:\\video\\\u539f\u795e-\u98ce\u7684\u6765\u4fe1 [BV14Baa6JENd_p1].mp4""#;
        assert_eq!(
            parse_output_line(line),
            Some(OutputEvent::FinalPath { path: "C:\\video\\原神-风的来信 [BV14Baa6JENd_p1].mp4".into() })
        );
        // 带引号开头但非合法 JSON 字符串 → 不识别
        assert_eq!(parse_output_line("\"unterminated"), None);
    }
}
