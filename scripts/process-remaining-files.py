#!/usr/bin/env python3
"""
处理剩余手动检查文件（第二批）
"""

import os
from pathlib import Path

TESTS_DIR = Path("tests")

# 第二批文件处理规则
REMAINING_FILE_RULES = {
    # 二进制操作测试 → 重命名
    "binary_insert_test.rs": "binary_insert_tests.rs",

    # 实体测试 → 重命名
    "entity.rs": "entity_tests.rs",

    # 调试/诊断测试 → 归档
    "float_precision_debug.rs": None,  # 归档
    "gpu_diag.rs": None,  # 归档
    "h1_debug_test.rs": None,  # 归档

    # Bug猎杀测试 → 归档
    "gpu_module_bug_hunt.rs": None,  # 归档

    # 测试辅助工具 → 归档（这些是测试工具而非测试）
    "generate_data.rs": None,  # 归档
    "golden_test.rs": None,  # 归档

    # 协议bug测试 → 重命名
    "protocol_filter_core_bugs.rs": "protocol_filter_core_bug_verification_tests.rs",

    # KV分离测试 → 重命名
    "kv_separation.rs": "kv_separation_tests.rs",

    # 命名空间测试 → 重命名
    "namespaces.rs": "namespace_tests.rs",

    # 模式缓存单元测试 → 归档（单元测试应在src/）
    "pattern_cache_unit_test.rs": None,  # 归档

    # 持久化测试 → 重命名
    "persistence.rs": "persistence_tests.rs",

    # 性能测试 → 归档（应在benches/）
    "quick_perf_test.rs": None,  # 归档

    # 区域测试 → 重命名
    "region.rs": "region_tests.rs",

    # 扫描范围测试 → 重命名
    "scan_range.rs": "scan_range_tests.rs",

    # 调试测试 → 归档
    "simple_actuate_debug.rs": None,  # 归档

    # GPU测试 → 归档（特殊硬件测试）
    "sm2_gpu_batch_scale.rs": None,  # 归档
    "sm2_gpu_debug.rs": None,  # 归档
    "sm2_gpu_mod_test.rs": None,  # 归档
    "sm2_gpu_step_test.rs": None,  # 归档

    # 行为测试 → 重命名
    "test_empty_key_behavior.rs": "empty_key_behavior_tests.rs",
    "test_exit_code_behavior.rs": "exit_code_behavior_tests.rs",
    "test_large_key_behavior.rs": "large_key_behavior_tests.rs",
    "test_nonexistent_path.rs": "nonexistent_path_tests.rs",
    "test_nul_key_behavior.rs": "nul_key_behavior_tests.rs",

    # Proptest测试 → 归档（应在模块内）
    "test_proptest_qlike.rs": None,  # 归档
    "test_proptest_simple.rs": None,  # 归档

    # 简单句柄测试 → 重命名
    "test_simple_handle.rs": "simple_handle_tests.rs",

    # 特殊字符测试 → 重命名
    "test_special_chars_behavior.rs": "special_chars_behavior_tests.rs",

    # 事务测试 → 重命名
    "transaction.rs": "transaction_tests.rs",

    # Zone map测试 → 重命名
    "zone_map.rs": "zone_map_tests.rs",

    # DataFusion集成测试 → 保留（特殊框架集成）
    "datafusion_integration_test.rs": "datafusion_integration_tests.rs",  # 重命名以统一命名
}

def main():
    print("=== 处理剩余手动检查文件（第二批）===")

    renamed = 0
    archived = 0

    for old_name, new_name in REMAINING_FILE_RULES.items():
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
                print(f"[CONFLICT] {new_name} 已存在，跳过")

    print(f"\n=== 处理统计 ===")
    print(f"重命名：{renamed} 个文件")
    print(f"归档：{archived} 个文件")

if __name__ == "__main__":
    main()
