#!/usr/bin/env python3
"""mock yt-dlp：集成测试用（真实进程 + 真实管道，按真实 yt-dlp 的输出行为模拟）。

支持的调用形态（与 Rust 侧 YtdlpEngine 的参数构造对应）：
  <python> mock_ytdlp.py --version
  <python> mock_ytdlp.py -J --no-warnings --ignore-config --no-playlist -- <URL>
  <python> mock_ytdlp.py [下载参数...] --progress-template "download:PROG|..." -o <模板> -- <URL>

URL 约定（用 URL 片段控制行为，不额外加参数）：
  含 "mock-error-network"  → stderr 报网络错误，退出码 1
  含 "mock-error-login"    → stderr 报抖音 Fresh cookies（站点风控），退出码 1（映射 ENGINE_OUTDATED）
  含 "mock-slow"           → 慢速进度（供取消测试）
  其他                     → 正常：先发 PROG 行，再 [Merger] 行，创建实际文件并输出 after_move:filepath 路径
"""

import json
import re
import sys
import time
from pathlib import Path

# Windows 管道默认 GBK，会让中文 JSON/路径被 Rust 端按 UTF-8 读取时损坏；mock 固定 UTF-8
sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")


def argv_value(flag: str) -> str | None:
    """取 --flag value 形式的参数值。"""
    args = sys.argv
    for i, a in enumerate(args):
        if a == flag and i + 1 < len(args):
            return args[i + 1]
    return None


def find_url() -> str:
    if "--" in sys.argv:
        idx = sys.argv.index("--")
        return sys.argv[idx + 1] if idx + 1 < len(sys.argv) else ""
    return ""


def render_path(template: str) -> str:
    """把 -o 模板渲染成真实文件路径（模拟 yt-dlp 的模板替换）。"""
    name = template
    name = name.replace("%(uploader)s", "测试UP")
    name = re.sub(r"%\(title\)\.\d+B", "测试标题", name)
    name = re.sub(r"%\(title\)s", "测试标题", name)
    name = name.replace("%(id)s", "mockid001")
    name = name.replace("%(ext)s", "mp4")
    return name


def main() -> int:
    if "--version" in sys.argv:
        print("2026.08.19-mock")
        return 0

    url = find_url()

    if "mock-error-network" in url:
        sys.stderr.write("ERROR: unable to download video data: ConnectionResetError(10054, '远程主机强迫关闭了一个现有的连接')\n")
        return 1
    if "mock-error-login" in url:
        sys.stderr.write("ERROR: [Douyin] 111: Fresh cookies (not necessarily logged in) are needed\n")
        return 1

    if "-J" in sys.argv:
        info = {
            "id": "mockid001",
            "title": "Mock 测试视频",
            "uploader": "测试UP",
            "duration": 60,
            "thumbnail": None,
            "webpage_url": url,
            "formats": [
                {"format_id": "1080p-mock", "ext": "mp4", "height": 1080, "fps": 30, "vcodec": "avc1", "acodec": "none", "filesize": None, "filesize_approx": 10_000_000, "tbr": 2500.0},
                {"format_id": "720p-mock", "ext": "mp4", "height": 720, "fps": 30, "vcodec": "avc1", "acodec": "none", "filesize": None, "filesize_approx": 5_000_000, "tbr": 1200.0},
                {"format_id": "audio-mock", "ext": "m4a", "height": None, "fps": None, "vcodec": "none", "acodec": "mp4a", "filesize": None, "filesize_approx": 1_000_000, "tbr": 128.0},
            ],
        }
        print(json.dumps(info, ensure_ascii=False))
        return 0

    # —— 下载模式 ——
    template = argv_value("-o") or "mock.%(ext)s"
    slow = "mock-slow" in url

    # 进度行：模板形如 "download:PROG|%(progress.downloaded_bytes)s|..."，
    # 冒号后、第一个 | 之前是字面前缀（实测 yt-dlp 行为），输出 "PROG|v1|v2|v3|v4|v5"
    pt = argv_value("--progress-template") or "download:PROG|"
    literal = pt.split(":", 1)[1].split("|", 1)[0] if ":" in pt else "PROG"
    prefix = literal + "|"
    ticks = 20 if slow else 4
    for i in range(1, ticks + 1):
        downloaded = i * 500
        total = ticks * 500
        speed = 2048.0
        eta = max(0, ticks - i)
        print(f"{prefix}{downloaded}|{total}|NA|{speed}|{eta}", flush=True)
        if slow:
            time.sleep(0.25)
        else:
            time.sleep(0.02)

    # 合并里程碑行
    print("[Merger] Merging formats into \"mock\"", flush=True)

    # 创建真实文件（engine 校验 after_move:filepath 必须存在）
    final = render_path(template)
    Path(final).parent.mkdir(parents=True, exist_ok=True)
    Path(final).write_bytes(b"MOCK" * 16)
    print(final, flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
