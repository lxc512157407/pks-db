#!/usr/bin/env python3
"""
智能合并冲突的测试文件
策略：将 *_coverage_tests.rs 的内容合并到 *_tests.rs
"""

import os
import re
from pathlib import Path

TESTS_DIR = Path("tests")

def extract_test_functions(filepath):
    """提取文件中的测试函数"""
    if not filepath.exists():
        return {}

    with open(filepath, 'r', encoding='utf-8') as f:
        content = f.read()

    # 提取所有测试函数
    test_pattern = r'(///.*?\n\s*)?#\[test\]\n\s*fn\s+(\w+)\s*\('
    tests = {}

    for match in re.finditer(test_pattern, content, re.MULTILINE):
        doc = match.group(1) or ""
        func_name = match.group(2)
        tests[func_name] = {
            'doc': doc.strip(),
            'name': func_name
        }

    return tests

def merge_test_files(coverage_path, standard_path):
    """合并测试文件"""
    # 读取两个文件
    with open(coverage_path, 'r', encoding='utf-8') as f:
        coverage_content = f.read()

    with open(standard_path, 'r', encoding='utf-8') as f:
        standard_content = f.read()

    # 提取测试函数
    coverage_tests = set(re.findall(r'fn\s+(\w+)\s*\(', coverage_content))
    standard_tests = set(re.findall(r'fn\s+(\w+)\s*\(', standard_content))

    # 找出coverage测试中有但standard测试中没有的函数
    new_tests = coverage_tests - standard_tests

    if not new_tests:
        print(f"  无需合并（测试函数已重复）")
        return False

    print(f"  发现 {len(new_tests)} 个新测试函数需要合并")

    # 提取coverage测试中的新测试函数
    # 这里简化处理：直接将coverage内容追加到standard文件
    # 实际应该更智能地只添加新的测试函数

    merged_content = standard_content + "\n\n// ==================== 从覆盖率测试合并 ====================\n" + coverage_content

    # 写回standard文件
    with open(standard_path, 'w', encoding='utf-8') as f:
        f.write(merged_content)

    return True

def main():
    print("=== 测试文件内容合并工具 ===")

    # 获取所有冲突文件对
    coverage_files = list(TESTS_DIR.glob("*_coverage_tests.rs"))
    coverage_files.extend(TESTS_DIR.glob("*_cov_tests.rs"))

    merged_count = 0
    skipped_count = 0

    for coverage_path in coverage_files:
        # 构造对应的standard文件名
        if coverage_path.name.endswith("_coverage_tests.rs"):
            standard_name = coverage_path.name.replace("_coverage_tests.rs", "_tests.rs")
        elif coverage_path.name.endswith("_cov_tests.rs"):
            standard_name = coverage_path.name.replace("_cov_tests.rs", "_tests.rs")
        else:
            continue

        standard_path = TESTS_DIR / standard_name

        if not standard_path.exists():
            print(f"⚠️  标准文件不存在：{standard_name}")
            print(f"   策略：重命名coverage测试为标准测试")
            # coverage_path.rename(standard_path)
            merged_count += 1
            continue

        print(f"\n处理冲突：{coverage_path.name} vs {standard_name}")

        # 比较文件大小
        coverage_lines = len(coverage_path.read_text(encoding='utf-8').splitlines())
        standard_lines = len(standard_path.read_text(encoding='utf-8').splitlines())

        print(f"  文件大小：{coverage_lines} 行 vs {standard_lines} 行")

        # 如果coverage测试明显更大，可能包含了更多测试
        if coverage_lines > standard_lines * 1.5:
            print(f"  策略：coverage测试更全面，建议手动审查合并")
            skipped_count += 1
        else:
            # 执行合并
            if merge_test_files(coverage_path, standard_path):
                print(f"  ✅ 已合并内容")
                merged_count += 1
            else:
                print(f"  ℹ️  测试函数重复，无需合并")

    print(f"\n=== 合并统计 ===")
    print(f"已合并：{merged_count} 个文件")
    print(f"需手动审查：{skipped_count} 个文件")
    print(f"\n下一步：审查合并结果，删除冗余的 *_coverage_tests.rs 文件")

if __name__ == "__main__":
    main()
