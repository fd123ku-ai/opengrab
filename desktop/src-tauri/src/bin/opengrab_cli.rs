//! OpenGrab 无头 CLI & MCP stdio 服务（面向 AI Agent 与自动化脚本）。
//!
//! - stdout 严格只输出机器可读 JSON（CLI 模式）或 JSON-RPC 2.0 帧（`mcp` 模式）；
//! - 进度与诊断输出到 stderr，绝不污染 stdout；
//! - 复用桌面端 `%LOCALAPPDATA%/OpenGrab`（或便携版 `data/`）的引擎、Cookie 与 `tasks.db`。

use opengrab_lib::agent::{
    AgentDownloadRequest, AgentEnvelope, AgentRuntime, AgentTranscriptRequest,
};
use opengrab_lib::error::{AppError, ErrorCode};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

const SERVER_NAME: &str = "opengrab-cli";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[tokio::main]
async fn main() {
    #[cfg(windows)]
    opengrab_lib::setup_job_object();

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.is_empty() || raw_args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return;
    }

    let (data_dir, args) = match extract_global_data_dir(&raw_args) {
        Ok(v) => v,
        Err(e) => {
            emit_json(&AgentEnvelope::<()>::failure(&e));
            std::process::exit(2);
        }
    };

    let Some((cmd, rest)) = args.split_first() else {
        print_usage();
        return;
    };

    if cmd == "mcp" {
        if let Err(e) = run_mcp_stdio(data_dir).await {
            eprintln!("[opengrab-mcp] fatal: {e}");
            std::process::exit(1);
        }
        return;
    }

    let rt = match AgentRuntime::open(data_dir) {
        Ok(r) => r,
        Err(e) => {
            emit_json(&AgentEnvelope::<()>::failure(&e));
            std::process::exit(1);
        }
    };

    let ok = match cmd.as_str() {
        "status" => match rt.status().await {
            Ok(data) => {
                emit_json(&AgentEnvelope::success(data));
                true
            }
            Err(e) => {
                emit_json(&AgentEnvelope::<()>::failure(&e));
                false
            }
        },
        "probe" => match parse_probe_args(rest) {
            Ok(text) => match rt.probe(&text).await {
                Ok(data) => {
                    emit_json(&AgentEnvelope::success(data));
                    true
                }
                Err(e) => {
                    emit_json(&AgentEnvelope::<()>::failure(&e));
                    false
                }
            },
            Err(e) => {
                emit_json(&AgentEnvelope::<()>::failure(&e));
                false
            }
        },
        "download" => match parse_download_args(rest) {
            Ok(req) => match rt.download(req).await {
                Ok(data) => {
                    emit_json(&AgentEnvelope::success(data));
                    true
                }
                Err(e) => {
                    emit_json(&AgentEnvelope::<()>::failure(&e));
                    false
                }
            },
            Err(e) => {
                emit_json(&AgentEnvelope::<()>::failure(&e));
                false
            }
        },
        "transcript" => match parse_transcript_args(rest) {
            Ok(req) => match rt.transcript(req).await {
                Ok(data) => {
                    emit_json(&AgentEnvelope::success(data));
                    true
                }
                Err(e) => {
                    emit_json(&AgentEnvelope::<()>::failure(&e));
                    false
                }
            },
            Err(e) => {
                emit_json(&AgentEnvelope::<()>::failure(&e));
                false
            }
        },
        other => {
            let err = AppError::new(
                ErrorCode::Unsupported,
                format!("未知子命令：{other}（支持 status / probe / download / transcript / mcp）"),
                format!("unknown command: {other}"),
            );
            emit_json(&AgentEnvelope::<()>::failure(&err));
            false
        }
    };

    if !ok {
        std::process::exit(1);
    }
}

fn emit_json<T: serde::Serialize>(value: &T) {
    if let Ok(s) = serde_json::to_string(value) {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{s}");
        let _ = out.flush();
    }
}

fn print_usage() {
    eprintln!(
        "OpenGrab CLI ({SERVER_VERSION}) — 面向 AI Agent 的视频下载与字幕提取工具\n\
         \n\
         用法:\n\
         \topengrab-cli [--data-dir <目录>] <子命令> [参数]\n\
         \n\
         子命令:\n\
         \tstatus                                              检查引擎、ASR 组件与站点 Cookie 状态\n\
         \tprobe <链接或分享文本>                              解析视频标题、作者、时长、清晰度与字幕轨\n\
         \tdownload <链接或分享文本> [--audio-only]            下载视频或音频（写入桌面端历史记录）\n\
         \t         [--format <format_id>] [--output-dir <目录>]\n\
         \ttranscript <链接或本地视频路径> [--local]           提取文案与 SRT 字幕（写入桌面端记录）\n\
         \t           [--include-text]\n\
         \tmcp                                                 启动 MCP stdio 服务（JSON-RPC 2.0）\n\
         \n\
         输出约定: stdout 严格输出单行 JSON；进度与诊断信息输出到 stderr。"
    );
}

fn extract_global_data_dir(raw: &[String]) -> Result<(Option<PathBuf>, Vec<String>), AppError> {
    let mut data_dir: Option<PathBuf> = None;
    let mut rest = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == "--data-dir" {
            let Some(val) = raw.get(i + 1) else {
                return Err(AppError::new(
                    ErrorCode::Unsupported,
                    "--data-dir 缺少目录参数",
                    "missing value for --data-dir",
                ));
            };
            data_dir = Some(PathBuf::from(val));
            i += 2;
        } else {
            rest.push(raw[i].clone());
            i += 1;
        }
    }
    Ok((data_dir, rest))
}

fn parse_probe_args(args: &[String]) -> Result<String, AppError> {
    let text = args.join(" ").trim().to_string();
    if text.is_empty() {
        return Err(AppError::new(
            ErrorCode::Unsupported,
            "用法：opengrab-cli probe <视频链接或分享文本>",
            "probe missing url",
        ));
    }
    Ok(text)
}

fn parse_download_args(args: &[String]) -> Result<AgentDownloadRequest, AppError> {
    let mut audio_only = false;
    let mut format_id: Option<String> = None;
    let mut output_dir: Option<String> = None;
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--audio-only" => {
                audio_only = true;
                i += 1;
            }
            "--format" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(AppError::new(ErrorCode::Unsupported, "--format 缺少参数", "missing --format"));
                };
                format_id = Some(val.clone());
                i += 2;
            }
            "--output-dir" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(AppError::new(ErrorCode::Unsupported, "--output-dir 缺少参数", "missing --output-dir"));
                };
                output_dir = Some(val.clone());
                i += 2;
            }
            other if other.starts_with("--") => {
                return Err(AppError::new(
                    ErrorCode::Unsupported,
                    format!("download 不支持参数：{other}"),
                    format!("unknown flag: {other}"),
                ));
            }
            other => {
                positionals.push(other.to_string());
                i += 1;
            }
        }
    }
    let url = positionals.join(" ").trim().to_string();
    if url.is_empty() {
        return Err(AppError::new(
            ErrorCode::Unsupported,
            "用法：opengrab-cli download <视频链接> [--audio-only] [--format <id>] [--output-dir <目录>]",
            "download missing url",
        ));
    }
    Ok(AgentDownloadRequest { url, audio_only, format_id, output_dir })
}

fn parse_transcript_args(args: &[String]) -> Result<AgentTranscriptRequest, AppError> {
    let mut local = false;
    let mut include_text = false;
    let mut positionals: Vec<String> = Vec::new();
    for a in args {
        match a.as_str() {
            "--local" => local = true,
            "--include-text" => include_text = true,
            other if other.starts_with("--") => {
                return Err(AppError::new(
                    ErrorCode::Unsupported,
                    format!("transcript 不支持参数：{other}"),
                    format!("unknown flag: {other}"),
                ));
            }
            other => positionals.push(other.to_string()),
        }
    }
    let target = positionals.join(" ").trim().to_string();
    if target.is_empty() {
        return Err(AppError::new(
            ErrorCode::Unsupported,
            "用法：opengrab-cli transcript <视频链接或本地视频路径> [--local] [--include-text]",
            "transcript missing target",
        ));
    }
    Ok(AgentTranscriptRequest { target, local, include_text })
}

// ---------- MCP stdio 服务（JSON-RPC 2.0，逐行 NDJSON） ----------

async fn run_mcp_stdio(data_dir: Option<PathBuf>) -> Result<(), AppError> {
    let rt = AgentRuntime::open(data_dir)?;
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[opengrab-mcp] stdin read error: {e}");
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                let _ = writeln!(stdout, "{err_resp}");
                let _ = stdout.flush();
                continue;
            }
        };

        if let Some(resp) = handle_mcp_request(&rt, &req).await {
            let _ = writeln!(stdout, "{resp}");
            let _ = stdout.flush();
        }
    }
    Ok(())
}

async fn handle_mcp_request(rt: &AgentRuntime, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // 通知消息（无 id）不返回响应
    let id = id?;

    let result = match method {
        "initialize" => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05");
            Ok(json!({
                "protocolVersion": protocol_version,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION
                }
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": mcp_tools_schema() })),
        "tools/call" => Ok(call_mcp_tool(rt, &params).await),
        _ => Err((-32601, format!("Method not found: {method}"))),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    })
}

fn mcp_tools_schema() -> Value {
    json!([
        {
            "name": "opengrab_status",
            "description": "检查 OpenGrab 本地环境状态：yt-dlp、FFmpeg、Deno、whisper.cpp 语音识别组件与模型、默认保存目录以及各站点 Cookie 是否已配置（不返回任何 Cookie 内容）。",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "opengrab_probe",
            "description": "解析视频链接或抖音分享文本，返回标题、作者、时长、可选清晰度与可用平台字幕轨。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "视频 URL 或包含链接的整段分享文本（支持 B 站、抖音、YouTube 及 yt-dlp 支持的其他站点）"
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }
        },
        {
            "name": "opengrab_download",
            "description": "下载在线视频或仅提取音频到本地保存目录，并写入 OpenGrab 桌面端历史记录。复用桌面端代理、限速与已配置 Cookie。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "视频 URL 或分享文本"
                    },
                    "audio_only": {
                        "type": "boolean",
                        "description": "是否仅下载音频（默认 false）"
                    },
                    "format_id": {
                        "type": "string",
                        "description": "可选清晰度 format_id（来自 opengrab_probe；留空则下载最佳画质）"
                    },
                    "output_dir": {
                        "type": "string",
                        "description": "可选保存目录绝对路径（留空则使用 OpenGrab 设置中的默认保存目录）"
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }
        },
        {
            "name": "opengrab_transcript",
            "description": "提取在线视频或本地视频/音频的文案与 SRT 字幕（在线视频优先获取平台字幕，无字幕自动降级本地 whisper.cpp 语音识别；本地视频直接本机识别不上传文件）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "视频 URL、分享文本，或本机视频/音频文件的绝对路径"
                    },
                    "local": {
                        "type": "boolean",
                        "description": "是否强制按本地文件处理（省略时自动识别已存在的本地文件路径）"
                    },
                    "include_text": {
                        "type": "boolean",
                        "description": "是否在返回结果中直接包含提取出的文案正文（默认 true）"
                    }
                },
                "required": ["target"],
                "additionalProperties": false
            }
        }
    ])
}

async fn call_mcp_tool(rt: &AgentRuntime, params: &Value) -> Value {
    let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

    let (is_error, payload) = match name {
        "opengrab_status" => match rt.status().await {
            Ok(d) => (false, serde_json::to_string(&AgentEnvelope::success(d)).unwrap_or_default()),
            Err(e) => (true, serde_json::to_string(&AgentEnvelope::<()>::failure(&e)).unwrap_or_default()),
        },
        "opengrab_probe" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            match rt.probe(url).await {
                Ok(d) => (false, serde_json::to_string(&AgentEnvelope::success(d)).unwrap_or_default()),
                Err(e) => (true, serde_json::to_string(&AgentEnvelope::<()>::failure(&e)).unwrap_or_default()),
            }
        }
        "opengrab_download" => match serde_json::from_value::<AgentDownloadRequest>(args) {
            Ok(req) => match rt.download(req).await {
                Ok(d) => (false, serde_json::to_string(&AgentEnvelope::success(d)).unwrap_or_default()),
                Err(e) => (true, serde_json::to_string(&AgentEnvelope::<()>::failure(&e)).unwrap_or_default()),
            },
            Err(e) => {
                let err = AppError::new(ErrorCode::Unsupported, "下载参数格式无效", e.to_string());
                (true, serde_json::to_string(&AgentEnvelope::<()>::failure(&err)).unwrap_or_default())
            }
        },
        "opengrab_transcript" => {
            let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let local = args.get("local").and_then(|v| v.as_bool()).unwrap_or(false);
            let include_text = args.get("include_text").and_then(|v| v.as_bool()).unwrap_or(true);
            let req = AgentTranscriptRequest { target, local, include_text };
            match rt.transcript(req).await {
                Ok(d) => (false, serde_json::to_string(&AgentEnvelope::success(d)).unwrap_or_default()),
                Err(e) => (true, serde_json::to_string(&AgentEnvelope::<()>::failure(&e)).unwrap_or_default()),
            }
        }
        other => {
            let err = AppError::new(ErrorCode::Unsupported, format!("未知工具：{other}"), other);
            (true, serde_json::to_string(&AgentEnvelope::<()>::failure(&err)).unwrap_or_default())
        }
    };

    json!({
        "content": [{ "type": "text", "text": payload }],
        "isError": is_error
    })
}
