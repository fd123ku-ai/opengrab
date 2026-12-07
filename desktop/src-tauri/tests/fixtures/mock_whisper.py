#!/usr/bin/env python3
"""mock whisper-cli（文案功能集成测试专用）。

行为由 `-m <model>` 的文件名控制（测试用自定义模型键）：
  含 "fail"  → 非正常退出（ASR_FAILED）
  含 "empty" → 产出空 SRT（TRANSCRIPT_UNAVAILABLE）
  含 "slow"  → 慢速进度（取消测试；被杀时不会写出 whisper_finished 标记）
  其他       → 正常写出 SRT

调用证据写入脚本同目录 calls.log。
"""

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


def main() -> int:
    if "--version" in sys.argv:
        print("whisper.cpp version: 1.9.5-mock")
        return 0

    model = argv_value("-m") or ""
    prefix = argv_value("-of") or "out"
    mark("whisper")

    if "fail" in Path(model).name:
        mark("whisper_fail")
        sys.stderr.write("error: failed to load model\n")
        return 1

    if "slow" in Path(model).name:
        mark("whisper_started")
        for i in range(1, 11):
            sys.stderr.write(f"whisper_print_progress_callback: progress = {i * 10:3d}%\n")
            sys.stderr.flush()
            time.sleep(1)
        mark("whisper_finished")

    if "empty" in Path(model).name:
        content = ""
    else:
        content = (
            "1\n00:00:00,000 --> 00:00:02,000\n识别出的第一句话。\n\n"
            "2\n00:00:02,000 --> 00:00:04,000\n识别出的第二句话。\n"
        )
    Path(prefix + ".srt").write_text(content, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
