//! 真实链路冒烟（v1.1 提取文案）：真实 yt-dlp → FFmpeg → whisper.cpp → TXT + SRT。
//!
//! 用法（desktop/src-tauri 下）：
//!   cargo run --example transcript_real -- --install            # 安装/修复识别组件（真实下载 + SHA2-256 校验）
//!   cargo run --example transcript_real -- <URL>                # 真实提取文案（使用本机 Cookie 与默认保存目录）
//!   cargo run --example transcript_real -- --model small <URL>  # 指定候选模型（默认清单默认值）
//!   cargo run --example transcript_real -- --cancel-after 20 <URL>  # 20 秒后取消（验证真实子进程终止与临时清理）
//!
//! 依赖：引擎目录已有 yt-dlp/ffmpeg（`engine_repair_real` 可安装）；识别组件需先 `--install`。
//! 说明：示例走与产品完全相同的 TranscriptService 代码路径（含 Cookie 临时解密与临时文件清理），
//! 产出写入设置中的默认保存目录，供人工检查。

use opengrab_lib::asr::manager::AsrManager;
use opengrab_lib::db::Db;
use opengrab_lib::engine::ytdlp::YtdlpEngine;
use opengrab_lib::transcript::service::{TranscriptConfig, TranscriptService, TranscriptSink};
use opengrab_lib::transcript::types::{NewTranscriptTask, TranscriptEvent};
use std::path::PathBuf;
use std::sync::Arc;

struct PrintSink;

impl TranscriptSink for PrintSink {
    fn emit(&self, ev: TranscriptEvent) {
        match ev {
            TranscriptEvent::Stage { stage, .. } => println!("[阶段] {stage}"),
            TranscriptEvent::Progress { stage, percent, .. } => {
                if let Some(p) = percent {
                    println!("[进度] {stage} {p:.0}%");
                }
            }
            TranscriptEvent::State { state, source, txt_path, srt_path, error_code, error_msg, .. } => {
                println!("[终态] state={state} source={source:?} error={error_code:?} msg={error_msg:?}");
                if let Some(t) = txt_path {
                    println!("TXT: {t}");
                }
                if let Some(s) = srt_path {
                    println!("SRT: {s}");
                }
            }
        }
    }
}

fn site_key(url: &str) -> String {
    match opengrab_lib::url::site_of(url) {
        opengrab_lib::url::Site::Bilibili => "bilibili",
        opengrab_lib::url::Site::Douyin => "douyin",
        opengrab_lib::url::Site::Youtube => "youtube",
        opengrab_lib::url::Site::Other => "other",
    }
    .to_string()
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data_dir = opengrab_lib::app_data_dir().expect("无法确定应用数据目录");

    // --from-srt：由既有 SRT 重新生成 TXT（清洗规则升级后修复旧产物的维护入口）
    if let Some(idx) = args.iter().position(|a| a == "--from-srt") {
        let Some(path) = args.get(idx + 1) else {
            eprintln!("用法: transcript_real --from-srt <path.srt>");
            std::process::exit(2);
        };
        let srt = std::fs::read_to_string(path).unwrap_or_else(|e| {
            eprintln!("读取 SRT 失败：{e}");
            std::process::exit(1);
        });
        let txt = opengrab_lib::transcript::text::srt_to_txt(&srt);
        let out = PathBuf::from(path).with_extension("txt");
        std::fs::write(&out, &txt).unwrap_or_else(|e| {
            eprintln!("写入 TXT 失败：{e}");
            std::process::exit(1);
        });
        println!(
            "已由 SRT 重新生成 TXT：{}（{} 字符，{} 行）",
            out.display(),
            txt.chars().count(),
            txt.lines().count()
        );
        return;
    }

    // --install：真实安装/修复识别组件
    if args.iter().any(|a| a == "--install") {
        let asr = AsrManager::new(&data_dir, None);
        println!("安装识别组件到 {}", asr.root().display());
        match asr.install().await {
            Ok(s) => {
                println!(
                    "完成：whisper_ok={} version={:?} model_ok={} model={} ({})",
                    s.whisper_ok, s.whisper_version, s.model_ok, s.model_path, s.model_size_bytes
                );
                return;
            }
            Err(e) => {
                eprintln!("安装失败 [{}]: {}（{}）", e.code, e.message, e.raw);
                std::process::exit(1);
            }
        }
    }

    // 参数解析：--model <key> / --cancel-after <secs> / <URL>
    let mut model_key: Option<String> = None;
    let mut cancel_after: Option<u64> = None;
    let mut url: Option<String> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--model" => model_key = it.next().cloned(),
            "--cancel-after" => cancel_after = it.next().and_then(|s| s.parse().ok()),
            other => url = Some(other.to_string()),
        }
    }
    let url = url.unwrap_or_else(|| {
        eprintln!("用法: transcript_real [--install] [--model <key>] [--cancel-after <secs>] <URL>");
        std::process::exit(2);
    });

    let asr = match &model_key {
        Some(k) => AsrManager::with_paths(data_dir.join("engine").join("asr"), None, k),
        None => AsrManager::new(&data_dir, None),
    };
    let status = asr.status().await;
    if status.install_required {
        eprintln!("识别组件未就绪（whisper_ok={} model_ok={}），请先运行 --install", status.whisper_ok, status.model_ok);
        std::process::exit(1);
    }

    let locator = opengrab_lib::engine::EngineLocator::resolve(&data_dir, None, None)
        .unwrap_or_else(|e| {
            eprintln!("引擎未就绪：{}", e.message);
            std::process::exit(1);
        });
    let ffmpeg_program = locator
        .ffmpeg_dir
        .as_ref()
        .map(|d| d.join("ffmpeg.exe"))
        .unwrap_or_else(|| PathBuf::from("ffmpeg"));
    let db = Arc::new(Db::open(&data_dir.join("tasks.db")).expect("打开任务库失败"));
    let service = Arc::new(TranscriptService::new(
        Arc::new(YtdlpEngine::new(
            locator.program,
            locator.prepend_args,
            locator.ffmpeg_dir,
            locator.js_runtime,
        )),
        db.clone(),
        Arc::new(PrintSink),
        asr,
        ffmpeg_program,
        vec![],
        data_dir.clone(),
        Some(data_dir.clone()),
        TranscriptConfig::default(),
    ));
    tokio::spawn(service.clone().kick());

    let id = service
        .create_task(NewTranscriptTask {
            url: url.clone(),
            site: site_key(&url),
            title: None,
            uploader: None,
            duration: None,
        })
        .expect("创建文案任务失败");
    println!("任务 {id} 已创建：{url}");

    // 可选：定时取消（M0-4 真实链路取消验证）
    if let Some(secs) = cancel_after {
        let svc = service.clone();
        let tid = id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
            println!("[取消] {secs} 秒到，取消任务 {tid}");
            if let Err(e) = svc.cancel_task(&tid).await {
                eprintln!("取消失败: {}", e.message);
            }
        });
    }

    // 等待终态（最长 30 分钟）
    for _ in 0..36_000 {
        let task = db.get_transcript_task(&id).ok().flatten().expect("任务行丢失");
        if matches!(task.state.as_str(), "done" | "failed" | "canceled") {
            println!("终态：{} source={:?}", task.state, task.source);
            // 取消验证：临时目录必须已清理（最终 TXT/SRT 不在临时目录）
            let temp = data_dir.join("temp").join("transcript").join(&id);
            if cancel_after.is_some() {
                println!("临时目录存在={}", temp.exists());
                if task.state != "canceled" {
                    std::process::exit(1);
                }
                return;
            }
            if task.state != "done" {
                std::process::exit(1);
            }
            if let Some(txt) = &task.txt_path {
                let content = std::fs::read_to_string(txt).unwrap_or_default();
                println!("—— TXT 前 600 字（供人工检查）——");
                println!("{}", content.chars().take(600).collect::<String>());
            }
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    eprintln!("等待任务超时");
    std::process::exit(1);
}
