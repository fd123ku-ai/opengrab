#!/usr/bin/env python3
"""mock ffmpeg（文案功能集成测试专用）：把最后一个参数当作输出文件写出。
真实转码行为不模拟（whisper mock 不读内容）；调用证据写入同目录 calls.log。
"""

import sys
from pathlib import Path

HERE = Path(__file__).parent
with open(HERE / "calls.log", "a", encoding="utf-8") as f:
    f.write("ffmpeg\n")

out = Path(sys.argv[-1])
out.parent.mkdir(parents=True, exist_ok=True)
out.write_bytes(b"RIFF" + b"\x00" * 128)
