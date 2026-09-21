#!/usr/bin/env python3
"""MTR 语料元命令密度统计（plan55 Phase 2 前置门，2026-09-20）。

作用：扫描 MySQL/TiDB MTR 原始 .test 语料，统计每文件元命令密度
（MTR 控制流指令行 / 非空非注释总行数），按 plan55 支柱二密度门
（≤10% 密度子集）输出可转换文件清单 + 密度分布报告。

用法：
  python scripts/mtr_density_scan.py <corpus_root> [--max-density 0.10] [--json out.json]

输出：
  - 全量文件密度分布（分位数/直方图）
  - ≤ 密度门的子集清单（相对路径 + 密度 + 行数），按密度升序
  - JSON 台账（供 mysql_mtr_to_slt.py 子集转换消费）
"""

import argparse
import json
import os
import sys
from pathlib import Path

# MySQL MTR 指令关键字（mysql-test-run.pl 识别的控制流/基础设施指令；
# 出现在行首（允许前导空白）即计为元命令行）。SQL 语句不会以这些词开头。
MTR_DIRECTIVES = {
    # 变量与控制流
    "let", "while", "end", "if", "then", "else", "elsif",
    # 连接管理
    "connection", "connect", "disconnect", "reap",
    # 输出控制
    "echo", "enable_query_log", "disable_query_log",
    "enable_result_log", "disable_result_log",
    "enable_warnings", "disable_warnings",
    "enable_info", "disable_info",
    # 同步与等待
    "send", "sleep", "wait_for_slave_to_stop", "sync_slave_with_master",
    "save_master_pos", "sync_with_master",
    # 文件系统
    "file_exists", "remove_file", "copy_file", "chmod", "mkdir", "rmdir",
    "write_file", "append_file", "cat_file", "diff", "perl", "python",
    # 执行控制
    "exec", "query", "exit", "skip", "abort", "die", "error", "replace",
    "source", "inc", "dec",
}

# end while / endif 等复合形态由首个词命中（end while → end）
#
# 裸形态（无 -- 前缀）只识别确定性的 MTR 指令词；以下词**不进裸形态集合**
# （2026-09-20 tidb-mtr 实测误报源复核）：
# - replace：裸 `REPLACE INTO ...` 是 MySQL upsert SQL，MTR 指令只有 `--replace` 形态
# - then/else/end：CASE WHEN 表达式续行（`then 1`/`else 0`），MTR 块闭合极少独立成行
# - query：英文注释文本行（tpch.test），MTR 指令只有 `--query` 形态
BARE_DIRECTIVES = MTR_DIRECTIVES - {"replace", "then", "else", "end", "query"}


def classify_line(line: str):
    """返回 ('meta', word) / ('comment', None) / ('blank', None) / ('sql', None)。"""
    t = line.strip()
    if not t:
        return ("blank", None)
    if t.startswith("#"):
        return ("comment", None)
    if t.startswith("--"):
        # MTR 指令的标准形态是 `--directive` 或 `-- directive`
        body = t[2:].lstrip()
        word = body.split(None, 1)[0].lower() if body else ""
        if word in MTR_DIRECTIVES:
            return ("meta", word)
        return ("sql", None)  # `--注释`之外的 --xxx 按普通内容处理
    first = t.split(None, 1)[0].lower() if t else ""
    if first in BARE_DIRECTIVES:
        return ("meta", first)
    return ("sql", None)


def scan_file(path: Path):
    total = 0        # 非空非注释行
    meta = 0         # 元命令行
    directives = {}  # 指令词频
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            for line in f:
                kind, word = classify_line(line)
                if kind == "blank" or kind == "comment":
                    continue
                total += 1
                if kind == "meta":
                    meta += 1
                    directives[word] = directives.get(word, 0) + 1
    except OSError:
        return None
    density = (meta / total) if total else 0.0
    return {"lines": total, "meta": meta, "density": round(density, 4),
            "directives": directives}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("root", help="MTR 语料根（如 pks-corpus/external/tidb-mtr/mysql-test/t）")
    ap.add_argument("--max-density", type=float, default=0.10)
    ap.add_argument("--json", dest="json_out", default=None)
    args = ap.parse_args()

    root = Path(args.root)
    if not root.is_dir():
        print(f"语料根不存在: {root}", file=sys.stderr)
        sys.exit(1)

    results = []
    for dirpath, _dirs, files in os.walk(root):
        for fn in files:
            if not fn.endswith(".test"):
                continue
            p = Path(dirpath) / fn
            st = scan_file(p)
            if st is None or st["lines"] == 0:
                continue
            rel = p.relative_to(root).as_posix()
            results.append({"file": rel, **st})

    results.sort(key=lambda r: r["density"])
    subset = [r for r in results if r["density"] <= args.max_density]

    # 密度分布
    import statistics
    dens = [r["density"] for r in results]
    print(f"=== MTR 密度扫描: {root} ===")
    print(f"文件总数: {len(results)}")
    if dens:
        print(f"密度分位: p10={statistics.quantiles(dens, n=10)[0]:.3f} "
              f"p50={statistics.median(dens):.3f} "
              f"p90={statistics.quantiles(dens, n=10)[8]:.3f} "
              f"max={max(dens):.3f}")
    print(f"密度门 ≤{args.max_density:.0%}: {len(subset)} 文件 "
          f"({len(subset)/len(results)*100:.1f}%)，合计 {sum(r['lines'] for r in subset)} 行")

    # 子集 top 指令词频
    from collections import Counter
    c = Counter()
    for r in subset:
        for k, v in r["directives"].items():
            c[k] += v
    print("子集 top 指令:", c.most_common(10))

    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as f:
            json.dump({"root": str(root), "max_density": args.max_density,
                       "total_files": len(results), "subset": subset}, f,
                      ensure_ascii=False, indent=1)
        print(f"JSON 台账: {args.json_out}")


if __name__ == "__main__":
    main()
