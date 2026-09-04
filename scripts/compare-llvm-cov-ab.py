#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""A/B 覆盖率差分（plan41 #10 执行覆盖率增量量化，2026-09-04）。

对比 cargo llvm-cov --json 两份报告：
  A = 基线（llm_sql_gen_poc simulated 100 条模板变体）
  B = 语料全量（LLM 9613 条去重语料 reuse 模式）
输出：全局行覆盖差、按 crate 聚合差、top-N 增量文件。

用法:
  python scripts/compare-llvm-cov-ab.py cov_A.json cov_B.json [--top 25]
"""
import argparse
import json
import sys
from pathlib import Path

for _s in (sys.stdout, sys.stderr):
    try:
        _s.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass


def load_files(path: str) -> tuple[dict[str, tuple[int, int]], dict[str, float]]:
    """→ ({filename: (covered, count)}, totals_lines_percent)"""
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    files = {}
    for entry in data.get("data", []):
        for fd in entry.get("files", []):
            name = fd.get("filename", "?").replace("\\", "/")
            lines = (fd.get("summary") or {}).get("lines") or {}
            files[name] = (int(lines.get("covered", 0)), int(lines.get("count", 0)))
    totals = {}
    for entry in data.get("data", []):
        t = (entry.get("totals") or {}).get("lines") or {}
        totals = t  # 单 test-run 只有一份 data
    return files, float(totals.get("percent", 0.0) or 0.0)


def crate_of(name: str) -> str:
    # 归一到仓根：llvm-cov export 的 filename 是绝对路径（F:/datachain/pks-db/...），
    # 先截断到 pks-db/ 之后再分类。
    i = name.find("/pks-db/")
    if i >= 0:
        name = name[i + len("/pks-db/"):]
    parts = name.split("/")
    if len(parts) >= 3 and parts[0] == "crates":
        return parts[1]
    if parts[0] == "tests":
        return "tests"
    if parts[0] == "benches":
        return "benches"
    return "(root)"


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("a")
    ap.add_argument("b")
    ap.add_argument("--top", type=int, default=25)
    args = ap.parse_args()

    fa, pa = load_files(args.a)
    fb, pb = load_files(args.b)

    print(f"A: {args.a}  全局行覆盖 {pa:.2f}%  文件数 {len(fa)}")
    print(f"B: {args.b}  全局行覆盖 {pb:.2f}%  文件数 {len(fb)}")
    print(f"全局行覆盖增量: {pb - pa:+.2f} pct\n")

    names = set(fa) | set(fb)
    per_file_delta = []   # (delta_covered, name, ca, cb)
    crate_cov, crate_cnt = {}, {}
    for n in names:
        ca, wa = fa.get(n, (0, 0))
        cb, wb = fb.get(n, (0, 0))
        d = cb - ca
        per_file_delta.append((d, n, ca, cb))
        c = crate_of(n)
        cc, cw = crate_cov.get(c, (0, 0))
        crate_cov[c] = (cc + d, cw + max(wa, wb))

    total_delta = sum(d for d, *_ in per_file_delta)
    print(f"总 covered 行数增量: {total_delta:+d} 行（A→B 新覆盖行合计）\n")

    print("== 按 crate 聚合增量（covered 行数差） ==")
    for c, (d, w) in sorted(crate_cov.items(), key=lambda kv: -kv[1][0]):
        if w == 0:
            continue
        print(f"  {c:<24} {d:+7d} 行  (denominator {w})")

    gains = sorted([x for x in per_file_delta if x[0] > 0], reverse=True)
    print(f"\n== Top {args.top} 增量文件 ==")
    for d, n, ca, cb in gains[: args.top]:
        print(f"  {d:+6d} 行  {n}  ({ca} → {cb})")

    lost = sorted([x for x in per_file_delta if x[0] < 0])
    if lost:
        print(f"\n== 负增量文件（{len(lost)} 个，应≈0，非 0 则 A/B 语义漂移需排查） ==")
        for d, n, ca, cb in lost[:10]:
            print(f"  {d:+6d} 行  {n}  ({ca} → {cb})")


if __name__ == "__main__":
    main()
