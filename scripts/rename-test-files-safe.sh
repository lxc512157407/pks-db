#!/usr/bin/env bash
# 测试文件重命名脚本 - 基于铁律 17 (安全版)
# 此脚本只重命名不会冲突的文件
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

echo "开始重命名测试文件..."
count=0

if [ -f "tests/aeris_filter_cov_tests.rs" ] && [ ! -f "tests/aeris_filter_tests.rs" ]; then
  git mv "tests/aeris_filter_cov_tests.rs" "tests/aeris_filter_tests.rs"
  count=$((count + 1))
  echo "重命名: aeris_filter_cov_tests.rs -> aeris_filter_tests.rs"
fi
if [ -f "tests/aeris_filter_coverage_tests.rs" ] && [ ! -f "tests/aeris_filter_tests.rs" ]; then
  git mv "tests/aeris_filter_coverage_tests.rs" "tests/aeris_filter_tests.rs"
  count=$((count + 1))
  echo "重命名: aeris_filter_coverage_tests.rs -> aeris_filter_tests.rs"
fi
if [ -f "tests/agent_memory_helpers_coverage_tests.rs" ] && [ ! -f "tests/agent_memory_helpers_tests.rs" ]; then
  git mv "tests/agent_memory_helpers_coverage_tests.rs" "tests/agent_memory_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: agent_memory_helpers_coverage_tests.rs -> agent_memory_helpers_tests.rs"
fi
if [ -f "tests/aggregate_attack_coverage_tests.rs" ] && [ ! -f "tests/aggregate_attack_tests.rs" ]; then
  git mv "tests/aggregate_attack_coverage_tests.rs" "tests/aggregate_attack_tests.rs"
  count=$((count + 1))
  echo "重命名: aggregate_attack_coverage_tests.rs -> aggregate_attack_tests.rs"
fi
if [ -f "tests/approx_query_cache_coverage_tests.rs" ] && [ ! -f "tests/approx_query_cache_tests.rs" ]; then
  git mv "tests/approx_query_cache_coverage_tests.rs" "tests/approx_query_cache_tests.rs"
  count=$((count + 1))
  echo "重命名: approx_query_cache_coverage_tests.rs -> approx_query_cache_tests.rs"
fi
if [ -f "tests/audit_log_helpers_coverage_tests.rs" ] && [ ! -f "tests/audit_log_helpers_tests.rs" ]; then
  git mv "tests/audit_log_helpers_coverage_tests.rs" "tests/audit_log_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: audit_log_helpers_coverage_tests.rs -> audit_log_helpers_tests.rs"
fi
if [ -f "tests/backup_helpers_coverage_tests.rs" ] && [ ! -f "tests/backup_helpers_tests.rs" ]; then
  git mv "tests/backup_helpers_coverage_tests.rs" "tests/backup_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: backup_helpers_coverage_tests.rs -> backup_helpers_tests.rs"
fi
if [ -f "tests/backup_ops_coverage_tests.rs" ] && [ ! -f "tests/backup_ops_tests.rs" ]; then
  git mv "tests/backup_ops_coverage_tests.rs" "tests/backup_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: backup_ops_coverage_tests.rs -> backup_ops_tests.rs"
fi
if [ -f "tests/backup_v3_sections_coverage_tests.rs" ] && [ ! -f "tests/backup_v3_sections_tests.rs" ]; then
  git mv "tests/backup_v3_sections_coverage_tests.rs" "tests/backup_v3_sections_tests.rs"
  count=$((count + 1))
  echo "重命名: backup_v3_sections_coverage_tests.rs -> backup_v3_sections_tests.rs"
fi
if [ -f "tests/basic_scan_coverage_tests.rs" ] && [ ! -f "tests/basic_scan_tests.rs" ]; then
  git mv "tests/basic_scan_coverage_tests.rs" "tests/basic_scan_tests.rs"
  count=$((count + 1))
  echo "重命名: basic_scan_coverage_tests.rs -> basic_scan_tests.rs"
fi
if [ -f "tests/bitcask_backend_insert_coverage_tests.rs" ] && [ ! -f "tests/bitcask_backend_insert_tests.rs" ]; then
  git mv "tests/bitcask_backend_insert_coverage_tests.rs" "tests/bitcask_backend_insert_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_backend_insert_coverage_tests.rs -> bitcask_backend_insert_tests.rs"
fi
if [ -f "tests/bitcask_backend_open_coverage_tests.rs" ] && [ ! -f "tests/bitcask_backend_open_tests.rs" ]; then
  git mv "tests/bitcask_backend_open_coverage_tests.rs" "tests/bitcask_backend_open_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_backend_open_coverage_tests.rs -> bitcask_backend_open_tests.rs"
fi
if [ -f "tests/bitcask_backend_update_coverage_tests.rs" ] && [ ! -f "tests/bitcask_backend_update_tests.rs" ]; then
  git mv "tests/bitcask_backend_update_coverage_tests.rs" "tests/bitcask_backend_update_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_backend_update_coverage_tests.rs -> bitcask_backend_update_tests.rs"
fi
if [ -f "tests/bitcask_critical_bug_hunt_tests.rs" ] && [ ! -f "tests/bitcask_critical_bug_verification_tests.rs" ]; then
  git mv "tests/bitcask_critical_bug_hunt_tests.rs" "tests/bitcask_critical_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_critical_bug_hunt_tests.rs -> bitcask_critical_bug_verification_tests.rs"
fi
if [ -f "tests/bitcask_engine_insert_coverage_tests.rs" ] && [ ! -f "tests/bitcask_engine_insert_tests.rs" ]; then
  git mv "tests/bitcask_engine_insert_coverage_tests.rs" "tests/bitcask_engine_insert_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_engine_insert_coverage_tests.rs -> bitcask_engine_insert_tests.rs"
fi
if [ -f "tests/bitcask_format_encode_coverage_tests.rs" ] && [ ! -f "tests/bitcask_format_encode_tests.rs" ]; then
  git mv "tests/bitcask_format_encode_coverage_tests.rs" "tests/bitcask_format_encode_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_format_encode_coverage_tests.rs -> bitcask_format_encode_tests.rs"
fi
if [ -f "tests/bitcask_get_coverage_tests.rs" ] && [ ! -f "tests/bitcask_get_tests.rs" ]; then
  git mv "tests/bitcask_get_coverage_tests.rs" "tests/bitcask_get_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_get_coverage_tests.rs -> bitcask_get_tests.rs"
fi
if [ -f "tests/bitcask_hash_index_batch_coverage_tests.rs" ] && [ ! -f "tests/bitcask_hash_index_batch_tests.rs" ]; then
  git mv "tests/bitcask_hash_index_batch_coverage_tests.rs" "tests/bitcask_hash_index_batch_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_hash_index_batch_coverage_tests.rs -> bitcask_hash_index_batch_tests.rs"
fi
if [ -f "tests/bitcask_insert_coverage_tests.rs" ] && [ ! -f "tests/bitcask_insert_tests.rs" ]; then
  git mv "tests/bitcask_insert_coverage_tests.rs" "tests/bitcask_insert_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_insert_coverage_tests.rs -> bitcask_insert_tests.rs"
fi
if [ -f "tests/bitcask_journal_core_coverage_tests.rs" ] && [ ! -f "tests/bitcask_journal_core_tests.rs" ]; then
  git mv "tests/bitcask_journal_core_coverage_tests.rs" "tests/bitcask_journal_core_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_journal_core_coverage_tests.rs -> bitcask_journal_core_tests.rs"
fi
if [ -f "tests/bitcask_journal_reader_coverage_tests.rs" ] && [ ! -f "tests/bitcask_journal_reader_tests.rs" ]; then
  git mv "tests/bitcask_journal_reader_coverage_tests.rs" "tests/bitcask_journal_reader_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_journal_reader_coverage_tests.rs -> bitcask_journal_reader_tests.rs"
fi
if [ -f "tests/bitcask_scan_coverage_tests.rs" ] && [ ! -f "tests/bitcask_scan_tests.rs" ]; then
  git mv "tests/bitcask_scan_coverage_tests.rs" "tests/bitcask_scan_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_scan_coverage_tests.rs -> bitcask_scan_tests.rs"
fi
if [ -f "tests/bitcask_vlog_segment_coverage_tests.rs" ] && [ ! -f "tests/bitcask_vlog_segment_tests.rs" ]; then
  git mv "tests/bitcask_vlog_segment_coverage_tests.rs" "tests/bitcask_vlog_segment_tests.rs"
  count=$((count + 1))
  echo "重命名: bitcask_vlog_segment_coverage_tests.rs -> bitcask_vlog_segment_tests.rs"
fi
if [ -f "tests/bloom_coverage_tests.rs" ] && [ ! -f "tests/bloom_tests.rs" ]; then
  git mv "tests/bloom_coverage_tests.rs" "tests/bloom_tests.rs"
  count=$((count + 1))
  echo "重命名: bloom_coverage_tests.rs -> bloom_tests.rs"
fi
if [ -f "tests/bughunt03_crdt_deep_boundary_tests.rs" ] && [ ! -f "tests/bughunt03_crdt_boundary_tests.rs" ]; then
  git mv "tests/bughunt03_crdt_deep_boundary_tests.rs" "tests/bughunt03_crdt_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: bughunt03_crdt_deep_boundary_tests.rs -> bughunt03_crdt_boundary_tests.rs"
fi
if [ -f "tests/cache_api_coverage_tests.rs" ] && [ ! -f "tests/cache_api_tests.rs" ]; then
  git mv "tests/cache_api_coverage_tests.rs" "tests/cache_api_tests.rs"
  count=$((count + 1))
  echo "重命名: cache_api_coverage_tests.rs -> cache_api_tests.rs"
fi
if [ -f "tests/cache_bug_hunt_tests.rs" ] && [ ! -f "tests/cache_bug_verification_tests.rs" ]; then
  git mv "tests/cache_bug_hunt_tests.rs" "tests/cache_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: cache_bug_hunt_tests.rs -> cache_bug_verification_tests.rs"
fi
if [ -f "tests/cache_concurrency_bug_hunt_tests.rs" ] && [ ! -f "tests/cache_concurrency_bug_verification_tests.rs" ]; then
  git mv "tests/cache_concurrency_bug_hunt_tests.rs" "tests/cache_concurrency_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: cache_concurrency_bug_hunt_tests.rs -> cache_concurrency_bug_verification_tests.rs"
fi
if [ -f "tests/cache_helper_coverage_tests.rs" ] && [ ! -f "tests/cache_helper_tests.rs" ]; then
  git mv "tests/cache_helper_coverage_tests.rs" "tests/cache_helper_tests.rs"
  count=$((count + 1))
  echo "重命名: cache_helper_coverage_tests.rs -> cache_helper_tests.rs"
fi
if [ -f "tests/cache_result_cache_coverage_tests.rs" ] && [ ! -f "tests/cache_result_cache_tests.rs" ]; then
  git mv "tests/cache_result_cache_coverage_tests.rs" "tests/cache_result_cache_tests.rs"
  count=$((count + 1))
  echo "重命名: cache_result_cache_coverage_tests.rs -> cache_result_cache_tests.rs"
fi
if [ -f "tests/cache_ttl_bridge_coverage_tests.rs" ] && [ ! -f "tests/cache_ttl_bridge_tests.rs" ]; then
  git mv "tests/cache_ttl_bridge_coverage_tests.rs" "tests/cache_ttl_bridge_tests.rs"
  count=$((count + 1))
  echo "重命名: cache_ttl_bridge_coverage_tests.rs -> cache_ttl_bridge_tests.rs"
fi
if [ -f "tests/cios_coverage_tests.rs" ] && [ ! -f "tests/cios_tests.rs" ]; then
  git mv "tests/cios_coverage_tests.rs" "tests/cios_tests.rs"
  count=$((count + 1))
  echo "重命名: cios_coverage_tests.rs -> cios_tests.rs"
fi
if [ -f "tests/cli_boundary_coverage_tests.rs" ] && [ ! -f "tests/cli_boundary_tests.rs" ]; then
  git mv "tests/cli_boundary_coverage_tests.rs" "tests/cli_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: cli_boundary_coverage_tests.rs -> cli_boundary_tests.rs"
fi
if [ -f "tests/cli_command_coverage_tests.rs" ] && [ ! -f "tests/cli_command_tests.rs" ]; then
  git mv "tests/cli_command_coverage_tests.rs" "tests/cli_command_tests.rs"
  count=$((count + 1))
  echo "重命名: cli_command_coverage_tests.rs -> cli_command_tests.rs"
fi
if [ -f "tests/cli_deep_boundary_tests.rs" ] && [ ! -f "tests/cli_boundary_tests.rs" ]; then
  git mv "tests/cli_deep_boundary_tests.rs" "tests/cli_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: cli_deep_boundary_tests.rs -> cli_boundary_tests.rs"
fi
if [ -f "tests/column_chunk_secure_coverage_tests.rs" ] && [ ! -f "tests/column_chunk_secure_tests.rs" ]; then
  git mv "tests/column_chunk_secure_coverage_tests.rs" "tests/column_chunk_secure_tests.rs"
  count=$((count + 1))
  echo "重命名: column_chunk_secure_coverage_tests.rs -> column_chunk_secure_tests.rs"
fi
if [ -f "tests/columnar_read_coverage_tests.rs" ] && [ ! -f "tests/columnar_read_tests.rs" ]; then
  git mv "tests/columnar_read_coverage_tests.rs" "tests/columnar_read_tests.rs"
  count=$((count + 1))
  echo "重命名: columnar_read_coverage_tests.rs -> columnar_read_tests.rs"
fi
if [ -f "tests/columnar_store_manager_coverage_tests.rs" ] && [ ! -f "tests/columnar_store_manager_tests.rs" ]; then
  git mv "tests/columnar_store_manager_coverage_tests.rs" "tests/columnar_store_manager_tests.rs"
  count=$((count + 1))
  echo "重命名: columnar_store_manager_coverage_tests.rs -> columnar_store_manager_tests.rs"
fi
if [ -f "tests/columnar_write_coverage_tests.rs" ] && [ ! -f "tests/columnar_write_tests.rs" ]; then
  git mv "tests/columnar_write_coverage_tests.rs" "tests/columnar_write_tests.rs"
  count=$((count + 1))
  echo "重命名: columnar_write_coverage_tests.rs -> columnar_write_tests.rs"
fi
if [ -f "tests/compressor_bug_hunt_tests.rs" ] && [ ! -f "tests/compressor_bug_verification_tests.rs" ]; then
  git mv "tests/compressor_bug_hunt_tests.rs" "tests/compressor_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: compressor_bug_hunt_tests.rs -> compressor_bug_verification_tests.rs"
fi
if [ -f "tests/compressor_coverage_tests.rs" ] && [ ! -f "tests/compressor_tests.rs" ]; then
  git mv "tests/compressor_coverage_tests.rs" "tests/compressor_tests.rs"
  count=$((count + 1))
  echo "重命名: compressor_coverage_tests.rs -> compressor_tests.rs"
fi
if [ -f "tests/config_cli_boundary_coverage_tests.rs" ] && [ ! -f "tests/config_cli_boundary_tests.rs" ]; then
  git mv "tests/config_cli_boundary_coverage_tests.rs" "tests/config_cli_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: config_cli_boundary_coverage_tests.rs -> config_cli_boundary_tests.rs"
fi
if [ -f "tests/config_env_override_coverage_tests.rs" ] && [ ! -f "tests/config_env_override_tests.rs" ]; then
  git mv "tests/config_env_override_coverage_tests.rs" "tests/config_env_override_tests.rs"
  count=$((count + 1))
  echo "重命名: config_env_override_coverage_tests.rs -> config_env_override_tests.rs"
fi
if [ -f "tests/config_hierarchy_coverage_tests.rs" ] && [ ! -f "tests/config_hierarchy_tests.rs" ]; then
  git mv "tests/config_hierarchy_coverage_tests.rs" "tests/config_hierarchy_tests.rs"
  count=$((count + 1))
  echo "重命名: config_hierarchy_coverage_tests.rs -> config_hierarchy_tests.rs"
fi
if [ -f "tests/config_override_coverage_tests.rs" ] && [ ! -f "tests/config_override_tests.rs" ]; then
  git mv "tests/config_override_coverage_tests.rs" "tests/config_override_tests.rs"
  count=$((count + 1))
  echo "重命名: config_override_coverage_tests.rs -> config_override_tests.rs"
fi
if [ -f "tests/crack_ivf_core_coverage_tests.rs" ] && [ ! -f "tests/crack_ivf_core_tests.rs" ]; then
  git mv "tests/crack_ivf_core_coverage_tests.rs" "tests/crack_ivf_core_tests.rs"
  count=$((count + 1))
  echo "重命名: crack_ivf_core_coverage_tests.rs -> crack_ivf_core_tests.rs"
fi
if [ -f "tests/crypto_boundary_coverage_tests.rs" ] && [ ! -f "tests/crypto_boundary_tests.rs" ]; then
  git mv "tests/crypto_boundary_coverage_tests.rs" "tests/crypto_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_boundary_coverage_tests.rs -> crypto_boundary_tests.rs"
fi
if [ -f "tests/crypto_constant_time_coverage_tests.rs" ] && [ ! -f "tests/crypto_constant_time_tests.rs" ]; then
  git mv "tests/crypto_constant_time_coverage_tests.rs" "tests/crypto_constant_time_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_constant_time_coverage_tests.rs -> crypto_constant_time_tests.rs"
fi
if [ -f "tests/crypto_deep_boundary_tests.rs" ] && [ ! -f "tests/crypto_boundary_tests.rs" ]; then
  git mv "tests/crypto_deep_boundary_tests.rs" "tests/crypto_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_deep_boundary_tests.rs -> crypto_boundary_tests.rs"
fi
if [ -f "tests/crypto_deep_bug_hunt_tests.rs" ] && [ ! -f "tests/crypto_deep_bug_verification_tests.rs" ]; then
  git mv "tests/crypto_deep_bug_hunt_tests.rs" "tests/crypto_deep_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_deep_bug_hunt_tests.rs -> crypto_deep_bug_verification_tests.rs"
fi
if [ -f "tests/crypto_ec_coverage_tests.rs" ] && [ ! -f "tests/crypto_ec_tests.rs" ]; then
  git mv "tests/crypto_ec_coverage_tests.rs" "tests/crypto_ec_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_ec_coverage_tests.rs -> crypto_ec_tests.rs"
fi
if [ -f "tests/crypto_ec_rcb_coverage_tests.rs" ] && [ ! -f "tests/crypto_ec_rcb_tests.rs" ]; then
  git mv "tests/crypto_ec_rcb_coverage_tests.rs" "tests/crypto_ec_rcb_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_ec_rcb_coverage_tests.rs -> crypto_ec_rcb_tests.rs"
fi
if [ -f "tests/crypto_field_fp12_coverage_tests.rs" ] && [ ! -f "tests/crypto_field_fp12_tests.rs" ]; then
  git mv "tests/crypto_field_fp12_coverage_tests.rs" "tests/crypto_field_fp12_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_field_fp12_coverage_tests.rs -> crypto_field_fp12_tests.rs"
fi
if [ -f "tests/crypto_field_fp4_coverage_tests.rs" ] && [ ! -f "tests/crypto_field_fp4_tests.rs" ]; then
  git mv "tests/crypto_field_fp4_coverage_tests.rs" "tests/crypto_field_fp4_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_field_fp4_coverage_tests.rs -> crypto_field_fp4_tests.rs"
fi
if [ -f "tests/crypto_field_fp6_coverage_tests.rs" ] && [ ! -f "tests/crypto_field_fp6_tests.rs" ]; then
  git mv "tests/crypto_field_fp6_coverage_tests.rs" "tests/crypto_field_fp6_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_field_fp6_coverage_tests.rs -> crypto_field_fp6_tests.rs"
fi
if [ -f "tests/crypto_field_fp_coverage_tests.rs" ] && [ ! -f "tests/crypto_field_fp_tests.rs" ]; then
  git mv "tests/crypto_field_fp_coverage_tests.rs" "tests/crypto_field_fp_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_field_fp_coverage_tests.rs -> crypto_field_fp_tests.rs"
fi
if [ -f "tests/crypto_guard_guard_coverage_tests.rs" ] && [ ! -f "tests/crypto_guard_guard_tests.rs" ]; then
  git mv "tests/crypto_guard_guard_coverage_tests.rs" "tests/crypto_guard_guard_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_guard_guard_coverage_tests.rs -> crypto_guard_guard_tests.rs"
fi
if [ -f "tests/crypto_guard_integrity_coverage_tests.rs" ] && [ ! -f "tests/crypto_guard_integrity_tests.rs" ]; then
  git mv "tests/crypto_guard_integrity_coverage_tests.rs" "tests/crypto_guard_integrity_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_guard_integrity_coverage_tests.rs -> crypto_guard_integrity_tests.rs"
fi
if [ -f "tests/crypto_kdf_coverage_tests.rs" ] && [ ! -f "tests/crypto_kdf_tests.rs" ]; then
  git mv "tests/crypto_kdf_coverage_tests.rs" "tests/crypto_kdf_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_kdf_coverage_tests.rs -> crypto_kdf_tests.rs"
fi
if [ -f "tests/crypto_montgomery_cios_core_coverage_tests.rs" ] && [ ! -f "tests/crypto_montgomery_cios_core_tests.rs" ]; then
  git mv "tests/crypto_montgomery_cios_core_coverage_tests.rs" "tests/crypto_montgomery_cios_core_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_montgomery_cios_core_coverage_tests.rs -> crypto_montgomery_cios_core_tests.rs"
fi
if [ -f "tests/crypto_montgomery_fp6_coverage_tests.rs" ] && [ ! -f "tests/crypto_montgomery_fp6_tests.rs" ]; then
  git mv "tests/crypto_montgomery_fp6_coverage_tests.rs" "tests/crypto_montgomery_fp6_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_montgomery_fp6_coverage_tests.rs -> crypto_montgomery_fp6_tests.rs"
fi
if [ -f "tests/crypto_montgomery_types_fp12_coverage_tests.rs" ] && [ ! -f "tests/crypto_montgomery_types_fp12_tests.rs" ]; then
  git mv "tests/crypto_montgomery_types_fp12_coverage_tests.rs" "tests/crypto_montgomery_types_fp12_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_montgomery_types_fp12_coverage_tests.rs -> crypto_montgomery_types_fp12_tests.rs"
fi
if [ -f "tests/crypto_montgomery_types_fp2_coverage_tests.rs" ] && [ ! -f "tests/crypto_montgomery_types_fp2_tests.rs" ]; then
  git mv "tests/crypto_montgomery_types_fp2_coverage_tests.rs" "tests/crypto_montgomery_types_fp2_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_montgomery_types_fp2_coverage_tests.rs -> crypto_montgomery_types_fp2_tests.rs"
fi
if [ -f "tests/crypto_montgomery_types_fp6_coverage_tests.rs" ] && [ ! -f "tests/crypto_montgomery_types_fp6_tests.rs" ]; then
  git mv "tests/crypto_montgomery_types_fp6_coverage_tests.rs" "tests/crypto_montgomery_types_fp6_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_montgomery_types_fp6_coverage_tests.rs -> crypto_montgomery_types_fp6_tests.rs"
fi
if [ -f "tests/crypto_montgomery_types_fp_coverage_tests.rs" ] && [ ! -f "tests/crypto_montgomery_types_fp_tests.rs" ]; then
  git mv "tests/crypto_montgomery_types_fp_coverage_tests.rs" "tests/crypto_montgomery_types_fp_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_montgomery_types_fp_coverage_tests.rs -> crypto_montgomery_types_fp_tests.rs"
fi
if [ -f "tests/crypto_montgomery_wide_coverage_tests.rs" ] && [ ! -f "tests/crypto_montgomery_wide_tests.rs" ]; then
  git mv "tests/crypto_montgomery_wide_coverage_tests.rs" "tests/crypto_montgomery_wide_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_montgomery_wide_coverage_tests.rs -> crypto_montgomery_wide_tests.rs"
fi
if [ -f "tests/crypto_retry_coverage_tests.rs" ] && [ ! -f "tests/crypto_retry_tests.rs" ]; then
  git mv "tests/crypto_retry_coverage_tests.rs" "tests/crypto_retry_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_retry_coverage_tests.rs -> crypto_retry_tests.rs"
fi
if [ -f "tests/crypto_rng_coverage_tests.rs" ] && [ ! -f "tests/crypto_rng_tests.rs" ]; then
  git mv "tests/crypto_rng_coverage_tests.rs" "tests/crypto_rng_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_rng_coverage_tests.rs -> crypto_rng_tests.rs"
fi
if [ -f "tests/crypto_safegcd_coverage_tests.rs" ] && [ ! -f "tests/crypto_safegcd_tests.rs" ]; then
  git mv "tests/crypto_safegcd_coverage_tests.rs" "tests/crypto_safegcd_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_safegcd_coverage_tests.rs -> crypto_safegcd_tests.rs"
fi
if [ -f "tests/crypto_sm2_encrypt_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm2_encrypt_tests.rs" ]; then
  git mv "tests/crypto_sm2_encrypt_coverage_tests.rs" "tests/crypto_sm2_encrypt_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm2_encrypt_coverage_tests.rs -> crypto_sm2_encrypt_tests.rs"
fi
if [ -f "tests/crypto_sm2_key_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm2_key_tests.rs" ]; then
  git mv "tests/crypto_sm2_key_coverage_tests.rs" "tests/crypto_sm2_key_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm2_key_coverage_tests.rs -> crypto_sm2_key_tests.rs"
fi
if [ -f "tests/crypto_sm2_sign_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm2_sign_tests.rs" ]; then
  git mv "tests/crypto_sm2_sign_coverage_tests.rs" "tests/crypto_sm2_sign_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm2_sign_coverage_tests.rs -> crypto_sm2_sign_tests.rs"
fi
if [ -f "tests/crypto_sm3_core_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm3_core_tests.rs" ]; then
  git mv "tests/crypto_sm3_core_coverage_tests.rs" "tests/crypto_sm3_core_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm3_core_coverage_tests.rs -> crypto_sm3_core_tests.rs"
fi
if [ -f "tests/crypto_sm3_hash_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm3_hash_tests.rs" ]; then
  git mv "tests/crypto_sm3_hash_coverage_tests.rs" "tests/crypto_sm3_hash_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm3_hash_coverage_tests.rs -> crypto_sm3_hash_tests.rs"
fi
if [ -f "tests/crypto_sm3_hash_helpers_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm3_hash_helpers_tests.rs" ]; then
  git mv "tests/crypto_sm3_hash_helpers_coverage_tests.rs" "tests/crypto_sm3_hash_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm3_hash_helpers_coverage_tests.rs -> crypto_sm3_hash_helpers_tests.rs"
fi
if [ -f "tests/crypto_sm4_gcm_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm4_gcm_tests.rs" ]; then
  git mv "tests/crypto_sm4_gcm_coverage_tests.rs" "tests/crypto_sm4_gcm_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm4_gcm_coverage_tests.rs -> crypto_sm4_gcm_tests.rs"
fi
if [ -f "tests/crypto_sm9_frobenius_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm9_frobenius_tests.rs" ]; then
  git mv "tests/crypto_sm9_frobenius_coverage_tests.rs" "tests/crypto_sm9_frobenius_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm9_frobenius_coverage_tests.rs -> crypto_sm9_frobenius_tests.rs"
fi
if [ -f "tests/crypto_sm9_g1_scalar_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm9_g1_scalar_tests.rs" ]; then
  git mv "tests/crypto_sm9_g1_scalar_coverage_tests.rs" "tests/crypto_sm9_g1_scalar_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm9_g1_scalar_coverage_tests.rs -> crypto_sm9_g1_scalar_tests.rs"
fi
if [ -f "tests/crypto_sm9_g2_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm9_g2_tests.rs" ]; then
  git mv "tests/crypto_sm9_g2_coverage_tests.rs" "tests/crypto_sm9_g2_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm9_g2_coverage_tests.rs -> crypto_sm9_g2_tests.rs"
fi
if [ -f "tests/crypto_sm9_session_coverage_tests.rs" ] && [ ! -f "tests/crypto_sm9_session_tests.rs" ]; then
  git mv "tests/crypto_sm9_session_coverage_tests.rs" "tests/crypto_sm9_session_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_sm9_session_coverage_tests.rs -> crypto_sm9_session_tests.rs"
fi
if [ -f "tests/crypto_u256_coverage_tests.rs" ] && [ ! -f "tests/crypto_u256_tests.rs" ]; then
  git mv "tests/crypto_u256_coverage_tests.rs" "tests/crypto_u256_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_u256_coverage_tests.rs -> crypto_u256_tests.rs"
fi
if [ -f "tests/crypto_u256_helpers_coverage_tests.rs" ] && [ ! -f "tests/crypto_u256_helpers_tests.rs" ]; then
  git mv "tests/crypto_u256_helpers_coverage_tests.rs" "tests/crypto_u256_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_u256_helpers_coverage_tests.rs -> crypto_u256_helpers_tests.rs"
fi
if [ -f "tests/crypto_u512_coverage_tests.rs" ] && [ ! -f "tests/crypto_u512_tests.rs" ]; then
  git mv "tests/crypto_u512_coverage_tests.rs" "tests/crypto_u512_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_u512_coverage_tests.rs -> crypto_u512_tests.rs"
fi
if [ -f "tests/crypto_u512_div_coverage_tests.rs" ] && [ ! -f "tests/crypto_u512_div_tests.rs" ]; then
  git mv "tests/crypto_u512_div_coverage_tests.rs" "tests/crypto_u512_div_tests.rs"
  count=$((count + 1))
  echo "重命名: crypto_u512_div_coverage_tests.rs -> crypto_u512_div_tests.rs"
fi
if [ -f "tests/delta_coverage_tests.rs" ] && [ ! -f "tests/delta_tests.rs" ]; then
  git mv "tests/delta_coverage_tests.rs" "tests/delta_tests.rs"
  count=$((count + 1))
  echo "重命名: delta_coverage_tests.rs -> delta_tests.rs"
fi
if [ -f "tests/direct_scan_helpers_coverage_tests.rs" ] && [ ! -f "tests/direct_scan_helpers_tests.rs" ]; then
  git mv "tests/direct_scan_helpers_coverage_tests.rs" "tests/direct_scan_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: direct_scan_helpers_coverage_tests.rs -> direct_scan_helpers_tests.rs"
fi
if [ -f "tests/diskann_index_coverage_tests.rs" ] && [ ! -f "tests/diskann_index_tests.rs" ]; then
  git mv "tests/diskann_index_coverage_tests.rs" "tests/diskann_index_tests.rs"
  count=$((count + 1))
  echo "重命名: diskann_index_coverage_tests.rs -> diskann_index_tests.rs"
fi
if [ -f "tests/dispatch_coverage_tests.rs" ] && [ ! -f "tests/dispatch_tests.rs" ]; then
  git mv "tests/dispatch_coverage_tests.rs" "tests/dispatch_tests.rs"
  count=$((count + 1))
  echo "重命名: dispatch_coverage_tests.rs -> dispatch_tests.rs"
fi
if [ -f "tests/dispatch_guard_coverage_tests.rs" ] && [ ! -f "tests/dispatch_guard_tests.rs" ]; then
  git mv "tests/dispatch_guard_coverage_tests.rs" "tests/dispatch_guard_tests.rs"
  count=$((count + 1))
  echo "重命名: dispatch_guard_coverage_tests.rs -> dispatch_guard_tests.rs"
fi
if [ -f "tests/dispatch_route_coverage_tests.rs" ] && [ ! -f "tests/dispatch_route_tests.rs" ]; then
  git mv "tests/dispatch_route_coverage_tests.rs" "tests/dispatch_route_tests.rs"
  count=$((count + 1))
  echo "重命名: dispatch_route_coverage_tests.rs -> dispatch_route_tests.rs"
fi
if [ -f "tests/dispatch_validate_coverage_tests.rs" ] && [ ! -f "tests/dispatch_validate_tests.rs" ]; then
  git mv "tests/dispatch_validate_coverage_tests.rs" "tests/dispatch_validate_tests.rs"
  count=$((count + 1))
  echo "重命名: dispatch_validate_coverage_tests.rs -> dispatch_validate_tests.rs"
fi
if [ -f "tests/distance_gpu_coverage_tests.rs" ] && [ ! -f "tests/distance_gpu_tests.rs" ]; then
  git mv "tests/distance_gpu_coverage_tests.rs" "tests/distance_gpu_tests.rs"
  count=$((count + 1))
  echo "重命名: distance_gpu_coverage_tests.rs -> distance_gpu_tests.rs"
fi
if [ -f "tests/drift_adwin_bug_hunt_tests.rs" ] && [ ! -f "tests/drift_adwin_bug_verification_tests.rs" ]; then
  git mv "tests/drift_adwin_bug_hunt_tests.rs" "tests/drift_adwin_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: drift_adwin_bug_hunt_tests.rs -> drift_adwin_bug_verification_tests.rs"
fi
if [ -f "tests/engine_boundary_coverage_tests.rs" ] && [ ! -f "tests/engine_boundary_tests.rs" ]; then
  git mv "tests/engine_boundary_coverage_tests.rs" "tests/engine_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: engine_boundary_coverage_tests.rs -> engine_boundary_tests.rs"
fi
if [ -f "tests/engine_builder_coverage_tests.rs" ] && [ ! -f "tests/engine_builder_tests.rs" ]; then
  git mv "tests/engine_builder_coverage_tests.rs" "tests/engine_builder_tests.rs"
  count=$((count + 1))
  echo "重命名: engine_builder_coverage_tests.rs -> engine_builder_tests.rs"
fi
if [ -f "tests/engine_config_coverage_tests.rs" ] && [ ! -f "tests/engine_config_tests.rs" ]; then
  git mv "tests/engine_config_coverage_tests.rs" "tests/engine_config_tests.rs"
  count=$((count + 1))
  echo "重命名: engine_config_coverage_tests.rs -> engine_config_tests.rs"
fi
if [ -f "tests/engine_config_holder_coverage_tests.rs" ] && [ ! -f "tests/engine_config_holder_tests.rs" ]; then
  git mv "tests/engine_config_holder_coverage_tests.rs" "tests/engine_config_holder_tests.rs"
  count=$((count + 1))
  echo "重命名: engine_config_holder_coverage_tests.rs -> engine_config_holder_tests.rs"
fi
if [ -f "tests/engine_entity_persist_coverage_tests.rs" ] && [ ! -f "tests/engine_entity_persist_tests.rs" ]; then
  git mv "tests/engine_entity_persist_coverage_tests.rs" "tests/engine_entity_persist_tests.rs"
  count=$((count + 1))
  echo "重命名: engine_entity_persist_coverage_tests.rs -> engine_entity_persist_tests.rs"
fi
if [ -f "tests/engine_vector_persist_coverage_tests.rs" ] && [ ! -f "tests/engine_vector_persist_tests.rs" ]; then
  git mv "tests/engine_vector_persist_coverage_tests.rs" "tests/engine_vector_persist_tests.rs"
  count=$((count + 1))
  echo "重命名: engine_vector_persist_coverage_tests.rs -> engine_vector_persist_tests.rs"
fi
if [ -f "tests/ensemble_bloom_learner_coverage_tests.rs" ] && [ ! -f "tests/ensemble_bloom_learner_tests.rs" ]; then
  git mv "tests/ensemble_bloom_learner_coverage_tests.rs" "tests/ensemble_bloom_learner_tests.rs"
  count=$((count + 1))
  echo "重命名: ensemble_bloom_learner_coverage_tests.rs -> ensemble_bloom_learner_tests.rs"
fi
if [ -f "tests/entity_entity_def_coverage_tests.rs" ] && [ ! -f "tests/entity_entity_def_tests.rs" ]; then
  git mv "tests/entity_entity_def_coverage_tests.rs" "tests/entity_entity_def_tests.rs"
  count=$((count + 1))
  echo "重命名: entity_entity_def_coverage_tests.rs -> entity_entity_def_tests.rs"
fi
if [ -f "tests/entity_field_coverage_tests.rs" ] && [ ! -f "tests/entity_field_tests.rs" ]; then
  git mv "tests/entity_field_coverage_tests.rs" "tests/entity_field_tests.rs"
  count=$((count + 1))
  echo "重命名: entity_field_coverage_tests.rs -> entity_field_tests.rs"
fi
if [ -f "tests/entity_graph_bug_hunt_tests.rs" ] && [ ! -f "tests/entity_graph_bug_verification_tests.rs" ]; then
  git mv "tests/entity_graph_bug_hunt_tests.rs" "tests/entity_graph_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: entity_graph_bug_hunt_tests.rs -> entity_graph_bug_verification_tests.rs"
fi
if [ -f "tests/entity_persist_bug_hunt_tests.rs" ] && [ ! -f "tests/entity_persist_bug_verification_tests.rs" ]; then
  git mv "tests/entity_persist_bug_hunt_tests.rs" "tests/entity_persist_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: entity_persist_bug_hunt_tests.rs -> entity_persist_bug_verification_tests.rs"
fi
if [ -f "tests/entity_registry_coverage_tests.rs" ] && [ ! -f "tests/entity_registry_tests.rs" ]; then
  git mv "tests/entity_registry_coverage_tests.rs" "tests/entity_registry_tests.rs"
  count=$((count + 1))
  echo "重命名: entity_registry_coverage_tests.rs -> entity_registry_tests.rs"
fi
if [ -f "tests/entity_relation_coverage_tests.rs" ] && [ ! -f "tests/entity_relation_tests.rs" ]; then
  git mv "tests/entity_relation_coverage_tests.rs" "tests/entity_relation_tests.rs"
  count=$((count + 1))
  echo "重命名: entity_relation_coverage_tests.rs -> entity_relation_tests.rs"
fi
if [ -f "tests/entity_schema_coverage_tests.rs" ] && [ ! -f "tests/entity_schema_tests.rs" ]; then
  git mv "tests/entity_schema_coverage_tests.rs" "tests/entity_schema_tests.rs"
  count=$((count + 1))
  echo "重命名: entity_schema_coverage_tests.rs -> entity_schema_tests.rs"
fi
if [ -f "tests/event_coverage_tests.rs" ] && [ ! -f "tests/event_tests.rs" ]; then
  git mv "tests/event_coverage_tests.rs" "tests/event_tests.rs"
  count=$((count + 1))
  echo "重命名: event_coverage_tests.rs -> event_tests.rs"
fi
if [ -f "tests/execution_ffx_engine_coverage_tests.rs" ] && [ ! -f "tests/execution_ffx_engine_tests.rs" ]; then
  git mv "tests/execution_ffx_engine_coverage_tests.rs" "tests/execution_ffx_engine_tests.rs"
  count=$((count + 1))
  echo "重命名: execution_ffx_engine_coverage_tests.rs -> execution_ffx_engine_tests.rs"
fi
if [ -f "tests/executor_admin_coverage_tests.rs" ] && [ ! -f "tests/executor_admin_tests.rs" ]; then
  git mv "tests/executor_admin_coverage_tests.rs" "tests/executor_admin_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_admin_coverage_tests.rs -> executor_admin_tests.rs"
fi
if [ -f "tests/executor_aggregate_coverage_tests.rs" ] && [ ! -f "tests/executor_aggregate_tests.rs" ]; then
  git mv "tests/executor_aggregate_coverage_tests.rs" "tests/executor_aggregate_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_aggregate_coverage_tests.rs -> executor_aggregate_tests.rs"
fi
if [ -f "tests/executor_auto_embed_coverage_tests.rs" ] && [ ! -f "tests/executor_auto_embed_tests.rs" ]; then
  git mv "tests/executor_auto_embed_coverage_tests.rs" "tests/executor_auto_embed_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_auto_embed_coverage_tests.rs -> executor_auto_embed_tests.rs"
fi
if [ -f "tests/executor_call_coverage_tests.rs" ] && [ ! -f "tests/executor_call_tests.rs" ]; then
  git mv "tests/executor_call_coverage_tests.rs" "tests/executor_call_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_call_coverage_tests.rs -> executor_call_tests.rs"
fi
if [ -f "tests/executor_camal_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_camal_ops_tests.rs" ]; then
  git mv "tests/executor_camal_ops_coverage_tests.rs" "tests/executor_camal_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_camal_ops_coverage_tests.rs -> executor_camal_ops_tests.rs"
fi
if [ -f "tests/executor_columnar_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_columnar_ops_tests.rs" ]; then
  git mv "tests/executor_columnar_ops_coverage_tests.rs" "tests/executor_columnar_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_columnar_ops_coverage_tests.rs -> executor_columnar_ops_tests.rs"
fi
if [ -f "tests/executor_compound_coverage_tests.rs" ] && [ ! -f "tests/executor_compound_tests.rs" ]; then
  git mv "tests/executor_compound_coverage_tests.rs" "tests/executor_compound_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_compound_coverage_tests.rs -> executor_compound_tests.rs"
fi
if [ -f "tests/executor_compound_single_table_coverage_tests.rs" ] && [ ! -f "tests/executor_compound_single_table_tests.rs" ]; then
  git mv "tests/executor_compound_single_table_coverage_tests.rs" "tests/executor_compound_single_table_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_compound_single_table_coverage_tests.rs -> executor_compound_single_table_tests.rs"
fi
if [ -f "tests/executor_crud_coverage_tests.rs" ] && [ ! -f "tests/executor_crud_tests.rs" ]; then
  git mv "tests/executor_crud_coverage_tests.rs" "tests/executor_crud_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_crud_coverage_tests.rs -> executor_crud_tests.rs"
fi
if [ -f "tests/executor_crud_functionality_coverage_tests.rs" ] && [ ! -f "tests/executor_crud_functionality_tests.rs" ]; then
  git mv "tests/executor_crud_functionality_coverage_tests.rs" "tests/executor_crud_functionality_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_crud_functionality_coverage_tests.rs -> executor_crud_functionality_tests.rs"
fi
if [ -f "tests/executor_crud_simple_coverage_tests.rs" ] && [ ! -f "tests/executor_crud_simple_tests.rs" ]; then
  git mv "tests/executor_crud_simple_coverage_tests.rs" "tests/executor_crud_simple_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_crud_simple_coverage_tests.rs -> executor_crud_simple_tests.rs"
fi
if [ -f "tests/executor_dedup_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_dedup_ops_tests.rs" ]; then
  git mv "tests/executor_dedup_ops_coverage_tests.rs" "tests/executor_dedup_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_dedup_ops_coverage_tests.rs -> executor_dedup_ops_tests.rs"
fi
if [ -f "tests/executor_delete_coverage_tests.rs" ] && [ ! -f "tests/executor_delete_tests.rs" ]; then
  git mv "tests/executor_delete_coverage_tests.rs" "tests/executor_delete_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_delete_coverage_tests.rs -> executor_delete_tests.rs"
fi
if [ -f "tests/executor_diskann_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_diskann_ops_tests.rs" ]; then
  git mv "tests/executor_diskann_ops_coverage_tests.rs" "tests/executor_diskann_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_diskann_ops_coverage_tests.rs -> executor_diskann_ops_tests.rs"
fi
if [ -f "tests/executor_dispatch_coverage_tests.rs" ] && [ ! -f "tests/executor_dispatch_tests.rs" ]; then
  git mv "tests/executor_dispatch_coverage_tests.rs" "tests/executor_dispatch_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_dispatch_coverage_tests.rs -> executor_dispatch_tests.rs"
fi
if [ -f "tests/executor_dispatch_post_coverage_tests.rs" ] && [ ! -f "tests/executor_dispatch_post_tests.rs" ]; then
  git mv "tests/executor_dispatch_post_coverage_tests.rs" "tests/executor_dispatch_post_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_dispatch_post_coverage_tests.rs -> executor_dispatch_post_tests.rs"
fi
if [ -f "tests/executor_dispatch_validate_coverage_tests.rs" ] && [ ! -f "tests/executor_dispatch_validate_tests.rs" ]; then
  git mv "tests/executor_dispatch_validate_coverage_tests.rs" "tests/executor_dispatch_validate_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_dispatch_validate_coverage_tests.rs -> executor_dispatch_validate_tests.rs"
fi
if [ -f "tests/executor_drop_table_coverage_tests.rs" ] && [ ! -f "tests/executor_drop_table_tests.rs" ]; then
  git mv "tests/executor_drop_table_coverage_tests.rs" "tests/executor_drop_table_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_drop_table_coverage_tests.rs -> executor_drop_table_tests.rs"
fi
if [ -f "tests/executor_graph_altindex_camal_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_graph_altindex_camal_ops_tests.rs" ]; then
  git mv "tests/executor_graph_altindex_camal_ops_coverage_tests.rs" "tests/executor_graph_altindex_camal_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_graph_altindex_camal_ops_coverage_tests.rs -> executor_graph_altindex_camal_ops_tests.rs"
fi
if [ -f "tests/executor_graph_rag_coverage_tests.rs" ] && [ ! -f "tests/executor_graph_rag_tests.rs" ]; then
  git mv "tests/executor_graph_rag_coverage_tests.rs" "tests/executor_graph_rag_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_graph_rag_coverage_tests.rs -> executor_graph_rag_tests.rs"
fi
if [ -f "tests/executor_insert_coverage_tests.rs" ] && [ ! -f "tests/executor_insert_tests.rs" ]; then
  git mv "tests/executor_insert_coverage_tests.rs" "tests/executor_insert_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_insert_coverage_tests.rs -> executor_insert_tests.rs"
fi
if [ -f "tests/executor_kg_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_kg_ops_tests.rs" ]; then
  git mv "tests/executor_kg_ops_coverage_tests.rs" "tests/executor_kg_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_kg_ops_coverage_tests.rs -> executor_kg_ops_tests.rs"
fi
if [ -f "tests/executor_kg_reasoning_coverage_tests.rs" ] && [ ! -f "tests/executor_kg_reasoning_tests.rs" ]; then
  git mv "tests/executor_kg_reasoning_coverage_tests.rs" "tests/executor_kg_reasoning_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_kg_reasoning_coverage_tests.rs -> executor_kg_reasoning_tests.rs"
fi
if [ -f "tests/executor_saga_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_saga_ops_tests.rs" ]; then
  git mv "tests/executor_saga_ops_coverage_tests.rs" "tests/executor_saga_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_saga_ops_coverage_tests.rs -> executor_saga_ops_tests.rs"
fi
if [ -f "tests/executor_select_coverage_tests.rs" ] && [ ! -f "tests/executor_select_tests.rs" ]; then
  git mv "tests/executor_select_coverage_tests.rs" "tests/executor_select_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_select_coverage_tests.rs -> executor_select_tests.rs"
fi
if [ -f "tests/executor_select_gsi_coverage_tests.rs" ] && [ ! -f "tests/executor_select_gsi_tests.rs" ]; then
  git mv "tests/executor_select_gsi_coverage_tests.rs" "tests/executor_select_gsi_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_select_gsi_coverage_tests.rs -> executor_select_gsi_tests.rs"
fi
if [ -f "tests/executor_select_postprocess_coverage_tests.rs" ] && [ ! -f "tests/executor_select_postprocess_tests.rs" ]; then
  git mv "tests/executor_select_postprocess_coverage_tests.rs" "tests/executor_select_postprocess_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_select_postprocess_coverage_tests.rs -> executor_select_postprocess_tests.rs"
fi
if [ -f "tests/executor_state_coverage_tests.rs" ] && [ ! -f "tests/executor_state_tests.rs" ]; then
  git mv "tests/executor_state_coverage_tests.rs" "tests/executor_state_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_state_coverage_tests.rs -> executor_state_tests.rs"
fi
if [ -f "tests/executor_text_hybrid_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_text_hybrid_ops_tests.rs" ]; then
  git mv "tests/executor_text_hybrid_ops_coverage_tests.rs" "tests/executor_text_hybrid_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_text_hybrid_ops_coverage_tests.rs -> executor_text_hybrid_ops_tests.rs"
fi
if [ -f "tests/executor_transaction_coverage_tests.rs" ] && [ ! -f "tests/executor_transaction_tests.rs" ]; then
  git mv "tests/executor_transaction_coverage_tests.rs" "tests/executor_transaction_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_transaction_coverage_tests.rs -> executor_transaction_tests.rs"
fi
if [ -f "tests/executor_update_coverage_tests.rs" ] && [ ! -f "tests/executor_update_tests.rs" ]; then
  git mv "tests/executor_update_coverage_tests.rs" "tests/executor_update_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_update_coverage_tests.rs -> executor_update_tests.rs"
fi
if [ -f "tests/executor_utils_coverage_tests.rs" ] && [ ! -f "tests/executor_utils_tests.rs" ]; then
  git mv "tests/executor_utils_coverage_tests.rs" "tests/executor_utils_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_utils_coverage_tests.rs -> executor_utils_tests.rs"
fi
if [ -f "tests/executor_vector_search_ops_coverage_tests.rs" ] && [ ! -f "tests/executor_vector_search_ops_tests.rs" ]; then
  git mv "tests/executor_vector_search_ops_coverage_tests.rs" "tests/executor_vector_search_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: executor_vector_search_ops_coverage_tests.rs -> executor_vector_search_ops_tests.rs"
fi
if [ -f "tests/fast_scan_coverage_tests.rs" ] && [ ! -f "tests/fast_scan_tests.rs" ]; then
  git mv "tests/fast_scan_coverage_tests.rs" "tests/fast_scan_tests.rs"
  count=$((count + 1))
  echo "重命名: fast_scan_coverage_tests.rs -> fast_scan_tests.rs"
fi
if [ -f "tests/ffi_coverage_tests.rs" ] && [ ! -f "tests/ffi_tests.rs" ]; then
  git mv "tests/ffi_coverage_tests.rs" "tests/ffi_tests.rs"
  count=$((count + 1))
  echo "重命名: ffi_coverage_tests.rs -> ffi_tests.rs"
fi
if [ -f "tests/field_index_bitmap_coverage_tests.rs" ] && [ ! -f "tests/field_index_bitmap_tests.rs" ]; then
  git mv "tests/field_index_bitmap_coverage_tests.rs" "tests/field_index_bitmap_tests.rs"
  count=$((count + 1))
  echo "重命名: field_index_bitmap_coverage_tests.rs -> field_index_bitmap_tests.rs"
fi
if [ -f "tests/field_index_index_coverage_tests.rs" ] && [ ! -f "tests/field_index_index_tests.rs" ]; then
  git mv "tests/field_index_index_coverage_tests.rs" "tests/field_index_index_tests.rs"
  count=$((count + 1))
  echo "重命名: field_index_index_coverage_tests.rs -> field_index_index_tests.rs"
fi
if [ -f "tests/field_index_manager_coverage_tests.rs" ] && [ ! -f "tests/field_index_manager_tests.rs" ]; then
  git mv "tests/field_index_manager_coverage_tests.rs" "tests/field_index_manager_tests.rs"
  count=$((count + 1))
  echo "重命名: field_index_manager_coverage_tests.rs -> field_index_manager_tests.rs"
fi
if [ -f "tests/filter_optimizer_coverage_tests.rs" ] && [ ! -f "tests/filter_optimizer_tests.rs" ]; then
  git mv "tests/filter_optimizer_coverage_tests.rs" "tests/filter_optimizer_tests.rs"
  count=$((count + 1))
  echo "重命名: filter_optimizer_coverage_tests.rs -> filter_optimizer_tests.rs"
fi
if [ -f "tests/filtered_scan_coverage_tests.rs" ] && [ ! -f "tests/filtered_scan_tests.rs" ]; then
  git mv "tests/filtered_scan_coverage_tests.rs" "tests/filtered_scan_tests.rs"
  count=$((count + 1))
  echo "重命名: filtered_scan_coverage_tests.rs -> filtered_scan_tests.rs"
fi
if [ -f "tests/format_constants_coverage_tests.rs" ] && [ ! -f "tests/format_constants_tests.rs" ]; then
  git mv "tests/format_constants_coverage_tests.rs" "tests/format_constants_tests.rs"
  count=$((count + 1))
  echo "重命名: format_constants_coverage_tests.rs -> format_constants_tests.rs"
fi
if [ -f "tests/gc_worker_coverage_tests.rs" ] && [ ! -f "tests/gc_worker_tests.rs" ]; then
  git mv "tests/gc_worker_coverage_tests.rs" "tests/gc_worker_tests.rs"
  count=$((count + 1))
  echo "重命名: gc_worker_coverage_tests.rs -> gc_worker_tests.rs"
fi
if [ -f "tests/global_index_coverage_tests.rs" ] && [ ! -f "tests/global_index_tests.rs" ]; then
  git mv "tests/global_index_coverage_tests.rs" "tests/global_index_tests.rs"
  count=$((count + 1))
  echo "重命名: global_index_coverage_tests.rs -> global_index_tests.rs"
fi
if [ -f "tests/gptuner_coverage_tests.rs" ] && [ ! -f "tests/gptuner_tests.rs" ]; then
  git mv "tests/gptuner_coverage_tests.rs" "tests/gptuner_tests.rs"
  count=$((count + 1))
  echo "重命名: gptuner_coverage_tests.rs -> gptuner_tests.rs"
fi
if [ -f "tests/gpu_executor_coverage_tests.rs" ] && [ ! -f "tests/gpu_executor_tests.rs" ]; then
  git mv "tests/gpu_executor_coverage_tests.rs" "tests/gpu_executor_tests.rs"
  count=$((count + 1))
  echo "重命名: gpu_executor_coverage_tests.rs -> gpu_executor_tests.rs"
fi
if [ -f "tests/graph_ops_coverage_tests.rs" ] && [ ! -f "tests/graph_ops_tests.rs" ]; then
  git mv "tests/graph_ops_coverage_tests.rs" "tests/graph_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: graph_ops_coverage_tests.rs -> graph_ops_tests.rs"
fi
if [ -f "tests/graph_rag_extractor_coverage_tests.rs" ] && [ ! -f "tests/graph_rag_extractor_tests.rs" ]; then
  git mv "tests/graph_rag_extractor_coverage_tests.rs" "tests/graph_rag_extractor_tests.rs"
  count=$((count + 1))
  echo "重命名: graph_rag_extractor_coverage_tests.rs -> graph_rag_extractor_tests.rs"
fi
if [ -f "tests/hash_index_coverage_tests.rs" ] && [ ! -f "tests/hash_index_tests.rs" ]; then
  git mv "tests/hash_index_coverage_tests.rs" "tests/hash_index_tests.rs"
  count=$((count + 1))
  echo "重命名: hash_index_coverage_tests.rs -> hash_index_tests.rs"
fi
if [ -f "tests/hire_coverage_tests.rs" ] && [ ! -f "tests/hire_tests.rs" ]; then
  git mv "tests/hire_coverage_tests.rs" "tests/hire_tests.rs"
  count=$((count + 1))
  echo "重命名: hire_coverage_tests.rs -> hire_tests.rs"
fi
if [ -f "tests/hnsw_insert_coverage_tests.rs" ] && [ ! -f "tests/hnsw_insert_tests.rs" ]; then
  git mv "tests/hnsw_insert_coverage_tests.rs" "tests/hnsw_insert_tests.rs"
  count=$((count + 1))
  echo "重命名: hnsw_insert_coverage_tests.rs -> hnsw_insert_tests.rs"
fi
if [ -f "tests/hnsw_merge_coverage_tests.rs" ] && [ ! -f "tests/hnsw_merge_tests.rs" ]; then
  git mv "tests/hnsw_merge_coverage_tests.rs" "tests/hnsw_merge_tests.rs"
  count=$((count + 1))
  echo "重命名: hnsw_merge_coverage_tests.rs -> hnsw_merge_tests.rs"
fi
if [ -f "tests/hnsw_search_coverage_tests.rs" ] && [ ! -f "tests/hnsw_search_tests.rs" ]; then
  git mv "tests/hnsw_search_coverage_tests.rs" "tests/hnsw_search_tests.rs"
  count=$((count + 1))
  echo "重命名: hnsw_search_coverage_tests.rs -> hnsw_search_tests.rs"
fi
if [ -f "tests/hnsw_types_coverage_tests.rs" ] && [ ! -f "tests/hnsw_types_tests.rs" ]; then
  git mv "tests/hnsw_types_coverage_tests.rs" "tests/hnsw_types_tests.rs"
  count=$((count + 1))
  echo "重命名: hnsw_types_coverage_tests.rs -> hnsw_types_tests.rs"
fi
if [ -f "tests/hnsw_types_shg_coverage_tests.rs" ] && [ ! -f "tests/hnsw_types_shg_tests.rs" ]; then
  git mv "tests/hnsw_types_shg_coverage_tests.rs" "tests/hnsw_types_shg_tests.rs"
  count=$((count + 1))
  echo "重命名: hnsw_types_shg_coverage_tests.rs -> hnsw_types_shg_tests.rs"
fi
if [ -f "tests/join_operations_coverage_tests.rs" ] && [ ! -f "tests/join_operations_tests.rs" ]; then
  git mv "tests/join_operations_coverage_tests.rs" "tests/join_operations_tests.rs"
  count=$((count + 1))
  echo "重命名: join_operations_coverage_tests.rs -> join_operations_tests.rs"
fi
if [ -f "tests/journal_core_coverage_tests.rs" ] && [ ! -f "tests/journal_core_tests.rs" ]; then
  git mv "tests/journal_core_coverage_tests.rs" "tests/journal_core_tests.rs"
  count=$((count + 1))
  echo "重命名: journal_core_coverage_tests.rs -> journal_core_tests.rs"
fi
if [ -f "tests/kg_ops_coverage_tests.rs" ] && [ ! -f "tests/kg_ops_tests.rs" ]; then
  git mv "tests/kg_ops_coverage_tests.rs" "tests/kg_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: kg_ops_coverage_tests.rs -> kg_ops_tests.rs"
fi
if [ -f "tests/kg_reasoner_manager_coverage_tests.rs" ] && [ ! -f "tests/kg_reasoner_manager_tests.rs" ]; then
  git mv "tests/kg_reasoner_manager_coverage_tests.rs" "tests/kg_reasoner_manager_tests.rs"
  count=$((count + 1))
  echo "重命名: kg_reasoner_manager_coverage_tests.rs -> kg_reasoner_manager_tests.rs"
fi
if [ -f "tests/kg_reasoner_reasoning_coverage_tests.rs" ] && [ ! -f "tests/kg_reasoner_reasoning_tests.rs" ]; then
  git mv "tests/kg_reasoner_reasoning_coverage_tests.rs" "tests/kg_reasoner_reasoning_tests.rs"
  count=$((count + 1))
  echo "重命名: kg_reasoner_reasoning_coverage_tests.rs -> kg_reasoner_reasoning_tests.rs"
fi
if [ -f "tests/learned_index_coverage_tests.rs" ] && [ ! -f "tests/learned_index_tests.rs" ]; then
  git mv "tests/learned_index_coverage_tests.rs" "tests/learned_index_tests.rs"
  count=$((count + 1))
  echo "重命名: learned_index_coverage_tests.rs -> learned_index_tests.rs"
fi
if [ -f "tests/materialized_view_coverage_tests.rs" ] && [ ! -f "tests/materialized_view_tests.rs" ]; then
  git mv "tests/materialized_view_coverage_tests.rs" "tests/materialized_view_tests.rs"
  count=$((count + 1))
  echo "重命名: materialized_view_coverage_tests.rs -> materialized_view_tests.rs"
fi
if [ -f "tests/mcp_core_functionality_coverage_tests.rs" ] && [ ! -f "tests/mcp_core_functionality_tests.rs" ]; then
  git mv "tests/mcp_core_functionality_coverage_tests.rs" "tests/mcp_core_functionality_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_core_functionality_coverage_tests.rs -> mcp_core_functionality_tests.rs"
fi
if [ -f "tests/mcp_coverage_tests.rs" ] && [ ! -f "tests/mcp_tests.rs" ]; then
  git mv "tests/mcp_coverage_tests.rs" "tests/mcp_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_coverage_tests.rs -> mcp_tests.rs"
fi
if [ -f "tests/mcp_handlers_coverage_tests.rs" ] && [ ! -f "tests/mcp_handlers_tests.rs" ]; then
  git mv "tests/mcp_handlers_coverage_tests.rs" "tests/mcp_handlers_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_handlers_coverage_tests.rs -> mcp_handlers_tests.rs"
fi
if [ -f "tests/mcp_handlers_helpers_coverage_tests.rs" ] && [ ! -f "tests/mcp_handlers_helpers_tests.rs" ]; then
  git mv "tests/mcp_handlers_helpers_coverage_tests.rs" "tests/mcp_handlers_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_handlers_helpers_coverage_tests.rs -> mcp_handlers_helpers_tests.rs"
fi
if [ -f "tests/mcp_http_core_coverage_tests.rs" ] && [ ! -f "tests/mcp_http_core_tests.rs" ]; then
  git mv "tests/mcp_http_core_coverage_tests.rs" "tests/mcp_http_core_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_http_core_coverage_tests.rs -> mcp_http_core_tests.rs"
fi
if [ -f "tests/mcp_http_deep_boundary_tests.rs" ] && [ ! -f "tests/mcp_http_boundary_tests.rs" ]; then
  git mv "tests/mcp_http_deep_boundary_tests.rs" "tests/mcp_http_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_http_deep_boundary_tests.rs -> mcp_http_boundary_tests.rs"
fi
if [ -f "tests/mcp_http_security_bug_hunt_tests.rs" ] && [ ! -f "tests/mcp_http_security_bug_verification_tests.rs" ]; then
  git mv "tests/mcp_http_security_bug_hunt_tests.rs" "tests/mcp_http_security_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_http_security_bug_hunt_tests.rs -> mcp_http_security_bug_verification_tests.rs"
fi
if [ -f "tests/mcp_http_simple_coverage_tests.rs" ] && [ ! -f "tests/mcp_http_simple_tests.rs" ]; then
  git mv "tests/mcp_http_simple_coverage_tests.rs" "tests/mcp_http_simple_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_http_simple_coverage_tests.rs -> mcp_http_simple_tests.rs"
fi
if [ -f "tests/mcp_http_sse_coverage_tests.rs" ] && [ ! -f "tests/mcp_http_sse_tests.rs" ]; then
  git mv "tests/mcp_http_sse_coverage_tests.rs" "tests/mcp_http_sse_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_http_sse_coverage_tests.rs -> mcp_http_sse_tests.rs"
fi
if [ -f "tests/mcp_http_transport_coverage_tests.rs" ] && [ ! -f "tests/mcp_http_transport_tests.rs" ]; then
  git mv "tests/mcp_http_transport_coverage_tests.rs" "tests/mcp_http_transport_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_http_transport_coverage_tests.rs -> mcp_http_transport_tests.rs"
fi
if [ -f "tests/mcp_input_validation_coverage_tests.rs" ] && [ ! -f "tests/mcp_input_validation_tests.rs" ]; then
  git mv "tests/mcp_input_validation_coverage_tests.rs" "tests/mcp_input_validation_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_input_validation_coverage_tests.rs -> mcp_input_validation_tests.rs"
fi
if [ -f "tests/mcp_jsonrpc_coverage_tests.rs" ] && [ ! -f "tests/mcp_jsonrpc_tests.rs" ]; then
  git mv "tests/mcp_jsonrpc_coverage_tests.rs" "tests/mcp_jsonrpc_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_jsonrpc_coverage_tests.rs -> mcp_jsonrpc_tests.rs"
fi
if [ -f "tests/mcp_registry_coverage_tests.rs" ] && [ ! -f "tests/mcp_registry_tests.rs" ]; then
  git mv "tests/mcp_registry_coverage_tests.rs" "tests/mcp_registry_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_registry_coverage_tests.rs -> mcp_registry_tests.rs"
fi
if [ -f "tests/mcp_server_tools_coverage_tests.rs" ] && [ ! -f "tests/mcp_server_tools_tests.rs" ]; then
  git mv "tests/mcp_server_tools_coverage_tests.rs" "tests/mcp_server_tools_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_server_tools_coverage_tests.rs -> mcp_server_tools_tests.rs"
fi
if [ -f "tests/mcp_server_tools_route_coverage_tests.rs" ] && [ ! -f "tests/mcp_server_tools_route_tests.rs" ]; then
  git mv "tests/mcp_server_tools_route_coverage_tests.rs" "tests/mcp_server_tools_route_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_server_tools_route_coverage_tests.rs -> mcp_server_tools_route_tests.rs"
fi
if [ -f "tests/mcp_tools_admin_coverage_tests.rs" ] && [ ! -f "tests/mcp_tools_admin_tests.rs" ]; then
  git mv "tests/mcp_tools_admin_coverage_tests.rs" "tests/mcp_tools_admin_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_tools_admin_coverage_tests.rs -> mcp_tools_admin_tests.rs"
fi
if [ -f "tests/mcp_tools_call_dsqp_coverage_tests.rs" ] && [ ! -f "tests/mcp_tools_call_dsqp_tests.rs" ]; then
  git mv "tests/mcp_tools_call_dsqp_coverage_tests.rs" "tests/mcp_tools_call_dsqp_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_tools_call_dsqp_coverage_tests.rs -> mcp_tools_call_dsqp_tests.rs"
fi
if [ -f "tests/mcp_tools_route_coverage_tests.rs" ] && [ ! -f "tests/mcp_tools_route_tests.rs" ]; then
  git mv "tests/mcp_tools_route_coverage_tests.rs" "tests/mcp_tools_route_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_tools_route_coverage_tests.rs -> mcp_tools_route_tests.rs"
fi
if [ -f "tests/mcp_tools_transact_coverage_tests.rs" ] && [ ! -f "tests/mcp_tools_transact_tests.rs" ]; then
  git mv "tests/mcp_tools_transact_coverage_tests.rs" "tests/mcp_tools_transact_tests.rs"
  count=$((count + 1))
  echo "重命名: mcp_tools_transact_coverage_tests.rs -> mcp_tools_transact_tests.rs"
fi
if [ -f "tests/miller_loop_coverage_tests.rs" ] && [ ! -f "tests/miller_loop_tests.rs" ]; then
  git mv "tests/miller_loop_coverage_tests.rs" "tests/miller_loop_tests.rs"
  count=$((count + 1))
  echo "重命名: miller_loop_coverage_tests.rs -> miller_loop_tests.rs"
fi
if [ -f "tests/net_guard_ssrf_bug_hunt_tests.rs" ] && [ ! -f "tests/net_guard_ssrf_bug_verification_tests.rs" ]; then
  git mv "tests/net_guard_ssrf_bug_hunt_tests.rs" "tests/net_guard_ssrf_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: net_guard_ssrf_bug_hunt_tests.rs -> net_guard_ssrf_bug_verification_tests.rs"
fi
if [ -f "tests/normalize_coverage_tests.rs" ] && [ ! -f "tests/normalize_tests.rs" ]; then
  git mv "tests/normalize_coverage_tests.rs" "tests/normalize_tests.rs"
  count=$((count + 1))
  echo "重命名: normalize_coverage_tests.rs -> normalize_tests.rs"
fi
if [ -f "tests/operation_coverage_tests.rs" ] && [ ! -f "tests/operation_tests.rs" ]; then
  git mv "tests/operation_coverage_tests.rs" "tests/operation_tests.rs"
  count=$((count + 1))
  echo "重命名: operation_coverage_tests.rs -> operation_tests.rs"
fi
if [ -f "tests/pairing_helpers_coverage_tests.rs" ] && [ ! -f "tests/pairing_helpers_tests.rs" ]; then
  git mv "tests/pairing_helpers_coverage_tests.rs" "tests/pairing_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: pairing_helpers_coverage_tests.rs -> pairing_helpers_tests.rs"
fi
if [ -f "tests/paper_operations_helpers_coverage_tests.rs" ] && [ ! -f "tests/paper_operations_helpers_tests.rs" ]; then
  git mv "tests/paper_operations_helpers_coverage_tests.rs" "tests/paper_operations_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: paper_operations_helpers_coverage_tests.rs -> paper_operations_helpers_tests.rs"
fi
if [ -f "tests/pax_blocks_coverage_tests.rs" ] && [ ! -f "tests/pax_blocks_tests.rs" ]; then
  git mv "tests/pax_blocks_coverage_tests.rs" "tests/pax_blocks_tests.rs"
  count=$((count + 1))
  echo "重命名: pax_blocks_coverage_tests.rs -> pax_blocks_tests.rs"
fi
if [ -f "tests/pax_compress_codec_coverage_tests.rs" ] && [ ! -f "tests/pax_compress_codec_tests.rs" ]; then
  git mv "tests/pax_compress_codec_coverage_tests.rs" "tests/pax_compress_codec_tests.rs"
  count=$((count + 1))
  echo "重命名: pax_compress_codec_coverage_tests.rs -> pax_compress_codec_tests.rs"
fi
if [ -f "tests/pax_scan_filter_coverage_tests.rs" ] && [ ! -f "tests/pax_scan_filter_tests.rs" ]; then
  git mv "tests/pax_scan_filter_coverage_tests.rs" "tests/pax_scan_filter_tests.rs"
  count=$((count + 1))
  echo "重命名: pax_scan_filter_coverage_tests.rs -> pax_scan_filter_tests.rs"
fi
if [ -f "tests/pax_table_coverage_tests.rs" ] && [ ! -f "tests/pax_table_tests.rs" ]; then
  git mv "tests/pax_table_coverage_tests.rs" "tests/pax_table_tests.rs"
  count=$((count + 1))
  echo "重命名: pax_table_coverage_tests.rs -> pax_table_tests.rs"
fi
if [ -f "tests/pax_table_scan_coverage_tests.rs" ] && [ ! -f "tests/pax_table_scan_tests.rs" ]; then
  git mv "tests/pax_table_scan_coverage_tests.rs" "tests/pax_table_scan_tests.rs"
  count=$((count + 1))
  echo "重命名: pax_table_scan_coverage_tests.rs -> pax_table_scan_tests.rs"
fi
if [ -f "tests/pax_wal_manager_coverage_tests.rs" ] && [ ! -f "tests/pax_wal_manager_tests.rs" ]; then
  git mv "tests/pax_wal_manager_coverage_tests.rs" "tests/pax_wal_manager_tests.rs"
  count=$((count + 1))
  echo "重命名: pax_wal_manager_coverage_tests.rs -> pax_wal_manager_tests.rs"
fi
if [ -f "tests/pax_wal_types_coverage_tests.rs" ] && [ ! -f "tests/pax_wal_types_tests.rs" ]; then
  git mv "tests/pax_wal_types_coverage_tests.rs" "tests/pax_wal_types_tests.rs"
  count=$((count + 1))
  echo "重命名: pax_wal_types_coverage_tests.rs -> pax_wal_types_tests.rs"
fi
if [ -f "tests/pdx_layout_coverage_tests.rs" ] && [ ! -f "tests/pdx_layout_tests.rs" ]; then
  git mv "tests/pdx_layout_coverage_tests.rs" "tests/pdx_layout_tests.rs"
  count=$((count + 1))
  echo "重命名: pdx_layout_coverage_tests.rs -> pdx_layout_tests.rs"
fi
if [ -f "tests/pipeline_core_builder_coverage_tests.rs" ] && [ ! -f "tests/pipeline_core_builder_tests.rs" ]; then
  git mv "tests/pipeline_core_builder_coverage_tests.rs" "tests/pipeline_core_builder_tests.rs"
  count=$((count + 1))
  echo "重命名: pipeline_core_builder_coverage_tests.rs -> pipeline_core_builder_tests.rs"
fi
if [ -f "tests/pipeline_parallel_coverage_tests.rs" ] && [ ! -f "tests/pipeline_parallel_tests.rs" ]; then
  git mv "tests/pipeline_parallel_coverage_tests.rs" "tests/pipeline_parallel_tests.rs"
  count=$((count + 1))
  echo "重命名: pipeline_parallel_coverage_tests.rs -> pipeline_parallel_tests.rs"
fi
if [ -f "tests/pipeline_serial_coverage_tests.rs" ] && [ ! -f "tests/pipeline_serial_tests.rs" ]; then
  git mv "tests/pipeline_serial_coverage_tests.rs" "tests/pipeline_serial_tests.rs"
  count=$((count + 1))
  echo "重命名: pipeline_serial_coverage_tests.rs -> pipeline_serial_tests.rs"
fi
if [ -f "tests/pks_backend_filter_coverage_tests.rs" ] && [ ! -f "tests/pks_backend_filter_tests.rs" ]; then
  git mv "tests/pks_backend_filter_coverage_tests.rs" "tests/pks_backend_filter_tests.rs"
  count=$((count + 1))
  echo "重命名: pks_backend_filter_coverage_tests.rs -> pks_backend_filter_tests.rs"
fi
if [ -f "tests/pks_backend_serialize_coverage_tests.rs" ] && [ ! -f "tests/pks_backend_serialize_tests.rs" ]; then
  git mv "tests/pks_backend_serialize_coverage_tests.rs" "tests/pks_backend_serialize_tests.rs"
  count=$((count + 1))
  echo "重命名: pks_backend_serialize_coverage_tests.rs -> pks_backend_serialize_tests.rs"
fi
if [ -f "tests/pks_backend_transaction_coverage_tests.rs" ] && [ ! -f "tests/pks_backend_transaction_tests.rs" ]; then
  git mv "tests/pks_backend_transaction_coverage_tests.rs" "tests/pks_backend_transaction_tests.rs"
  count=$((count + 1))
  echo "重命名: pks_backend_transaction_coverage_tests.rs -> pks_backend_transaction_tests.rs"
fi
if [ -f "tests/pks_backend_utils_filter_coverage_tests.rs" ] && [ ! -f "tests/pks_backend_utils_filter_tests.rs" ]; then
  git mv "tests/pks_backend_utils_filter_coverage_tests.rs" "tests/pks_backend_utils_filter_tests.rs"
  count=$((count + 1))
  echo "重命名: pks_backend_utils_filter_coverage_tests.rs -> pks_backend_utils_filter_tests.rs"
fi
if [ -f "tests/pla_coverage_tests.rs" ] && [ ! -f "tests/pla_tests.rs" ]; then
  git mv "tests/pla_coverage_tests.rs" "tests/pla_tests.rs"
  count=$((count + 1))
  echo "重命名: pla_coverage_tests.rs -> pla_tests.rs"
fi
if [ -f "tests/plan0_bm25_coverage_tests.rs" ] && [ ! -f "tests/plan0_bm25_tests.rs" ]; then
  git mv "tests/plan0_bm25_coverage_tests.rs" "tests/plan0_bm25_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_bm25_coverage_tests.rs -> plan0_bm25_tests.rs"
fi
if [ -f "tests/plan0_crud_coverage_tests.rs" ] && [ ! -f "tests/plan0_crud_tests.rs" ]; then
  git mv "tests/plan0_crud_coverage_tests.rs" "tests/plan0_crud_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_crud_coverage_tests.rs -> plan0_crud_tests.rs"
fi
if [ -f "tests/plan0_crypto_coverage_tests.rs" ] && [ ! -f "tests/plan0_crypto_tests.rs" ]; then
  git mv "tests/plan0_crypto_coverage_tests.rs" "tests/plan0_crypto_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_crypto_coverage_tests.rs -> plan0_crypto_tests.rs"
fi
if [ -f "tests/plan0_filter_coverage_tests.rs" ] && [ ! -f "tests/plan0_filter_tests.rs" ]; then
  git mv "tests/plan0_filter_coverage_tests.rs" "tests/plan0_filter_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_filter_coverage_tests.rs -> plan0_filter_tests.rs"
fi
if [ -f "tests/plan0_ivf_pq_coverage_tests.rs" ] && [ ! -f "tests/plan0_ivf_pq_tests.rs" ]; then
  git mv "tests/plan0_ivf_pq_coverage_tests.rs" "tests/plan0_ivf_pq_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_ivf_pq_coverage_tests.rs -> plan0_ivf_pq_tests.rs"
fi
if [ -f "tests/plan0_transaction_coverage_tests.rs" ] && [ ! -f "tests/plan0_transaction_tests.rs" ]; then
  git mv "tests/plan0_transaction_coverage_tests.rs" "tests/plan0_transaction_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_transaction_coverage_tests.rs -> plan0_transaction_tests.rs"
fi
if [ -f "tests/plan0_txn_coverage_tests.rs" ] && [ ! -f "tests/plan0_txn_tests.rs" ]; then
  git mv "tests/plan0_txn_coverage_tests.rs" "tests/plan0_txn_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_txn_coverage_tests.rs -> plan0_txn_tests.rs"
fi
if [ -f "tests/plan0_vector_coverage_tests.rs" ] && [ ! -f "tests/plan0_vector_tests.rs" ]; then
  git mv "tests/plan0_vector_coverage_tests.rs" "tests/plan0_vector_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_vector_coverage_tests.rs -> plan0_vector_tests.rs"
fi
if [ -f "tests/plan0_vector_router_coverage_tests.rs" ] && [ ! -f "tests/plan0_vector_router_tests.rs" ]; then
  git mv "tests/plan0_vector_router_coverage_tests.rs" "tests/plan0_vector_router_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_vector_router_coverage_tests.rs -> plan0_vector_router_tests.rs"
fi
if [ -f "tests/plan0_zone_map_coverage_tests.rs" ] && [ ! -f "tests/plan0_zone_map_tests.rs" ]; then
  git mv "tests/plan0_zone_map_coverage_tests.rs" "tests/plan0_zone_map_tests.rs"
  count=$((count + 1))
  echo "重命名: plan0_zone_map_coverage_tests.rs -> plan0_zone_map_tests.rs"
fi
if [ -f "tests/planner_core_coverage_tests.rs" ] && [ ! -f "tests/planner_core_tests.rs" ]; then
  git mv "tests/planner_core_coverage_tests.rs" "tests/planner_core_tests.rs"
  count=$((count + 1))
  echo "重命名: planner_core_coverage_tests.rs -> planner_core_tests.rs"
fi
if [ -f "tests/plugin_protocol_coverage_tests.rs" ] && [ ! -f "tests/plugin_protocol_tests.rs" ]; then
  git mv "tests/plugin_protocol_coverage_tests.rs" "tests/plugin_protocol_tests.rs"
  count=$((count + 1))
  echo "重命名: plugin_protocol_coverage_tests.rs -> plugin_protocol_tests.rs"
fi
if [ -f "tests/plugin_storage_coverage_tests.rs" ] && [ ! -f "tests/plugin_storage_tests.rs" ]; then
  git mv "tests/plugin_storage_coverage_tests.rs" "tests/plugin_storage_tests.rs"
  count=$((count + 1))
  echo "重命名: plugin_storage_coverage_tests.rs -> plugin_storage_tests.rs"
fi
if [ -f "tests/pq_codec_coverage_tests.rs" ] && [ ! -f "tests/pq_codec_tests.rs" ]; then
  git mv "tests/pq_codec_coverage_tests.rs" "tests/pq_codec_tests.rs"
  count=$((count + 1))
  echo "重命名: pq_codec_coverage_tests.rs -> pq_codec_tests.rs"
fi
if [ -f "tests/protocol_audit_log_coverage_tests.rs" ] && [ ! -f "tests/protocol_audit_log_tests.rs" ]; then
  git mv "tests/protocol_audit_log_coverage_tests.rs" "tests/protocol_audit_log_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_audit_log_coverage_tests.rs -> protocol_audit_log_tests.rs"
fi
if [ -f "tests/protocol_audit_log_helpers_coverage_tests.rs" ] && [ ! -f "tests/protocol_audit_log_helpers_tests.rs" ]; then
  git mv "tests/protocol_audit_log_helpers_coverage_tests.rs" "tests/protocol_audit_log_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_audit_log_helpers_coverage_tests.rs -> protocol_audit_log_helpers_tests.rs"
fi
if [ -f "tests/protocol_coverage_tests.rs" ] && [ ! -f "tests/protocol_tests.rs" ]; then
  git mv "tests/protocol_coverage_tests.rs" "tests/protocol_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_coverage_tests.rs -> protocol_tests.rs"
fi
if [ -f "tests/protocol_event_coverage_tests.rs" ] && [ ! -f "tests/protocol_event_tests.rs" ]; then
  git mv "tests/protocol_event_coverage_tests.rs" "tests/protocol_event_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_event_coverage_tests.rs -> protocol_event_tests.rs"
fi
if [ -f "tests/protocol_filter_bug_hunt_tests.rs" ] && [ ! -f "tests/protocol_filter_bug_verification_tests.rs" ]; then
  git mv "tests/protocol_filter_bug_hunt_tests.rs" "tests/protocol_filter_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_filter_bug_hunt_tests.rs -> protocol_filter_bug_verification_tests.rs"
fi
if [ -f "tests/protocol_operation_helpers_coverage_tests.rs" ] && [ ! -f "tests/protocol_operation_helpers_tests.rs" ]; then
  git mv "tests/protocol_operation_helpers_coverage_tests.rs" "tests/protocol_operation_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_operation_helpers_coverage_tests.rs -> protocol_operation_helpers_tests.rs"
fi
if [ -f "tests/protocol_response_batch_coverage_tests.rs" ] && [ ! -f "tests/protocol_response_batch_tests.rs" ]; then
  git mv "tests/protocol_response_batch_coverage_tests.rs" "tests/protocol_response_batch_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_response_batch_coverage_tests.rs -> protocol_response_batch_tests.rs"
fi
if [ -f "tests/protocol_response_builders_coverage_tests.rs" ] && [ ! -f "tests/protocol_response_builders_tests.rs" ]; then
  git mv "tests/protocol_response_builders_coverage_tests.rs" "tests/protocol_response_builders_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_response_builders_coverage_tests.rs -> protocol_response_builders_tests.rs"
fi
if [ -f "tests/protocol_response_error_code_coverage_tests.rs" ] && [ ! -f "tests/protocol_response_error_code_tests.rs" ]; then
  git mv "tests/protocol_response_error_code_coverage_tests.rs" "tests/protocol_response_error_code_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_response_error_code_coverage_tests.rs -> protocol_response_error_code_tests.rs"
fi
if [ -f "tests/protocol_response_error_coverage_tests.rs" ] && [ ! -f "tests/protocol_response_error_tests.rs" ]; then
  git mv "tests/protocol_response_error_coverage_tests.rs" "tests/protocol_response_error_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_response_error_coverage_tests.rs -> protocol_response_error_tests.rs"
fi
if [ -f "tests/protocol_response_warning_coverage_tests.rs" ] && [ ! -f "tests/protocol_response_warning_tests.rs" ]; then
  git mv "tests/protocol_response_warning_coverage_tests.rs" "tests/protocol_response_warning_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_response_warning_coverage_tests.rs -> protocol_response_warning_tests.rs"
fi
if [ -f "tests/protocol_types_coverage_tests.rs" ] && [ ! -f "tests/protocol_types_tests.rs" ]; then
  git mv "tests/protocol_types_coverage_tests.rs" "tests/protocol_types_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_types_coverage_tests.rs -> protocol_types_tests.rs"
fi
if [ -f "tests/protocol_zero_coverage_tests.rs" ] && [ ! -f "tests/protocol_zero_tests.rs" ]; then
  git mv "tests/protocol_zero_coverage_tests.rs" "tests/protocol_zero_tests.rs"
  count=$((count + 1))
  echo "重命名: protocol_zero_coverage_tests.rs -> protocol_zero_tests.rs"
fi
if [ -f "tests/quake_adaptive_selector_coverage_tests.rs" ] && [ ! -f "tests/quake_adaptive_selector_tests.rs" ]; then
  git mv "tests/quake_adaptive_selector_coverage_tests.rs" "tests/quake_adaptive_selector_tests.rs"
  count=$((count + 1))
  echo "重命名: quake_adaptive_selector_coverage_tests.rs -> quake_adaptive_selector_tests.rs"
fi
if [ -f "tests/quake_selector_coverage_tests.rs" ] && [ ! -f "tests/quake_selector_tests.rs" ]; then
  git mv "tests/quake_selector_coverage_tests.rs" "tests/quake_selector_tests.rs"
  count=$((count + 1))
  echo "重命名: quake_selector_coverage_tests.rs -> quake_selector_tests.rs"
fi
if [ -f "tests/r17_approximate_query_bug_hunt_tests.rs" ] && [ ! -f "tests/r17_approximate_query_bug_verification_tests.rs" ]; then
  git mv "tests/r17_approximate_query_bug_hunt_tests.rs" "tests/r17_approximate_query_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: r17_approximate_query_bug_hunt_tests.rs -> r17_approximate_query_bug_verification_tests.rs"
fi
if [ -f "tests/r17_binary_codec_bug_hunt_tests.rs" ] && [ ! -f "tests/r17_binary_codec_bug_verification_tests.rs" ]; then
  git mv "tests/r17_binary_codec_bug_hunt_tests.rs" "tests/r17_binary_codec_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: r17_binary_codec_bug_hunt_tests.rs -> r17_binary_codec_bug_verification_tests.rs"
fi
if [ -f "tests/r18_adaptive_cache_bug_hunt_tests.rs" ] && [ ! -f "tests/r18_adaptive_cache_bug_verification_tests.rs" ]; then
  git mv "tests/r18_adaptive_cache_bug_hunt_tests.rs" "tests/r18_adaptive_cache_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: r18_adaptive_cache_bug_hunt_tests.rs -> r18_adaptive_cache_bug_verification_tests.rs"
fi
if [ -f "tests/r18_alt_index_bug_hunt_tests.rs" ] && [ ! -f "tests/r18_alt_index_bug_verification_tests.rs" ]; then
  git mv "tests/r18_alt_index_bug_hunt_tests.rs" "tests/r18_alt_index_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: r18_alt_index_bug_hunt_tests.rs -> r18_alt_index_bug_verification_tests.rs"
fi
if [ -f "tests/r18_bitcask_insert_bug_hunt_tests.rs" ] && [ ! -f "tests/r18_bitcask_insert_bug_verification_tests.rs" ]; then
  git mv "tests/r18_bitcask_insert_bug_hunt_tests.rs" "tests/r18_bitcask_insert_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: r18_bitcask_insert_bug_hunt_tests.rs -> r18_bitcask_insert_bug_verification_tests.rs"
fi
if [ -f "tests/range_index_coverage_tests.rs" ] && [ ! -f "tests/range_index_tests.rs" ]; then
  git mv "tests/range_index_coverage_tests.rs" "tests/range_index_tests.rs"
  count=$((count + 1))
  echo "重命名: range_index_coverage_tests.rs -> range_index_tests.rs"
fi
if [ -f "tests/region_manager_ops_coverage_tests.rs" ] && [ ! -f "tests/region_manager_ops_tests.rs" ]; then
  git mv "tests/region_manager_ops_coverage_tests.rs" "tests/region_manager_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: region_manager_ops_coverage_tests.rs -> region_manager_ops_tests.rs"
fi
if [ -f "tests/response_batch_coverage_tests.rs" ] && [ ! -f "tests/response_batch_tests.rs" ]; then
  git mv "tests/response_batch_coverage_tests.rs" "tests/response_batch_tests.rs"
  count=$((count + 1))
  echo "重命名: response_batch_coverage_tests.rs -> response_batch_tests.rs"
fi
if [ -f "tests/response_error_code_coverage_tests.rs" ] && [ ! -f "tests/response_error_code_tests.rs" ]; then
  git mv "tests/response_error_code_coverage_tests.rs" "tests/response_error_code_tests.rs"
  count=$((count + 1))
  echo "重命名: response_error_code_coverage_tests.rs -> response_error_code_tests.rs"
fi
if [ -f "tests/response_error_coverage_tests.rs" ] && [ ! -f "tests/response_error_tests.rs" ]; then
  git mv "tests/response_error_coverage_tests.rs" "tests/response_error_tests.rs"
  count=$((count + 1))
  echo "重命名: response_error_coverage_tests.rs -> response_error_tests.rs"
fi
if [ -f "tests/response_warning_coverage_tests.rs" ] && [ ! -f "tests/response_warning_tests.rs" ]; then
  git mv "tests/response_warning_coverage_tests.rs" "tests/response_warning_tests.rs"
  count=$((count + 1))
  echo "重命名: response_warning_coverage_tests.rs -> response_warning_tests.rs"
fi
if [ -f "tests/rng_coverage_tests.rs" ] && [ ! -f "tests/rng_tests.rs" ]; then
  git mv "tests/rng_coverage_tests.rs" "tests/rng_tests.rs"
  count=$((count + 1))
  echo "重命名: rng_coverage_tests.rs -> rng_tests.rs"
fi
if [ -f "tests/round18_mcp_comprehensive_coverage_tests.rs" ] && [ ! -f "tests/round18_mcp_comprehensive_tests.rs" ]; then
  git mv "tests/round18_mcp_comprehensive_coverage_tests.rs" "tests/round18_mcp_comprehensive_tests.rs"
  count=$((count + 1))
  echo "重命名: round18_mcp_comprehensive_coverage_tests.rs -> round18_mcp_comprehensive_tests.rs"
fi
if [ -f "tests/round25_boundary_bug_hunt_tests.rs" ] && [ ! -f "tests/round25_boundary_bug_verification_tests.rs" ]; then
  git mv "tests/round25_boundary_bug_hunt_tests.rs" "tests/round25_boundary_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: round25_boundary_bug_hunt_tests.rs -> round25_boundary_bug_verification_tests.rs"
fi
if [ -f "tests/round41_engine_coverage_tests.rs" ] && [ ! -f "tests/round41_engine_tests.rs" ]; then
  git mv "tests/round41_engine_coverage_tests.rs" "tests/round41_engine_tests.rs"
  count=$((count + 1))
  echo "重命名: round41_engine_coverage_tests.rs -> round41_engine_tests.rs"
fi
if [ -f "tests/round42_executor_coverage_tests.rs" ] && [ ! -f "tests/round42_executor_tests.rs" ]; then
  git mv "tests/round42_executor_coverage_tests.rs" "tests/round42_executor_tests.rs"
  count=$((count + 1))
  echo "重命名: round42_executor_coverage_tests.rs -> round42_executor_tests.rs"
fi
if [ -f "tests/router_core_coverage_tests.rs" ] && [ ! -f "tests/router_core_tests.rs" ]; then
  git mv "tests/router_core_coverage_tests.rs" "tests/router_core_tests.rs"
  count=$((count + 1))
  echo "重命名: router_core_coverage_tests.rs -> router_core_tests.rs"
fi
if [ -f "tests/row_codec_coverage_tests.rs" ] && [ ! -f "tests/row_codec_tests.rs" ]; then
  git mv "tests/row_codec_coverage_tests.rs" "tests/row_codec_tests.rs"
  count=$((count + 1))
  echo "重命名: row_codec_coverage_tests.rs -> row_codec_tests.rs"
fi
if [ -f "tests/saga_ops_coverage_tests.rs" ] && [ ! -f "tests/saga_ops_tests.rs" ]; then
  git mv "tests/saga_ops_coverage_tests.rs" "tests/saga_ops_tests.rs"
  count=$((count + 1))
  echo "重命名: saga_ops_coverage_tests.rs -> saga_ops_tests.rs"
fi
if [ -f "tests/search_ops_helpers_coverage_tests.rs" ] && [ ! -f "tests/search_ops_helpers_tests.rs" ]; then
  git mv "tests/search_ops_helpers_coverage_tests.rs" "tests/search_ops_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: search_ops_helpers_coverage_tests.rs -> search_ops_helpers_tests.rs"
fi
if [ -f "tests/secondary_index_types_coverage_tests.rs" ] && [ ! -f "tests/secondary_index_types_tests.rs" ]; then
  git mv "tests/secondary_index_types_coverage_tests.rs" "tests/secondary_index_types_tests.rs"
  count=$((count + 1))
  echo "重命名: secondary_index_types_coverage_tests.rs -> secondary_index_types_tests.rs"
fi
if [ -f "tests/select_gsi_coverage_tests.rs" ] && [ ! -f "tests/select_gsi_tests.rs" ]; then
  git mv "tests/select_gsi_coverage_tests.rs" "tests/select_gsi_tests.rs"
  count=$((count + 1))
  echo "重命名: select_gsi_coverage_tests.rs -> select_gsi_tests.rs"
fi
if [ -f "tests/select_postprocess_coverage_tests.rs" ] && [ ! -f "tests/select_postprocess_tests.rs" ]; then
  git mv "tests/select_postprocess_coverage_tests.rs" "tests/select_postprocess_tests.rs"
  count=$((count + 1))
  echo "重命名: select_postprocess_coverage_tests.rs -> select_postprocess_tests.rs"
fi
if [ -f "tests/sm9_g2_helpers_coverage_tests.rs" ] && [ ! -f "tests/sm9_g2_helpers_tests.rs" ]; then
  git mv "tests/sm9_g2_helpers_coverage_tests.rs" "tests/sm9_g2_helpers_tests.rs"
  count=$((count + 1))
  echo "重命名: sm9_g2_helpers_coverage_tests.rs -> sm9_g2_helpers_tests.rs"
fi
if [ -f "tests/sm9_jacobian_coverage_tests.rs" ] && [ ! -f "tests/sm9_jacobian_tests.rs" ]; then
  git mv "tests/sm9_jacobian_coverage_tests.rs" "tests/sm9_jacobian_tests.rs"
  count=$((count + 1))
  echo "重命名: sm9_jacobian_coverage_tests.rs -> sm9_jacobian_tests.rs"
fi
if [ -f "tests/sm9_signature_coverage_tests.rs" ] && [ ! -f "tests/sm9_signature_tests.rs" ]; then
  git mv "tests/sm9_signature_coverage_tests.rs" "tests/sm9_signature_tests.rs"
  count=$((count + 1))
  echo "重命名: sm9_signature_coverage_tests.rs -> sm9_signature_tests.rs"
fi
if [ -f "tests/state_coverage_tests.rs" ] && [ ! -f "tests/state_tests.rs" ]; then
  git mv "tests/state_coverage_tests.rs" "tests/state_tests.rs"
  count=$((count + 1))
  echo "重命名: state_coverage_tests.rs -> state_tests.rs"
fi
if [ -f "tests/storage_advanced_features_coverage_tests.rs" ] && [ ! -f "tests/storage_advanced_features_tests.rs" ]; then
  git mv "tests/storage_advanced_features_coverage_tests.rs" "tests/storage_advanced_features_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_advanced_features_coverage_tests.rs -> storage_advanced_features_tests.rs"
fi
if [ -f "tests/storage_advanced_functionality_coverage_tests.rs" ] && [ ! -f "tests/storage_advanced_functionality_tests.rs" ]; then
  git mv "tests/storage_advanced_functionality_coverage_tests.rs" "tests/storage_advanced_functionality_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_advanced_functionality_coverage_tests.rs -> storage_advanced_functionality_tests.rs"
fi
if [ -f "tests/storage_agent_memory_coverage_tests.rs" ] && [ ! -f "tests/storage_agent_memory_tests.rs" ]; then
  git mv "tests/storage_agent_memory_coverage_tests.rs" "tests/storage_agent_memory_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_agent_memory_coverage_tests.rs -> storage_agent_memory_tests.rs"
fi
if [ -f "tests/storage_bitcask_core_coverage_tests.rs" ] && [ ! -f "tests/storage_bitcask_core_tests.rs" ]; then
  git mv "tests/storage_bitcask_core_coverage_tests.rs" "tests/storage_bitcask_core_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_bitcask_core_coverage_tests.rs -> storage_bitcask_core_tests.rs"
fi
if [ -f "tests/storage_bitcask_engine_direct_scan_coverage_tests.rs" ] && [ ! -f "tests/storage_bitcask_engine_direct_scan_tests.rs" ]; then
  git mv "tests/storage_bitcask_engine_direct_scan_coverage_tests.rs" "tests/storage_bitcask_engine_direct_scan_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_bitcask_engine_direct_scan_coverage_tests.rs -> storage_bitcask_engine_direct_scan_tests.rs"
fi
if [ -f "tests/storage_bitcask_engine_field_query_coverage_tests.rs" ] && [ ! -f "tests/storage_bitcask_engine_field_query_tests.rs" ]; then
  git mv "tests/storage_bitcask_engine_field_query_coverage_tests.rs" "tests/storage_bitcask_engine_field_query_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_bitcask_engine_field_query_coverage_tests.rs -> storage_bitcask_engine_field_query_tests.rs"
fi
if [ -f "tests/storage_bitcask_index_hash_index_coverage_tests.rs" ] && [ ! -f "tests/storage_bitcask_index_hash_index_tests.rs" ]; then
  git mv "tests/storage_bitcask_index_hash_index_coverage_tests.rs" "tests/storage_bitcask_index_hash_index_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_bitcask_index_hash_index_coverage_tests.rs -> storage_bitcask_index_hash_index_tests.rs"
fi
if [ -f "tests/storage_bitcask_posting_coverage_tests.rs" ] && [ ! -f "tests/storage_bitcask_posting_tests.rs" ]; then
  git mv "tests/storage_bitcask_posting_coverage_tests.rs" "tests/storage_bitcask_posting_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_bitcask_posting_coverage_tests.rs -> storage_bitcask_posting_tests.rs"
fi
if [ -f "tests/storage_bitcask_scan_range_coverage_tests.rs" ] && [ ! -f "tests/storage_bitcask_scan_range_tests.rs" ]; then
  git mv "tests/storage_bitcask_scan_range_coverage_tests.rs" "tests/storage_bitcask_scan_range_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_bitcask_scan_range_coverage_tests.rs -> storage_bitcask_scan_range_tests.rs"
fi
if [ -f "tests/storage_bitcask_sorted_index_coverage_tests.rs" ] && [ ! -f "tests/storage_bitcask_sorted_index_tests.rs" ]; then
  git mv "tests/storage_bitcask_sorted_index_coverage_tests.rs" "tests/storage_bitcask_sorted_index_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_bitcask_sorted_index_coverage_tests.rs -> storage_bitcask_sorted_index_tests.rs"
fi
if [ -f "tests/storage_bm25_rrf_coverage_tests.rs" ] && [ ! -f "tests/storage_bm25_rrf_tests.rs" ]; then
  git mv "tests/storage_bm25_rrf_coverage_tests.rs" "tests/storage_bm25_rrf_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_bm25_rrf_coverage_tests.rs -> storage_bm25_rrf_tests.rs"
fi
if [ -f "tests/storage_boundary_coverage_tests.rs" ] && [ ! -f "tests/storage_boundary_tests.rs" ]; then
  git mv "tests/storage_boundary_coverage_tests.rs" "tests/storage_boundary_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_boundary_coverage_tests.rs -> storage_boundary_tests.rs"
fi
if [ -f "tests/storage_column_chunk_secure_coverage_tests.rs" ] && [ ! -f "tests/storage_column_chunk_secure_tests.rs" ]; then
  git mv "tests/storage_column_chunk_secure_coverage_tests.rs" "tests/storage_column_chunk_secure_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_column_chunk_secure_coverage_tests.rs -> storage_column_chunk_secure_tests.rs"
fi
if [ -f "tests/storage_crdt_coverage_tests.rs" ] && [ ! -f "tests/storage_crdt_tests.rs" ]; then
  git mv "tests/storage_crdt_coverage_tests.rs" "tests/storage_crdt_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_crdt_coverage_tests.rs -> storage_crdt_tests.rs"
fi
if [ -f "tests/storage_crdt_merge_coverage_tests.rs" ] && [ ! -f "tests/storage_crdt_merge_tests.rs" ]; then
  git mv "tests/storage_crdt_merge_coverage_tests.rs" "tests/storage_crdt_merge_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_crdt_merge_coverage_tests.rs -> storage_crdt_merge_tests.rs"
fi
if [ -f "tests/storage_equality_index_coverage_tests.rs" ] && [ ! -f "tests/storage_equality_index_tests.rs" ]; then
  git mv "tests/storage_equality_index_coverage_tests.rs" "tests/storage_equality_index_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_equality_index_coverage_tests.rs -> storage_equality_index_tests.rs"
fi
if [ -f "tests/storage_global_secondary_index_coverage_tests.rs" ] && [ ! -f "tests/storage_global_secondary_index_tests.rs" ]; then
  git mv "tests/storage_global_secondary_index_coverage_tests.rs" "tests/storage_global_secondary_index_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_global_secondary_index_coverage_tests.rs -> storage_global_secondary_index_tests.rs"
fi
if [ -f "tests/storage_hnsw_persist_coverage_tests.rs" ] && [ ! -f "tests/storage_hnsw_persist_tests.rs" ]; then
  git mv "tests/storage_hnsw_persist_coverage_tests.rs" "tests/storage_hnsw_persist_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_hnsw_persist_coverage_tests.rs -> storage_hnsw_persist_tests.rs"
fi
if [ -f "tests/storage_isolated_coverage_tests.rs" ] && [ ! -f "tests/storage_isolated_tests.rs" ]; then
  git mv "tests/storage_isolated_coverage_tests.rs" "tests/storage_isolated_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_isolated_coverage_tests.rs -> storage_isolated_tests.rs"
fi
if [ -f "tests/storage_learned_index_coverage_tests.rs" ] && [ ! -f "tests/storage_learned_index_tests.rs" ]; then
  git mv "tests/storage_learned_index_coverage_tests.rs" "tests/storage_learned_index_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_learned_index_coverage_tests.rs -> storage_learned_index_tests.rs"
fi
if [ -f "tests/storage_observe_coverage_tests.rs" ] && [ ! -f "tests/storage_observe_tests.rs" ]; then
  git mv "tests/storage_observe_coverage_tests.rs" "tests/storage_observe_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_observe_coverage_tests.rs -> storage_observe_tests.rs"
fi
if [ -f "tests/storage_pax_compress_coverage_tests.rs" ] && [ ! -f "tests/storage_pax_compress_tests.rs" ]; then
  git mv "tests/storage_pax_compress_coverage_tests.rs" "tests/storage_pax_compress_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_pax_compress_coverage_tests.rs -> storage_pax_compress_tests.rs"
fi
if [ -f "tests/storage_pax_double_buffer_coverage_tests.rs" ] && [ ! -f "tests/storage_pax_double_buffer_tests.rs" ]; then
  git mv "tests/storage_pax_double_buffer_coverage_tests.rs" "tests/storage_pax_double_buffer_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_pax_double_buffer_coverage_tests.rs -> storage_pax_double_buffer_tests.rs"
fi
if [ -f "tests/storage_pax_incremental_block_dirty_stats_coverage_tests.rs" ] && [ ! -f "tests/storage_pax_incremental_block_dirty_stats_tests.rs" ]; then
  git mv "tests/storage_pax_incremental_block_dirty_stats_coverage_tests.rs" "tests/storage_pax_incremental_block_dirty_stats_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_pax_incremental_block_dirty_stats_coverage_tests.rs -> storage_pax_incremental_block_dirty_stats_tests.rs"
fi
if [ -f "tests/storage_pax_incremental_double_buffer_coverage_tests.rs" ] && [ ! -f "tests/storage_pax_incremental_double_buffer_tests.rs" ]; then
  git mv "tests/storage_pax_incremental_double_buffer_coverage_tests.rs" "tests/storage_pax_incremental_double_buffer_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_pax_incremental_double_buffer_coverage_tests.rs -> storage_pax_incremental_double_buffer_tests.rs"
fi
if [ -f "tests/storage_pax_parallel_coverage_tests.rs" ] && [ ! -f "tests/storage_pax_parallel_tests.rs" ]; then
  git mv "tests/storage_pax_parallel_coverage_tests.rs" "tests/storage_pax_parallel_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_pax_parallel_coverage_tests.rs -> storage_pax_parallel_tests.rs"
fi
if [ -f "tests/storage_pax_scan_filter_coverage_tests.rs" ] && [ ! -f "tests/storage_pax_scan_filter_tests.rs" ]; then
  git mv "tests/storage_pax_scan_filter_coverage_tests.rs" "tests/storage_pax_scan_filter_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_pax_scan_filter_coverage_tests.rs -> storage_pax_scan_filter_tests.rs"
fi
if [ -f "tests/storage_pipeline_condition_coverage_tests.rs" ] && [ ! -f "tests/storage_pipeline_condition_tests.rs" ]; then
  git mv "tests/storage_pipeline_condition_coverage_tests.rs" "tests/storage_pipeline_condition_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_pipeline_condition_coverage_tests.rs -> storage_pipeline_condition_tests.rs"
fi
if [ -f "tests/storage_pipeline_coverage_tests.rs" ] && [ ! -f "tests/storage_pipeline_tests.rs" ]; then
  git mv "tests/storage_pipeline_coverage_tests.rs" "tests/storage_pipeline_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_pipeline_coverage_tests.rs -> storage_pipeline_tests.rs"
fi
if [ -f "tests/storage_quotient_filter_coverage_tests.rs" ] && [ ! -f "tests/storage_quotient_filter_tests.rs" ]; then
  git mv "tests/storage_quotient_filter_coverage_tests.rs" "tests/storage_quotient_filter_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_quotient_filter_coverage_tests.rs -> storage_quotient_filter_tests.rs"
fi
if [ -f "tests/storage_sandbox_coverage_tests.rs" ] && [ ! -f "tests/storage_sandbox_tests.rs" ]; then
  git mv "tests/storage_sandbox_coverage_tests.rs" "tests/storage_sandbox_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_sandbox_coverage_tests.rs -> storage_sandbox_tests.rs"
fi
if [ -f "tests/storage_secure_record_codec_coverage_tests.rs" ] && [ ! -f "tests/storage_secure_record_codec_tests.rs" ]; then
  git mv "tests/storage_secure_record_codec_coverage_tests.rs" "tests/storage_secure_record_codec_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_secure_record_codec_coverage_tests.rs -> storage_secure_record_codec_tests.rs"
fi
if [ -f "tests/storage_simple_coverage_tests.rs" ] && [ ! -f "tests/storage_simple_tests.rs" ]; then
  git mv "tests/storage_simple_coverage_tests.rs" "tests/storage_simple_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_simple_coverage_tests.rs -> storage_simple_tests.rs"
fi
if [ -f "tests/storage_text_dedup_coverage_tests.rs" ] && [ ! -f "tests/storage_text_dedup_tests.rs" ]; then
  git mv "tests/storage_text_dedup_coverage_tests.rs" "tests/storage_text_dedup_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_text_dedup_coverage_tests.rs -> storage_text_dedup_tests.rs"
fi
if [ -f "tests/storage_tokenizer_char_util_coverage_tests.rs" ] && [ ! -f "tests/storage_tokenizer_char_util_tests.rs" ]; then
  git mv "tests/storage_tokenizer_char_util_coverage_tests.rs" "tests/storage_tokenizer_char_util_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_tokenizer_char_util_coverage_tests.rs -> storage_tokenizer_char_util_tests.rs"
fi
if [ -f "tests/storage_value_compress_coverage_tests.rs" ] && [ ! -f "tests/storage_value_compress_tests.rs" ]; then
  git mv "tests/storage_value_compress_coverage_tests.rs" "tests/storage_value_compress_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_value_compress_coverage_tests.rs -> storage_value_compress_tests.rs"
fi
if [ -f "tests/storage_vector_distance_neon_coverage_tests.rs" ] && [ ! -f "tests/storage_vector_distance_neon_tests.rs" ]; then
  git mv "tests/storage_vector_distance_neon_coverage_tests.rs" "tests/storage_vector_distance_neon_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_vector_distance_neon_coverage_tests.rs -> storage_vector_distance_neon_tests.rs"
fi
if [ -f "tests/storage_vector_hnsw_merge_coverage_tests.rs" ] && [ ! -f "tests/storage_vector_hnsw_merge_tests.rs" ]; then
  git mv "tests/storage_vector_hnsw_merge_coverage_tests.rs" "tests/storage_vector_hnsw_merge_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_vector_hnsw_merge_coverage_tests.rs -> storage_vector_hnsw_merge_tests.rs"
fi
if [ -f "tests/storage_vector_hnsw_search_adaptive_coverage_tests.rs" ] && [ ! -f "tests/storage_vector_hnsw_search_adaptive_tests.rs" ]; then
  git mv "tests/storage_vector_hnsw_search_adaptive_coverage_tests.rs" "tests/storage_vector_hnsw_search_adaptive_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_vector_hnsw_search_adaptive_coverage_tests.rs -> storage_vector_hnsw_search_adaptive_tests.rs"
fi
if [ -f "tests/storage_vector_persist_coverage_tests.rs" ] && [ ! -f "tests/storage_vector_persist_tests.rs" ]; then
  git mv "tests/storage_vector_persist_coverage_tests.rs" "tests/storage_vector_persist_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_vector_persist_coverage_tests.rs -> storage_vector_persist_tests.rs"
fi
if [ -f "tests/storage_vector_vector_stream_coverage_tests.rs" ] && [ ! -f "tests/storage_vector_vector_stream_tests.rs" ]; then
  git mv "tests/storage_vector_vector_stream_coverage_tests.rs" "tests/storage_vector_vector_stream_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_vector_vector_stream_coverage_tests.rs -> storage_vector_vector_stream_tests.rs"
fi
if [ -f "tests/storage_wal_group_commit_coverage_tests.rs" ] && [ ! -f "tests/storage_wal_group_commit_tests.rs" ]; then
  git mv "tests/storage_wal_group_commit_coverage_tests.rs" "tests/storage_wal_group_commit_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_wal_group_commit_coverage_tests.rs -> storage_wal_group_commit_tests.rs"
fi
if [ -f "tests/storage_wal_reader_coverage_tests.rs" ] && [ ! -f "tests/storage_wal_reader_tests.rs" ]; then
  git mv "tests/storage_wal_reader_coverage_tests.rs" "tests/storage_wal_reader_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_wal_reader_coverage_tests.rs -> storage_wal_reader_tests.rs"
fi
if [ -f "tests/storage_zone_map_coverage_tests.rs" ] && [ ! -f "tests/storage_zone_map_tests.rs" ]; then
  git mv "tests/storage_zone_map_coverage_tests.rs" "tests/storage_zone_map_tests.rs"
  count=$((count + 1))
  echo "重命名: storage_zone_map_coverage_tests.rs -> storage_zone_map_tests.rs"
fi
if [ -f "tests/svfusion_engine_coverage_tests.rs" ] && [ ! -f "tests/svfusion_engine_tests.rs" ]; then
  git mv "tests/svfusion_engine_coverage_tests.rs" "tests/svfusion_engine_tests.rs"
  count=$((count + 1))
  echo "重命名: svfusion_engine_coverage_tests.rs -> svfusion_engine_tests.rs"
fi
if [ -f "tests/table_handles_coverage_tests.rs" ] && [ ! -f "tests/table_handles_tests.rs" ]; then
  git mv "tests/table_handles_coverage_tests.rs" "tests/table_handles_tests.rs"
  count=$((count + 1))
  echo "重命名: table_handles_coverage_tests.rs -> table_handles_tests.rs"
fi
if [ -f "tests/text_dedup_cov_tests.rs" ] && [ ! -f "tests/text_dedup_tests.rs" ]; then
  git mv "tests/text_dedup_cov_tests.rs" "tests/text_dedup_tests.rs"
  count=$((count + 1))
  echo "重命名: text_dedup_cov_tests.rs -> text_dedup_tests.rs"
fi
if [ -f "tests/tiered_store_core_coverage_tests.rs" ] && [ ! -f "tests/tiered_store_core_tests.rs" ]; then
  git mv "tests/tiered_store_core_coverage_tests.rs" "tests/tiered_store_core_tests.rs"
  count=$((count + 1))
  echo "重命名: tiered_store_core_coverage_tests.rs -> tiered_store_core_tests.rs"
fi
if [ -f "tests/tools_translate_coverage_tests.rs" ] && [ ! -f "tests/tools_translate_tests.rs" ]; then
  git mv "tests/tools_translate_coverage_tests.rs" "tests/tools_translate_tests.rs"
  count=$((count + 1))
  echo "重命名: tools_translate_coverage_tests.rs -> tools_translate_tests.rs"
fi
if [ -f "tests/transaction_coverage_tests.rs" ] && [ ! -f "tests/transaction_tests.rs" ]; then
  git mv "tests/transaction_coverage_tests.rs" "tests/transaction_tests.rs"
  count=$((count + 1))
  echo "重命名: transaction_coverage_tests.rs -> transaction_tests.rs"
fi
if [ -f "tests/transql_inference_coverage_tests.rs" ] && [ ! -f "tests/transql_inference_tests.rs" ]; then
  git mv "tests/transql_inference_coverage_tests.rs" "tests/transql_inference_tests.rs"
  count=$((count + 1))
  echo "重命名: transql_inference_coverage_tests.rs -> transql_inference_tests.rs"
fi
if [ -f "tests/transql_intent_coverage_tests.rs" ] && [ ! -f "tests/transql_intent_tests.rs" ]; then
  git mv "tests/transql_intent_coverage_tests.rs" "tests/transql_intent_tests.rs"
  count=$((count + 1))
  echo "重命名: transql_intent_coverage_tests.rs -> transql_intent_tests.rs"
fi
if [ -f "tests/turbo_quant_compressor_coverage_tests.rs" ] && [ ! -f "tests/turbo_quant_compressor_tests.rs" ]; then
  git mv "tests/turbo_quant_compressor_coverage_tests.rs" "tests/turbo_quant_compressor_tests.rs"
  count=$((count + 1))
  echo "重命名: turbo_quant_compressor_coverage_tests.rs -> turbo_quant_compressor_tests.rs"
fi
if [ -f "tests/types_coverage_tests.rs" ] && [ ! -f "tests/types_tests.rs" ]; then
  git mv "tests/types_coverage_tests.rs" "tests/types_tests.rs"
  count=$((count + 1))
  echo "重命名: types_coverage_tests.rs -> types_tests.rs"
fi
if [ -f "tests/u256_coverage_tests.rs" ] && [ ! -f "tests/u256_tests.rs" ]; then
  git mv "tests/u256_coverage_tests.rs" "tests/u256_tests.rs"
  count=$((count + 1))
  echo "重命名: u256_coverage_tests.rs -> u256_tests.rs"
fi
if [ -f "tests/ultra_deep_bug_hunt_tests.rs" ] && [ ! -f "tests/ultra_deep_bug_verification_tests.rs" ]; then
  git mv "tests/ultra_deep_bug_hunt_tests.rs" "tests/ultra_deep_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: ultra_deep_bug_hunt_tests.rs -> ultra_deep_bug_verification_tests.rs"
fi
if [ -f "tests/update_coverage_tests.rs" ] && [ ! -f "tests/update_tests.rs" ]; then
  git mv "tests/update_coverage_tests.rs" "tests/update_tests.rs"
  count=$((count + 1))
  echo "重命名: update_coverage_tests.rs -> update_tests.rs"
fi
if [ -f "tests/vector_differentiable_retriever_coverage_tests.rs" ] && [ ! -f "tests/vector_differentiable_retriever_tests.rs" ]; then
  git mv "tests/vector_differentiable_retriever_coverage_tests.rs" "tests/vector_differentiable_retriever_tests.rs"
  count=$((count + 1))
  echo "重命名: vector_differentiable_retriever_coverage_tests.rs -> vector_differentiable_retriever_tests.rs"
fi
if [ -f "tests/vector_index_operations_coverage_tests.rs" ] && [ ! -f "tests/vector_index_operations_tests.rs" ]; then
  git mv "tests/vector_index_operations_coverage_tests.rs" "tests/vector_index_operations_tests.rs"
  count=$((count + 1))
  echo "重命名: vector_index_operations_coverage_tests.rs -> vector_index_operations_tests.rs"
fi
if [ -f "tests/vector_ivf2_coverage_tests.rs" ] && [ ! -f "tests/vector_ivf2_tests.rs" ]; then
  git mv "tests/vector_ivf2_coverage_tests.rs" "tests/vector_ivf2_tests.rs"
  count=$((count + 1))
  echo "重命名: vector_ivf2_coverage_tests.rs -> vector_ivf2_tests.rs"
fi
if [ -f "tests/vector_search_coverage_tests.rs" ] && [ ! -f "tests/vector_search_tests.rs" ]; then
  git mv "tests/vector_search_coverage_tests.rs" "tests/vector_search_tests.rs"
  count=$((count + 1))
  echo "重命名: vector_search_coverage_tests.rs -> vector_search_tests.rs"
fi
if [ -f "tests/vector_sq_coverage_tests.rs" ] && [ ! -f "tests/vector_sq_tests.rs" ]; then
  git mv "tests/vector_sq_coverage_tests.rs" "tests/vector_sq_tests.rs"
  count=$((count + 1))
  echo "重命名: vector_sq_coverage_tests.rs -> vector_sq_tests.rs"
fi
if [ -f "tests/vector_store_search_coverage_tests.rs" ] && [ ! -f "tests/vector_store_search_tests.rs" ]; then
  git mv "tests/vector_store_search_coverage_tests.rs" "tests/vector_store_search_tests.rs"
  count=$((count + 1))
  echo "重命名: vector_store_search_coverage_tests.rs -> vector_store_search_tests.rs"
fi
if [ -f "tests/vector_stream_coverage_tests.rs" ] && [ ! -f "tests/vector_stream_tests.rs" ]; then
  git mv "tests/vector_stream_coverage_tests.rs" "tests/vector_stream_tests.rs"
  count=$((count + 1))
  echo "重命名: vector_stream_coverage_tests.rs -> vector_stream_tests.rs"
fi
if [ -f "tests/vlog_manager_coverage_tests.rs" ] && [ ! -f "tests/vlog_manager_tests.rs" ]; then
  git mv "tests/vlog_manager_coverage_tests.rs" "tests/vlog_manager_tests.rs"
  count=$((count + 1))
  echo "重命名: vlog_manager_coverage_tests.rs -> vlog_manager_tests.rs"
fi
if [ -f "tests/wal_layer_bug_hunt_tests.rs" ] && [ ! -f "tests/wal_layer_bug_verification_tests.rs" ]; then
  git mv "tests/wal_layer_bug_hunt_tests.rs" "tests/wal_layer_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: wal_layer_bug_hunt_tests.rs -> wal_layer_bug_verification_tests.rs"
fi
if [ -f "tests/wal_reader_coverage_tests.rs" ] && [ ! -f "tests/wal_reader_tests.rs" ]; then
  git mv "tests/wal_reader_coverage_tests.rs" "tests/wal_reader_tests.rs"
  count=$((count + 1))
  echo "重命名: wal_reader_coverage_tests.rs -> wal_reader_tests.rs"
fi
if [ -f "tests/zone_map_bug_hunt_tests.rs" ] && [ ! -f "tests/zone_map_bug_verification_tests.rs" ]; then
  git mv "tests/zone_map_bug_hunt_tests.rs" "tests/zone_map_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: zone_map_bug_hunt_tests.rs -> zone_map_bug_verification_tests.rs"
fi
if [ -f "tests/zset_bug_hunt_tests.rs" ] && [ ! -f "tests/zset_bug_verification_tests.rs" ]; then
  git mv "tests/zset_bug_hunt_tests.rs" "tests/zset_bug_verification_tests.rs"
  count=$((count + 1))
  echo "重命名: zset_bug_hunt_tests.rs -> zset_bug_verification_tests.rs"
fi

echo "完成！共重命名 $count 个文件"
