#!/usr/bin/env python3
"""
处理剩余手动检查文件
策略：重命名、归档或保留
"""

import os
from pathlib import Path

TESTS_DIR = Path("tests")

# 文件处理规则
MANUAL_FILE_RULES = {
    # Bug验证测试 → 重命名为 *_bug_verification_tests.rs
    "actuate_table_bug_verification.rs": "actuate_table_bug_verification_tests.rs",

    # 高级集成测试 → 保留或重命名
    "advanced_integration.rs": "advanced_integration_tests.rs",

    # 攻击性测试 → 重命名
    "adversarial.rs": "security_attack_tests.rs",

    # Bug猎杀测试 → 归档或重命名
    "backup_module_bug_hunt.rs": "backup_module_bug_verification_tests.rs",

    # 基础CRUD测试 → 重命名
    "basic_crud.rs": "basic_crud_tests.rs",

    # 批量操作测试 → 重命名
    "batch_insert.rs": "batch_insert_tests.rs",

    # 调试/临时测试 → 归档
    "bitcask_debug_test.rs": None,  # 归档
    "bitcask_memory_test.rs": None,  # 归档

    # Bug猎杀 → 归档
    "cache_deep_bug_hunt.rs": None,  # 归档
    "cache_module_bug_hunt.rs": None,  # 归档

    # 覆盖率测试 → 归档（临时性）
    "compact.rs": None,  # 归档
    "cov_r10_error.rs": None,  # 归档
    "cov_r6_protocol.rs": None,  # 归档
    "cov_r7_entity.rs": None,  # 归档
    "cov_r8_storage.rs": None,  # 归档
    "cov_r9_cache.rs": None,  # 归档
}

def main():
    print("=== 处理手动检查文件 ===")

    renamed = 0
    archived = 0

    for old_name, new_name in MANUAL_FILE_RULES.items():
        old_path = TESTS_DIR / old_name

        if not old_path.exists():
            print(f"跳过：{old_name}（不存在）")
            continue

        if new_name is None:
            # 归档文件
            archive_path = TESTS_DIR / "archive" / old_name
            os.rename(old_path, archive_path)
            archived += 1
            print(f"[ARCHIVE] {old_name} → archive/")
        else:
            # 重命名文件
            new_path = TESTS_DIR / new_name
            if not new_path.exists():
                os.rename(old_path, new_path)
                renamed += 1
                print(f"[RENAME] {old_name} → {new_name}")
            else:
                print(f"[CONFLICT] {new_name} 已存在")

    print(f"\n=== 处理统计 ===")
    print(f"重命名：{renamed} 个文件")
    print(f"归档：{archived} 个文件")

    # 列出未处理的文件
    print(f"\n未处理的文件：")
    all_manual_files = [
        "binary_insert_test.rs",
        "entity.rs",
        "fingerprint_boundary_tests.rs",  # 已存在fingerprint.rs冲突
        "float_precision_debug.rs",
        "generate_data.rs",
        "golden_test.rs",
        "gpu_diag.rs",
        "gpu_module_bug_hunt.rs",
        "h1_debug_test.rs",
        "kv_separation.rs",
        "namespaces.rs",
        "pattern_cache_unit_test.rs",
        "persistence.rs",
        "protocol_filter_core_bugs.rs",
        "quick_perf_test.rs",
        "region.rs",
        "scan_range.rs",
        "simple_actuate_debug.rs",
        "sm2_gpu_batch_scale.rs",
        "sm2_gpu_debug.rs",
        "sm2_gpu_mod_test.rs",
        "sm2_gpu_step_test.rs",
        "test_empty_key_behavior.rs",
        "test_exit_code_behavior.rs",
        "test_large_key_behavior.rs",
        "test_nonexistent_path.rs",
        "test_nul_key_behavior.rs",
        "test_proptest_qlike.rs",
        "test_proptest_simple.rs",
        "test_simple_handle.rs",
        "test_special_chars_behavior.rs",
        "transaction.rs",
        "zone_map.rs",
        "datafusion_integration_test.rs",
        "debug_actuate_errors.rs",  # 已归档
        "debug_failures.rs",  # 已归档
        "debug_filter.rs",  # 已归档
        "debug_graph_weight.rs",  # 已归档
        "debug_inc_test.rs",  # 已归档
        "debug_nan_fix.rs",  # 已归档
        "debug_nan_serialization.rs",  # 已归档
        "debug_vector_test.rs",  # 已归档
    ]

    for filename in all_manual_files:
        filepath = TESTS_DIR / filename
        if filepath.exists():
            print(f"  {filename}")

if __name__ == "__main__":
    main()