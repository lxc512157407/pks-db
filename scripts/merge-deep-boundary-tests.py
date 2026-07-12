#!/usr/bin/env python3
"""
处理deep_boundary测试文件合并
策略：将*_deep_boundary_tests.rs的内容合并到*_boundary_tests.rs
"""

import re
from pathlib import Path

TESTS_DIR = Path("tests")

DEEP_BOUNDARY_PAIRS = [
    ("cli_deep_boundary_tests.rs", "cli_boundary_tests.rs"),
    ("crypto_deep_boundary_tests.rs", "crypto_boundary_tests.rs"),
    ("executor_pipeline_deep_boundary_tests.rs", "executor_pipeline_boundary_tests.rs"),
]

def extract_test_functions(content):
    """提取测试函数（包含完整的函数体）"""
    pattern = r'(///.*?\n\s*)?(#\[test\]\s*\n(?:#\[.*?\]\n)*)(fn\s+\w+\s*\([^)]*\)[^{]*\{(?:[^}]|\{[^}]*\})*\})'
    functions = []
    for match in re.finditer(pattern, content, re.MULTILINE | re.DOTALL):
        functions.append(match.group(0))
    return functions

def get_test_function_names(content):
    """获取测试函数名称"""
    pattern = r'fn\s+(\w+)\s*\('
    return set(re.findall(pattern, content))

def merge_deep_boundary_tests(deep_file, boundary_file):
    """合并deep_boundary测试到boundary测试"""
    print(f"\n处理：{deep_file.name} → {boundary_file.name}")

    # 读取文件
    try:
        deep_content = deep_file.read_text(encoding='utf-8')
        boundary_content = boundary_file.read_text(encoding='utf-8')
    except Exception as e:
        print(f"  [ERROR] 读取文件失败：{e}")
        return False

    # 获取测试函数名
    deep_tests = get_test_function_names(deep_content)
    boundary_tests = get_test_function_names(boundary_content)

    # 找出deep_boundary中有但boundary中没有的测试
    new_tests = deep_tests - boundary_tests

    print(f"  Deep边界测试：{len(deep_tests)} 个函数")
    print(f"  Standard边界测试：{len(boundary_tests)} 个函数")
    print(f"  新增测试：{len(new_tests)} 个函数")

    # 提取新的测试函数
    deep_functions = extract_test_functions(deep_content)

    new_functions = []
    for func in deep_functions:
        func_match = re.search(r'fn\s+(\w+)\s*\(', func)
        if func_match:
            func_name = func_match.group(1)
            if func_name in new_tests:
                new_functions.append(func)

    if not new_functions:
        print(f"  [INFO] 无法提取新测试函数（可能命名冲突）")
        # 即使没有新函数，也要追加deep_boundary内容
        new_functions = deep_functions

    # 追加到boundary测试文件
    merged_content = boundary_content.rstrip()
    merged_content += f"\n\n// ==================== 从 {deep_file.name} 合并的深度边界测试 ====================\n\n"

    for func in new_functions:
        merged_content += func + "\n\n"

    # 写回文件
    try:
        boundary_file.write_text(merged_content, encoding='utf-8')
        print(f"  [OK] 成功合并 {len(new_functions)} 个测试函数")
        return True
    except Exception as e:
        print(f"  [ERROR] 写入文件失败：{e}")
        return False

def main():
    print("=== 深度边界测试合并工具 ===")

    merged_count = 0

    for deep_name, boundary_name in DEEP_BOUNDARY_PAIRS:
        deep_file = TESTS_DIR / deep_name
        boundary_file = TESTS_DIR / boundary_name

        if not deep_file.exists():
            print(f"跳过：{deep_name} 不存在")
            continue

        if not boundary_file.exists():
            print(f"错误：{boundary_name} 不存在")
            continue

        if merge_deep_boundary_tests(deep_file, boundary_file):
            merged_count += 1

    print(f"\n=== 合并统计 ===")
    print(f"成功合并：{merged_count} 对文件")

    if merged_count > 0:
        print(f"\n下一步：删除deep_boundary测试文件")
        for deep_name, _ in DEEP_BOUNDARY_PAIRS:
            print(f"git rm tests/{deep_name}")

if __name__ == "__main__":
    main()
