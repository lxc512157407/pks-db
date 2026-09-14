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

def run_test(target: TestTarget, verbose: bool = False) -> Dict:
    """运行单个测试，返回结果"""
    print(f"\n{'='*60}")
    print(f"Running: {target.cmd}")
    print(f"{'='*60}")

    start = time.time()
    try:
        result = subprocess.run(
            target.cmd,
            shell=True,
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            timeout=600  # 10 分钟超时
        )
        elapsed = time.time() - start
        success = result.returncode == 0

        if verbose or not success:
            print(f"STDOUT:\n{result.stdout[-2000:]}")
            if result.stderr:
                print(f"STDERR:\n{result.stderr[-2000:]}")

        return {
            "name": target.name,
            "crate": target.crate,
            "success": success,
            "elapsed": elapsed,
            "returncode": result.returncode
        }
    except subprocess.TimeoutExpired:
        return {
            "name": target.name,
            "crate": target.crate,
            "success": False,
            "elapsed": 600,
            "returncode": -1,
            "error": "timeout"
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
        result = run_test(target, args.verbose)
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
