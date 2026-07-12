#!/usr/bin/env python3
"""
合并ffx_engine测试文件
"""

from pathlib import Path

TESTS_DIR = Path("tests")

def merge_ffx_engine_tests():
    """合并ffx_engine测试文件"""
    deep_file = TESTS_DIR / "ffx_engine_deep_boundary_tests.rs"
    boundary_file = TESTS_DIR / "ffx_engine_boundary_tests.rs"

    if not deep_file.exists():
        print("deep文件不存在")
        return False

    if not boundary_file.exists():
        print("boundary文件不存在")
        return False

    # 读取两个文件
    deep_content = deep_file.read_text(encoding='utf-8')
    boundary_content = boundary_file.read_text(encoding='utf-8')

    # 统计测试数量
    import re
    deep_tests = len(re.findall(r'#\[test\]', deep_content))
    boundary_tests = len(re.findall(r'#\[test\]', boundary_content))

    print(f"Deep边界测试：{deep_tests} 个")
    print(f"Standard边界测试：{boundary_tests} 个")

    # 将deep内容追加到boundary文件
    merged_content = boundary_content.rstrip()
    merged_content += "\n\n// ==================== 从 ffx_engine_deep_boundary_tests.rs 合并 ====================\n\n"
    merged_content += deep_content

    # 写回文件
    boundary_file.write_text(merged_content, encoding='utf-8')

    print(f"成功合并ffx_engine测试内容")
    print(f"下一步：删除deep_boundary文件")
    return True

if __name__ == "__main__":
    merge_ffx_engine_tests()
