//! 提取文案（v1.1）：输入视频链接 → 平台字幕优先 / 本地 ASR 兜底 → TXT + SRT。
//!
//! 模块职责：
//! - `types`：来源/阶段/任务行/事件（与前端 types.ts 对应）
//! - `subtitle`：平台字幕轨选择（人工中文 > 自动中文 > 交给 ASR）
//! - `text`：SRT → TXT 清洗（仅允许删除时间轴/编号、合并换行、连续去重）
//! - `service`：TranscriptService 编排（状态流转、降级、并发、取消、临时清理）
//! - 命名（`作者-标题 [id]`）在顶层 `crate::naming`（与兜底下载共用一套）

pub mod service;
pub mod subtitle;
pub mod text;
pub mod types;
