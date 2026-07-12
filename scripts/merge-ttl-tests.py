#!/usr/bin/env python3
"""
手动处理ttl测试文件合并（coverage版本更大）
"""

from pathlib import Path

TESTS_DIR = Path("tests")

def merge_ttl_tests():
    """合并ttl测试文件"""
    coverage_file = TESTS_DIR / "ttl_coverage_tests.rs"
    standard_file = TESTS_DIR / "ttl_tests.rs"

    if not coverage_file.exists() or not standard_file.exists():
        print("文件不存在")
        return False

    # 读取两个文件
    coverage_content = coverage_file.read_text(encoding='utf-8')
    standard_content = standard_file.read_text(encoding='utf-8')

    # 获取测试函数名
    import re
    coverage_tests = set(re.findall(r'fn\s+(\w+)\s*\(', coverage_content))
    standard_tests = set(re.findall(r'fn\s+(\w+)\s*\(', standard_content))

    new_tests = coverage_tests - standard_tests

    print(f"TTL Coverage测试：{len(coverage_tests)} 个函数")
    print(f"TTL Standard测试：{len(standard_tests)} 个函数")
    print(f"新增测试：{len(new_tests)} 个函数")

    if not new_tests:
        print("没有新测试需要添加")
        return False

    # 将coverage内容追加到standard文件
    merged_content = standard_content.rstrip()
    merged_content += f"\n\n// ==================== 从 ttl_coverage_tests.rs 合并的测试 ====================\n\n"
    merged_content += coverage_content

    # 写回standard文件
    standard_file.write_text(merged_content, encoding='utf-8')
    print(f"成功合并TTL测试内容")
    return True

if __name__ == "__main__":
    merge_ttl_tests()
