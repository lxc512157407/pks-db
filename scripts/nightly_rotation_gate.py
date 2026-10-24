#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""夜巡轮换门（2026-09-26 接线）：把"一次性战役后断供"的资产收编为周期防线。

四 suite（benches/tasks.json rotation 组，每任务一个 suite；均为日期索引确定性轮换，
同晚多次运行抽到同批，幂等）：

  crates      crates/<crate>/tests/*.rs 中 68 个无任何自动执行线的集成测试文件
              （CI all-targets 只作用根包 pks-db——ci.yml 注释自认；workspace-tests
              只跑 --lib；夜巡只点名 26 个）。每夜抽 8 个 `cargo test -p <crate>
              --test <name>`，约 9 夜全覆盖一轮。编译失败（缺 feature 门）分类为
              compile-skip 只出账不计败——注意编译回归也会落此类，清单需人工周期
              复核；测试失败 = 真信号，任务非零退出进 failures 台账。
  sqlite-slt  sqlite-slt 黄金曲库 622 文件（夜巡门禁 DEFAULT_SMOKE 只盖 7 个≈1.1%
              ），每夜轮换 15 个，约 42 夜一轮。容错出账模式（不带 SLT_GATE_*，
              mismatch 只进台账不阻断——与一次性搬运期同口径）。
  pg-regress  corpus/pg-regress-slt 210 文件（夜巡固定 14 个），每夜 10 个，21 夜
              一轮。布尔口径 tf（与在役 pg_regress_sweep 任务一致）。
  tidb        ../pks-corpus/external/{tidb-mtr,tidb-sparse} 522+261 个 .test（一次性
              搬运后无周期回跑），按奇偶日交替取一路、每夜 15 个。tidb-mtr 约 53 个
              有效夜≈106 日历夜一轮——深 backlog 语料，慢轮换是明知的取舍。

已接线集合（crates suite 的豁免名单）运行时从 benches/tasks.json + .github/workflows/
*.yml 的 `--test <name>` 现算——新接线自动退出轮换，不靠手工同步（防"台账说有实际
没有"同型漂移）。

用法：py -3 scripts/nightly_rotation_gate.py --suite crates|sqlite-slt|pg-regress|tidb
      可选 --count N 覆盖每夜抽档数 / --dry-run 只打印名单
"""

import argparse
import os
import re
import subprocess
import sys
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EPOCH_DAY = int(time.time() // 86400)

# 每 suite 默认抽档数 / 单 cargo 超时秒
CRATES_PER_NIGHT = 8
CRATES_TIMEOUT = 1500
SLT_PER_NIGHT = {"sqlite-slt": 15, "pg-regress": 10, "tidb": 15, "mysql-suite": 15,
                 "pgvector": 3, "repro": 5}
SLT_TIMEOUT = 3600


def wired_test_names():
    """收集夜巡 + CI 全部 `--test <name>` 作为已接线集合（现算，接线变更自动跟随）。"""
    names = set()
    pat = re.compile(r"--test[=\s]+([A-Za-z0-9_\-]+)")
    files = [os.path.join(REPO, "benches", "tasks.json")]
    wf = os.path.join(REPO, ".github", "workflows")
    if os.path.isdir(wf):
        files += [os.path.join(wf, f) for f in os.listdir(wf)
                  if f.endswith((".yml", ".yaml"))]
    for fp in files:
        try:
            with open(fp, "r", encoding="utf-8", errors="replace") as fh:
                names.update(pat.findall(fh.read()))
        except OSError:
            pass
    return names


def pick_rotation(items, count):
    """日期索引确定性轮换抽档（与 mtr_nightly_rotation.py 同算法）。"""
    start = (EPOCH_DAY * count) % len(items)
    return [items[(start + i) % len(items)] for i in range(min(count, len(items)))]


def suite_crates(count, dry):
    wired = wired_test_names()
    pairs = []
    crates_dir = os.path.join(REPO, "crates")
    for crate in sorted(os.listdir(crates_dir)):
        tdir = os.path.join(crates_dir, crate, "tests")
        if not os.path.isdir(tdir):
            continue
        for f in sorted(os.listdir(tdir)):
            if f.endswith(".rs") and f[:-3] not in wired:
                pairs.append((crate, f[:-3]))
    if not pairs:
        print("[rotation:crates] no unwired crate test files -> nothing to do")
        return 0
    picked = pick_rotation(pairs, count)
    print(f"[rotation:crates] night#{EPOCH_DAY} {len(picked)}/{len(pairs)} unwired files:")
    for crate, name in picked:
        print(f"  - {crate} :: {name}")
    if dry:
        return 0

    os.environ.setdefault("CARGO_BUILD_JOBS", "4")
    fails, skips = [], []
    for crate, name in picked:
        cmd = ["cargo", "test", "-p", crate, "--test", name, "--", "--test-threads=2"]
        print(f"=== {crate}::{name} start: {time.strftime('%H:%M:%S')}")
        try:
            r = subprocess.run(cmd, cwd=REPO, capture_output=True, text=True,
                               encoding="utf-8", errors="replace",
                               timeout=CRATES_TIMEOUT)
            rc, out = r.returncode, (r.stdout or "") + (r.stderr or "")
        except subprocess.TimeoutExpired:
            rc, out = None, "TIMEOUT"
        if rc == 0:
            print(f"=== {crate}::{name} OK")
            continue
        if rc is None:
            fails.append((crate, name, "timeout"))
            print(f"=== {crate}::{name} TIMEOUT (> {CRATES_TIMEOUT}s) -> FAIL")
            continue
        # 编译类失败（缺 feature 门）分类 compile-skip：出账不计败。
        # 注意：编译回归也会落此类——compile-skip 清单需人工周期复核。
        if "error: could not compile" in out or "requires the features" in out:
            skips.append((crate, name))
            tail = [l for l in out.splitlines() if "error" in l.lower()][:3]
            print(f"=== {crate}::{name} COMPILE-SKIP (needs features?) rc={rc}")
            for l in tail:
                print(f"    {l.strip()[:160]}")
        else:
            fails.append((crate, name, f"rc={rc}"))
            print(f"=== {crate}::{name} FAIL rc={rc}")
            for l in out.splitlines()[-15:]:
                print(f"    {l[:200]}")
    print(f"[rotation:crates] done: {len(picked)-len(fails)-len(skips)} ok, "
          f"{len(skips)} compile-skip, {len(fails)} fail")
    return 1 if fails else 0


def list_corpus(root, ext):
    out = []
    for dirpath, _dirs, files in os.walk(root):
        for f in files:
            if f.endswith(ext):
                rel = os.path.relpath(os.path.join(dirpath, f), root)
                out.append(rel.replace("\\", "/"))
    return sorted(out)


def suite_slt(which, count, dry):
    roots = {
        "sqlite-slt": [("../pks-corpus/external/sqlite-slt", ".test", {})],
        "pg-regress": [("corpus/pg-regress-slt", ".slt",
                        {"SLT_BOOL_STYLE": "tf",
                         # plan70（2026-10-24）：pg_regress 标准环境硬编码
                         # PST8PDT（语料 expected 的缩写/asctime 由此而来，
                         # horology 41 条实锚）——跑批对齐 PG harness 的
                         # PGTZ 惯例，非引擎改动。
                         "PKS_TIMEZONE": "PST8PDT"})],
        # tidb 双路按奇偶日交替（单次只调一路 runner——双路连跑会互相覆盖
        # slt-ledger-latest.json，census 产物只剩后一路）。
        # ⚠️ 必须用仓内转换产物（corpus/tidb-mtr-*-slt-norm），不是外部原始 .test
        # （MySQL 方言，runner 解析不了——2026-09-26 初版指错源实锤修正）。
        "tidb": [
            ("corpus/tidb-mtr-slt-norm", ".slt", {}),
            ("corpus/tidb-mtr-subdir-slt-norm", ".slt", {}),
        ],
        # mysql 作用域外三套件收编（2026-09-26 转换 1739 文件：innodb 709/
        # engines_funcs 291/sys_vars 739），按日模 3 轮换一路
        "mysql-suite": [
            ("corpus/mysql-suite-innodb-norm", ".slt", {}),
            ("corpus/mysql-suite-engines_funcs-norm", ".slt", {}),
            ("corpus/mysql-suite-sys_vars-norm", ".slt", {}),
        ],
        # pgvector-test 收编（2026-09-26）：14 文件 541 语句（含 226 条 error
        # 期望——error 面即其正确性价值）+ 361 queries。转换器第三参
        # expected 目录（sql/expected 分离布局）。
        "pgvector": [("corpus/pgvector-slt", ".slt", {})],
        # corpus/repro：历史 bisect 复现语料 106 个，一次性资产转周期回归
        # （B 档接线：无固定线=静默资产，挂轮换即归属）
        "repro": [("corpus/repro", ".slt", {})],
    }[which]
    if which in ("tidb", "mysql-suite"):
        roots = [roots[EPOCH_DAY % len(roots)]]

    rel_root, ext, extra_env = roots[0]
    abs_root = os.path.normpath(os.path.join(REPO, rel_root))
    if not os.path.isdir(abs_root):
        print(f"[rotation:{which}] corpus dir missing: {abs_root} -> skip")
        return 0
    files = list_corpus(abs_root, ext)
    if not files:
        print(f"[rotation:{which}] no {ext} files under {abs_root} -> skip")
        return 0
    picked = pick_rotation(files, count)
    print(f"[rotation:{which}] night#{EPOCH_DAY} root={rel_root} "
          f"{len(picked)}/{len(files)} files:")
    for f in picked:
        print(f"  - {f}")
    if dry:
        return 0

    env = os.environ.copy()
    env["SLT_CORPUS_DIR"] = rel_root
    env["SLT_FILES"] = ",".join(picked)
    # plan68 教训（2026-10-24）：轮换台账落默认 target/slt-ledger 会被单文件
    # 定向跑批（如 SLT_FILES="json.slt,jsonb.slt" 水位跑）覆盖——夜巡账本按
    # 套件分目录，与定向跑批互不可覆写。调用方显式传 SLT_LEDGER_DIR 则尊重。
    if "SLT_LEDGER_DIR" not in env:
        env["SLT_LEDGER_DIR"] = f"target/slt-ledger-rotation-{which}"
    env.update(extra_env)
    cmd = ["cargo", "test", "--test", "slt_corpus_runner", "--features", "sql-full",
           "--", "--test-threads=1"]
    try:
        r = subprocess.run(cmd, cwd=REPO, env=env, timeout=SLT_TIMEOUT)
        rc = r.returncode
    except subprocess.TimeoutExpired:
        rc = None
        print(f"[rotation:{which}] TIMEOUT > {SLT_TIMEOUT}s（批次过大时调低 --count）")
    print(f"[rotation:{which}] cargo exit={rc}")
    return rc if rc is not None else 1


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--suite", required=True,
                    choices=["crates", "sqlite-slt", "pg-regress", "tidb", "mysql-suite",
                             "pgvector", "repro"])
    ap.add_argument("--count", type=int, default=0, help="覆盖每夜抽档数（冒烟用）")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()

    if args.suite == "crates":
        sys.exit(suite_crates(args.count or CRATES_PER_NIGHT, args.dry_run))
    sys.exit(suite_slt(args.suite, args.count or SLT_PER_NIGHT[args.suite], args.dry_run))


if __name__ == "__main__":
    main()
