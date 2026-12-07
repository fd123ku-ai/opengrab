//! 本地语音识别（v1.1 提取文案）：whisper.cpp 子进程 + 组件（可执行/模型）管理。
//!
//! 设计原则（与项目既有引擎思想一致）：主程序负责调度，能力交给外部引擎；
//! 组件不入 Git、不随包分发，按需下载并强制 SHA2-256 校验（fail-closed）。

pub mod manager;
pub mod whisper;
