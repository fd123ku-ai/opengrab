//! 引擎更新器（F-40，tech-design 4.6）：检查 → 下载 → SHA2-256 校验 → 原子切换 → 保留上一版回滚。
//!
//! 来源只允许官方 Release 与 `shared/engine-manifest.json` 登记的镜像（AGENTS.md 硬性规则 5）。
//! 契约清单在编译期内嵌（include_str），yt-dlp 与 FFmpeg 的下载源、镜像、哈希均以它为准；
//! FFmpeg 清单未登记哈希时拒绝安装（fail-closed），杜绝无校验的二进制落盘。
//! 大陆直连 GitHub 不稳定：镜像优先尝试，官方直连兜底（或用户配置代理后可用）。

use crate::error::{AppError, ErrorCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 引擎契约清单（shared/engine-manifest.json；唯一事实来源，编译期内嵌）
pub const ENGINE_MANIFEST_JSON: &str = include_str!("../../../shared/engine-manifest.json");

#[derive(Debug, Deserialize)]
pub struct EngineManifest {
    pub engines: std::collections::HashMap<String, ManifestEngine>,
}

#[derive(Debug, Deserialize)]
pub struct ManifestEngine {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub channels: std::collections::HashMap<String, ManifestChannel>,
    #[serde(default)]
    pub mirrors: Vec<ManifestMirror>,
}

#[derive(Debug, Deserialize)]
pub struct ManifestChannel {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sha256_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ManifestMirror {
    pub url_template: String,
}

/// 解析内嵌清单；解析失败返回 None（调用方回退到内置默认值并记日志）
pub fn parse_manifest() -> Option<EngineManifest> {
    serde_json::from_str(ENGINE_MANIFEST_JSON).ok()
}

/// 更新源（stable 通道；nightly 后续版本再加）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSource {
    pub url: String,
    /// SHA2-256 清单 URL（yt-dlp 官方发布 SHA2-256SUMS）
    pub sha256_url: Option<String>,
    /// 镜像化 URL 模板（{} 为原始 URL）
    pub mirror_template: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheck {
    pub current_version: Option<String>,
    pub latest_version: String,
    pub has_update: bool,
}

pub struct Updater {
    engine_dir: PathBuf,
    proxy: Option<String>,
}

/// yt-dlp 官方发布地址与镜像（engine-manifest.json 缺失时的内置兜底；正常以 manifest 为准）
pub const YT_DLP_LATEST_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
pub const YT_DLP_SHA_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";
/// 镜像模板列表（中国大陆加速；2026-09-28 实测 ghfast.top/gh-proxy.com/ghproxy.net 可用）。
/// 按序尝试，全部失败回退官方直连（用户可配代理）。
pub const MIRROR_TEMPLATES: &[&str] = &[
    "https://ghfast.top/{}",
    "https://gh-proxy.com/{}",
    "https://ghproxy.net/{}",
];

/// 大文件下载：单个候选（镜像）的最大续传次数；超过后切换下一个候选源
const RESUME_ATTEMPTS: usize = 6;
/// 单次读取的空闲超时：超过视为连接卡死，立即续传重试
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(90);

impl Updater {
    pub fn new(engine_dir: PathBuf, proxy: Option<String>) -> Self {
        Self { engine_dir, proxy }
    }

    /// yt-dlp 下载源：manifest 优先（stable 通道 + 镜像列表），缺失时回退内置常量
    fn ytdlp_source() -> (String, String, Vec<String>) {
        if let Some(m) = parse_manifest() {
            if let Some(e) = m.engines.get("yt-dlp") {
                let stable = e.channels.get("stable");
                let url = stable.and_then(|c| c.url.clone()).unwrap_or_else(|| YT_DLP_LATEST_URL.into());
                let sums = stable
                    .and_then(|c| c.sha256_url.clone())
                    .unwrap_or_else(|| YT_DLP_SHA_URL.into());
                let mirrors: Vec<String> = e
                    .mirrors
                    .iter()
                    .map(|mi| mi.url_template.clone())
                    .collect();
                return (url, sums, mirrors);
            }
        }
        (
            YT_DLP_LATEST_URL.into(),
            YT_DLP_SHA_URL.into(),
            MIRROR_TEMPLATES.iter().map(|s| s.to_string()).collect(),
        )
    }

    fn client(&self) -> Result<reqwest::Client, AppError> {
        // 代理只认应用内设置：未配置时显式禁用，不继承系统代理（行为可预期，2026-09-28 实测系统代理不可靠）
        let mut b = reqwest::Client::builder().timeout(std::time::Duration::from_secs(300));
        if let Some(p) = &self.proxy {
            b = b.proxy(reqwest::Proxy::all(p).map_err(|e| AppError::new(ErrorCode::Unknown, "代理配置无效", e.to_string()))?);
        } else {
            b = b.no_proxy();
        }
        b.build().map_err(|e| AppError::new(ErrorCode::Network, "网络初始化失败", e.to_string()))
    }

    /// 大文件下载客户端：无总超时（FFmpeg 包 160MB+ 慢速线路 300 秒内下不完），
    /// 连接 20 秒快速失败切换镜像，读取空闲 90 秒判定卡死。
    fn big_client(&self) -> Result<reqwest::Client, AppError> {
        let mut b = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(90));
        if let Some(p) = &self.proxy {
            b = b.proxy(reqwest::Proxy::all(p).map_err(|e| AppError::new(ErrorCode::Unknown, "代理配置无效", e.to_string()))?);
        } else {
            b = b.no_proxy();
        }
        b.build().map_err(|e| AppError::new(ErrorCode::Network, "网络初始化失败", e.to_string()))
    }

    /// 依次尝试镜像与直连（镜像列表由调用方给出）
    async fn fetch_bytes_mirrored(&self, url: &str, mirrors: &[String]) -> Result<Vec<u8>, AppError> {
        let client = self.client()?;
        let mut candidates: Vec<String> = mirrors.iter().map(|t| t.replace("{}", url)).collect();
        candidates.push(url.to_string());
        let mut last_err: Option<AppError> = None;
        for u in candidates {
            match client.get(&u).send().await {
                Ok(resp) if resp.status().is_success() => {
                    match resp.bytes().await {
                        Ok(b) => return Ok(b.to_vec()),
                        Err(e) => last_err = Some(AppError::new(ErrorCode::Network, "下载失败", e.to_string())),
                    }
                }
                Ok(resp) => {
                    last_err = Some(AppError::new(
                        ErrorCode::Network,
                        "下载源不可用",
                        format!("GET {u} -> {}", resp.status()),
                    ))
                }
                Err(e) => {
                    last_err = Some(AppError::new(ErrorCode::Network, "下载失败", format!("{u}: {e}")))
                }
            }
        }
        Err(last_err.unwrap_or_else(|| AppError::new(ErrorCode::Network, "无可用下载源", "")))
    }

    /// 依次尝试镜像与直连（manifest 镜像列表）
    async fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, AppError> {
        let mirrors = Self::ytdlp_source().2;
        self.fetch_bytes_mirrored(url, &mirrors).await
    }

    /// 通过镜像/直连抓取 JSON（版本检查用；失败返回 None）
    pub async fn fetch_json_via_mirror(&self, url: &str, mirror: &str) -> Option<serde_json::Value> {
        let client = self.client().ok()?;
        let candidates = vec![mirror.replace("{}", url), url.to_string()];
        for u in candidates {
            if let Ok(resp) = client.get(&u).header("User-Agent", "VideoGrabber/0.1").send().await {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<serde_json::Value>().await {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    /// 大文件流式下载（镜像→直连逐候选）：断点续传 + 空闲超时，不做总超时。
    ///
    /// 每个候选使用独立的部分文件 `dest.part-<序号>`（不同镜像内容可能不同步，禁止跨镜像拼接字节）；
    /// 单候选最多续传 [RESUME_ATTEMPTS] 次，全部候选失败返回最后一个错误。
    /// 服务端忽略 Range 返回 200 时从零重写；返回 416 时清除过期部分文件重下（滚动资产已更新的场景）。
    pub async fn download_file(&self, url: &str, dest: &Path, mirrors: &[String]) -> Result<(), AppError> {
        let client = self.big_client()?;
        let mut candidates: Vec<String> = mirrors.iter().map(|t| t.replace("{}", url)).collect();
        candidates.push(url.to_string());
        let mut last_err: Option<AppError> = None;
        for (idx, u) in candidates.iter().enumerate() {
            let part = PathBuf::from(format!("{}.part-{idx}", dest.display()));
            for attempt in 1..=RESUME_ATTEMPTS {
                match Self::download_once(&client, u, &part).await {
                    Ok(()) => {
                        std::fs::rename(&part, dest).map_err(|e| {
                            AppError::new(ErrorCode::Disk, "下载内容落盘失败", e.to_string())
                        })?;
                        cleanup_part_files(dest);
                        return Ok(());
                    }
                    Err(e) => {
                        let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                        log::warn!("下载 {} 中断（已得 {have} 字节）：{}；续传重试 {attempt}/{RESUME_ATTEMPTS}", u, e.message);
                        last_err = Some(e);
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| AppError::new(ErrorCode::Network, "无可用下载源", "")))
    }

    /// 单次下载尝试：已有部分文件则带 Range 续传，流式写入直至满足 Content-Length 或对端结束。
    async fn download_once(client: &reqwest::Client, url: &str, part: &Path) -> Result<(), AppError> {
        let existing = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
        let mut req = client.get(url);
        if existing > 0 {
            req = req.header("Range", format!("bytes={existing}-"));
        }
        let resp = req.send().await.map_err(|e| AppError::new(ErrorCode::Network, "下载请求失败", format!("{url}: {e}")))?;
        let status = resp.status();
        let mut file = match status {
            reqwest::StatusCode::OK => {
                // 服务器忽略 Range（或首次下载）：从头写
                tokio::fs::File::create(part)
                    .await
                    .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建下载临时文件", e.to_string()))?
            }
            reqwest::StatusCode::PARTIAL_CONTENT => {
                tokio::fs::OpenOptions::new()
                    .append(true)
                    .open(part)
                    .await
                    .map_err(|e| AppError::new(ErrorCode::Disk, "无法打开续传临时文件", e.to_string()))?
            }
            reqwest::StatusCode::RANGE_NOT_SATISFIABLE => {
                // 残留部分与当前资产不符（滚动构建更新/超长）：清掉从头来
                let _ = std::fs::remove_file(part);
                return Err(AppError::new(ErrorCode::Network, "续传范围无效，将重新下载", format!("{url} -> 416")));
            }
            s => {
                return Err(AppError::new(ErrorCode::Network, "下载源不可用", format!("GET {url} -> {s}")));
            }
        };
        stream_body(resp, &mut file).await
    }

    /// 当前引擎版本（`yt-dlp --version` 实际执行）
    pub async fn current_version(&self, program: &Path, prepend_args: &[String]) -> Option<String> {
        let mut cmd = crate::engine::quiet_command(program);
        cmd.args(prepend_args).arg("--version");
        let out = cmd.output().await.ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            None
        }
    }

    /// 从 SHA2-256SUMS 文本中取目标文件名对应的哈希
    pub fn extract_hash(sums_text: &str, filename: &str) -> Option<String> {
        for line in sums_text.lines() {
            let mut it = line.split_whitespace();
            let hash = it.next()?;
            let file = it.next()?.trim_start_matches('*');
            if file == filename {
                return Some(hash.to_lowercase());
            }
        }
        None
    }

    /// 本地文件 SHA2-256
    pub fn sha256_file(path: &Path) -> Result<String, AppError> {
        let data = std::fs::read(path).map_err(|e| AppError::new(ErrorCode::Disk, "无法读取待校验文件", e.to_string()))?;
        let digest = Sha256::digest(&data);
        Ok(hex(digest.into()))
    }

    /// 更新：下载（镜像→直连）→ 校验哈希 → 原子切换 → 保留上一版用于回滚
    pub async fn update(&self, current_program: &Path, prepend_args: &[String]) -> Result<String, AppError> {
        std::fs::create_dir_all(&self.engine_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建引擎目录", e.to_string()))?;

        // 1) 下载新 exe（到临时名，流式+断点续传）；源 URL 以 manifest 登记为准
        let (url, sha_url, mirrors) = Self::ytdlp_source();
        let tmp = self.engine_dir.join("yt-dlp.new.exe");
        self.download_file(&url, &tmp, &mirrors).await?;

        // 2) 校验 SHA2-256（官方 SUMS；拿不到 SUMS 时拒绝安装——硬性规则 5）
        let sums = self.fetch_bytes(&sha_url).await?;
        let sums_text = String::from_utf8_lossy(&sums);
        let expected = Self::extract_hash(&sums_text, "yt-dlp.exe")
            .ok_or_else(|| AppError::new(ErrorCode::EngineBroken, "校验清单中找不到 yt-dlp.exe", sums_text.clone()))?;
        verify_file_sha256(&tmp, &expected)?;

        // 3) 备份当前版本（回滚用），原子替换
        if current_program.exists() {
            if let Some(cur_version) = self.current_version(current_program, prepend_args).await {
                let backup = self.engine_dir.join(format!("yt-dlp-{cur_version}.bak.exe"));
                if backup != current_program {
                    let _ = std::fs::copy(current_program, &backup);
                }
            }
        }
        let target = self.engine_dir.join("yt-dlp.exe");
        std::fs::rename(&tmp, &target).map_err(|e| {
            // rename 失败（跨卷等）退化为复制+删除
            match std::fs::copy(&tmp, &target) {
                Ok(_) => {
                    let _ = std::fs::remove_file(&tmp);
                    AppError::new(ErrorCode::EngineBroken, "引擎替换完成但清理临时文件失败", e.to_string())
                }
                Err(e2) => AppError::new(ErrorCode::Disk, "引擎替换失败", format!("{e}; {e2}")),
            }
        })?;

        // 4) 新版本号
        self.current_version(&target, &[])
            .await
            .ok_or_else(|| AppError::new(ErrorCode::EngineBroken, "安装后引擎无法执行", "yt-dlp --version failed"))
    }

    /// FFmpeg 下载与安装（LGPL 构建，zip 内提取 ffmpeg/ffprobe）。
    ///
    /// 下载源与期望哈希一律取自内嵌 engine-manifest.json（硬性规则 5）；
    /// 清单未登记 SHA2-256 时**拒绝安装**（fail-closed，见 [ffmpeg_install_plan]），绝不落盘未校验的二进制。
    pub async fn install_ffmpeg(&self) -> Result<PathBuf, AppError> {
        let (url, expected) = ffmpeg_install_plan(parse_manifest().as_ref())?;

        std::fs::create_dir_all(&self.engine_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建引擎目录", e.to_string()))?;
        let mirrors = Self::ytdlp_source().2; // 镜像加速对 release 附件同样适用
        let tmp_zip = self.engine_dir.join("ffmpeg-dl.zip");
        // 流式下载 + 断点续传（160MB+ 包必须可续传，2026-09-29 实测镜像多次中断）
        self.download_file(&url, &tmp_zip, &mirrors).await?;
        // SHA2-256 校验（硬性规则 5）：不匹配即放弃，不落盘未校验的二进制
        if let Err(e) = verify_file_sha256(&tmp_zip, &expected) {
            let _ = std::fs::remove_file(&tmp_zip);
            return Err(AppError::new(ErrorCode::EngineBroken, "FFmpeg 安装包校验失败，已放弃安装", e.raw));
        }
        let f = std::fs::File::open(&tmp_zip)
            .map_err(|e| AppError::new(ErrorCode::Disk, "下载包无法打开", e.to_string()))?;
        let mut archive = zip::ZipArchive::new(f)
            .map_err(|e| AppError::new(ErrorCode::EngineBroken, "下载包不是有效 zip", e.to_string()))?;
        let ffmpeg_dir = self.engine_dir.join("ffmpeg");
        std::fs::create_dir_all(&ffmpeg_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建 ffmpeg 目录", e.to_string()))?;
        let mut installed = 0;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)
                .map_err(|e| AppError::new(ErrorCode::EngineBroken, "zip 读取失败", e.to_string()))?;
            let name = entry.name().to_string();
            let file_name = name.rsplit('/').next().unwrap_or("");
            if file_name == "ffmpeg.exe" || file_name == "ffprobe.exe" {
                let out = ffmpeg_dir.join(file_name);
                let mut w = std::fs::File::create(&out)
                    .map_err(|e| AppError::new(ErrorCode::Disk, "ffmpeg 提取失败", e.to_string()))?;
                std::io::copy(&mut entry, &mut w)
                    .map_err(|e| AppError::new(ErrorCode::Disk, "ffmpeg 写入失败", e.to_string()))?;
                installed += 1;
            }
        }
        let _ = std::fs::remove_file(&tmp_zip);
        if installed == 0 {
            return Err(AppError::new(ErrorCode::EngineBroken, "下载包中未找到 ffmpeg.exe", url));
        }
        Ok(ffmpeg_dir)
    }

    /// Deno 下载与安装（YouTube 解析所需 JS 运行时）：zip 内提取 deno.exe 到引擎目录根。
    ///
    /// 下载源与期望哈希一律取自内嵌 engine-manifest.json（硬性规则 5）；
    /// 清单未登记 SHA2-256 时**拒绝安装**（fail-closed，同 [ffmpeg_install_plan]），绝不落盘未校验的二进制。
    pub async fn install_deno(&self) -> Result<PathBuf, AppError> {
        let (url, expected) = deno_install_plan(parse_manifest().as_ref())?;

        std::fs::create_dir_all(&self.engine_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建引擎目录", e.to_string()))?;
        let mirrors = Self::ytdlp_source().2; // 镜像加速对 release 附件同样适用
        let tmp_zip = self.engine_dir.join("deno-dl.zip");
        self.download_file(&url, &tmp_zip, &mirrors).await?;
        // SHA2-256 校验（硬性规则 5）：不匹配即放弃，不落盘未校验的二进制
        if let Err(e) = verify_file_sha256(&tmp_zip, &expected) {
            let _ = std::fs::remove_file(&tmp_zip);
            return Err(AppError::new(ErrorCode::EngineBroken, "Deno 安装包校验失败，已放弃安装", e.raw));
        }
        let f = std::fs::File::open(&tmp_zip)
            .map_err(|e| AppError::new(ErrorCode::Disk, "下载包无法打开", e.to_string()))?;
        let mut archive = zip::ZipArchive::new(f)
            .map_err(|e| AppError::new(ErrorCode::EngineBroken, "下载包不是有效 zip", e.to_string()))?;
        let mut installed = 0;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)
                .map_err(|e| AppError::new(ErrorCode::EngineBroken, "zip 读取失败", e.to_string()))?;
            if entry.name().rsplit('/').next() == Some("deno.exe") {
                let out = self.engine_dir.join("deno.exe");
                let mut w = std::fs::File::create(&out)
                    .map_err(|e| AppError::new(ErrorCode::Disk, "deno 提取失败", e.to_string()))?;
                std::io::copy(&mut entry, &mut w)
                    .map_err(|e| AppError::new(ErrorCode::Disk, "deno 写入失败", e.to_string()))?;
                installed += 1;
            }
        }
        let _ = std::fs::remove_file(&tmp_zip);
        if installed == 0 {
            return Err(AppError::new(ErrorCode::EngineBroken, "下载包中未找到 deno.exe", url));
        }
        Ok(self.engine_dir.join("deno.exe"))
    }

    /// 回滚：用最近的 .bak 覆盖当前 yt-dlp.exe
    pub fn rollback(&self) -> Result<String, AppError> {
        let mut baks: Vec<PathBuf> = std::fs::read_dir(&self.engine_dir)
            .map_err(|e| AppError::new(ErrorCode::Disk, "引擎目录不可读", e.to_string()))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("exe") && p.to_string_lossy().contains(".bak"))
            .collect();
        baks.sort_by_key(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .map(|t| t.elapsed().map(|d| d.as_secs()).unwrap_or(0))
                .unwrap_or(0)
        });
        let latest_bak = baks
            .into_iter()
            .next()
            .ok_or_else(|| AppError::new(ErrorCode::EngineBroken, "没有可回滚的备份版本", "no .bak"))?;
        let target = self.engine_dir.join("yt-dlp.exe");
        std::fs::copy(&latest_bak, &target)
            .map_err(|e| AppError::new(ErrorCode::Disk, "回滚复制失败", e.to_string()))?;
        Ok(latest_bak
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default())
    }
}

fn hex(b: [u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for byte in b {
        s.push_str(&format!("{byte:02x}"));
    }
    s
}

/// 流式写出响应体：按 chunk 落盘（不全量入内存），空闲超时判定卡死，
/// 结束时校验字节数是否达到 Content-Length（不足即中断，保留部分文件供续传）。
async fn stream_body(
    mut resp: reqwest::Response,
    file: &mut tokio::fs::File,
) -> Result<(), AppError> {
    use tokio::io::AsyncWriteExt;
    let expected = resp.content_length();
    let mut written: u64 = 0;
    loop {
        let chunk = match tokio::time::timeout(READ_IDLE_TIMEOUT, resp.chunk()).await {
            Ok(Ok(Some(bytes))) => bytes,
            Ok(Ok(None)) => break,
            Ok(Err(e)) => return Err(AppError::new(ErrorCode::Network, "下载读取失败", e.to_string())),
            Err(_) => {
                return Err(AppError::new(
                    ErrorCode::Network,
                    "下载停滞（超过 90 秒无数据）",
                    format!("written={written}"),
                ))
            }
        };
        file.write_all(&chunk)
            .await
            .map_err(|e| AppError::new(ErrorCode::Disk, "下载写入失败", e.to_string()))?;
        written += chunk.len() as u64;
    }
    file.flush()
        .await
        .map_err(|e| AppError::new(ErrorCode::Disk, "下载刷盘失败", e.to_string()))?;
    if let Some(exp) = expected {
        if written < exp {
            return Err(AppError::new(
                ErrorCode::Network,
                "下载中断（数据不足）",
                format!("got {written}/{exp}"),
            ));
        }
    }
    Ok(())
}

/// 清理目标文件同名的残留部分文件（`dest.part-*`）：成功落盘后不再需要
fn cleanup_part_files(dest: &Path) {
    let Some(parent) = dest.parent() else { return };
    let Some(name) = dest.file_name().map(|s| s.to_string_lossy().into_owned()) else { return };
    let prefix = format!("{name}.part-");
    if let Ok(rd) = std::fs::read_dir(parent) {
        for e in rd.filter_map(|e| e.ok()) {
            let fname = e.file_name().to_string_lossy().into_owned();
            if fname.starts_with(&prefix) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// 数据的 SHA2-256 与期望值比对（不区分大小写；不匹配即拒绝安装）
pub fn verify_sha256(data: &[u8], expected: &str) -> Result<(), AppError> {
    let actual = hex(Sha256::digest(data).into());
    if actual != expected.trim().to_lowercase() {
        return Err(AppError::new(
            ErrorCode::EngineBroken,
            "FFmpeg 安装包校验失败，已放弃安装",
            format!("expected {expected}, got {actual}"),
        ));
    }
    Ok(())
}

/// 文件的 SHA2-256 与期望值比对（流式下载后的校验入口；raw 带期望/实际值供日志诊断）
pub fn verify_file_sha256(path: &Path, expected: &str) -> Result<(), AppError> {
    let actual = Updater::sha256_file(path)?;
    if actual != expected.trim().to_lowercase() {
        return Err(AppError::new(
            ErrorCode::EngineBroken,
            "安装包校验失败，已放弃安装",
            format!("expected {expected}, got {actual}"),
        ));
    }
    Ok(())
}

/// FFmpeg 安装计划（纯函数，可测）：从清单取下载源与哈希；任一缺失即拒绝安装（fail-closed）。
pub fn ffmpeg_install_plan(manifest: Option<&EngineManifest>) -> Result<(String, String), AppError> {
    let m = manifest.ok_or_else(|| {
        AppError::new(ErrorCode::EngineBroken, "引擎契约清单不可读，拒绝安装 FFmpeg", "manifest parse failed")
    })?;
    let ff = m.engines.get("ffmpeg").ok_or_else(|| {
        AppError::new(ErrorCode::EngineBroken, "清单中未登记 FFmpeg，拒绝安装", "no ffmpeg entry")
    })?;
    let url = ff.url.clone().filter(|s| !s.is_empty()).ok_or_else(|| {
        AppError::new(ErrorCode::EngineBroken, "清单中未登记 FFmpeg 下载源，拒绝安装", "no ffmpeg url")
    })?;
    let sha = ff.sha256.clone().filter(|s| !s.is_empty()).ok_or_else(|| {
        AppError::new(
            ErrorCode::EngineBroken,
            "FFmpeg 安装包未登记校验哈希，已拒绝安装（需先在 shared/engine-manifest.json 登记 SHA2-256）",
            "ffmpeg sha256 missing",
        )
    })?;
    Ok((url, sha))
}

/// Deno 安装计划（纯函数，可测）：从清单取下载源与哈希；任一缺失即拒绝安装（fail-closed，同 FFmpeg）。
pub fn deno_install_plan(manifest: Option<&EngineManifest>) -> Result<(String, String), AppError> {
    let m = manifest.ok_or_else(|| {
        AppError::new(ErrorCode::EngineBroken, "引擎契约清单不可读，拒绝安装 Deno", "manifest parse failed")
    })?;
    let d = m.engines.get("deno").ok_or_else(|| {
        AppError::new(ErrorCode::EngineBroken, "清单中未登记 Deno，拒绝安装", "no deno entry")
    })?;
    let url = d.url.clone().filter(|s| !s.is_empty()).ok_or_else(|| {
        AppError::new(ErrorCode::EngineBroken, "清单中未登记 Deno 下载源，拒绝安装", "no deno url")
    })?;
    let sha = d.sha256.clone().filter(|s| !s.is_empty()).ok_or_else(|| {
        AppError::new(
            ErrorCode::EngineBroken,
            "Deno 安装包未登记校验哈希，已拒绝安装（需先在 shared/engine-manifest.json 登记 SHA2-256）",
            "deno sha256 missing",
        )
    })?;
    Ok((url, sha))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums清单提取哈希() {
        let sums = "abc123...  yt-dlp\ndef456... *yt-dlp.exe\n789aaa... yt-dlp_linux";
        assert_eq!(Updater::extract_hash(sums, "yt-dlp.exe"), Some("def456...".into()));
        assert_eq!(Updater::extract_hash(sums, "missing"), None);
    }

    #[test]
    fn 契约清单可解析且yt_dlp来源完整() {
        // 硬性规则 5 的测试锁：yt-dlp 下载源/SUMS/镜像必须登记（更新器以清单为准）
        let m = parse_manifest().expect("内嵌 engine-manifest.json 必须可解析");
        let yt = m.engines.get("yt-dlp").expect("清单必须含 yt-dlp 节");
        let stable = yt.channels.get("stable").expect("yt-dlp 必须登记 stable 通道");
        assert!(stable.url.as_deref().unwrap_or_default().starts_with("https://"));
        assert!(stable.sha256_url.as_deref().unwrap_or_default().contains("SHA2-256SUMS"));
        assert!(yt.mirrors.len() >= 2, "至少登记两个可用镜像");
    }

    #[test]
    fn ffmpeg清单_哈希缺失即拒绝安装() {
        // fail-closed 机制锁：哈希未登记（null/空）或清单损坏时，install_ffmpeg 必须拒绝
        let m = parse_manifest().expect("内嵌 engine-manifest.json 必须可解析");
        let ff = m.engines.get("ffmpeg").expect("清单必须含 ffmpeg 节");
        assert!(ff.url.as_deref().unwrap_or_default().starts_with("https://"), "ffmpeg 必须登记下载源");
        match ff.sha256.as_deref() {
            Some(sha) if sha.len() == 64 && sha.chars().all(|c| c.is_ascii_hexdigit()) => {
                // 已登记：计划必须放行
                assert!(ffmpeg_install_plan(Some(&m)).is_ok());
            }
            _ => {
                // 未登记（2026-09-29 起实测哈希登记前为 null）：必须拒绝
                let err = ffmpeg_install_plan(Some(&m)).unwrap_err();
                assert_eq!(err.code, ErrorCode::EngineBroken);
                assert!(err.message.contains("哈希"), "提示应指明缺少哈希: {}", err.message);
            }
        }
        // 清单不可解析 → 拒绝
        assert!(ffmpeg_install_plan(None).is_err());
    }

    #[test]
    fn deno清单_哈希缺失即拒绝安装() {
        // fail-closed 机制锁：与 FFmpeg 同规则；deno 当前未登记哈希，安装必须被拒绝
        let m = parse_manifest().expect("内嵌 engine-manifest.json 必须可解析");
        let d = m.engines.get("deno").expect("清单必须含 deno 节");
        assert!(d.url.as_deref().unwrap_or_default().starts_with("https://"), "deno 必须登记下载源");
        match d.sha256.as_deref() {
            Some(sha) if sha.len() == 64 && sha.chars().all(|c| c.is_ascii_hexdigit()) => {
                assert!(deno_install_plan(Some(&m)).is_ok());
            }
            _ => {
                let err = deno_install_plan(Some(&m)).unwrap_err();
                assert_eq!(err.code, ErrorCode::EngineBroken);
                assert!(err.message.contains("哈希"), "提示应指明缺少哈希: {}", err.message);
            }
        }
        // 清单不可解析 → 拒绝
        assert!(deno_install_plan(None).is_err());
    }

    #[test]
    fn 哈希校验_大小写兼容与不匹配拒绝() {
        let data = b"hello engine";
        let expect = "ee5f0a9ef6ad6f409e6b34eb3ecc418dcead7affa235d0a47c69c2da960f3346";
        assert!(verify_sha256(data, &expect.to_uppercase()).is_ok(), "大写期望值应兼容");
        assert!(verify_sha256(data, "0000").is_err(), "错误哈希必须拒绝");
    }

    #[test]
    fn sha256_文件校验与已知值() {
        let dir = std::env::temp_dir().join(format!("vg-upd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("data.bin");
        std::fs::write(&f, b"hello engine").unwrap();
        // python -c "import hashlib; print(hashlib.sha256(b'hello engine').hexdigest())"
        let got = Updater::sha256_file(&f).unwrap();
        assert_eq!(
            got,
            "ee5f0a9ef6ad6f409e6b34eb3ecc418dcead7affa235d0a47c69c2da960f3346"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 回滚_无备份时报错() {
        let dir = std::env::temp_dir().join(format!("vg-upd-rb-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let u = Updater::new(dir.clone(), None);
        assert!(u.rollback().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 回滚_恢复最近备份() {
        let dir = std::env::temp_dir().join(format!("vg-upd-rb2-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let bak = dir.join("yt-dlp-2020.01.01.bak.exe");
        std::fs::write(&bak, b"backup-binary").unwrap();
        std::fs::write(dir.join("yt-dlp.exe"), b"broken").unwrap();
        let u = Updater::new(dir.clone(), None);
        let restored = u.rollback().unwrap();
        assert!(restored.contains("2020.01.01"));
        assert_eq!(std::fs::read(dir.join("yt-dlp.exe")).unwrap(), b"backup-binary");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- 大文件流式下载（download_file：断点续传/空闲超时/镜像候选）本地 mock HTTP 测试 ----

    /// 极简 HTTP 测试服务：每个连接调用一次 handler(连接序号, 流)，返回端口号。
    /// handler 自行读请求头并写响应；服务端始终关闭连接（Connection: close）。
    fn spawn_mock_server<F>(handler: F) -> u16
    where
        F: Fn(usize, &mut std::net::TcpStream) + Send + Sync + 'static,
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (idx, conn) in listener.incoming().enumerate() {
                match conn {
                    Ok(mut s) => handler(idx, &mut s),
                    Err(_) => break,
                }
            }
        });
        port
    }

    /// 逐字节读到空行结束的请求头（极简 mock 专用，不解析 body）
    fn read_request_head(s: &mut std::net::TcpStream) -> String {
        use std::io::Read;
        let mut buf = Vec::new();
        let mut one = [0u8; 1];
        while s.read(&mut one).unwrap_or(0) == 1 {
            buf.push(one[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn test_body(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn temp_dl_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vg-dl-{}-{}", tag, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn 大文件下载_一次完成且内容一致() {
        let body = test_body(1_048_576);
        let b = body.clone();
        let port = spawn_mock_server(move |_idx, s| {
            use std::io::Write;
            let head = read_request_head(s);
            assert!(!head.to_lowercase().contains("range:"), "首次下载不应带 Range 头");
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len());
            s.write_all(resp.as_bytes()).unwrap();
            s.write_all(&b).unwrap();
        });
        let dir = temp_dl_dir("full");
        let dest = dir.join("full.bin");
        let u = Updater::new(dir.clone(), None);
        u.download_file(&format!("http://127.0.0.1:{port}/f.bin"), &dest, &[]).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body, "落盘内容必须与服务端一致");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 大文件下载_中断后带Range续传完成() {
        let body = test_body(1_048_576);
        let half = body.len() / 2;
        let b = body.clone();
        let port = spawn_mock_server(move |idx, s| {
            use std::io::Write;
            let head = read_request_head(s);
            if idx == 0 {
                // 首次：声称全量 Content-Length，只送一半即断开（模拟服务端中断）
                assert!(!head.to_lowercase().contains("range:"));
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len());
                s.write_all(resp.as_bytes()).unwrap();
                s.write_all(&b[..half]).unwrap();
            } else {
                // 续传：必须带 Range: bytes=half-，返回 206 补齐剩余
                let expect = format!("bytes={half}-");
                assert!(
                    head.to_lowercase().contains(&expect),
                    "续传请求应带 Range: {expect}，实际头：{head}"
                );
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {half}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    b.len() - 1,
                    b.len(),
                    b.len() - half
                );
                s.write_all(resp.as_bytes()).unwrap();
                s.write_all(&b[half..]).unwrap();
            }
        });
        let dir = temp_dl_dir("resume");
        let dest = dir.join("resume.bin");
        let u = Updater::new(dir.clone(), None);
        u.download_file(&format!("http://127.0.0.1:{port}/r.bin"), &dest, &[]).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body, "续传拼接后的内容必须完整");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 大文件下载_416残留重置重下() {
        let body = test_body(262_144);
        let b = body.clone();
        let port = spawn_mock_server(move |idx, s| {
            use std::io::Write;
            let head = read_request_head(s);
            if idx == 0 {
                // 残留文件超出当前资产全量 → 416
                assert!(head.to_lowercase().contains("range:"));
                let resp = "HTTP/1.1 416 Requested Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                s.write_all(resp.as_bytes()).unwrap();
            } else {
                assert!(!head.to_lowercase().contains("range:"), "416 后清残留应从头下载");
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len());
                s.write_all(resp.as_bytes()).unwrap();
                s.write_all(&b).unwrap();
            }
        });
        let dir = temp_dl_dir("stale");
        let dest = dir.join("stale.bin");
        // 预置比全量更长的过期残留（模拟滚动资产已更新的续传场景）
        let mut stale = body.clone();
        stale.extend_from_slice(&[0u8; 100]);
        let part = PathBuf::from(format!("{}.part-0", dest.display()));
        std::fs::write(&part, &stale).unwrap();
        let u = Updater::new(dir.clone(), None);
        u.download_file(&format!("http://127.0.0.1:{port}/s.bin"), &dest, &[]).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert!(!part.exists(), "成功后残留部分文件必须清理");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 校验文件哈希_不匹配拒绝且含诊断值() {
        let dir = temp_dl_dir("hash");
        let f = dir.join("data.bin");
        std::fs::write(&f, b"hello engine").unwrap();
        // 与 sha256_文件校验与已知值 同一样本
        let ok = verify_file_sha256(&f, "EE5F0A9EF6AD6F409E6B34EB3ECC418DCEAD7AFFA235D0A47C69C2DA960F3346");
        assert!(ok.is_ok(), "大写期望值应兼容");
        let err = verify_file_sha256(&f, "0000").unwrap_err();
        assert!(err.raw.contains("expected 0000"), "raw 需带期望值供日志: {}", err.raw);
        assert!(err.raw.contains("got ee5f0a9e"), "raw 需带实际值供日志: {}", err.raw);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
