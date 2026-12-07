//! 文案功能集成测试（v1.1）：mock yt-dlp / mock whisper / mock ffmpeg 走通
//! 平台字幕链路、ASR 链路、降级、错误码、取消与临时清理。
//!
//! 依赖系统 python（与既有 integration.rs 相同约定）；大型外部文件（模型/二进制）全部 mock。

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opengrab_lib::asr::manager::AsrManager;
use opengrab_lib::db::Db;
use opengrab_lib::engine::ytdlp::YtdlpEngine;
use opengrab_lib::transcript::service::{TranscriptConfig, TranscriptService, TranscriptSink};
use opengrab_lib::transcript::types::{NewLocalTranscriptTask, NewTranscriptTask, TranscriptEvent, TranscriptTask};

#[derive(Clone, Default)]
struct Collector {
    events: Arc<Mutex<Vec<TranscriptEvent>>>,
}

impl Collector {
    fn stages(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in self.events.lock().unwrap().iter() {
            if let TranscriptEvent::Stage { stage, .. } = e {
                if out.last() != Some(&stage) {
                    out.push(stage.clone());
                }
            }
        }
        out
    }
}

impl TranscriptSink for Collector {
    fn emit(&self, ev: TranscriptEvent) {
        self.events.lock().unwrap().push(ev);
    }
}

struct Env {
    tmp: PathBuf,
    db: Arc<Db>,
    service: Arc<TranscriptService<YtdlpEngine, Collector>>,
    collector: Collector,
}

fn python() -> Option<String> {
    for py in ["python", "python3"] {
        if std::process::Command::new(py)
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

/// 搭建隔离测试环境：fixtures 复制到独立目录（calls.log 每测试独立，避免互相干扰）
fn setup(tag: &str, model_key: &str) -> Env {
    let py = python().expect("集成测试需要 python");
    let tmp = std::env::temp_dir().join(format!("vg-tr-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let scripts = tmp.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for f in ["mock_ytdlp_transcript.py", "mock_whisper.py", "mock_ffmpeg.py"] {
        std::fs::copy(fixtures.join(f), scripts.join(f)).unwrap();
    }

    let engine = YtdlpEngine::new(
        PathBuf::from(&py),
        vec![scripts.join("mock_ytdlp_transcript.py").to_string_lossy().into_owned()],
        None,
        None,
    );
    let asr_root = tmp.join("asr");
    std::fs::create_dir_all(asr_root.join("models")).unwrap();
    if model_key != "missing" {
        std::fs::write(asr_root.join("models").join(format!("ggml-{model_key}.bin")), b"MODEL").unwrap();
    }
    let asr = AsrManager::with_paths(asr_root, None, model_key)
        .with_cli_override(PathBuf::from(&py))
        .with_cli_prepend(vec![scripts.join("mock_whisper.py").to_string_lossy().into_owned()]);

    let save_dir = tmp.join("out");
    std::fs::create_dir_all(&save_dir).unwrap();
    let data_dir = tmp.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let db = Arc::new(Db::open_in_memory().unwrap());
    db.set_setting("save_dir", save_dir.to_str().unwrap()).unwrap();
    let collector = Collector::default();
    let service = Arc::new(TranscriptService::new(
        Arc::new(engine),
        db.clone(),
        Arc::new(collector.clone()),
        asr,
        PathBuf::from(&py),
        vec![scripts.join("mock_ffmpeg.py").to_string_lossy().into_owned()],
        data_dir,
        None,
        TranscriptConfig { transcribe_threads: 2 },
    ));
    tokio::spawn(service.clone().kick());
    Env { tmp, db, service, collector }
}

async fn create_task(env: &Env, url: &str) -> String {
    env.service
        .create_task(NewTranscriptTask {
            url: url.into(),
            site: "other".into(),
            title: Some("Mock 文案视频".into()),
            uploader: Some("测试UP".into()),
            duration: Some(60.0),
        })
        .unwrap()
}

async fn wait_terminal(env: &Env, id: &str) -> TranscriptTask {
    for _ in 0..300 {
        let t = env.db.get_transcript_task(id).unwrap().unwrap();
        if matches!(t.state.as_str(), "done" | "failed" | "canceled") {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("等待任务终态超时");
}

fn calls(env: &Env) -> String {
    std::fs::read_to_string(env.tmp.join("scripts").join("calls.log")).unwrap_or_default()
}

#[tokio::test]
async fn 有平台字幕_走字幕链路_不调用识别() {
    let env = setup("subs-ok", "mock");
    let id = create_task(&env, "https://example.com/video/mock-subs").await;
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "done", "任务应成功: {t:?}");
    assert_eq!(t.source.as_deref(), Some("platform_subtitle"));
    let txt = std::fs::read_to_string(t.txt_path.as_deref().unwrap()).unwrap();
    assert_eq!(txt, "平台字幕第一句。\n平台字幕第二句。\n");
    let srt = std::fs::read_to_string(t.srt_path.as_deref().unwrap()).unwrap();
    assert!(srt.contains("-->"), "SRT 必须含时间轴");
    let log = calls(&env);
    assert!(log.contains("subtitle_written"), "应下载平台字幕: {log}");
    assert!(!log.contains("whisper"), "有字幕时不得调用语音识别: {log}");
    assert!(!log.contains("audio"), "有字幕时不得下载音频: {log}");
    // 临时目录清理（§九）
    assert!(!env.tmp.join("data").join("temp").join("transcript").join(&id).exists());
}

#[tokio::test]
async fn 无平台字幕_走本地识别_阶段完整() {
    let env = setup("no-subs", "mock");
    let id = create_task(&env, "https://example.com/video/mock-no-subs").await;
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "done", "任务应成功: {t:?}");
    assert_eq!(t.source.as_deref(), Some("speech_recognition"));
    let txt = std::fs::read_to_string(t.txt_path.as_deref().unwrap()).unwrap();
    assert!(txt.contains("识别出的第一句话。"));
    let log = calls(&env);
    assert!(log.contains("audio"), "应下载音频: {log}");
    assert!(log.contains("ffmpeg"), "应转 WAV: {log}");
    assert!(log.contains("whisper"), "应调用识别: {log}");
    // 阶段序列（UI 展示用）
    let stages = env.collector.stages();
    for expected in ["checking_subtitle", "downloading_audio", "preparing_audio", "transcribing", "saving"] {
        assert!(stages.contains(&expected.to_string()), "缺少阶段 {expected}: {stages:?}");
    }
}

#[tokio::test]
async fn 平台字幕下载失败_自动降级识别() {
    let env = setup("subs-fail", "mock");
    let id = create_task(&env, "https://example.com/video/mock-subs-fail").await;
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "done", "降级后应成功: {t:?}");
    assert_eq!(t.source.as_deref(), Some("speech_recognition"));
    let log = calls(&env);
    assert!(log.contains("subtitle_fail"), "字幕下载应失败: {log}");
    assert!(log.contains("whisper"), "失败后应降级识别: {log}");
}

#[tokio::test]
async fn 识别模型缺失_返回可处理错误码() {
    let env = setup("model-missing", "missing");
    let id = create_task(&env, "https://example.com/video/mock-no-subs").await;
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "failed");
    assert_eq!(t.error_code.as_deref(), Some("ASR_MODEL_MISSING"));
    assert!(t.error_msg.as_deref().unwrap().contains("安装"), "提示必须给出下一步动作: {:?}", t.error_msg);
    // 模型缺失应在下载音频前失败（不浪费流量）
    assert!(!calls(&env).contains("audio"), "组件缺失时不应先下载音频");
}

#[tokio::test]
async fn 识别失败_返回asr失败错误码() {
    let env = setup("asr-fail", "fail");
    let id = create_task(&env, "https://example.com/video/mock-no-subs").await;
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "failed");
    assert_eq!(t.error_code.as_deref(), Some("ASR_FAILED"));
}

#[tokio::test]
async fn 识别结果为空_返回transcript不可用() {
    let env = setup("asr-empty", "empty");
    let id = create_task(&env, "https://example.com/video/mock-no-subs").await;
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "failed");
    assert_eq!(t.error_code.as_deref(), Some("TRANSCRIPT_UNAVAILABLE"));
}

#[tokio::test]
async fn 音频下载网络错误_保留网络错误码() {
    let env = setup("audio-error", "mock");
    let id = create_task(&env, "https://example.com/video/mock-no-subs-mock-audio-error").await;
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "failed");
    assert_eq!(t.error_code.as_deref(), Some("NETWORK"));
}

#[tokio::test]
async fn 取消_终止识别子进程并清理临时文件() {
    let env = setup("cancel", "slow");
    let id = create_task(&env, "https://example.com/video/mock-no-subs").await;
    // 等识别子进程真正启动
    let mut started = false;
    for _ in 0..200 {
        if calls(&env).contains("whisper_started") {
            started = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(started, "mock 识别进程未启动");
    env.service.cancel_task(&id).await.unwrap();
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "canceled");
    assert!(!env.tmp.join("data").join("temp").join("transcript").join(&id).exists(), "取消后必须清理临时目录");
    // 子进程必须被终止：等待超过 mock 的总睡眠时长后，不应出现完成标记
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!calls(&env).contains("whisper_finished"), "识别子进程未被终止（出现完成标记）");
}

#[tokio::test]
async fn 完成后再取消_不覆盖已完成结果() {
    // 回归（2026-10-10 实机 bug）：界面因旧前端问题停留在运行态时点「取消」，
    // 曾把已完成的记录改写成 canceled；终态任务必须拒绝被取消覆盖。
    let env = setup("cancel-done", "mock");
    let id = create_task(&env, "https://example.com/video/mock-subs").await;
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "done");
    env.service.cancel_task(&id).await.unwrap();
    let t2 = env.db.get_transcript_task(&id).unwrap().unwrap();
    assert_eq!(t2.state, "done", "已完成的任务不得被取消覆盖");
    assert!(t2.txt_path.is_some(), "结果路径必须保留");
}

#[tokio::test]
async fn 本地视频_跳过下载直接转码识别_产物命名干净() {
    let env = setup("local-ok", "mock");
    let local_video = env.tmp.join("产品发布会.mp4");
    std::fs::write(&local_video, b"FAKE_MP4").unwrap();

    let id = env
        .service
        .create_local_task(NewLocalTranscriptTask {
            file_path: local_video.to_string_lossy().into_owned(),
        })
        .unwrap();
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "done", "本地视频提取应成功: {t:?}");
    assert_eq!(t.site.as_deref(), Some("local"));
    assert_eq!(t.title.as_deref(), Some("产品发布会"));
    assert_eq!(t.source.as_deref(), Some("speech_recognition"));

    let txt_path = PathBuf::from(t.txt_path.as_deref().unwrap());
    let srt_path = PathBuf::from(t.srt_path.as_deref().unwrap());
    assert_eq!(txt_path.file_name().unwrap().to_string_lossy(), "产品发布会.txt");
    assert_eq!(srt_path.file_name().unwrap().to_string_lossy(), "产品发布会.srt");
    assert!(std::fs::read_to_string(&txt_path).unwrap().contains("识别出的第一句话。"));
    assert!(std::fs::read_to_string(&srt_path).unwrap().contains("-->"));

    let log = calls(&env);
    assert!(!log.contains("probe"), "本地视频不应调用 yt-dlp 解析: {log}");
    assert!(!log.contains("audio"), "本地视频不应下载音频: {log}");
    assert!(log.contains("ffmpeg"), "本地视频应调用 FFmpeg 转 WAV: {log}");
    assert!(log.contains("whisper"), "本地视频应调用 whisper 识别: {log}");

    let stages = env.collector.stages();
    assert_eq!(stages, vec!["preparing_audio", "transcribing", "saving"]);
    assert!(!env.tmp.join("data").join("temp").join("transcript").join(&id).exists());
}

#[tokio::test]
async fn 本地视频_文件不存在_拒绝建任务() {
    let env = setup("local-missing-file", "mock");
    let err = env
        .service
        .create_local_task(NewLocalTranscriptTask {
            file_path: env.tmp.join("不存在的视频.mp4").to_string_lossy().into_owned(),
        })
        .unwrap_err();
    assert_eq!(err.code.as_str(), "DISK");
}

#[tokio::test]
async fn 本地视频_模型缺失_返回asr模型缺失错误码() {
    let env = setup("local-model-missing", "missing");
    let local_video = env.tmp.join("测试视频.mp4");
    std::fs::write(&local_video, b"FAKE_MP4").unwrap();

    let id = env
        .service
        .create_local_task(NewLocalTranscriptTask {
            file_path: local_video.to_string_lossy().into_owned(),
        })
        .unwrap();
    let t = wait_terminal(&env, &id).await;
    assert_eq!(t.state, "failed");
    assert_eq!(t.error_code.as_deref(), Some("ASR_MODEL_MISSING"));
    assert!(!calls(&env).contains("ffmpeg"), "组件缺失时不应浪费时间先转码");
}
