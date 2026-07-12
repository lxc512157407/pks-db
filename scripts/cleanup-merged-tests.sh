#!/usr/bin/env bash
# 清理已合并的测试文件
# 删除已合并到 *_tests.rs 的 *_coverage_tests.rs 文件

set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

echo "=== 清理已合并的测试文件 ==="

# 成功合并的文件列表（从智能合并脚本的输出）
MERGED_FILES=(
    "agent_memory_coverage_tests.rs"
    "audit_log_coverage_tests.rs"
    "cache_filter_plan_coverage_tests.rs"
    "entity_graph_coverage_tests.rs"
    "executor_field_security_coverage_tests.rs"
    "hedged_nonce_coverage_tests.rs"
    "hybrid_search_coverage_tests.rs"
    "lock_util_coverage_tests.rs"
    "metrics_coverage_tests.rs"
    "plugin_registry_coverage_tests.rs"
    "protocol_operation_coverage_tests.rs"
    "protocol_response_coverage_tests.rs"
    "protocol_validate_coverage_tests.rs"
    "result_cache_coverage_tests.rs"
    "saga_executor_coverage_tests.rs"
    "storage_core_coverage_tests.rs"
    "storage_materialized_view_coverage_tests.rs"
    "storage_observer_coverage_tests.rs"
    "storage_snapshot_coverage_tests.rs"
    "filter_plan_cov_tests.rs"
    "protocol_filter_cov_tests.rs"
    "zset_view_cov_tests.rs"
)

deleted=0
for file in "${MERGED_FILES[@]}"; do
    if [ -f "tests/$file" ]; then
        git rm "tests/$file"
        deleted=$((deleted + 1))
        echo "已删除：tests/$file"
    else
        echo "跳过：tests/$file（不存在或已删除）"
    fi
done

echo ""
echo "=== 清理完成 ==="
echo "删除了 $deleted 个已合并的测试文件"
echo ""
echo "下一步：提交变更"
echo "git add -u && git commit -m 'merge(tests): 合并冲突测试文件，删除冗余coverage版本'"
