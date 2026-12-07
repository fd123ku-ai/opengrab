#!/usr/bin/env python3
"""生成第三方许可证清单（M4-3，发布前检查项）。

数据来源（全部实时查询官方 registry，不手写版本/许可证）：
  - Rust: desktop/src-tauri/Cargo.lock → crates.io API
  - Node: desktop/package-lock.json → npm registry
  - （Android 依赖清单已随安卓端移出本仓库——2026-10-02 移至 E:\video-downloader-android，不再生成）

输出：THIRDPARTY-NOTICES.md（按许可证分组的组件清单 + 逐组件来源链接）。
运行：python tools/gen_licenses.py
"""

import json
import re
import sys
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UA = {"User-Agent": "OpenGrab-license-scan (build tool)"}


def fetch_json(url: str, retries: int = 2) -> dict | None:
    for _ in range(retries + 1):
        try:
            req = urllib.request.Request(url, headers=UA)
            with urllib.request.urlopen(req, timeout=20) as r:
                return json.load(r)
        except Exception:
            time.sleep(1)
    return None


def rust_deps() -> list[dict]:
    """从 Cargo.lock 读取全部包（含版本），查 crates.io 拿许可证。"""
    lock = ROOT / "desktop/src-tauri/Cargo.lock"
    text = lock.read_text(encoding="utf-8")
    pkgs = []
    for m in re.finditer(r'\[\[package\]\]\nname = "([^"]+)"\nversion = "([^"]+)"', text):
        pkgs.append((m.group(1), m.group(2)))
    out = []
    for name, ver in pkgs:
        data = fetch_json(f"https://crates.io/api/v1/crates/{name}")
        license_ = None
        if data:
            license_ = (data.get("crate", {}) or {}).get("license") or data.get("versions", [{}])[0].get("license")
        out.append({"name": name, "version": ver, "license": license_ or "待查", "source": f"crates.io/crates/{name}"})
    return out


def node_deps() -> list[dict]:
    """从 package-lock.json 读取直接+传递依赖，查 npm registry 拿许可证。"""
    lock = ROOT / "desktop/package-lock.json"
    data = json.loads(lock.read_text(encoding="utf-8"))
    pkgs = []
    for key, info in (data.get("packages") or {}).items():
        name = key.removeprefix("node_modules/")
        if not name or not info.get("version"):
            continue
        pkgs.append((name, info["version"]))
    out = []
    for name, ver in pkgs:
        enc = name.replace("/", "%2F")
        d = fetch_json(f"https://registry.npmjs.org/{enc}/{ver}")
        license_ = (d or {}).get("license") or "待查"
        out.append({"name": name, "version": ver, "license": license_, "source": f"npmjs.com/package/{name}"})
    return out


def android_deps() -> list[dict]:
    """从 build.gradle.kts 提取实现依赖（含 youtubedl-android 与 androidx）。

    安卓端已移出本仓库（2026-10-02），android/ 目录不存在时返回空列表，
    main() 会跳过该 section；保留函数体以便安卓端回归时复用。
    """
    gradle_path = ROOT / "android/app/build.gradle.kts"
    if not gradle_path.exists():
        return []
    gradle = gradle_path.read_text(encoding="utf-8")
    deps = re.findall(r'(?:implementation|testImplementation)\("([^":]+):([^":]+):([^"]+)"\)', gradle)
    out = []
    for group, artifact, ver in deps:
        # 许可证以仓库 POM 为准；已知组件登记实测值（不再凭印象硬编码）：
        # - androidx 全系 Apache-2.0（maven.google.com POM）
        # - junit EPL-1.0（另 MIT 双许可）
        # - io.github.junkfood02:youtubedl-android = GPL-3.0（2026-09-29 实查 Maven Central POM：
        #   repo1.maven.org/maven2/io/github/junkfood02/library/0.16.0-alpha/library-0.16.0-alpha.pom）
        if group.startswith("androidx"):
            lic = "Apache-2.0"
        elif group == "junit":
            lic = "EPL-1.0（另 MIT 双许可）"
        elif group.startswith("io.github.junkfood02"):
            lic = "GPL-3.0"
        else:
            lic = "待核对"
        out.append({"name": f"{group}:{artifact}", "version": ver, "license": lic, "source": f"maven.google.com / repo.maven.apache.org ({group})"})
    # 引擎二进制
    out.append({"name": "yt-dlp", "version": "2026.08.19", "license": "Unlicense", "source": "github.com/yt-dlp/yt-dlp"})
    out.append({"name": "FFmpeg（随包分发用 LGPL 构建）", "version": "8.1.2", "license": "LGPL-2.1-or-later", "source": "ffmpeg.org"})
    out.append({"name": "youtubedl-android 内置 Python", "version": "随库", "license": "PSF-2.0", "source": "python.org"})
    return out


def main() -> int:
    sections = [
        ("Rust 依赖（Windows 桌面端核心）", rust_deps()),
        ("Node 依赖（Windows 桌面端前端）", node_deps()),
        # 引擎二进制（桌面端引擎目录随包安装）；安卓依赖清单已随安卓端移出本仓库（2026-10-02）
        ("引擎二进制（Windows 桌面端引擎目录随包安装）", [
            {"name": "yt-dlp", "version": "2026.08.19", "license": "Unlicense", "source": "github.com/yt-dlp/yt-dlp"},
            {"name": "FFmpeg（LGPL 构建）", "version": "8.1.3", "license": "LGPL-2.1-or-later", "source": "ffmpeg.org（BtbN LGPL autobuild，D-12）"},
        ]),
        # 语音识别组件（v1.1 提取文案）：按需下载、不随包分发；许可证 2026-10-08 实查上游仓库
        ("语音识别组件（v1.1 提取文案；首用按需下载、不随包分发）", [
            {"name": "whisper.cpp（whisper-cli.exe + 依赖 DLL）", "version": "1.9.5（build b5454）", "license": "MIT", "source": "github.com/ggml-org/whisper.cpp（Release 资产；SHA2-256 校验，shared/asr-manifest.json）"},
            {"name": "Whisper ggml 模型（large-v3-turbo-q5_0 / small）", "version": "随模型", "license": "MIT", "source": "huggingface.co/ggerganov/whisper.cpp（HF 仓库 tags 实查 license:mit；SHA2-256 校验）"},
        ]),
        ("安卓端遗留依赖（已移出本仓库，仅存档参考）", android_deps()),
    ]
    lines = [
        "# 第三方组件与许可证清单",
        "",
        "> 由 `tools/gen_licenses.py` 生成（许可证字段实时查询 crates.io / npm registry）。",
        "> 发布前人工复核：标记「待查/待核对」的条目必须补齐；FFmpeg 分发必须使用 LGPL 构建。",
        "",
    ]
    missing = 0
    for title, deps in sections:
        if not deps:
            continue
        lines.append(f"## {title}\n")
        lines.append("| 组件 | 版本 | 许可证 | 来源 |")
        lines.append("|---|---|---|---|")
        for d in sorted(deps, key=lambda x: x["name"].lower()):
            lic = d["license"]
            if "待" in lic:
                missing += 1
            lines.append(f"| {d['name']} | {d['version']} | {lic} | {d['source']} |")
        lines.append("")
    out_path = ROOT / "THIRDPARTY-NOTICES.md"
    out_path.write_text("\n".join(lines), encoding="utf-8")
    total = sum(len(d) for _, d in sections)
    print(f"已生成 {out_path}（{total} 个组件，{missing} 个待人工核对）")
    return 0


if __name__ == "__main__":
    sys.exit(main())
