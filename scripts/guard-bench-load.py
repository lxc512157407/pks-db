#!/usr/bin/env python3
"""
bench 启动前负载守卫（2026-09-12 增设，防测量污染复发）

背景：2026-09-11 夜巡 fuzz/proptest 与 tpch bench 并发，SF=0.5 回归门 11 红
（后甄别 7 个为测量污染非真回归）。本脚本在起 bench 前检查机器上是否有
编译/测试负载，有则拒跑——bench 要测的是数据库性能，不是争抢调度。

用法:
  python scripts/guard-bench-load.py                # 检测，干净 exit 0
  python scripts/guard-bench-load.py --verbose      # 打印所有匹配进程
  python scripts/guard-bench-load.py --allow-fuzz   # 容忍 cargo-fuzz（仅当确知

排除模式（--exclude NAME 可多次）:
  按 NAME 子串匹配排除自身以外的进程（例如嵌套调用时排除自己）。

退出码: 0 = 干净可跑, 1 = 有负载拒跑, 2 = 参数错误
"""

import argparse
import subprocess
import sys

# 守卫目标：编译器 / 测试runner / bench 本体（重建索引的旧实例也会污染测量）
WATCH_PATTERNS = ("cargo", "rustc", "cargo-fuzz", "tpch_bench", "benchmark",
                  "nextest", "pytest", "cargo-nextest", "miri")

# PowerShell 查询（比 tasklist 稳：能拿 pid + name，无截断）
PS_CMD = (
    "Get-CimInstance Win32_Process | "
    "Where-Object { $_.Name -match '\\.(exe)$' } | "
    "Select-Object ProcessId, Name | "
    "ConvertTo-Json -Compress"
)


def list_processes() -> list[tuple[int, str]]:
    try:
        out = subprocess.run(
            ["powershell", "-NoProfile", "-Command", PS_CMD],
            capture_output=True, text=True, timeout=30,
        )
        if out.returncode != 0:
            print(f"❌ 进程查询失败: {out.stderr.strip()[:200]}")
            sys.exit(2)
        import json
        raw = json.loads(out.stdout) if out.stdout.strip() else []
        # 单进程时 ConvertTo-Json 返回 dict 而非 list
        if isinstance(raw, dict):
            raw = [raw]
        return [(int(p["ProcessId"]), str(p["Name"])) for p in raw]
    except subprocess.TimeoutExpired:
        print("❌ 进程查询超时（30s）——机器可能在高负载，拒跑")
        sys.exit(1)
    except Exception as e:
        print(f"❌ 进程查询异常: {e}")
        sys.exit(2)


def main() -> None:
    ap = argparse.ArgumentParser(description="bench 启动前负载守卫")
    ap.add_argument("--verbose", action="store_true", help="打印所有匹配进程")
    ap.add_argument("--exclude", action="append", default=[],
                    help="排除匹配子串（可多次）")
    args = ap.parse_args()

    # 修正 stdout 编码（GBK 控制台打印 ❌ 会炸，与 check-tpch-perf-regression.py 同坑）
    for _s in (sys.stdout, sys.stderr):
        try:
            _s.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass

    procs = list_processes()
    my_pid = -1
    try:
        my_pid = subprocess.run(
            ["powershell", "-NoProfile", "-Command", "$PID"],
            capture_output=True, text=True, timeout=10,
        ).stdout.strip()
    except Exception:
        pass

    hits: list[tuple[int, str]] = []
    for pid, name in procs:
        if str(pid) == my_pid:
            continue
        base = name.lower().removesuffix(".exe")
        if not any(w in base for w in WATCH_PATTERNS):
            continue
        if any(ex.lower() in base for ex in args.exclude):
            continue
        hits.append((pid, name))

    if hits:
        print(f"⛔ 负载守卫拒跑：检测到 {len(hits)} 个编译/测试/bench 进程")
        for pid, name in hits[:10]:
            print(f"   pid={pid}  {name}")
        print("   （bench 与编译/测试并发 = 测量污染；等对方跑完或换窗口）")
        sys.exit(1)

    if args.verbose:
        print(f"✅ 负载守卫通过：无编译/测试进程（共扫 {len(procs)} 进程）")
    sys.exit(0)


if __name__ == "__main__":
    main()
