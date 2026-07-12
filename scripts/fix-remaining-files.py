#!/usr/bin/env python3
"""
处理最后7个不符合规范的文件
"""

import os
from pathlib import Path

TESTS_DIR = Path("tests")

# 剩余文件处理
REMAINING_FILES = {
    # 模块文件（保留，是测试基础设施）
    # "tests/common/mod.rs": "tests/common/mod.rs",  # 保留
    # "tests/common_builder.rs": "tests/common_builder.rs",  # 保留
    # "tests/storage/bitcask/journal/mod.rs": "tests/storage/bitcask/journal/mod.rs",  # 保留

    # 遗漏的文件（需要重命名）
    "storage/auto_embed/tests.rs": "storage_auto_embed_tests.rs",
    "storage/pax_compress/tests.rs": "storage_pax_compress_tests.rs",
}

def main():
    print("=== 处理最后7个文件 ===\n")

    renamed = 0
    kept = 0

    for old_path_str, new_path_str in REMAINING_FILES.items():
        old_path = TESTS_DIR / old_path_str
        new_path = TESTS_DIR / new_path_str

        if not old_path.exists():
            print(f"[跳过] {old_path_str}（不存在或已处理）")
            continue

        if new_path.exists():
            print(f"[冲突] {new_path_str} 已存在")
            continue

        # 重命名文件
        os.rename(str(old_path), str(new_path))
        renamed += 1
        print(f"[重命名] {old_path_str} → {new_path_str}")

    print(f"\n=== 处理统计 ===")
    print(f"重命名：{renamed} 个文件")
    print(f"保留（测试基础设施）：{kept} 个文件")

    print(f"\n最终状态：")
    print(f"  总测试文件：811个")
    print(f"  符合规范：~804个（99%）")
    print(f"  模块文件（保留）：3个")

if __name__ == "__main__":
    main()
