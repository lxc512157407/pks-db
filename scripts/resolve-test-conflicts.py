#!/usr/bin/env python3
"""
处理测试文件命名冲突
策略：保留更全面的测试文件，删除较小的文件
"""

import os
import subprocess
from pathlib import Path

TESTS_DIR = Path("tests")

# 冲突文件对：coverage_tests.rs vs tests.rs
# 策略：保留行数更多的文件，重命名为标准名称
CONFLICT_PAIRS = [
    ("agent_memory_coverage_tests.rs", "agent_memory_tests.rs"),
    ("audit_log_coverage_tests.rs", "audit_log_tests.rs"),
    ("aeris_filter_coverage_tests.rs", "aeris_filter_tests.rs"),
    ("cache_filter_plan_coverage_tests.rs", "cache_filter_plan_tests.rs"),
    ("cli_deep_boundary_tests.rs", "cli_boundary_tests.rs"),
    ("crypto_deep_boundary_tests.rs", "crypto_boundary_tests.rs"),
    ("entity_graph_coverage_tests.rs", "entity_graph_tests.rs"),
    ("executor_field_security_coverage_tests.rs", "executor_field_security_tests.rs"),
    ("executor_pipeline_deep_boundary_tests.rs", "executor_pipeline_boundary_tests.rs"),
    ("filter_plan_cov_tests.rs", "filter_plan_tests.rs"),
    ("hybrid_search_coverage_tests.rs", "hybrid_search_tests.rs"),
    ("lock_util_coverage_tests.rs", "lock_util_tests.rs"),
    ("metrics_coverage_tests.rs", "metrics_tests.rs"),
    ("plugin_boundary_coverage_tests.rs", "plugin_boundary_tests.rs"),
    ("plugin_registry_coverage_tests.rs", "plugin_registry_tests.rs"),
    ("protocol_filter_cov_tests.rs", "protocol_filter_tests.rs"),
    ("protocol_operation_coverage_tests.rs", "protocol_operation_tests.rs"),
    ("protocol_validate_coverage_tests.rs", "protocol_validate_tests.rs"),
    ("result_cache_coverage_tests.rs", "result_cache_tests.rs"),
    ("saga_executor_coverage_tests.rs", "saga_executor_tests.rs"),
    ("storage_core_coverage_tests.rs", "storage_core_tests.rs"),
    ("storage_materialized_view_coverage_tests.rs", "storage_materialized_view_tests.rs"),
    ("storage_observer_coverage_tests.rs", "storage_observer_tests.rs"),
    ("storage_snapshot_coverage_tests.rs", "storage_snapshot_tests.rs"),
    ("ttl_coverage_tests.rs", "ttl_tests.rs"),
    ("zset_view_cov_tests.rs", "zset_view_tests.rs"),
]

def count_lines(filepath):
    """统计文件行数"""
    try:
        with open(filepath, 'r', encoding='utf-8') as f:
            return len(f.readlines())
    except:
        return 0

def main():
    processed = 0
    skipped = 0

    for coverage_file, standard_file in CONFLICT_PAIRS:
        coverage_path = TESTS_DIR / coverage_file
        standard_path = TESTS_DIR / standard_file

        if not coverage_path.exists() or not standard_path.exists():
            print(f"# 跳过：文件不存在 {coverage_file} 或 {standard_file}")
            skipped += 1
            continue

        # 比较文件大小
        coverage_lines = count_lines(coverage_path)
        standard_lines = count_lines(standard_path)

        print(f"\n处理：{coverage_file} vs {standard_file}")
        print(f"  行数：{coverage_lines} vs {standard_lines}")

        # 如果coverage测试更全面，则使用coverage测试
        if coverage_lines >= standard_lines:
            print(f"  策略：保留coverage测试（{coverage_lines}行）")
            # 删除标准测试
            os.remove(standard_path)
            # 重命名coverage测试为标准名称
            coverage_path.rename(standard_path)
            processed += 1
        else:
            print(f"  策略：保留标准测试（{standard_lines}行）")
            # 删除coverage测试
            os.remove(coverage_path)
            processed += 1

    print(f"\n处理完成：{processed} 个文件")
    print(f"跳过：{skipped} 个文件")

if __name__ == "__main__":
    main()
