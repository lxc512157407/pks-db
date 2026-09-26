#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""MTR 语料夜巡轮换抽档（2026-09-25 接线，替代 tasks.json mysql_mtr_sweep 固定 5 文件）。

背景：corpus/mysql-mtr-slt-norm 1403 文件，旧任务每夜固定跑同样 5 个文件（0.36% 覆盖，
其余 1398 文件从不进夜巡）。本脚本按"日期索引"每晚轮换抽 25 个文件交给 slt_corpus_runner，
1403 文件约 56 夜全覆盖一轮。

设计：
- 确定性轮换：idx = (epoch_day * 25) % len(files)，同一晚多次运行抽到同一批（幂等）。
- 文件序取 sorted()，名单稳定不受目录项顺序影响。
- 抽档后直接调 cargo test（与旧任务同环境变量语义：语料目录 + SLT_FILES 名单 +
  --test-threads=1），退出码透传（cargo 失败=任务失败，failures 台账接得住）。
- 语句级 ok/error 冒烟口径不变（v1 边界：期望结果不比对）。

用法：py -3 scripts/mtr_nightly_rotation.py            # 默认 25 文件
      py -3 scripts/mtr_nightly_rotation.py --count 50 # 自定义档数
"""

import argparse
import os
import subprocess
import sys
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CORPUS_DIR = os.path.join(REPO, "corpus", "mysql-mtr-slt-norm")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--count", type=int, default=25, help="每夜抽取文件数（默认 25）")
    ap.add_argument("--dry-run", action="store_true", help="只打印名单不跑 cargo")
    args = ap.parse_args()

    if not os.path.isdir(CORPUS_DIR):
        print(f"[mtr-rotation] corpus dir missing: {CORPUS_DIR} -> skip")
        return 0

    files = sorted(f for f in os.listdir(CORPUS_DIR) if f.endswith(".slt"))
    if not files:
        print("[mtr-rotation] no .slt files -> skip")
        return 0

    epoch_day = int(time.time() // 86400)
    start = (epoch_day * args.count) % len(files)
    picked = [files[(start + i) % len(files)] for i in range(min(args.count, len(files)))]

    print(f"[mtr-rotation] night#{epoch_day} {len(picked)}/{len(files)} files (start idx {start}):")
    for name in picked:
        print(f"  - {name}")

    if args.dry_run:
        return 0

    env = os.environ.copy()
    env["SLT_CORPUS_DIR"] = "corpus/mysql-mtr-slt-norm"
    env["SLT_FILES"] = ",".join(picked)
    # Windows py 启动器 subprocess 直呼 cargo（PATH 继承）
    r = subprocess.run(
        ["cargo", "test", "--test", "slt_corpus_runner", "--features", "sql-full",
         "--", "--test-threads=1"],
        cwd=REPO, env=env,
    )
    print(f"[mtr-rotation] cargo exit={r.returncode}")
    return r.returncode


if __name__ == "__main__":
    sys.exit(main())
