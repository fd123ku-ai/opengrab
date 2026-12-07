//! 提取文案（v1.1）核心类型：来源、阶段、任务行、事件。
//!
//! 与前端 `desktop/src/types.ts` 一一对应（契约变化必须两端同步）。
//! 状态列复用既有任务状态机常量（pending/running/done/failed/canceled），
//! 阶段（stage）仅用于展示「检查字幕…识别文案…」等过程文案。

use serde::{Deserialize, Serialize};

/// 文案来源（UI 展示「来源：平台字幕 / 语音识别」）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptSource {
    /// 平台字幕（人工或平台自动字幕）
    PlatformSubtitle,
    /// 本地语音识别（whisper.cpp）
    SpeechRecognition,
}

impl TranscriptSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            TranscriptSource::PlatformSubtitle => "platform_subtitle",
            TranscriptSource::SpeechRecognition => "speech_recognition",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "platform_subtitle" => Some(TranscriptSource::PlatformSubtitle),
            "speech_recognition" => Some(TranscriptSource::SpeechRecognition),
            _ => None,
        }
    }
}

/// 任务阶段（前端只显示中文过程文案；whisper/PCM 等技术词只进日志）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptStage {
    /// 检查平台字幕
    CheckingSubtitle,
    /// 获取字幕
    DownloadingSubtitle,
    /// 下载音频
    DownloadingAudio,
    /// 准备音频
    PreparingAudio,
    /// 识别文案
    Transcribing,
    /// 保存文案
    Saving,
    Completed,
    Failed,
    Canceled,
}

impl TranscriptStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            TranscriptStage::CheckingSubtitle => "checking_subtitle",
            TranscriptStage::DownloadingSubtitle => "downloading_subtitle",
            TranscriptStage::DownloadingAudio => "downloading_audio",
            TranscriptStage::PreparingAudio => "preparing_audio",
            TranscriptStage::Transcribing => "transcribing",
            TranscriptStage::Saving => "saving",
            TranscriptStage::Completed => "completed",
            TranscriptStage::Failed => "failed",
            TranscriptStage::Canceled => "canceled",
        }
    }
}

/// `transcript_tasks` 表行（历史与状态恢复用）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptTask {
    pub id: String,
    pub url: String,
    pub site: Option<String>,
    pub title: Option<String>,
    pub uploader: Option<String>,
    /// 视频时长（秒，展示用）
    pub duration: Option<f64>,
    pub state: String,
    pub stage: Option<String>,
    pub source: Option<String>,
    pub txt_path: Option<String>,
    pub srt_path: Option<String>,
    pub error_code: Option<String>,
    pub error_msg: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

/// 建任务入参（前端已完成 probe，携带展示元数据）
#[derive(Debug, Clone, Deserialize)]
pub struct NewTranscriptTask {
    pub url: String,
    pub site: String,
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub duration: Option<f64>,
}

/// 本地视频建任务入参（仅需本地文件绝对路径，标题由后端从文件名主干提取）
#[derive(Debug, Clone, Deserialize)]
pub struct NewLocalTranscriptTask {
    pub file_path: String,
}

/// 本地视频站点标识（存入 transcript_tasks.site，与在线站点 bilibili/douyin/youtube/other 区分）
pub const LOCAL_SITE: &str = "local";

/// 服务事件（Rust → 前端）：`transcript://state` / `transcript://progress`
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptEvent {
    /// 阶段推进
    Stage { id: String, stage: String },
    /// 带百分比的进度（下载音频 / 识别文案；percent None 表示不定进度）
    Progress {
        id: String,
        stage: String,
        percent: Option<f64>,
        downloaded: Option<u64>,
        total: Option<u64>,
    },
    /// 终态与结果（done/failed/canceled）
    State {
        id: String,
        state: String,
        stage: Option<String>,
        source: Option<String>,
        txt_path: Option<String>,
        srt_path: Option<String>,
        error_code: Option<String>,
        error_msg: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 来源与阶段的字符串契约() {
        assert_eq!(TranscriptSource::PlatformSubtitle.as_str(), "platform_subtitle");
        assert_eq!(TranscriptSource::parse("speech_recognition"), Some(TranscriptSource::SpeechRecognition));
        assert_eq!(TranscriptSource::parse("nope"), None);
        assert_eq!(TranscriptStage::CheckingSubtitle.as_str(), "checking_subtitle");
        assert_eq!(TranscriptStage::Transcribing.as_str(), "transcribing");
    }
}
