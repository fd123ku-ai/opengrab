//! ASR 组件管理（v1.1 §十一/§十二）：whisper.cpp 可执行与识别模型的检测/安装/修复。
//!
//! - 清单：`shared/asr-manifest.json` 编译期内嵌（唯一事实来源）；
//! - 下载复用 updater 的流式断点续传实现（不复制整套 updater 代码）；
//! - SHA2-256 缺失或不匹配即拒绝安装（fail-closed，同 engine-manifest 的 D-12 规则）；
//! - 安装位置：`%LOCALAPPDATA%/OpenGrab/engine/asr/`（whisper-cli.exe 与依赖 DLL）
//!   及 `engine/asr/models/ggml-<key>.bin`。

use crate::error::{AppError, ErrorCode};
use crate::updater::verify_file_sha256;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// ASR 组件清单（shared/asr-manifest.json）
pub const ASR_MANIFEST_JSON: &str = include_str!("../../../../shared/asr-manifest.json");

#[derive(Debug, Deserialize)]
pub struct AsrManifest {
    pub whisper_cpp: WhisperCppEntry,
    pub models: std::collections::HashMap<String, AsrModelEntry>,
    pub default_model: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct WhisperCppEntry {
    pub verified_version: String,
    pub release_tag: String,
    pub url: String,
    pub sha256: String,
    /// 需要解压的文件名（zip 内可能带 Release/ 前缀，按文件名匹配）
    pub extract: Vec<String>,
    #[serde(default)]
    pub mirrors: Vec<AsrMirror>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct AsrMirror {
    pub url_template: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct AsrModelEntry {
    pub file_name: String,
    #[serde(default)]
    pub size_bytes: u64,
    pub sha256: String,
    pub urls: Vec<String>,
}

/// 解析内嵌清单；失败返回 None（调用方报 ASR_ENGINE_BROKEN，不静默）
pub fn parse_asr_manifest() -> Option<AsrManifest> {
    serde_json::from_str(ASR_MANIFEST_JSON).ok()
}

/// 组件状态（前端展示与安装判断；不返回任何路径以外的环境信息）
#[derive(Debug, Clone, Serialize)]
pub struct AsrStatus {
    pub whisper_ok: bool,
    pub whisper_version: Option<String>,
    pub model_key: String,
    pub model_ok: bool,
    pub model_size_bytes: u64,
    pub model_path: String,
    pub install_required: bool,
}

/// 组件管理器
pub struct AsrManager {
    root: PathBuf,
    proxy: Option<String>,
    model_key: String,
    /// 测试/自定义可执行覆盖（生产为 None，使用 root/whisper-cli.exe）
    cli_override: Option<PathBuf>,
    /// 测试用可执行前置参数（如 python + mock 脚本；生产为空）
    cli_prepend_args: Vec<String>,
}

impl AsrManager {
    /// 生产构造：模型键取自清单默认值
    pub fn new(app_data_dir: &Path, proxy: Option<String>) -> Self {
        let model_key = parse_asr_manifest()
            .map(|m| m.default_model)
            .unwrap_or_else(|| "large-v3-turbo-q5_0".to_string());
        Self { root: app_data_dir.join(crate::engine::ENGINE_DIR).join("asr"), proxy, model_key, cli_override: None, cli_prepend_args: vec![] }
    }

    /// 测试构造：显式指定根目录与模型键
    pub fn with_paths(root: PathBuf, proxy: Option<String>, model_key: &str) -> Self {
        Self { root, proxy, model_key: model_key.to_string(), cli_override: None, cli_prepend_args: vec![] }
    }

    /// 测试构造：覆盖 whisper-cli 可执行路径（集成测试指向 mock 脚本）
    pub fn with_cli_override(mut self, cli: PathBuf) -> Self {
        self.cli_override = Some(cli);
        self
    }

    /// 测试构造：可执行前置参数（如 `python mock_whisper.py`）
    pub fn with_cli_prepend(mut self, args: Vec<String>) -> Self {
        self.cli_prepend_args = args;
        self
    }

    pub fn cli_prepend_args(&self) -> &[String] {
        &self.cli_prepend_args
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn model_key(&self) -> &str {
        &self.model_key
    }

    pub fn cli_path(&self) -> PathBuf {
        self.cli_override.clone().unwrap_or_else(|| self.root.join("whisper-cli.exe"))
    }

    pub fn model_path(&self) -> PathBuf {
        self.model_path_for(&self.model_key)
    }

    pub fn model_path_for(&self, key: &str) -> PathBuf {
        let file_name = parse_asr_manifest()
            .and_then(|m| m.models.get(key).map(|e| e.file_name.clone()))
            .unwrap_or_else(|| format!("ggml-{key}.bin"));
        self.root.join("models").join(file_name)
    }

    /// 组件状态：可执行实测 `--version`；模型校验文件存在且大小与清单一致
    ///（完整 SHA2-256 只在安装时计算一次，避免每次启动读取数百 MB）。
    /// 清单外的自定义模型键（测试用）退化为「文件存在且非空」。
    pub async fn status(&self) -> AsrStatus {
        let cli = self.cli_path();
        let (whisper_ok, whisper_version) = if cli.is_file() || !self.cli_prepend_args.is_empty() {
            let mut cmd = crate::engine::quiet_command(&cli);
            cmd.args(&self.cli_prepend_args).arg("--version");
            match cmd.output().await {
                Ok(o) if o.status.success() => {
                    let text = String::from_utf8_lossy(&o.stdout);
                    (true, parse_whisper_version(&text))
                }
                _ => (false, None),
            }
        } else {
            (false, None)
        };
        let model_path = self.model_path();
        let actual_size = std::fs::metadata(&model_path).map(|m| m.len()).unwrap_or(0);
        let (model_size_bytes, model_ok) = match parse_asr_manifest().and_then(|m| m.models.get(&self.model_key).cloned()) {
            Some(entry) => {
                let ok = actual_size > 0 && (entry.size_bytes == 0 || actual_size == entry.size_bytes);
                (entry.size_bytes, ok)
            }
            None => (actual_size, actual_size > 0),
        };
        AsrStatus {
            whisper_ok,
            whisper_version,
            model_key: self.model_key.clone(),
            model_ok,
            model_size_bytes,
            model_path: model_path.to_string_lossy().into_owned(),
            install_required: !whisper_ok || !model_ok,
        }
    }

    /// 任务执行前的就绪检查：缺失时给出可处理的错误码与「安装组件」动作提示
    pub async fn ensure_ready(&self) -> Result<(), AppError> {
        let status = self.status().await;
        if !status.whisper_ok {
            return Err(AppError::new(
                ErrorCode::AsrEngineBroken,
                "语音识别组件未安装或已损坏，请点击「安装组件」后重试",
                format!("whisper-cli not runnable at {}", self.cli_path().display()),
            ));
        }
        if !status.model_ok {
            return Err(AppError::new(
                ErrorCode::AsrModelMissing,
                "语音识别模型未安装或已损坏，请点击「安装组件」下载后重试",
                format!("model missing/size mismatch at {}", status.model_path),
            ));
        }
        Ok(())
    }

    /// 安装/修复：按需下载 whisper.cpp 可执行集与模型，全部 SHA2-256 校验后落盘。
    /// 只安装缺失的部分（两者都在时不做任何下载）。
    pub async fn install(&self) -> Result<AsrStatus, AppError> {
        let manifest = parse_asr_manifest().ok_or_else(|| {
            AppError::new(ErrorCode::AsrEngineBroken, "语音识别组件清单不可读，无法安装", "asr manifest parse failed")
        })?;
        let whisper = whisper_install_plan(&manifest)?;
        let model = model_install_plan(&manifest, &self.model_key)?;
        let status = self.status().await;
        std::fs::create_dir_all(&self.root)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建识别组件目录", e.to_string()))?;

        // 1) whisper.cpp 可执行集
        if !status.whisper_ok {
            let mirrors: Vec<String> = whisper.mirrors.iter().map(|m| m.url_template.clone()).collect();
            let tmp_zip = self.root.join("whisper-dl.zip");
            let updater = crate::updater::Updater::new(self.root.clone(), self.proxy.clone());
            updater.download_file(&whisper.url, &tmp_zip, &mirrors).await?;
            if let Err(e) = verify_file_sha256(&tmp_zip, &whisper.sha256) {
                let _ = std::fs::remove_file(&tmp_zip);
                return Err(AppError::new(
                    ErrorCode::AsrEngineBroken,
                    "语音识别组件安装包校验失败，已放弃安装",
                    e.raw,
                ));
            }
            let extracted = extract_zip_files(&tmp_zip, &self.root, &whisper.extract)?;
            let _ = std::fs::remove_file(&tmp_zip);
            if extracted < whisper.extract.len() {
                return Err(AppError::new(
                    ErrorCode::AsrEngineBroken,
                    "语音识别组件安装包内容不完整，请重试",
                    format!("extracted {extracted}/{} files", whisper.extract.len()),
                ));
            }
            log::info!("已安装 whisper.cpp {}（{} 文件）", whisper.verified_version, extracted);
        }

        // 2) 识别模型（逐下载源：独立清理 + 全量 SHA2-256 校验，坏源自动换下一个）
        if !status.model_ok {
            std::fs::create_dir_all(self.root.join("models"))
                .map_err(|e| AppError::new(ErrorCode::Disk, "无法创建模型目录", e.to_string()))?;
            let dest = self.model_path();
            let updater = crate::updater::Updater::new(self.root.clone(), self.proxy.clone());
            let mut last_err: Option<AppError> = None;
            let mut installed = false;
            for url in &model.urls {
                let _ = std::fs::remove_file(&dest);
                cleanup_partial_files(&dest);
                match updater.download_file(url, &dest, &[]).await {
                    Ok(()) => match verify_file_sha256(&dest, &model.sha256) {
                        Ok(()) => {
                            installed = true;
                            last_err = None;
                            break;
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&dest);
                            cleanup_partial_files(&dest);
                            log::warn!("模型校验失败（换下一个下载源）: {}", e.raw);
                            last_err = Some(AppError::new(
                                ErrorCode::AsrModelMissing,
                                "语音识别模型校验失败，已删除损坏文件，请重试",
                                e.raw,
                            ));
                        }
                    },
                    Err(e) => {
                        log::warn!("模型下载源失败（将尝试下一个源）: {}", e.message);
                        cleanup_partial_files(&dest);
                        last_err = Some(e);
                    }
                }
            }
            if !installed {
                return Err(last_err.unwrap_or_else(|| {
                    AppError::new(ErrorCode::AsrModelMissing, "识别模型没有可用下载源", "no model urls")
                }));
            }
            log::info!("已安装识别模型 {}（{} 字节）", self.model_key, model.size_bytes);
        }

        Ok(self.status().await)
    }
}

/// 清理目标文件同名的残留部分文件（`dest.part-*`）：切换下载源前避免跨源拼接
fn cleanup_partial_files(dest: &Path) {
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

/// 从 `whisper.cpp version: 1.9.5` 输出解析版本号
fn parse_whisper_version(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .find_map(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// whisper 安装计划（纯函数，可测）：清单缺失/hash 非法即拒绝安装（fail-closed）
pub fn whisper_install_plan(manifest: &AsrManifest) -> Result<WhisperCppEntry, AppError> {
    let w = manifest.whisper_cpp.clone();
    if w.url.trim().is_empty() || w.extract.is_empty() {
        return Err(AppError::new(ErrorCode::AsrEngineBroken, "清单中未登记 whisper.cpp 安装信息，拒绝安装", "url/extract missing"));
    }
    if !is_valid_sha256(&w.sha256) {
        return Err(AppError::new(
            ErrorCode::AsrEngineBroken,
            "whisper.cpp 未登记有效校验哈希，已拒绝安装（需先在 shared/asr-manifest.json 登记 SHA2-256）",
            format!("sha256={:?}", w.sha256),
        ));
    }
    Ok(w)
}

/// 模型安装计划（纯函数，可测）：任何缺失即拒绝安装（fail-closed）
pub fn model_install_plan(manifest: &AsrManifest, key: &str) -> Result<AsrModelEntry, AppError> {
    let m = manifest.models.get(key).ok_or_else(|| {
        AppError::new(ErrorCode::AsrModelMissing, "清单中未登记该识别模型，拒绝安装", format!("no model entry: {key}"))
    })?;
    if m.urls.is_empty() || m.file_name.trim().is_empty() || !is_valid_sha256(&m.sha256) {
        return Err(AppError::new(
            ErrorCode::AsrModelMissing,
            "识别模型未登记有效下载源/校验哈希，已拒绝安装",
            format!("model={key}"),
        ));
    }
    Ok(m.clone())
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// 从 zip 解压清单指定文件到目标目录（按文件名匹配，忽略 zip 内目录前缀），返回解压数量。
/// 安全：只写目标目录下的单个文件名，不保留 zip 内路径（无路径穿越面）。
pub fn extract_zip_files(zip_path: &Path, dest_dir: &Path, allow: &[String]) -> Result<usize, AppError> {
    let f = std::fs::File::open(zip_path)
        .map_err(|e| AppError::new(ErrorCode::Disk, "组件安装包无法打开", e.to_string()))?;
    let mut archive = zip::ZipArchive::new(f)
        .map_err(|e| AppError::new(ErrorCode::AsrEngineBroken, "组件安装包不是有效 zip", e.to_string()))?;
    let mut installed = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| AppError::new(ErrorCode::AsrEngineBroken, "zip 读取失败", e.to_string()))?;
        let name = entry.name().rsplit('/').next().unwrap_or("").to_string();
        if !allow.iter().any(|a| a == &name) {
            continue;
        }
        let out = dest_dir.join(&name);
        let mut w = std::fs::File::create(&out)
            .map_err(|e| AppError::new(ErrorCode::Disk, format!("组件写入失败: {name}"), e.to_string()))?;
        std::io::copy(&mut entry, &mut w)
            .map_err(|e| AppError::new(ErrorCode::Disk, format!("组件写入失败: {name}"), e.to_string()))?;
        installed += 1;
    }
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vg-asr-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 清单可解析且默认模型已登记() {
        let m = parse_asr_manifest().expect("内嵌 asr-manifest.json 必须可解析");
        assert!(m.models.contains_key(&m.default_model), "默认模型必须在 models 中登记");
        let w = whisper_install_plan(&m).expect("whisper 安装计划必须可用（哈希已登记）");
        assert!(w.url.starts_with("https://"));
        assert!(w.extract.iter().any(|f| f == "whisper-cli.exe"));
        let model = model_install_plan(&m, &m.default_model).expect("默认模型安装计划必须可用");
        assert!(model.urls.iter().all(|u| u.starts_with("https://")));
        // 两个候选模型的哈希都必须是 64 位十六进制（M0 实测登记）
        for (key, entry) in &m.models {
            assert!(is_valid_sha256(&entry.sha256), "模型 {key} 哈希非法");
            assert!(entry.size_bytes > 0, "模型 {key} 缺少大小登记");
        }
    }

    #[test]
    fn 哈希缺失即拒绝安装() {
        let mut m = parse_asr_manifest().unwrap();
        m.whisper_cpp.sha256 = "not-a-hash".into();
        let err = whisper_install_plan(&m).unwrap_err();
        assert_eq!(err.code, ErrorCode::AsrEngineBroken);
        assert!(err.message.contains("哈希"));
        m.models.get_mut(&m.default_model.clone()).unwrap().sha256 = String::new();
        let err = model_install_plan(&m, &m.default_model).unwrap_err();
        assert_eq!(err.code, ErrorCode::AsrModelMissing);
        // 未登记模型键 → 明确错误
        let m2 = parse_asr_manifest().unwrap();
        assert!(model_install_plan(&m2, "nope").is_err());
    }

    #[test]
    fn zip解压_只落清单内文件() {
        let dir = temp_dir("zip");
        let zip_path = dir.join("pkg.zip");
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
            zw.start_file("Release/whisper-cli.exe", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"cli").unwrap();
            zw.start_file("Release/whisper.dll", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"dll").unwrap();
            zw.start_file("Release/bench.exe", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"bench").unwrap();
            zw.finish().unwrap();
        }
        let dest = dir.join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let allow = vec!["whisper-cli.exe".to_string(), "whisper.dll".to_string()];
        let n = extract_zip_files(&zip_path, &dest, &allow).unwrap();
        assert_eq!(n, 2);
        assert_eq!(std::fs::read(dest.join("whisper-cli.exe")).unwrap(), b"cli");
        assert!(dest.join("whisper.dll").is_file());
        assert!(!dest.join("bench.exe").exists(), "清单外文件不得落盘");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn whisper版本输出解析() {
        assert_eq!(parse_whisper_version("whisper.cpp version: 1.9.5\n"), Some("1.9.5".into()));
        assert_eq!(parse_whisper_version(""), None);
    }
}
