#!/usr/bin/env python3
"""
批量修复测试文件的TAG常量导入问题
"""

import os
import re
from pathlib import Path

TESTS_DIR = Path("tests")

# 需要修复TAG常量导入的文件
TAG_FILES = [
    "bitcask_journal_core_tests.rs",
    "bitcask_journal_core_threshold_tests.rs",
    "journal_core_tests.rs",
    "journal_tests.rs",
    "storage_bitcask_engine_direct_scan_tests.rs",
    "storage_bitcask_journal_stress_tests.rs",
    "bitcask_format_encode_tests.rs",
    "format_constants_tests.rs",
    "format_decode_invariant_tests.rs",
    "format_encode_invariant_tests.rs",
    "format_encode_tests.rs",
    "storage_bitcask_format_frame_tests.rs"
]

def fix_tag_imports(filename):
    """修复TAG常量导入"""
    filepath = TESTS_DIR / filename
    if not filepath.exists():
        return False

    with open(filepath, 'r', encoding='utf-8') as f:
        content = f.read()

    original = content

    # 替换私有导入为公开导入
    content = re.sub(
        r'use pks_db::storage::bitcask::format::constants::\*;',
        'use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};\nuse pks_db::storage::bitcask::format::constants::*;',
        content
    )

    # 如果没有变化，尝试添加导入
    if content == original:
        # 检查是否使用了TAG常量但没有导入
        if 'TAG_ENCRYPTED_BIT' in content or 'TAG_INSERT' in content:
            # 在第一个use语句前添加导入
            lines = content.split('\n')
            import_line = 'use pks_db::storage::bitcask::format::{FRAME_HEADER_SIZE, TAG_ENCRYPTED_BIT, TAG_INSERT, TAG_DELETE, TAG_UPDATE, TAG_REMOVE, TAG_VLOG_INSERT, TAG_NAMESPACE, MAGIC, PAYLOAD_OFFSET};'

            # 找到第一个use语句的位置
            use_line_idx = -1
            for i, line in enumerate(lines):
                if line.strip().startswith('use '):
                    use_line_idx = i
                    break

            if use_line_idx >= 0:
                lines.insert(use_line_idx, import_line)
                content = '\n'.join(lines)

    if content != original:
        with open(filepath, 'w', encoding='utf-8') as f:
            f.write(content)
        return True
    return False

def main():
    print("=== 批量修复TAG常量导入 ===")

    fixed_count = 0
    for filename in TAG_FILES:
        if fix_tag_imports(filename):
            print(f"[修复] {filename}")
            fixed_count += 1
        else:
            print(f"[跳过] {filename} (不存在或无需修复)")

    print(f"\n修复完成: {fixed_count} 个文件")

if __name__ == "__main__":
    main()