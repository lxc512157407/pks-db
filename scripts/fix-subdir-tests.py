#!/usr/bin/env python3
"""
处理48个不符合规范的测试文件
策略：保持目录结构，重命名以符合<module>_<type>.rs规范
"""

import os
import shutil
from pathlib import Path

TESTS_DIR = Path("tests")

# 处理规则
RENAMING_RULES = {
    # 模块文件处理
    "common/builder.rs": "common_builder.rs",  # 保留，可能是构建工具
    "executor/mod.rs": "executor_tests.rs",  # 移到tests根目录

    # 通用测试名
    "entity/tests.rs": "entity_tests.rs",  # 已经在根目录，直接改后缀

    # 子目录tests.rs文件重命名规则
    "storage/alt_index/index/tests.rs": "storage/alt_index_index_tests.rs",
    "storage/auto_embed/tests.rs": "storage/auto_embed_tests.rs",
    "storage/bitcask/format/tests_basic.rs": "storage_bitcask_format_basic_tests.rs",
    "storage/bitcask/format/tests_extended.rs": "storage_bitcask_format_extended_tests.rs",
    "storage/bitcask/format/tests_frame.rs": "storage_bitcask_format_frame_tests.rs",
    "storage/bitcask/index/tests_direct.rs": "storage_bitcask_index_direct_tests.rs",
    "storage/bitcask/index/tests_hash.rs": "storage_bitcask_index_hash_tests.rs",
    "storage/bitcask/index/tests_index.rs": "storage_bitcask_index_tests.rs",
    "storage/bitcask/index/tests_index_stress.rs": "storage_bitcask_index_stress_tests.rs",
    "storage/bitcask/journal/tests_advanced.rs": "storage_bitcask_journal_advanced_tests.rs",
    "storage/bitcask/journal/tests_basic.rs": "storage_bitcask_journal_basic_tests.rs",
    "storage/bitcask/journal/tests_stress.rs": "storage_bitcask_journal_stress_tests.rs",
    "storage/bitcask/region/tests_basic.rs": "storage_bitcask_region_basic_tests.rs",
    "storage/bitcask/region/tests_integration.rs": "storage_bitcask_region_integration_tests.rs",
    "storage/bitcask/region/tests_zone.rs": "storage_bitcask_region_zone_tests.rs",
    "storage/bitcask/vlog/tests.rs": "storage_bitcask_vlog_tests.rs",
    "storage/bitcask/vlog/tests_advanced.rs": "storage_bitcask_vlog_advanced_tests.rs",
    "storage/bm25/tests.rs": "storage_bm25_tests.rs",
    "storage/camal_tuner/tests.rs": "storage_camal_tuner_tests.rs",
    "storage/columnar_store/tests.rs": "storage_columnar_store_tests.rs",
    "storage/diskann/tests.rs": "storage_diskann_tests.rs",
    "storage/field_index_storage/tests.rs": "storage_field_index_storage_tests.rs",
    "storage/filter_optimizer/tests.rs": "storage_filter_optimizer_tests.rs",
    "storage/gc_worker/tests_basic.rs": "storage_gc_worker_basic_tests.rs",
    "storage/gc_worker/tests_data_integrity.rs": "storage_gc_worker_data_integrity_tests.rs",
    "storage/gc_worker/tests_multi_table.rs": "storage_gc_worker_multi_table_tests.rs",
    "storage/gpu/tests.rs": "storage_gpu_tests.rs",
    "storage/graph_rag/tests.rs": "storage_graph_rag_tests.rs",
    "storage/graph_stream/tests.rs": "storage_graph_stream_tests.rs",
    "storage/kg_reasoner/tests.rs": "storage_kg_reasoner_tests.rs",
    "storage/pax_backend/tests.rs": "storage_pax_backend_tests.rs",
    "storage/pax_compress/tests.rs": "storage_pax_compress_tests.rs",
    "storage/pax_wal/tests.rs": "storage_pax_wal_tests.rs",
    "storage/planner/tests_advanced.rs": "storage_planner_advanced_tests.rs",
    "storage/planner/tests_basic.rs": "storage_planner_basic_tests.rs",
    "storage/planner/tests_edge_cases.rs": "storage_planner_edge_cases_tests.rs",
    "storage/planner/tests_zone_cache.rs": "storage_planner_zone_cache_tests.rs",
    "storage/region_storage/tests.rs": "storage_region_storage_tests.rs",
    "storage/saga/tests.rs": "storage_saga_tests.rs",
    "storage/tiered_store/tests.rs": "storage_tiered_store_tests.rs",
    "storage/tokenizer/tests.rs": "storage_tokenizer_tests.rs",
    "storage/vector/tests.rs": "storage_vector_tests.rs",
    "storage/wal/tests.rs": "storage_wal_tests.rs",
}

def main():
    print("=== 处理48个不符合规范的测试文件 ===\n")

    renamed = 0
    skipped = 0

    for old_path_str, new_path_str in RENAMING_RULES.items():
        old_path = TESTS_DIR / old_path_str
        new_path = TESTS_DIR / new_path_str

        if not old_path.exists():
            print(f"[跳过] {old_path_str}（不存在）")
            skipped += 1
            continue

        if new_path.exists():
            print(f"[冲突] {new_path_str} 已存在")
            skipped += 1
            continue

        # 确保目标目录存在
        new_path.parent.mkdir(parents=True, exist_ok=True)

        # 重命名/移动文件
        shutil.move(str(old_path), str(new_path))
        renamed += 1
        print(f"[重命名] {old_path_str} → {new_path_str}")

    print(f"\n=== 处理统计 ===")
    print(f"成功重命名：{renamed} 个文件")
    print(f"跳过：{skipped} 个文件")

    if renamed > 0:
        print(f"\n下一步：提交变更")
        print(f"git add -u && git commit -m 'fix(tests): 重命名子目录测试文件以符合命名规范'")

if __name__ == "__main__":
    main()
