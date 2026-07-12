#!/usr/bin/env python3
"""
分析当前测试文件命名问题，生成重命名建议
基于铁律 17 测试命名规范
"""

import os
import re
from pathlib import Path
from collections import defaultdict

# 测试文件目录
TESTS_DIR = Path("tests")

# 命名规则映射
RENAMING_RULES = {
    # coverage_tests -> tests (标准集成测试)
    r"^(.+)_coverage_tests\.rs$": r"\1_tests.rs",

    # cov_tests -> tests (禁止缩写)
    r"^(.+)_cov_tests\.rs$": r"\1_tests.rs",

    # boundary_tests (保持不变)
    # r"^(.+)_boundary_tests\.rs$": r"\1_boundary_tests.rs",

    # invariant_tests (保持不变)
    # r"^(.+)_invariant_tests\.rs$": r"\1_invariant_tests.rs",

    # bug_hunt_* -> 具体的bug验证测试
    r"^(.+)_bug_hunt_tests\.rs$": r"\1_bug_verification_tests.rs",

    # bughunt数字编号 -> 需要手动分析
    r"^bughunt\d+_(.+)\.rs$": None,  # 标记为需要手动处理

    # deep_boundary -> boundary (移除冗余修饰)
    r"^(.+)_deep_boundary_tests\.rs$": r"\1_boundary_tests.rs",

    # helpers_coverage -> helpers (辅助函数测试)
    r"^(.+)_helpers_coverage_tests\.rs$": r"\1_helpers_tests.rs",

    # attack_tests (保持不变)
    # r"^(.+)_attack_tests\.rs$": r"\1_attack_tests.rs",
}

def analyze_test_file(filename):
    """分析单个测试文件名，返回重命名建议"""
    basename = os.path.basename(filename)

    for pattern, replacement in RENAMING_RULES.items():
        match = re.match(pattern, basename)
        if match:
            if replacement is None:
                return "MANUAL", basename, "需要手动分析内容"
            new_name = match.expand(replacement)
            return "AUTO", basename, new_name

    # 检查是否符合规范
    if re.match(r"^[a-z][a-z0-9_]*_tests\.rs$", basename):
        return "OK", basename, "符合标准命名规范"
    elif re.match(r"^[a-z][a-z0-9_]*_(boundary|invariant|attack|concurrency|performance|regression|bug_verification|kat)_tests\.rs$", basename):
        return "OK", basename, "符合特定类型测试规范"
    else:
        return "MANUAL", basename, "需要人工检查"

def main():
    if not TESTS_DIR.exists():
        print(f"错误：测试目录不存在: {TESTS_DIR}")
        return

    # 收集所有测试文件
    test_files = list(TESTS_DIR.glob("*.rs"))

    # 统计
    stats = defaultdict(int)
    auto_renames = []
    manual_checks = []

    for test_file in test_files:
        status, old_name, new_name = analyze_test_file(test_file.name)
        stats[status] += 1

        if status == "AUTO":
            auto_renames.append((old_name, new_name))
        elif status == "MANUAL":
            manual_checks.append((old_name, new_name))

    # 输出报告
    print("=" * 80)
    print("测试文件命名分析报告")
    print("=" * 80)
    print(f"\n总计测试文件: {len(test_files)}")
    print(f"符合规范: {stats['OK']} 个")
    print(f"可自动重命名: {stats['AUTO']} 个")
    print(f"需手动检查: {stats['MANUAL']} 个")

    # 输出自动重命名建议
    if auto_renames:
        print("\n" + "=" * 80)
        print("自动重命名建议 (可执行 git mv)")
        print("=" * 80)
        for old, new in sorted(auto_renames):
            print(f"git mv tests/{old} tests/{new}")

    # 输出需手动检查的文件
    if manual_checks:
        print("\n" + "=" * 80)
        print("需手动检查的文件")
        print("=" * 80)
        for old, reason in sorted(manual_checks):
            print(f"{old:50} # {reason}")

    # 生成重命名脚本
    if auto_renames:
        script_path = Path("scripts/rename-test-files.sh")
        script_path.parent.mkdir(exist_ok=True)

        with open(script_path, "w", encoding="utf-8") as f:
            f.write("#!/usr/bin/env bash\n")
            f.write("# 测试文件重命名脚本 - 基于铁律 17\n")
            f.write("# 执行前请检查重命名是否正确\n")
            f.write("set -euo pipefail\n\n")
            f.write("cd \"$(git rev-parse --show-toplevel)\"\n\n")

            for old, new in sorted(auto_renames):
                f.write(f"git mv tests/{old} tests/{new}\n")

        print(f"\n重命名脚本已生成: {script_path}")
        print("执行前请先检查脚本内容！")

if __name__ == "__main__":
    main()
