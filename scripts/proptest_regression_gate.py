#!/usr/bin/env python3
"""
Proptest Regression Gate - 统一回归门

扫描所有 .proptest-regressions 文件，对应跑其测试二进制，确保历史失败种子全部被重放验证。

用法:
    python scripts/proptest_regression_gate.py [--subset N] [--continue-on-fail]

    --subset N        只跑前 N 个测试（冒烟用）
    --continue-on-fail 失败后继续跑剩余测试（默认遇错即停）
"""

import os
import sys
import subprocess
import argparse
import json
from pathlib import Path
from dataclasses import dataclass
from typing import List, Dict

# 🔴 GBK 控制台打印崩溃修复（2026-10-12，夜巡 03:34 实锤）：print 输出 ❌/✅ 等
# 字符时 Python 在 Windows 默认 GBK stdout 下 UnicodeEncodeError——gate 在失败
# 汇总段崩溃，failures.txt 落表中断（与 install-pre-commit GBK 事故同族）。
# stdout/stderr 统一重包为 UTF-8（errors=replace 容忍残余杂字节）。
if sys.stdout.encoding and sys.stdout.encoding.lower() not in ("utf-8", "utf8"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).parent.parent
TESTS_DIR = REPO_ROOT / "tests"
CRATES_DIR = REPO_ROOT / "crates"


@dataclass
class TestTarget:
    name: str
    crate: str = ""  # 空 = tests/ 目录
    cmd: str = ""


def find_proptest_seeds() -> List[TestTarget]:
    """扫描所有 .proptest-regressions 文件，生成测试目标列表。

    孤儿种子目录（对应测试文件已删除/改名，目录残留）跳过并 WARN，
    不算失败——2026-09-11 首夜实跑教训：bitcask_binary_boundary_tests 等
    15 个孤儿目录让 cargo test 报 "no test target named" → gate 假阳性 exit 1。
    """
    targets = []

    # 1. tests/ 目录下的
    if TESTS_DIR.exists():
        for seed_file in TESTS_DIR.glob("*.proptest-regressions"):
            name = seed_file.stem  # 去掉 .proptest-regressions 后缀
            if not _test_source_exists(name, TESTS_DIR / f"{name}.rs"):
                continue
            targets.append(TestTarget(
                name=name,
                cmd=f"cargo test --test {name} -- --test-threads=2"
            ))

    # 2. crates/*/tests/ 目录下的
    if CRATES_DIR.exists():
        for crate_dir in CRATES_DIR.iterdir():
            if not crate_dir.is_dir() or not crate_dir.name.startswith("pks-"):
                continue
            tests_subdir = crate_dir / "tests"
            if tests_subdir.exists():
                for seed_file in tests_subdir.glob("*.proptest-regressions"):
                    name = seed_file.stem
                    crate = crate_dir.name
                    if not _test_source_exists(name, tests_subdir / f"{name}.rs"):
                        continue
                    targets.append(TestTarget(
                        name=name,
                        crate=crate,
                        cmd=f"cargo test -p {crate} --test {name} -- --test-threads=2"
                    ))

    # 排序（同名 crate 的排前面方便观察）
    targets.sort(key=lambda t: (t.crate, t.name))
    return targets


def _test_source_exists(name: str, direct_path: Path) -> bool:
    """测试源文件存在性：tests/{name}.rs 直查 + tests/ 子目录一层兜底。"""
    if direct_path.exists():
        return True
    parent = direct_path.parent
    if parent.exists():
        for sub in parent.iterdir():
            if sub.is_dir() and (sub / f"{direct_path.name}").exists():
                print(f"  [info] {name}: 源文件在子目录 {sub.name}/（自动发现）")
                return True
    print(f"  [WARN] 跳过孤儿种子目录: {name}（无对应测试源文件，历史残留）")
    return False


def count_seed_lines(seed_file: Path) -> int:
    """统计种子文件行数（>0 表示曾经有失败）"""
    try:
        return sum(1 for _ in open(seed_file, encoding="utf-8") if _.strip())
    except Exception:
        return 0


import time

def run_test(target: TestTarget, verbose: bool = False, timeout: int = 3600) -> Dict:
    """运行单个测试，返回结果"""
    print(f"\n{'='*60}")
    print(f"Running: {target.cmd}")
    print(f"{'='*60}")

    start = time.time()
    try:
        # FIX 2026-09-19a: shell=True 下超时 kill 只能杀 cmd.exe，孙进程（cargo/测试二进制）
        # 存活并占住 stdout 管道，communicate 阻塞到孙进程自然退出——09-19 实锤：bitcask_delete
        # 超时后测试二进制独跑 4h50m 才放管道。改 Popen + taskkill /F /T 杀全树后收管道。
        # FIX 2026-09-19b: text=True 默认 strict 解码，测试输出含非 UTF-8 字节（GBK 字符）时
        # reader 线程抛 UnicodeDecodeError 传回主线程直接崩 gate——09-19 实锤：死在 [2/42]，
        # failures.txt 未写（mtime 停在 09-15）。errors='replace' 容忍杂字节。
        proc = subprocess.Popen(
            target.cmd,
            shell=True,
            cwd=REPO_ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        try:
            stdout, stderr = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            subprocess.run(f"taskkill /F /T /PID {proc.pid}", capture_output=True)
            stdout, stderr = proc.communicate()
            return {
                "name": target.name,
                "crate": target.crate,
                "success": False,
                "elapsed": time.time() - start,
                "returncode": -1,
                "error": "timeout"
            }
        elapsed = time.time() - start
        success = proc.returncode == 0

        if verbose or not success:
            print(f"STDOUT:\n{stdout[-2000:]}")
            if stderr:
                print(f"STDERR:\n{stderr[-2000:]}")

        return {
            "name": target.name,
            "crate": target.crate,
            "success": success,
            "elapsed": elapsed,
            "returncode": proc.returncode
        }
    except Exception as e:
        return {
            "name": target.name,
            "crate": target.crate,
            "success": False,
            "elapsed": 0,
            "returncode": -1,
            "error": str(e)
        }


def main():
    parser = argparse.ArgumentParser(description="Proptest Regression Gate")
    parser.add_argument("--subset", type=int, default=0, help="只跑前 N 个测试（0=全部）")
    parser.add_argument("--continue-on-fail", action="store_true", help="失败后继续跑剩余测试")
    parser.add_argument("--verbose", "-v", action="store_true", help="打印所有输出")
    parser.add_argument("--min-seeds", type=int, default=1, help="最少种子数门槛（0=跑全部，即使从未失败过）")
    # FIX 2026-09-19c: 原硬编码 600s 在高负载下假阳性（IO 重型 seed 重放单目标可跑 1-5 小时，
    # 09-19 夜 28 目标全超时刷 failures）。默认提到 3600s 并留 CLI 覆盖口。
    parser.add_argument("--timeout", type=int, default=3600, help="单目标超时秒数（默认 3600）")
    args = parser.parse_args()

    print(f"Scanning for proptest regression seeds...")
    targets = find_proptest_seeds()
    print(f"Found {len(targets)} test targets with .proptest-regressions files")

    # 过滤：只跑种子数 >= min_seeds 的（默认只跑曾经失败的）
    if args.min_seeds > 0:
        filtered = []
        for t in targets:
            if t.crate:
                seed_file = CRATES_DIR / t.crate / "tests" / f"{t.name}.proptest-regressions"
            else:
                seed_file = TESTS_DIR / f"{t.name}.proptest-regressions"
            seeds = count_seed_lines(seed_file)
            if seeds >= args.min_seeds:
                filtered.append(t)
        print(f"Filtered to {len(filtered)} targets with >= {args.min_seeds} seeds")
        targets = filtered

    if args.subset > 0:
        targets = targets[:args.subset]
        print(f"Running subset: {len(targets)} targets")

    # 运行
    results = []
    failed = []
    for i, target in enumerate(targets, 1):
        print(f"\n[{i}/{len(targets)}] {target.name}" + (f" ({target.crate})" if target.crate else ""))
        result = run_test(target, args.verbose, args.timeout)
        results.append(result)

        if not result["success"]:
            failed.append(target.name)
            print(f"❌ FAILED: {target.name}")
            if not args.continue_on_fail:
                print("Stopping on first failure (use --continue-on-fail to override)")
                break

    # 汇总
    print(f"\n{'='*60}")
    print("SUMMARY")
    print(f"{'='*60}")
    total = len(results)
    passed = sum(1 for r in results if r["success"])
    print(f"Total: {total}")
    print(f"Passed: {passed}")
    print(f"Failed: {total - passed}")

    # 失败清单每次运行覆盖写（含空态清空）——旧清单残留会让上次失败冒名本次 exit 1
    # FIX 2026-09-19d: 清单内容原样保留 target.name（无下游消费者，grep 已核），但 exit 前
    # 强制 print 一次汇总——09-19 教训：进程半路崩（UnicodeDecodeError）时清单根本没写，
    # 旧文件冒名当日结果。现在无论正常/异常路径，跑过几个目标一目了然。
    fail_file = REPO_ROOT / "target" / "proptest_regression_failures.txt"
    fail_file.parent.mkdir(parents=True, exist_ok=True)
    fail_file.write_text("\n".join(failed))

    if failed:
        print(f"\nFailed tests: {', '.join(failed)}")
        print(f"Failure list saved to: {fail_file}")
        sys.exit(1)
    else:
        print("\n✅ All proptest regression seeds passed!")
        sys.exit(0)


if __name__ == "__main__":
    main()
