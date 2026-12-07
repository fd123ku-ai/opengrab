#!/usr/bin/env python3
"""批量测试 shared/test-urls.json 中的链接（M0 验证与发布前回归）。

用法：
  python tools/batch_test.py --site bilibili --timeout 60
  python tools/batch_test.py --site douyin --cookies tools/tmp/douyin_browser_cookies.txt
  python tools/batch_test.py --site all --out tools/tmp/report.json

输出：每条链接的解析结果与汇总成功率；--out 时写 JSON 报告。
本脚本只做 probe（yt-dlp -J），不下载内容。
"""

import argparse
import concurrent.futures
import json
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEST_URLS = ROOT / "shared" / "test-urls.json"


def run_probe(cmd: list[str], timeout: int) -> dict:
    """跑单次 yt-dlp -J，返回结构化结果。"""
    start = time.time()
    try:
        proc = subprocess.run(
            cmd, capture_output=True, text=True, timeout=timeout, encoding="utf-8", errors="replace"
        )
        elapsed = round(time.time() - start, 1)
        if proc.returncode == 0:
            try:
                data = json.loads(proc.stdout)
                return {
                    "ok": True,
                    "elapsed_s": elapsed,
                    "title": (data.get("title") or "")[:40],
                    "duration": data.get("duration"),
                    "formats": len(data.get("formats") or []),
                    "is_playlist": data.get("_type") == "playlist",
                }
            except json.JSONDecodeError:
                return {"ok": False, "elapsed_s": elapsed, "error": "stdout 不是合法 JSON", "stderr": proc.stderr[-200:]}
        return {"ok": False, "elapsed_s": elapsed, "error": "exit=%d" % proc.returncode, "stderr": proc.stderr[-200:]}
    except subprocess.TimeoutExpired:
        return {"ok": False, "elapsed_s": timeout, "error": "timeout"}


def collect_cases(spec: dict, site: str) -> list[dict]:
    """从契约文件收集某站点的全部用例。"""
    s = spec["sites"][site]
    cases = [{"kind": "single", "url": u} for u in s.get("base_urls", [])]
    for sp in s.get("special", []):
        if sp["kind"] == "share_text":
            continue  # 分享文本用例归 url-parser 单元测试，不做真实解析
        cases.append({"kind": sp["kind"], "url": sp["url"], "note": sp.get("note", "")})
    return cases


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--site", default="all", help="bilibili / douyin / youtube / all")
    ap.add_argument("--cookies", default="", help="传给 yt-dlp 的 --cookies 文件（Netscape 格式）")
    ap.add_argument("--timeout", type=int, default=60)
    ap.add_argument("--out", default="", help="JSON 报告输出路径")
    ap.add_argument("--workers", type=int, default=3)
    args = ap.parse_args()

    spec = json.loads(TEST_URLS.read_text(encoding="utf-8"))
    sites = list(spec["sites"]) if args.site == "all" else [args.site]

    results = {}
    for site in sites:
        cases = collect_cases(spec, site)
        if not cases:
            results[site] = {"total": 0, "ok": 0, "cases": [], "note": spec["sites"][site].get("todo", "")}
            continue
        rows = []

        def work(c: dict) -> dict:
            cmd = [sys.executable, "-m", "yt_dlp", "-J", "--no-warnings", "--ignore-config",
                   "--socket-timeout", "20"]
            if args.cookies:
                cmd += ["--cookies", args.cookies]
            cmd += ["--", c["url"]]
            r = run_probe(cmd, args.timeout)
            return {**c, **r}

        with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as ex:
            rows = list(ex.map(work, cases))
        ok = sum(1 for r in rows if r["ok"])
        results[site] = {
            "total": len(rows), "ok": ok,
            "success_rate": f"{ok / len(rows) * 100:.0f}%",
            "cases": rows,
        }

    # 汇总输出（控制台简报）
    for site, r in results.items():
        print(f"\n===== {site}: {r.get('ok', 0)}/{r.get('total', 0)} ({r.get('success_rate', 'n/a')}) =====")
        for row in r.get("cases", []):
            flag = "PASS" if row["ok"] else "FAIL"
            detail = row.get("title", "") if row["ok"] else (row.get("error", "") + " | " + row.get("stderr", "")[-100:])
            print(f"[{flag}] ({row.get('kind')}) {row['url'][:60]} -> {detail}")

    if args.out:
        Path(args.out).parent.mkdir(parents=True, exist_ok=True)
        Path(args.out).write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"\n报告已写入 {args.out}")
    # YouTube 无用例不算失败
    return 0


if __name__ == "__main__":
    main()
