//! Agent 无头调用（AgentRuntime + opengrab-cli + MCP stdio）端到端集成测试。
//!
//! 依赖系统 python（复用既有 fixtures/mock_ytdlp_transcript.py、mock_ffmpeg.py、mock_whisper.py）。

#![cfg(windows)]

use opengrab_lib::agent::{AgentDownloadRequest, AgentRuntime, AgentTranscriptRequest};
use opengrab_lib::asr::manager::AsrManager;
use opengrab_lib::db::{Db, Task, STATE_PENDING};
use opengrab_lib::engine::app::AppEngine;
use opengrab_lib::engine::ytdlp::YtdlpEngine;
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

fn python() -> Option<String> {
    for py in ["python", "python3"] {
        if Command::new(py)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return Some(py.to_string());
        }
    }
    None
}

fn setup_runtime(tag: &str) -> (PathBuf, AgentRuntime) {
    let py = python().expect("集成测试需要 python");
    let tmp = std::env::temp_dir().join(format!("vg-agent-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let scripts = tmp.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for f in ["mock_ytdlp_transcript.py", "mock_ffmpeg.py", "mock_whisper.py"] {
        std::fs::copy(fixtures.join(f), scripts.join(f)).unwrap();
    }

    let data_dir = tmp.join("data");
    let save_dir = tmp.join("out");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&save_dir).unwrap();

    let db = Arc::new(Db::open(&data_dir.join("tasks.db")).unwrap());
    db.set_setting("save_dir", save_dir.to_str().unwrap()).unwrap();

    let engine = Arc::new(AppEngine::new(YtdlpEngine::new(
        PathBuf::from(&py),
        vec![scripts.join("mock_ytdlp_transcript.py").to_string_lossy().into_owned()],
        None,
        None,
    )));
    let asr_root = tmp.join("asr");
    std::fs::create_dir_all(asr_root.join("models")).unwrap();
    std::fs::write(asr_root.join("models").join("ggml-mock.bin"), b"MODEL").unwrap();
    let asr = AsrManager::with_paths(asr_root, None, "mock")
        .with_cli_override(PathBuf::from(&py))
        .with_cli_prepend(vec![scripts.join("mock_whisper.py").to_string_lossy().into_owned()]);

    let rt = AgentRuntime::with_components(
        data_dir,
        db,
        engine,
        asr,
        PathBuf::from(&py),
        vec![scripts.join("mock_ffmpeg.py").to_string_lossy().into_owned()],
    );
    (tmp, rt)
}

#[tokio::test]
async fn agent_probe与download写入历史且不干扰已有pending任务() {
    let (_tmp, rt) = setup_runtime("dl");

    // 模拟桌面 GUI 队列里已有的一条 pending 任务
    let existing = Task {
        id: "gui-pending-1".into(),
        url: "https://example.com/video/gui-queued".into(),
        site: Some("other".into()),
        title: Some("GUI 排队任务".into()),
        uploader: None,
        cover: None,
        format_id: None,
        audio_only: false,
        output_dir: None,
        output_path: None,
        state: STATE_PENDING.into(),
        progress: 0.0,
        total_bytes: None,
        engine: Some("yt-dlp".into()),
        error_code: None,
        error_msg: None,
        created_at: 1,
        finished_at: None,
    };
    rt.db().insert_task(&existing).unwrap();

    let probed = rt.probe("https://example.com/video/mock-subs").await.unwrap();
    assert_eq!(probed.site, "other");
    assert!(probed.subtitle_langs.iter().any(|l| l.contains("zh")));

    let dl = rt
        .download(AgentDownloadRequest {
            url: "https://example.com/video/mock-subs".into(),
            audio_only: false,
            format_id: None,
            output_dir: None,
        })
        .await
        .unwrap();
    assert!(PathBuf::from(&dl.output_path).is_file());

    // 验证已写入 tasks.db 且终态为 done
    let row = rt.db().get_task(&dl.task_id).unwrap().unwrap();
    assert_eq!(row.state, "done");
    assert_eq!(row.output_path.as_deref(), Some(dl.output_path.as_str()));

    // 验证 GUI 队列中的 pending 任务未被抢占
    let gui_row = rt.db().get_task("gui-pending-1").unwrap().unwrap();
    assert_eq!(gui_row.state, "pending");
}

#[tokio::test]
async fn agent_transcript支持在线与本地视频并可内嵌正文() {
    let (tmp, rt) = setup_runtime("tr");

    // 1) 在线视频（走平台字幕）
    let online = rt
        .transcript(AgentTranscriptRequest {
            target: "https://example.com/video/mock-subs".into(),
            local: false,
            include_text: true,
        })
        .await
        .unwrap();
    assert_eq!(online.source, "platform_subtitle");
    assert!(online.text.as_deref().unwrap().contains("平台字幕第一句"));
    assert_eq!(online.text_truncated, Some(false));
    let db_online = rt.db().get_transcript_task(&online.task_id).unwrap().unwrap();
    assert_eq!(db_online.state, "done");

    // 2) 本地视频（自动识别本地存在的文件）
    let local_video = tmp.join("本地演讲.mp4");
    std::fs::write(&local_video, b"FAKE_MP4").unwrap();
    let local = rt
        .transcript(AgentTranscriptRequest {
            target: local_video.to_string_lossy().into_owned(),
            local: false,
            include_text: true,
        })
        .await
        .unwrap();
    assert_eq!(local.site, "local");
    assert_eq!(local.source, "speech_recognition");
    assert!(local.txt_path.ends_with("本地演讲.txt"));
    assert!(local.text.as_deref().unwrap().contains("识别出的第一句话"));
}

#[test]
fn cli二进制_status与mcp_stdio握手调用() {
    let bin = env!("CARGO_BIN_EXE_opengrab-cli");
    let tmp = std::env::temp_dir().join(format!("vg-cli-bin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1) CLI status 子命令
    let out = Command::new(bin)
        .args(["--data-dir", tmp.to_str().unwrap(), "status"])
        .output()
        .expect("启动 opengrab-cli 失败");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let json: Value = serde_json::from_slice(&out.stdout).expect("stdout 必须是合法 JSON");
    assert_eq!(json["ok"], true);
    assert!(json["data"]["cookies"].is_object());

    // 2) MCP stdio 模式：initialize -> notifications/initialized -> tools/list -> tools/call
    let mut child = Command::new(bin)
        .args(["--data-dir", tmp.to_str().unwrap(), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 opengrab-cli mcp 失败");

    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05"}}}}"#
        )
        .unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"opengrab_status","arguments":{{}}}}}}"#
        )
        .unwrap();
    }

    let mcp_out = child.wait_with_output().unwrap();
    assert!(mcp_out.status.success(), "mcp stderr={}", String::from_utf8_lossy(&mcp_out.stderr));
    let lines: Vec<Value> = String::from_utf8_lossy(&mcp_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("每行 MCP 响应必须是合法 JSON"))
        .collect();
    // 通知不回包，因此恰好 3 条响应
    assert_eq!(lines.len(), 3, "lines={lines:?}");
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "opengrab-cli");
    assert_eq!(lines[1]["id"], 2);
    assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 4);
    assert_eq!(lines[2]["id"], 3);
    assert_eq!(lines[2]["result"]["isError"], false);
    let tool_text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
    let tool_json: Value = serde_json::from_str(tool_text).unwrap();
    assert_eq!(tool_json["ok"], true);

    let _ = std::fs::remove_dir_all(&tmp);
}
