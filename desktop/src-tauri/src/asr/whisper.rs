//! whisper-cli 子进程封装（v1.1 §八/§九/§十七）。
//!
//! - 输入统一为 16kHz / 单声道 / PCM signed 16-bit WAV（由 ffmpeg 预转换）；
//! - 输出统一为 SRT（`-osrt`），TXT 由 [`crate::transcript::text::srt_to_txt`] 生成；
//! - 进度：解析 stderr 的 `whisper_print_progress_callback: progress =  N%`（M0 实测格式）；
//! - 取消：watch 信号触发即终止子进程（kill_on_drop 兜底），不遗留孤儿进程；
//! - 技术细节（模型名/参数）只进日志，不进入用户可见文案。

use crate::error::{AppError, ErrorCode};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

/// whisper.cpp 固定参数：v1.1 场景为中文口播
const LANGUAGE: &str = "zh";
/// 初始提示词：引导简体中文与标点（M0-3 实测使用；不改变识别内容本身）
const INITIAL_PROMPT: &str = "以下是普通话的句子。";

#[derive(Debug, Clone)]
pub struct TranscribeOptions {
    /// 输出前缀（whisper 写出 `<prefix>.srt`）
    pub output_prefix: PathBuf,
    /// 推理线程数
    pub threads: u32,
    /// 输入语言（v1.1 固定 zh）
    pub language: String,
    /// 初始提示词（None 则不传）
    pub initial_prompt: Option<String>,
}

impl TranscribeOptions {
    /// 默认线程数：不超过 8（普通电脑可控），至少 1
    pub fn default_threads() -> u32 {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 8) as u32)
            .unwrap_or(4)
    }

    pub fn for_chinese(output_prefix: PathBuf) -> Self {
        Self {
            output_prefix,
            threads: Self::default_threads(),
            language: LANGUAGE.to_string(),
            initial_prompt: Some(INITIAL_PROMPT.to_string()),
        }
    }
}

/// whisper-cli 调用器（路径来自 AsrManager，测试可指向 mock 脚本）
#[derive(Debug, Clone)]
pub struct WhisperCli {
    pub cli: PathBuf,
    pub model: PathBuf,
    /// 前置参数（测试用 `python mock_whisper.py`；生产为空）
    pub prepend_args: Vec<String>,
}

impl WhisperCli {
    pub fn new(cli: PathBuf, model: PathBuf) -> Self {
        Self { cli, model, prepend_args: vec![] }
    }

    /// 测试构造：前置参数（如 python 解释器 + mock 脚本路径）
    pub fn with_prepend(cli: PathBuf, model: PathBuf, prepend_args: Vec<String>) -> Self {
        Self { cli, model, prepend_args }
    }

    /// 参数构造（纯函数，单测按契约断言）
    pub fn build_args(&self, wav: &Path, opts: &TranscribeOptions) -> Vec<String> {
        let mut args = self.prepend_args.clone();
        args.extend([
            "-m".to_string(),
            self.model.to_string_lossy().into_owned(),
            "-f".to_string(),
            wav.to_string_lossy().into_owned(),
            "-l".to_string(),
            opts.language.clone(),
            "-t".to_string(),
            opts.threads.to_string(),
            "-osrt".to_string(),
            "-of".to_string(),
            opts.output_prefix.to_string_lossy().into_owned(),
            // 进度输出（解析后映射为界面百分比）
            "-pp".to_string(),
            // 减少非语音 token 幻觉（whisper 官方参数，按 --help 核实）
            "-sns".to_string(),
        ]);
        if let Some(prompt) = opts.initial_prompt.as_deref().filter(|p| !p.is_empty()) {
            args.push("--prompt".to_string());
            args.push(prompt.to_string());
        }
        args
    }

    /// 执行转写：返回生成的 SRT 路径。
    /// on_progress 收到 0–100 的百分比（按行解析，可能重复/跳跃，由上层节流）。
    pub async fn transcribe(
        &self,
        wav: &Path,
        opts: &TranscribeOptions,
        on_progress: &(dyn Fn(f64) + Send + Sync),
        mut cancel: watch::Receiver<bool>,
    ) -> Result<PathBuf, AppError> {
        if !wav.is_file() {
            return Err(AppError::new(ErrorCode::AsrFailed, "语音识别输入音频缺失", format!("missing wav: {}", wav.display())));
        }
        let args = self.build_args(wav, opts);
        let mut child = crate::engine::quiet_command(&self.cli)
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    AppError::new(ErrorCode::AsrEngineBroken, "语音识别组件未找到，请安装或修复组件", e.to_string())
                } else {
                    AppError::new(ErrorCode::AsrEngineBroken, "语音识别组件启动失败", e.to_string())
                }
            })?;

        // stdout（识别结果行）单独排空，避免管道写满阻塞子进程；只需丢弃
        let mut stdout = child.stdout.take().expect("stdout 已声明为 piped");
        let drain = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 8192];
            while let Ok(n) = stdout.read(&mut buf).await {
                if n == 0 {
                    break;
                }
            }
        });

        // stderr：进度解析 + 保留原始报错
        let mut stderr = child.stderr.take().expect("stderr 已声明为 piped");
        let mut reader = BufReader::new(&mut stderr);
        let mut line_bytes: Vec<u8> = Vec::with_capacity(256);
        let mut err_tail: Vec<u8> = Vec::new();
        let mut canceled = false;
        loop {
            tokio::select! {
                _ = cancel.changed(), if !canceled => {
                    if *cancel.borrow() {
                        canceled = true;
                        let _ = child.kill().await;
                        break;
                    }
                }
                read = reader.read_until(b'\n', &mut line_bytes) => {
                    match read {
                        Ok(0) => break,
                        Ok(_) => {
                            let line = String::from_utf8_lossy(&line_bytes).into_owned();
                            if let Some(p) = parse_progress_line(&line) {
                                on_progress(p);
                            }
                            // 保留尾部诊断信息（最多 8KB）
                            if err_tail.len() < 8192 {
                                err_tail.extend_from_slice(&line_bytes);
                            }
                            line_bytes.clear();
                        }
                        Err(_) => break,
                    }
                }
            }
        }
        let _ = drain.await;
        let status = child.wait().await.map_err(|e| AppError::new(ErrorCode::AsrFailed, "语音识别进程异常", e.to_string()))?;
        if canceled {
            return Err(AppError::canceled());
        }
        let raw = String::from_utf8_lossy(&err_tail).into_owned();
        if !status.success() {
            return Err(AppError::new(
                ErrorCode::AsrFailed,
                "语音识别失败，请重试；若反复失败请导出日志反馈",
                format!("whisper-cli exit={:?}; stderr tail: {raw}", status.code()),
            ));
        }
        let srt = PathBuf::from(format!("{}.srt", opts.output_prefix.display()));
        if !srt.is_file() {
            return Err(AppError::new(
                ErrorCode::AsrFailed,
                "语音识别未产出结果",
                format!("srt missing: {}; stderr tail: {raw}", srt.display()),
            ));
        }
        Ok(srt)
    }
}

/// 解析 whisper 进度行：`whisper_print_progress_callback: progress =  41%`（M0 实测）
pub fn parse_progress_line(line: &str) -> Option<f64> {
    let idx = line.find("progress =")?;
    let rest = line[idx + "progress =".len()..].trim();
    let num = rest.trim_end_matches('%').trim();
    num.parse::<f64>().ok().map(|v| v.clamp(0.0, 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli() -> WhisperCli {
        WhisperCli::new(PathBuf::from("C:\\asr\\whisper-cli.exe"), PathBuf::from("C:\\asr\\models\\ggml-x.bin"))
    }

    #[test]
    fn 参数契约_中文字幕输出与进度() {
        let opts = TranscribeOptions {
            output_prefix: PathBuf::from("C:\\tmp\\out"),
            threads: 8,
            language: "zh".into(),
            initial_prompt: Some("以下是普通话的句子。".into()),
        };
        let args = cli().build_args(Path::new("C:\\tmp\\a.wav"), &opts);
        let joined = args.join(" ");
        assert!(joined.contains("-m C:\\asr\\models\\ggml-x.bin"));
        assert!(joined.contains("-f C:\\tmp\\a.wav"));
        assert!(joined.contains("-l zh"));
        assert!(joined.contains("-t 8"));
        assert!(joined.contains("-osrt"));
        assert!(joined.contains("-of C:\\tmp\\out"));
        assert!(joined.contains("-pp"));
        assert!(joined.contains("-sns"));
        assert!(joined.contains("--prompt 以下是普通话的句子。"));
    }

    #[test]
    fn 进度行解析_实测样本() {
        assert_eq!(parse_progress_line("whisper_print_progress_callback: progress =  41%"), Some(41.0));
        assert_eq!(parse_progress_line("whisper_print_progress_callback: progress = 100%"), Some(100.0));
        assert_eq!(parse_progress_line("whisper_print_progress_callback: progress =   5%"), Some(5.0));
        assert_eq!(parse_progress_line("whisper_model_load: loading model"), None);
        assert_eq!(parse_progress_line(""), None);
    }

    #[tokio::test]
    async fn 输入缺失直接报asr失败() {
        let opts = TranscribeOptions::for_chinese(PathBuf::from("D:\\out"));
        let (_tx, rx) = watch::channel(false);
        let err = cli()
            .transcribe(Path::new("C:\\definitely-not-exists\\a.wav"), &opts, &|_| {}, rx)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::AsrFailed);
    }
}
