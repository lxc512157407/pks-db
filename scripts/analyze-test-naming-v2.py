#!/usr/bin/env python3
"""
分析当前测试文件命名问题，生成重命名建议 - 改进版
处理目标文件已存在的冲突情况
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

    # deep_boundary -> boundary (移除冗余修饰)
    r"^(.+)_deep_boundary_tests\.rs$": r"\1_boundary_tests.rs",

    # helpers_coverage -> helpers (辅助函数测试)
    r"^(.+)_helpers_coverage_tests\.rs$": r"\1_helpers_tests.rs",

    # attack_tests (保持不变)
    # r"^(.+)_attack_tests\.rs$": r"\1_attack_tests.rs",
}

def check_file_content_similarity(file1_path, file2_path):
    """简单检查两个文件是否内容相似（通过行数和大小）"""
    if not file1_path.exists() or not file2_path.exists():
        return False

    size1 = file1_path.stat().st_size
    size2 = file2_path.stat().st_size

    # 如果大小差异小于5%，认为可能是重复
    return abs(size1 - size2) / max(size1, size2) < 0.05

def analyze_test_file(filename, existing_files):
    """分析单个测试文件名，返回重命名建议"""
    basename = os.path.basename(filename)

    for pattern, replacement in RENAMING_RULES.items():
        match = re.match(pattern, basename)
        if match:
            if replacement is None:
                return "MANUAL", basename, "需要手动分析内容"

            new_name = match.expand(replacement)

            # 检查目标文件是否已存在
            if new_name in existing_files:
                # 检查是否内容相似
                old_path = TESTS_DIR / basename
                new_path = TESTS_DIR / new_name

                if check_file_content_similarity(old_path, new_path):
                    return "DUPLICATE", basename, f"与 {new_name} 内容相似，可能需要合并"
                else:
                    return "CONFLICT", basename, f"目标文件 {new_name} 已存在但内容不同"
            else:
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
    existing_filenames = {f.name for f in test_files}

    # 统计
    stats = defaultdict(int)
    auto_renames = []
    conflicts = []
    duplicates = []
    manual_checks = []

    for test_file in test_files:
        status, old_name, new_name = analyze_test_file(test_file.name, existing_filenames)
        stats[status] += 1

        if status == "AUTO":
            auto_renames.append((old_name, new_name))
        elif status == "CONFLICT":
            conflicts.append((old_name, new_name))
        elif status == "DUPLICATE":
            duplicates.append((old_name, new_name))
        elif status == "MANUAL":
            manual_checks.append((old_name, new_name))

    # 输出报告
    print("=" * 80)
    print("测试文件命名分析报告 v2.0")
    print("=" * 80)
    print(f"\n总计测试文件: {len(test_files)}")
    print(f"符合规范: {stats['OK']} 个")
    print(f"可自动重命名: {stats['AUTO']} 个")
    print(f"冲突需处理: {stats['CONFLICT']} 个")
    print(f"疑似重复: {stats['DUPLICATE']} 个")
    print(f"需手动检查: {stats['MANUAL']} 个")

    # 输出冲突文件
    if conflicts:
        print("\n" + "=" * 80)
        print("[WARNING] 冲突文件（目标文件已存在但内容不同）")
        print("=" * 80)
        for old, new in sorted(conflicts):
            print(f"{old:50} -> {new}")
            print(f"  建议：手动检查两个文件内容，决定是否合并或重命名")

    # 输出重复文件
    if duplicates:
        print("\n" + "=" * 80)
        print("[DUPLICATE] 疑似重复文件（内容相似，建议合并）")
        print("=" * 80)
        for old, new in sorted(duplicates):
            print(f"{old:50} -> {new}")
            print(f"  建议：比较内容，相同则删除旧文件，不同则重命名")

    # 输出自动重命名建议
    if auto_renames:
        print("\n" + "=" * 80)
        print("[AUTO] 自动重命名建议 (安全执行)")
        print("=" * 80)
        for old, new in sorted(auto_renames):
            print(f"git mv tests/{old} tests/{new}")

    # 输出需手动检查的文件
    if manual_checks:
        print("\n" + "=" * 80)
        print("[MANUAL] 需手动检查的文件")
        print("=" * 80)
        for old, reason in sorted(manual_checks):
            print(f"{old:50} # {reason}")

    # 生成安全的重命名脚本
    if auto_renames:
        script_path = Path("scripts/rename-test-files-safe.sh")
        script_path.parent.mkdir(exist_ok=True)

        with open(script_path, "w", encoding="utf-8") as f:
            f.write("#!/usr/bin/env bash\n")
            f.write("# 测试文件重命名脚本 - 基于铁律 17 (安全版)\n")
            f.write("# 此脚本只重命名不会冲突的文件\n")
            f.write("set -euo pipefail\n\n")
            f.write("cd \"$(git rev-parse --show-toplevel)\"\n\n")
            f.write("echo \"开始重命名测试文件...\"\n")
            f.write("count=0\n\n")

            for old, new in sorted(auto_renames):
                f.write(f"if [ -f \"tests/{old}\" ] && [ ! -f \"tests/{new}\" ]; then\n")
                f.write(f"  git mv \"tests/{old}\" \"tests/{new}\"\n")
                f.write(f"  count=$((count + 1))\n")
                f.write(f"  echo \"重命名: {old} -> {new}\"\n")
                f.write(f"fi\n")

            f.write(f"\necho \"完成！共重命名 $count 个文件\"\n")

        print(f"\n[OK] 安全重命名脚本已生成: {script_path}")
        print("执行前请先检查脚本内容！")

    # 生成冲突处理建议
    if conflicts or duplicates:
        conflict_script = Path("scripts/handle-test-conflicts.sh")
        with open(conflict_script, "w", encoding="utf-8") as f:
            f.write("#!/usr/bin/env bash\n")
            f.write("# 冲突和重复文件处理建议\n")
            f.write("# 请手动检查后执行相应的命令\n\n")

            if duplicates:
                f.write("# 疑似重复文件 - 请比较内容后决定是否删除\n")
                for old, new in sorted(duplicates):
                    f.write(f"# 检查: diff tests/{old} tests/{new}\n")
                    f.write(f"# 如果相同: git rm tests/{old}\n")
                    f.write(f"# 如果不同: git mv tests/{old} tests/{old}_bak\n\n")

            if conflicts:
                f.write("# 冲突文件 - 需要手动决定处理方式\n")
                for old, new in sorted(conflicts):
                    f.write(f"# 手动检查: tests/{old} vs tests/{new}\n")
                    f.write(f"# 可能需要: git mv tests/{old} tests/{old}_specific\n\n")

        print(f"[WARNING] 冲突处理建议已生成: {conflict_script}")

if __name__ == "__main__":
    main()
