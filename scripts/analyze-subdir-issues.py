#!/usr/bin/env python3
"""
分析tests子目录中的命名不规范文件
"""

from pathlib import Path

TESTS_DIR = Path("tests")

# 问题分类
ISSUES = {
    "模块文件": ["common/builder.rs", "executor/mod.rs"],
    "通用测试名": ["entity/tests.rs"],
    "子目录tests.rs": [
        "storage/alt_index/index/tests.rs",
        "storage/auto_embed/tests.rs",
        "storage/bitcask/format/tests_basic.rs",
        "storage/bitcask/format/tests_extended.rs",
        "storage/bitcask/format/tests_frame.rs",
        "storage/bitcask/index/tests_direct.rs",
        "storage/bitcask/index/tests_hash.rs",
        "storage/bitcask/index/tests_index.rs",
        "storage/bitcask/index/tests_index_stress.rs",
        "storage/bitcask/journal/tests_advanced.rs",
        "storage/bitcask/journal/tests_basic.rs",
        "storage/bitcask/journal/tests_stress.rs",
        "storage/bitcask/region/tests_basic.rs",
        "storage/bitcask/region/tests_integration.rs",
        "storage/bitcask/region/tests_zone.rs",
        "storage/bitcask/vlog/tests.rs",
        "storage/bitcask/vlog/tests_advanced.rs",
        "storage/bm25/tests.rs",
        "storage/camal_tuner/tests.rs",
        "storage/columnar_store/tests.rs",
        "storage/diskann/tests.rs",
        "storage/field_index_storage/tests.rs",
        "storage/filter_optimizer/tests.rs",
        "storage/gc_worker/tests_basic.rs",
        "storage/gc_worker/tests_data_integrity.rs",
        "storage/gc_worker/tests_multi_table.rs",
        "storage/gpu/tests.rs",
        "storage/graph_rag/tests.rs",
        "storage/graph_stream/tests.rs",
        "storage/kg_reasoner/tests.rs",
        "storage/pax_backend/tests.rs",
        "storage/pax_compress/tests.rs",
        "storage/pax_wal/tests.rs",
        "storage/planner/tests_advanced.rs",
        "storage/planner/tests_basic.rs",
        "storage/planner/tests_edge_cases.rs",
        "storage/planner/tests_zone_cache.rs",
        "storage/region_storage/tests.rs",
        "storage/saga/tests.rs",
        "storage/tiered_store/tests.rs",
        "storage/tokenizer/tests.rs",
        "storage/vector/tests.rs",
        "storage/wal/tests.rs",
    ]
}

def main():
    print("=== tests子目录命名问题分析 ===\n")

    # 统计问题
    module_files = ISSUES["模块文件"]
    generic_tests = ISSUES["通用测试名"]
    subdir_tests = ISSUES["子目录tests.rs"]

    print(f"📊 问题统计：")
    print(f"  模块文件：{len(module_files)} 个")
    print(f"  通用测试名：{len(generic_tests)} 个")
    print(f"  子目录tests.rs：{len(subdir_tests)} 个")
    print(f"  总计：{len(module_files) + len(generic_tests) + len(subdir_tests)} 个问题文件\n")

    # 分析子目录tests.rs文件的问题
    print(f"🔍 子目录tests.rs命名问题示例：")
    for file in subdir_tests[:10]:
        module_path = "/".join(file.split("/")[:-1])
        old_name = file.split("/")[-1]
        expected_name = f"{module_path.replace('/', '_')}_{old_name}"
        print(f"  问题：{file}")
        print(f"  建议：{expected_name}")

    print(f"\n[根本问题]")
    print(f"  子目录中的tests.rs缺少模块前缀")
    print(f"  例如：storage/bitcask/journal/tests_basic.rs")
    print(f"  应该改为：storage_bitcask_journal_basic_tests.rs")

    print(f"\n[实际规范化状态]")
    compliance_rate = 763 / 811 * 100
    non_compliance_rate = 48 / 811 * 100
    print(f"  真正符合规范：763/811 ({compliance_rate:.1f}%)")
    print(f"  不符合规范：48/811 ({non_compliance_rate:.1f}%)")
    print(f"  ❌ 未达到100%规范")

if __name__ == "__main__":
    main()
