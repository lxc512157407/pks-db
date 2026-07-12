#!/usr/bin/env python3
"""
处理最后10个手动检查文件
"""

import os
import shutil
from pathlib import Path

TESTS_DIR = Path("tests")
BENCHES_DIR = Path("benches")

# 最后10个文件的处理规则
FINAL_FILE_RULES = {
    # Bug猎杀测试 → 归档
    "crypto_ec_ct_bug_hunt.rs": "archive",
    "crypto_field_bug_hunt.rs": "archive",
    "entity_protocol_bug_hunt.rs": "archive",

    # 诊断测试 → 归档
    "crypto_sm2_solinas_diagnostic.rs": "archive",

    # 性能测试 → 移到benches/
    "dispatch_performance_bench.rs": "benches",
    "pax_scan_bench.rs": "benches",

    # 字段索引测试 → 重命名
    "field_index.rs": "field_index_tests.rs",

    # 冲突文件处理
    "persistence.rs": "archive",  # 与persistence_tests.rs冲突，归档原版
    "transaction.rs": "archive",  # 与transaction_tests.rs冲突，归档原版
    "zone_map.rs": "archive",  # 与zone_map_tests.rs冲突，归档原版
}

def main():
    print("=== 处理最后10个手动检查文件 ===")

    renamed = 0
    archived = 0
    to_benches = 0

    for old_name, action in FINAL_FILE_RULES.items():
        old_path = TESTS_DIR / old_name

        if not old_path.exists():
            print(f"跳过：{old_name}（不存在）")
            continue

        if action == "archive":
            # 归档文件
            archive_path = TESTS_DIR / "archive" / old_name
            shutil.move(str(old_path), str(archive_path))
            archived += 1
            print(f"[ARCHIVE] {old_name} → archive/")
        elif action == "benches":
            # 移到benches目录
            benches_path = BENCHES_DIR / old_name
            shutil.move(str(old_path), str(benches_path))
            to_benches += 1
            print(f"[BENCHES] {old_name} → benches/")
        else:
            # 重命名
            new_name = action
            new_path = TESTS_DIR / new_name
            if not new_path.exists():
                shutil.move(str(old_path), str(new_path))
                renamed += 1
                print(f"[RENAME] {old_name} → {new_name}")
            else:
                print(f"[CONFLICT] {new_name} 已存在，归档原版")
                archive_path = TESTS_DIR / "archive" / old_name
                shutil.move(str(old_path), str(archive_path))
                archived += 1

    print(f"\n=== 处理统计 ===")
    print(f"重命名：{renamed} 个文件")
    print(f"归档：{archived} 个文件")
    print(f"移到benches：{to_benches} 个文件")
    print(f"总计处理：{renamed + archived + to_benches} 个文件")

if __name__ == "__main__":
    main()
