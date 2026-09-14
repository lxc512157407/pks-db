#!/usr/bin/env python3
"""fuzz 覆盖/语料趋势入账（plan41 第 36 轮：深度 2 —— corpus 饱和无信号问题）

双输入源：
  1. fuzz/corpus/<target>/ 目录 —— 文件数与总字节（零成本，每夜可采；corpus 增长率
     即语料探索活性。夜巡 transcript 捕不到 libFuzzer stderr，cov 数字拿不到，
     corpus 体量是每夜唯一免费可采的探索信号）。
  2. benches/reports/fuzz_deep/logs/*.log —— 深跑档 stderr 落盘（fuzz_deep_run.ps1
     产出），解析最后一条 libFuzzer 统计行取 cov/ft/corp 精确数。无深跑日志时
     该字段为 null，不阻断。

输出：benches/reports/fuzz_cov_trend.jsonl 追加模式，每 target 一行：
  {"ts": "...", "rev": "...", "target": "...", "corpus_files": N, "corpus_bytes": N,
   "cov": N|null, "ft": N|null, "corp_runs": N|null, "cov_source": "deep_log"|null}

趋势判读（人工/看板）：
  - corpus_files 连续 N 夜零增长 = 语料饱和信号 → 该 target 的字典/种子投入可停，
    或该 target 探索空间已榨干（对照 cov 平台期）；
  - cov 周级回落 = 回归信号（新代码插入点被 corpus 触达但覆盖率反降）。

用法：
  python scripts/fuzz_cov_trend.py
  python scripts/fuzz_cov_trend.py --out benches/reports/fuzz_cov_trend.jsonl
夜巡接线：tasks.json fuzz 组末尾（纯文件读取秒级，`|| true` 兜底不阻断）。
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

# libFuzzer 统计行样例：
#   #106 NEW    cov: 3352 ft: 8845 corp: 104/3000b lim: 4096 exec/s: 88 rss: 718Mb
#   #2   DONE   cov: 1670 ft: 4021 corp: 278/12k exec/s: 25 rss: 512Mb
LIBFUZZER_STAT = re.compile(
    r"#\d+\s+\S+\s+cov:\s+(?P<cov>\d+)\s+ft:\s+(?P<ft>\d+)\s+corp:\s+"
    r"(?P<corp_n>\d+)/(?P<corp_b>\d+)(?P<unit>[bkm]?)",
    re.IGNORECASE,
)
UNIT_MULT = {"": 1, "b": 1, "k": 1024, "m": 1024**2}


def parse_deep_log(log_path: Path) -> dict | None:
    """取深跑日志中最后一条 libFuzzer 统计行（最新状态）。"""
    try:
        text = log_path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    last = None
    for m in LIBFUZZER_STAT.finditer(text):
        last = m
    if last is None:
        return None
    return {
        "cov": int(last.group("cov")),
        "ft": int(last.group("ft")),
        "corp_runs": int(last.group("corp_n")),
        "corp_bytes": int(last.group("corp_b")) * UNIT_MULT[last.group("unit").lower()],
    }


def corpus_stats(corpus_dir: Path) -> tuple[int, int] | None:
    """corpus 目录 -> (文件数, 总字节)。目录不存在/为空返回 None。"""
    if not corpus_dir.is_dir():
        return None
    files = [p for p in corpus_dir.rglob("*") if p.is_file()]
    if not files:
        return None
    return len(files), sum(p.stat().st_size for p in files)


def git_rev(root: Path) -> str:
    try:
        return (
            subprocess.run(
                ["git", "rev-parse", "--short", "HEAD"],
                cwd=root,
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()
        )
    except (subprocess.CalledProcessError, OSError):
        return "unknown"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--root", default=".", help="仓库根（默认 cwd）")
    ap.add_argument("--out", default="benches/reports/fuzz_cov_trend.jsonl")
    ap.add_argument(
        "--deep-logs", default="benches/reports/fuzz_deep/logs",
        help="深跑 stderr 日志目录（fuzz_deep_run.ps1 产出）",
    )
    args = ap.parse_args()

    root = Path(args.root).resolve()
    corpus_root = root / "fuzz" / "corpus"
    deep_logs = root / args.deep_logs

    if not corpus_root.is_dir():
        print(f"[fuzz-cov-trend] corpus root not found: {corpus_root}", file=sys.stderr)
        return 2

    # 深跑日志按 target 聚合，取各 target 最新一份
    deep_by_target: dict[str, dict] = {}
    if deep_logs.is_dir():
        for log in sorted(deep_logs.glob("*.log")):
            # 命名约定：<target>_<yyyymmdd_HHMMSS>.log（fuzz_deep_run.ps1 落盘）
            target = log.name.rsplit("_", 2)[0]
            stat = parse_deep_log(log)
            if stat:
                deep_by_target[target] = stat  # sorted() 保证后写覆盖 = 最新

    rev = git_rev(root)
    now = datetime.now(timezone.utc).astimezone().isoformat(timespec="seconds")

    out_path = root / args.out
    out_path.parent.mkdir(parents=True, exist_ok=True)

    rows = []
    for corpus_dir in sorted(p for p in corpus_root.iterdir() if p.is_dir()):
        target = corpus_dir.name
        stats = corpus_stats(corpus_dir)
        if stats is None:
            continue
        files, total_bytes = stats
        deep = deep_by_target.get(target)
        rows.append(
            {
                "ts": now,
                "rev": rev,
                "target": target,
                "corpus_files": files,
                "corpus_bytes": total_bytes,
                "cov": deep["cov"] if deep else None,
                "ft": deep["ft"] if deep else None,
                "corp_runs": deep["corp_runs"] if deep else None,
                "cov_source": "deep_log" if deep else None,
            }
        )

    if not rows:
        print("[fuzz-cov-trend] no corpus dirs sampled, nothing written", file=sys.stderr)
        return 2

    with out_path.open("a", encoding="utf-8") as f:
        for row in rows:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")

    with_cov = sum(1 for r in rows if r["cov"] is not None)
    print(
        f"[fuzz-cov-trend] {len(rows)} targets appended -> {out_path} "
        f"(cov sampled for {with_cov} via deep logs)"
    )
    # 趋势预览：最新快照里 corpus 最大的 5 个
    for r in sorted(rows, key=lambda x: -x["corpus_bytes"])[:5]:
        cov = f" cov={r['cov']}" if r["cov"] is not None else ""
        print(f"  {r['target']}: files={r['corpus_files']} bytes={r['corpus_bytes']}{cov}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
