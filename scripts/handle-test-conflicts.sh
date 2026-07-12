#!/usr/bin/env bash
# 冲突和重复文件处理建议
# 请手动检查后执行相应的命令

# 疑似重复文件 - 请比较内容后决定是否删除
# 检查: diff tests/ffx_engine_deep_boundary_tests.rs tests/与 ffx_engine_boundary_tests.rs 内容相似，可能需要合并
# 如果相同: git rm tests/ffx_engine_deep_boundary_tests.rs
# 如果不同: git mv tests/ffx_engine_deep_boundary_tests.rs tests/ffx_engine_deep_boundary_tests.rs_bak

# 检查: diff tests/hedged_nonce_coverage_tests.rs tests/与 hedged_nonce_tests.rs 内容相似，可能需要合并
# 如果相同: git rm tests/hedged_nonce_coverage_tests.rs
# 如果不同: git mv tests/hedged_nonce_coverage_tests.rs tests/hedged_nonce_coverage_tests.rs_bak

# 检查: diff tests/protocol_response_coverage_tests.rs tests/与 protocol_response_tests.rs 内容相似，可能需要合并
# 如果相同: git rm tests/protocol_response_coverage_tests.rs
# 如果不同: git mv tests/protocol_response_coverage_tests.rs tests/protocol_response_coverage_tests.rs_bak

# 冲突文件 - 需要手动决定处理方式
# 手动检查: tests/adaptive_cache_coverage_tests.rs vs tests/目标文件 adaptive_cache_tests.rs 已存在但内容不同
# 可能需要: git mv tests/adaptive_cache_coverage_tests.rs tests/adaptive_cache_coverage_tests.rs_specific

# 手动检查: tests/aeris_filter_coverage_tests.rs vs tests/目标文件 aeris_filter_tests.rs 已存在但内容不同
# 可能需要: git mv tests/aeris_filter_coverage_tests.rs tests/aeris_filter_coverage_tests.rs_specific

# 手动检查: tests/agent_memory_coverage_tests.rs vs tests/目标文件 agent_memory_tests.rs 已存在但内容不同
# 可能需要: git mv tests/agent_memory_coverage_tests.rs tests/agent_memory_coverage_tests.rs_specific

# 手动检查: tests/audit_log_coverage_tests.rs vs tests/目标文件 audit_log_tests.rs 已存在但内容不同
# 可能需要: git mv tests/audit_log_coverage_tests.rs tests/audit_log_coverage_tests.rs_specific

# 手动检查: tests/cache_filter_plan_coverage_tests.rs vs tests/目标文件 cache_filter_plan_tests.rs 已存在但内容不同
# 可能需要: git mv tests/cache_filter_plan_coverage_tests.rs tests/cache_filter_plan_coverage_tests.rs_specific

# 手动检查: tests/cli_deep_boundary_tests.rs vs tests/目标文件 cli_boundary_tests.rs 已存在但内容不同
# 可能需要: git mv tests/cli_deep_boundary_tests.rs tests/cli_deep_boundary_tests.rs_specific

# 手动检查: tests/crypto_deep_boundary_tests.rs vs tests/目标文件 crypto_boundary_tests.rs 已存在但内容不同
# 可能需要: git mv tests/crypto_deep_boundary_tests.rs tests/crypto_deep_boundary_tests.rs_specific

# 手动检查: tests/entity_graph_coverage_tests.rs vs tests/目标文件 entity_graph_tests.rs 已存在但内容不同
# 可能需要: git mv tests/entity_graph_coverage_tests.rs tests/entity_graph_coverage_tests.rs_specific

# 手动检查: tests/executor_field_security_coverage_tests.rs vs tests/目标文件 executor_field_security_tests.rs 已存在但内容不同
# 可能需要: git mv tests/executor_field_security_coverage_tests.rs tests/executor_field_security_coverage_tests.rs_specific

# 手动检查: tests/executor_pipeline_deep_boundary_tests.rs vs tests/目标文件 executor_pipeline_boundary_tests.rs 已存在但内容不同
# 可能需要: git mv tests/executor_pipeline_deep_boundary_tests.rs tests/executor_pipeline_deep_boundary_tests.rs_specific

# 手动检查: tests/filter_plan_cov_tests.rs vs tests/目标文件 filter_plan_tests.rs 已存在但内容不同
# 可能需要: git mv tests/filter_plan_cov_tests.rs tests/filter_plan_cov_tests.rs_specific

# 手动检查: tests/hybrid_search_coverage_tests.rs vs tests/目标文件 hybrid_search_tests.rs 已存在但内容不同
# 可能需要: git mv tests/hybrid_search_coverage_tests.rs tests/hybrid_search_coverage_tests.rs_specific

# 手动检查: tests/lock_util_coverage_tests.rs vs tests/目标文件 lock_util_tests.rs 已存在但内容不同
# 可能需要: git mv tests/lock_util_coverage_tests.rs tests/lock_util_coverage_tests.rs_specific

# 手动检查: tests/metrics_coverage_tests.rs vs tests/目标文件 metrics_tests.rs 已存在但内容不同
# 可能需要: git mv tests/metrics_coverage_tests.rs tests/metrics_coverage_tests.rs_specific

# 手动检查: tests/plugin_boundary_coverage_tests.rs vs tests/目标文件 plugin_boundary_tests.rs 已存在但内容不同
# 可能需要: git mv tests/plugin_boundary_coverage_tests.rs tests/plugin_boundary_coverage_tests.rs_specific

# 手动检查: tests/plugin_registry_coverage_tests.rs vs tests/目标文件 plugin_registry_tests.rs 已存在但内容不同
# 可能需要: git mv tests/plugin_registry_coverage_tests.rs tests/plugin_registry_coverage_tests.rs_specific

# 手动检查: tests/protocol_filter_cov_tests.rs vs tests/目标文件 protocol_filter_tests.rs 已存在但内容不同
# 可能需要: git mv tests/protocol_filter_cov_tests.rs tests/protocol_filter_cov_tests.rs_specific

# 手动检查: tests/protocol_operation_coverage_tests.rs vs tests/目标文件 protocol_operation_tests.rs 已存在但内容不同
# 可能需要: git mv tests/protocol_operation_coverage_tests.rs tests/protocol_operation_coverage_tests.rs_specific

# 手动检查: tests/protocol_validate_coverage_tests.rs vs tests/目标文件 protocol_validate_tests.rs 已存在但内容不同
# 可能需要: git mv tests/protocol_validate_coverage_tests.rs tests/protocol_validate_coverage_tests.rs_specific

# 手动检查: tests/result_cache_coverage_tests.rs vs tests/目标文件 result_cache_tests.rs 已存在但内容不同
# 可能需要: git mv tests/result_cache_coverage_tests.rs tests/result_cache_coverage_tests.rs_specific

# 手动检查: tests/saga_executor_coverage_tests.rs vs tests/目标文件 saga_executor_tests.rs 已存在但内容不同
# 可能需要: git mv tests/saga_executor_coverage_tests.rs tests/saga_executor_coverage_tests.rs_specific

# 手动检查: tests/storage_core_coverage_tests.rs vs tests/目标文件 storage_core_tests.rs 已存在但内容不同
# 可能需要: git mv tests/storage_core_coverage_tests.rs tests/storage_core_coverage_tests.rs_specific

# 手动检查: tests/storage_materialized_view_coverage_tests.rs vs tests/目标文件 storage_materialized_view_tests.rs 已存在但内容不同
# 可能需要: git mv tests/storage_materialized_view_coverage_tests.rs tests/storage_materialized_view_coverage_tests.rs_specific

# 手动检查: tests/storage_observer_coverage_tests.rs vs tests/目标文件 storage_observer_tests.rs 已存在但内容不同
# 可能需要: git mv tests/storage_observer_coverage_tests.rs tests/storage_observer_coverage_tests.rs_specific

# 手动检查: tests/storage_snapshot_coverage_tests.rs vs tests/目标文件 storage_snapshot_tests.rs 已存在但内容不同
# 可能需要: git mv tests/storage_snapshot_coverage_tests.rs tests/storage_snapshot_coverage_tests.rs_specific

# 手动检查: tests/ttl_coverage_tests.rs vs tests/目标文件 ttl_tests.rs 已存在但内容不同
# 可能需要: git mv tests/ttl_coverage_tests.rs tests/ttl_coverage_tests.rs_specific

# 手动检查: tests/zset_view_cov_tests.rs vs tests/目标文件 zset_view_tests.rs 已存在但内容不同
# 可能需要: git mv tests/zset_view_cov_tests.rs tests/zset_view_cov_tests.rs_specific

