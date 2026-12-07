#!/usr/bin/env python3
"""mock yt-dlp（文案功能集成测试专用）：按 URL 片段模拟 probe / 字幕下载 / 音频下载。

URL 约定：
  含 "mock-subs-fail" → probe 有字幕但字幕下载失败（stderr 报网络错误，exit 1）
  含 "mock-subs"      → probe 有 zh-Hans 人工字幕，字幕下载写出真实 SRT
  含 "mock-no-subs"   → probe 无字幕（走 ASR）
  含 "mock-audio-slow"→ 音频下载慢速进度（取消测试）
  含 "mock-audio-error" → 音频下载失败（网络错误，exit 1）

调用证据写入脚本同目录 calls.log（测试据此断言「是否调用了 ASR/字幕下载」）。
输出统一 UTF-8（Windows 管道默认 GBK，会破坏中文 JSON/路径）。
"""

import json
import re
import sys
import time
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")

HERE = Path(__file__).parent
MARKER = HERE / "calls.log"


def mark(line: str) -> None:
    with open(MARKER, "a", encoding="utf-8") as f:
        f.write(line + "\n")


def argv_value(flag: str) -> str | None:
    for i, a in enumerate(sys.argv):
        if a == flag and i + 1 < len(sys.argv):
            return sys.argv[i + 1]
    return None


def find_url() -> str:
    if "--" in sys.argv:
        idx = sys.argv.index("--")
        return sys.argv[idx + 1] if idx + 1 < len(sys.argv) else ""
    return ""


def render(template: str, ext: str) -> str:
    name = template
    name = name.replace("%(uploader)s", "测试UP")
    name = re.sub(r"%\(title\)\.\d+B", "Mock 文案视频", name)
    name = re.sub(r"%\(title\)s", "Mock 文案视频", name)
    name = name.replace("%(id)s", "mocksubs001")
    name = name.replace("%(ext)s", ext)
    return name


SRT_CONTENT = (
    "1\r\n00:00:00,000 --> 00:00:02,000\r\n平台字幕第一句。\r\n\r\n"
    "2\r\n00:00:02,000 --> 00:00:04,000\r\n平台字幕第二句。\r\n\r\n"
)


def main() -> int:
    url = find_url()

    if "--version" in sys.argv:
        print("2026.08.19-mock")
        return 0

    if "-J" in sys.argv:
        mark("probe")
        subs = {}
        if "mock-subs" in url:  # 含 mock-subs-fail
            subs = {"zh-Hans": [{"ext": "srt", "url": "https://example.com/sub.srt", "name": "中文"}]}
        info = {
            "id": "mocksubs001",
            "title": "Mock 文案视频",
            "uploader": "测试UP",
            "duration": 60,
            "webpage_url": url,
            "formats": [
                {"format_id": "540p-mock", "ext": "mp4", "height": 540, "vcodec": "h264", "acodec": "aac", "filesize": 5_000_000},
                {"format_id": "audio-mock", "ext": "m4a", "height": None, "vcodec": "none", "acodec": "mp4a", "filesize": 500_000},
            ],
            "subtitles": subs,
            "automatic_captions": {},
        }
        print(json.dumps(info, ensure_ascii=False))
        return 0

    if "--write-subs" in sys.argv or "--write-auto-subs" in sys.argv:
        mark("subtitle")
        if "mock-subs-fail" in url:
            mark("subtitle_fail")
            sys.stderr.write("ERROR: Unable to download webpage: <urlopen error timed out>\n")
            return 1
        lang = argv_value("--sub-langs") or "zh-Hans"
        template = argv_value("-o") or "out.%(ext)s"
        path = Path(render(template, f"{lang}.srt"))
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(SRT_CONTENT, encoding="utf-8")
        mark("subtitle_written")
        return 0

    # —— 音频下载 ——
    mark("audio")
    if "mock-audio-error" in url:
        sys.stderr.write("ERROR: unable to download video data: ConnectionResetError(10054, '远程主机强迫关闭了一个现有的连接')\n")
        return 1
    slow = "mock-audio-slow" in url
    ticks = 40 if slow else 4
    for i in range(1, ticks + 1):
        print(f"PROG|{i * 500}|{ticks * 500}|NA|2048.0|1", flush=True)
        if slow:
            time.sleep(0.25)
    template = argv_value("-o") or "audio.%(ext)s"
    final = Path(render(template, "m4a"))
    final.parent.mkdir(parents=True, exist_ok=True)
    final.write_bytes(b"AUDIO" * 100)
    print(final, flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
