#!/usr/bin/env python3
"""
智能合并测试文件 - 将coverage测试合并到标准测试
策略：提取coverage测试中的独有测试函数，添加到标准测试
"""

import re
from pathlib import Path

TESTS_DIR = Path("tests")

def extract_test_functions(content):
    """提取文件中的所有测试函数（完整代码）"""
    # 匹配测试函数的模式，包括完整的函数体
    pattern = r'(///.*?\n\s*)?(#\[test\]\s*\n(?:#\[.*?\]\n)*)(fn\s+\w+\s*\([^)]*\)[^{]*\{(?:[^}]|\{[^}]*\})*\})'

    functions = []
    for match in re.finditer(pattern, content, re.MULTILINE | re.DOTALL):
        functions.append(match.group(0))

    return functions

def get_test_function_names(content):
    """获取所有测试函数的名称"""
    pattern = r'fn\s+(\w+)\s*\('
    return set(re.findall(pattern, content))

def merge_test_files(coverage_file, standard_file):
    """智能合并两个测试文件"""
    print(f"\n处理：{coverage_file.name} → {standard_file.name}")

    # 读取两个文件
    try:
        coverage_content = coverage_file.read_text(encoding='utf-8')
        standard_content = standard_file.read_text(encoding='utf-8')
    except Exception as e:
        print(f"  [ERROR] 读取文件失败：{e}")
        return False

    # 获取测试函数名
    coverage_tests = get_test_function_names(coverage_content)
    standard_tests = get_test_function_names(standard_content)

    # 找出coverage中有但standard中没有的测试
    new_tests = coverage_tests - standard_tests

    print(f"  Coverage测试：{len(coverage_tests)} 个函数")
    print(f"  Standard测试：{len(standard_tests)} 个函数")
    print(f"  新增测试：{len(new_tests)} 个函数")

    if not new_tests:
        print(f"  [INFO] 没有新的测试函数需要添加")
        return False

    # 提取coverage测试中的新测试函数
    coverage_functions = extract_test_functions(coverage_content)

    # 找出新的测试函数
    new_functions = []
    for func in coverage_functions:
        func_match = re.search(r'fn\s+(\w+)\s*\(', func)
        if func_match:
            func_name = func_match.group(1)
            if func_name in new_tests:
                new_functions.append(func)

    if not new_functions:
        print(f"  [WARN] 无法提取新的测试函数")
        return False

    # 在标准测试文件末尾添加新测试
    merged_content = standard_content.rstrip()

    # 添加分隔注释
    merged_content += f"\n\n// ==================== 从 {coverage_file.name} 合并的测试 ====================\n\n"

    # 添加新的测试函数
    for func in new_functions:
        merged_content += func + "\n\n"

    # 写回标准测试文件
    try:
        standard_file.write_text(merged_content, encoding='utf-8')
        print(f"  [OK] 成功合并 {len(new_functions)} 个测试函数")
        return True
    except Exception as e:
        print(f"  [ERROR] 写入文件失败：{e}")
        return False

def main():
    print("=== 智能测试文件合并工具 ===")
    print("策略：将 *_coverage_tests.rs 中的独有测试合并到 *_tests.rs\n")

    # 查找所有冲突文件对
    conflicts_found = 0
    merged_successfully = 0

    # 查找所有 *_coverage_tests.rs 文件
    for coverage_file in TESTS_DIR.glob("*_coverage_tests.rs"):
        # 构造对应的标准测试文件名
        standard_name = coverage_file.name.replace("_coverage_tests.rs", "_tests.rs")
        standard_file = TESTS_DIR / standard_name

        if standard_file.exists():
            conflicts_found += 1
            if merge_test_files(coverage_file, standard_file):
                merged_successfully += 1

    # 查找所有 *_cov_tests.rs 文件
    for coverage_file in TESTS_DIR.glob("*_cov_tests.rs"):
        standard_name = coverage_file.name.replace("_cov_tests.rs", "_tests.rs")
        standard_file = TESTS_DIR / standard_name

        if standard_file.exists():
            conflicts_found += 1
            if merge_test_files(coverage_file, standard_file):
                merged_successfully += 1

    print(f"\n=== 合并统计 ===")
    print(f"发现冲突：{conflicts_found} 对文件")
    print(f"成功合并：{merged_successfully} 对文件")

    if merged_successfully > 0:
        print(f"\n下一步操作：")
        print(f"1. 检查合并结果：cat tests/*_tests.rs | head -50")
        print(f"2. 运行测试验证：cargo test")
        print(f"3. 删除coverage测试文件：git rm tests/*_coverage_tests.rs")
        print(f"4. 提交变更：git add -u && git commit -m '合并测试文件'")

if __name__ == "__main__":
    main()
