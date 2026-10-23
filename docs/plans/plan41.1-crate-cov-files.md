# plan41.1-crate-cov-files - 文件级测试矩阵（crate 下钻明细）

> 生成口径：脚本扫描 crates/*/src/**/*.rs 与 crates/*/tests/*.rs，统计 `#[test]`/`#[tokio::test]`/`proptest!`/`fail_point!` 出现次数。
> 状态图例：🟢 厚(≥10 测试) / 🟡 薄(1~9) / 🔴 零测试（补强靶点）。fuzz 列 `*` 表示共享 target。主矩阵：[plan41.1-crate-cov.md](plan41.1-crate-cov.md)


## pks-ai

> fuzz targets: — ｜ 夜巡: 未挂载 ｜ src 文件 1（🔴零测试 0）｜ tests/ 文件 0

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/agent_memory.rs | 24 |  |  |  | 🟢 |

## pks-approx

> fuzz targets: approx_cache ｜ 夜巡: proptest / fuzz ｜ src 文件 4（🔴零测试 0）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/approx_query_cache/api.rs | 16 |  |  |  | 🟢 |
| src/approx_query_cache/cache.rs | 20 |  |  |  | 🟢 |
| src/approximate_query/aggregation.rs | 15 |  |  |  | 🟢 |
| src/approximate_query/sampling.rs | 20 |  |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/cache_codec_proptest.rs | 3 | 🟡 |

## pks-auth

> fuzz targets: auth_parse, rbac_authz* ｜ 夜巡: module_tests / proptest / fuzz ｜ src 文件 28（🔴零测试 6）｜ tests/ 文件 3

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/jwt_oauth/auth.rs |  |  |  |  | 🔴 |
| src/jwt_oauth/jwks.rs |  |  |  |  | 🔴 |
| src/rbac/model.rs |  |  |  |  | 🔴 |
| src/session/policy.rs |  |  |  |  | 🔴 |
| src/sm9_auth/scheme.rs |  |  |  |  | 🔴 |
| src/user_registry/crypto.rs |  |  |  |  | 🔴 |
| src/column_security.rs | 13 |  |  |  | 🟢 |
| src/identity_group/attrs.rs | 7 |  |  |  | 🟡 |
| src/identity_group/links.rs | 12 |  |  |  | 🟢 |
| src/identity_group/mod.rs | 5 |  |  |  | 🟡 |
| src/identity_group/tests.rs | 8 |  |  |  | 🟡 |
| src/jwt_oauth/identity_map.rs | 2 |  |  |  | 🟡 |
| src/jwt_oauth/tests.rs | 8 |  |  |  | 🟡 |
| src/owner_stamp.rs | 16 | 2 |  |  | 🟢 |
| src/principal.rs | 7 |  |  |  | 🟡 |
| src/principal_context.rs | 4 | 2 |  |  | 🟡 |
| src/rbac/authorizer.rs | 9 |  |  |  | 🟡 |
| src/rbac/registry.rs | 8 |  |  |  | 🟡 |
| src/rbac/tests.rs | 4 |  |  |  | 🟡 |
| src/rls.rs | 3 | 2 |  |  | 🟡 |
| src/session/mod.rs | 10 |  |  |  | 🟢 |
| src/session/tests.rs | 12 |  |  |  | 🟢 |
| src/sm9_auth/mod.rs | 3 |  |  |  | 🟡 |
| src/sm9_auth/tests.rs | 12 |  |  |  | 🟢 |
| src/sm9_node.rs | 6 |  |  |  | 🟡 |
| src/user_registry/persist.rs | 9 |  |  |  | 🟡 |
| src/user_registry/registry.rs | 6 |  |  |  | 🟡 |
| src/user_registry/tests.rs | 5 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/rbac_authz_invariants.rs | 13 | 🟢 |
| tests/rbac_proptest.rs | 4 | 🟡 |
| tests/rls_tenant_isolation_tests.rs | 14 | 🟢 |

## pks-bitcask

> fuzz targets: bitcask_opseq, bitcask_record, bitcask_row, bitcask_table_opseq*, journal_replay, secure_record, v3_scan* ｜ 夜巡: module_tests / failpoints / fuzz ｜ src 文件 177（🔴零测试 58）｜ tests/ 文件 6

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/bitcask/engine/delete.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/direct_scan.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/direct_scan_helpers.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/direct_scan_raw.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/error.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/get.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/mod_helpers.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/namespace.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/namespace_mgmt.rs |  |  |  |  | 🔴 |
| src/bitcask/engine/value_reader.rs |  |  |  |  | 🔴 |
| src/bitcask/field_index/manager.rs |  |  |  |  | 🔴 |
| src/bitcask/field_index/posting.rs |  |  |  |  | 🔴 |
| src/bitcask/format/constants.rs |  |  |  |  | 🔴 |
| src/bitcask/format/decode.rs |  |  |  |  | 🔴 |
| src/bitcask/format/encode.rs |  |  |  |  | 🔴 |
| src/bitcask/index/hash.rs |  |  |  |  | 🔴 |
| src/bitcask/index/hash_index.rs |  |  |  |  | 🔴 |
| src/bitcask/index/hash_index_batch.rs |  |  |  |  | 🔴 |
| src/bitcask/index/hash_index_write_helpers.rs |  |  |  |  | 🔴 |
| src/bitcask/index/partitioned.rs |  |  |  |  | 🔴 |
| src/bitcask/index/shard.rs |  |  |  |  | 🔴 |
| src/bitcask/index/slot.rs |  |  |  |  | 🔴 |
| src/bitcask/journal/reader.rs |  |  |  |  | 🔴 |
| src/bitcask/region/manager/core.rs |  |  |  |  | 🔴 |
| src/bitcask/region/manager/ops.rs |  |  |  |  | 🔴 |
| src/bitcask/region/manager/rotate.rs |  |  |  |  | 🔴 |
| src/bitcask/region/types/meta.rs |  |  |  |  | 🔴 |
| src/bitcask/region/types/sorted_index.rs |  |  |  |  | 🔴 |
| src/bitcask/region/types/zone_map.rs |  |  |  |  | 🔴 |
| src/bitcask/vlog/manager.rs |  |  |  |  | 🔴 |
| src/bitcask/vlog/segment.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/delete.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/get.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/open.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/scan/basic_scan.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/scan/filtered_scan.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/scan/range_scan.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/serialize/fast_scan.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/serialize/row_codec.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/serialize/types.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/txn_journal/frame.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/txn_journal/mod.rs |  |  |  | 2 | 🔴 |
| src/bitcask_backend/update_helpers.rs |  |  |  |  | 🔴 |
| src/bitcask_backend/utils.rs |  |  |  |  | 🔴 |
| src/camal_tuner/cost_model.rs |  |  |  |  | 🔴 |
| src/camal_tuner/tuner.rs |  |  |  |  | 🔴 |
| src/core.rs |  |  |  |  | 🔴 |
| src/crypto_guard/guard_helpers.rs |  |  |  |  | 🔴 |
| src/crypto_guard/integrity.rs |  |  |  |  | 🔴 |
| src/gc_worker/noop.rs |  |  |  |  | 🔴 |
| src/gc_worker/worker.rs |  |  |  |  | 🔴 |
| src/region/manager.rs |  |  |  |  | 🔴 |
| src/region/zone_map.rs |  |  |  |  | 🔴 |
| src/secure_record/gmcrypto_provider.rs |  |  |  |  | 🔴 |
| src/secure_record/internal_provider.rs |  |  |  |  | 🔴 |
| src/secure_record/provider.rs |  |  |  |  | 🔴 |
| src/secure_record/types.rs |  |  |  |  | 🔴 |
| src/storage_strategy/profile.rs |  |  |  |  | 🔴 |
| src/bitcask/bitcask_concurrent_safety_tests.rs | 7 |  |  |  | 🟡 |
| src/bitcask/bitcask_core_tests.rs | 3 |  |  |  | 🟡 |
| src/bitcask/bitcask_debug_test.rs | 1 |  |  |  | 🟡 |
| src/bitcask/bitcask_engine_insert_tests.rs | 20 |  |  |  | 🟢 |
| src/bitcask/bitcask_format_encode_tests.rs | 25 |  |  |  | 🟢 |
| src/bitcask/bitcask_get_tests.rs | 26 |  |  |  | 🟢 |
| src/bitcask/bitcask_hash_index_batch_tests.rs | 9 |  |  |  | 🟡 |
| src/bitcask/bitcask_hash_index_boundary_tests.rs | 23 |  | 1 |  | 🟢 |
| src/bitcask/bitcask_insert_tests.rs | 24 |  |  |  | 🟢 |
| src/bitcask/bitcask_journal_core_tests.rs | 19 |  |  |  | 🟢 |
| src/bitcask/bitcask_journal_core_threshold_tests.rs | 14 |  |  |  | 🟢 |
| src/bitcask/bitcask_journal_reader_tests.rs | 13 |  |  |  | 🟢 |
| src/bitcask/bitcask_memory_test.rs | 1 |  |  |  | 🟡 |
| src/bitcask/bitcask_scan_boundary_tests.rs | 33 |  |  |  | 🟢 |
| src/bitcask/bitcask_scan_tests.rs | 17 |  |  |  | 🟢 |
| src/bitcask/bitcask_vlog_segment_tests.rs | 22 |  |  |  | 🟢 |
| src/bitcask/core.rs | 1 |  |  |  | 🟡 |
| src/bitcask/core_cpu_tests.rs | 5 |  |  |  | 🟡 |
| src/bitcask/cpu_cache.rs | 4 |  |  |  | 🟡 |
| src/bitcask/engine/compact_more_tests.rs | 3 |  |  |  | 🟡 |
| src/bitcask/engine/direct_scan_more_tests.rs | 5 |  |  |  | 🟡 |
| src/bitcask/engine/engine_layer_tests.rs | 8 |  |  |  | 🟡 |
| src/bitcask/engine/error_more_tests.rs | 6 |  |  |  | 🟡 |
| src/bitcask/engine/field_query.rs | 1 |  |  |  | 🟡 |
| src/bitcask/engine/field_query_more_tests.rs | 2 |  |  |  | 🟡 |
| src/bitcask/engine/insert.rs | 8 |  |  |  | 🟡 |
| src/bitcask/engine/insert_many_tests.rs | 6 |  |  |  | 🟡 |
| src/bitcask/engine/mod_helpers_tests.rs | 4 |  |  |  | 🟡 |
| src/bitcask/engine/namespace_mgmt_tests.rs | 5 |  |  |  | 🟡 |
| src/bitcask/engine/open.rs | 5 |  |  |  | 🟡 |
| src/bitcask/engine/open_recovery_tests.rs | 5 |  |  |  | 🟡 |
| src/bitcask/engine/scan.rs | 8 |  |  |  | 🟡 |
| src/bitcask/engine/scan_iter_tests.rs | 6 |  |  |  | 🟡 |
| src/bitcask/engine/value_reader_paths_tests.rs | 4 |  |  |  | 🟡 |
| src/bitcask/field_index/manager_extra_tests.rs | 14 |  |  |  | 🟢 |
| src/bitcask/field_index/manager_tests.rs | 12 |  |  |  | 🟢 |
| src/bitcask/field_index/normalize.rs | 40 |  |  |  | 🟢 |
| src/bitcask/field_index/posting_tests.rs | 3 |  |  |  | 🟡 |
| src/bitcask/field_index/query_tests.rs | 12 |  |  |  | 🟢 |
| src/bitcask/field_index/stress_tests.rs | 6 |  |  |  | 🟡 |
| src/bitcask/format/decode_tests.rs | 7 |  |  |  | 🟡 |
| src/bitcask/format/encode_posting_tests.rs | 10 |  |  |  | 🟢 |
| src/bitcask/format/frame_reader.rs | 5 |  |  |  | 🟡 |
| src/bitcask/format/tests_basic.rs | 11 |  |  |  | 🟢 |
| src/bitcask/format/tests_extended.rs | 17 |  |  |  | 🟢 |
| src/bitcask/format/tests_frame.rs | 8 |  |  |  | 🟡 |
| src/bitcask/index/direct_index.rs | 4 |  |  |  | 🟡 |
| src/bitcask/index/hash_index_write.rs | 13 |  |  |  | 🟢 |
| src/bitcask/index/partitioned_tests.rs | 7 |  |  |  | 🟡 |
| src/bitcask/index/slot_shard_tests.rs | 7 |  |  |  | 🟡 |
| src/bitcask/index/tests_direct.rs | 14 |  |  |  | 🟢 |
| src/bitcask/index/tests_hash.rs | 4 |  |  |  | 🟡 |
| src/bitcask/index/tests_index.rs | 16 |  |  |  | 🟢 |
| src/bitcask/index/tests_index_stress.rs | 4 |  |  |  | 🟡 |
| src/bitcask/index/write_helpers_tests.rs | 4 |  |  |  | 🟡 |
| src/bitcask/journal/core.rs | 6 |  |  | 6 | 🟡 |
| src/bitcask/journal/core_policy_tests.rs | 10 |  |  |  | 🟢 |
| src/bitcask/journal/core_swap_tests.rs | 4 |  |  |  | 🟡 |
| src/bitcask/journal/reader_tests.rs | 5 |  |  |  | 🟡 |
| src/bitcask/journal/types.rs | 3 |  |  |  | 🟡 |
| src/bitcask/journal/types_more_tests.rs | 6 |  |  |  | 🟡 |
| src/bitcask/loom_tests.rs | 4 |  |  |  | 🟡 |
| src/bitcask/r18_bitcask_insert_bug_verification_tests.rs | 12 |  |  |  | 🟢 |
| src/bitcask/region/helpers.rs | 4 |  |  |  | 🟡 |
| src/bitcask/region/helpers_parse_tests.rs | 9 |  |  |  | 🟡 |
| src/bitcask/region/manager/manager_tests.rs | 14 |  |  |  | 🟢 |
| src/bitcask/region/types_tests.rs | 8 |  |  |  | 🟡 |
| src/bitcask/region/zone_map_pruner.rs | 2 |  |  |  | 🟡 |
| src/bitcask/round19_bitcask_boundary_tests.rs | 16 |  |  |  | 🟢 |
| src/bitcask/round1_bitcask_insert_tests.rs | 10 |  |  |  | 🟢 |
| src/bitcask/round2_bitcask_boundary_tests.rs | 20 |  |  |  | 🟢 |
| src/bitcask/round35_bitcask_engine_boundary_tests.rs | 20 |  |  |  | 🟢 |
| src/bitcask/secure_record_bitcask_boundary_tests.rs | 54 |  |  |  | 🟢 |
| src/bitcask/vlog/manager_more_tests.rs | 7 |  |  |  | 🟡 |
| src/bitcask/vlog/segment_tests.rs | 4 |  |  |  | 🟡 |
| src/bitcask/vlog/types.rs | 3 |  |  |  | 🟡 |
| src/bitcask_backend/backend_helpers.rs | 1 |  |  |  | 🟡 |
| src/bitcask_backend/backend_impl.rs | 12 |  |  |  | 🟢 |
| src/bitcask_backend/backend_impl_tests.rs | 12 |  |  |  | 🟢 |
| src/bitcask_backend/crash_recovery.rs | 3 |  |  |  | 🟡 |
| src/bitcask_backend/crash_recovery_replay_tests.rs | 6 |  |  |  | 🟡 |
| src/bitcask_backend/insert.rs | 8 |  |  |  | 🟡 |
| src/bitcask_backend/insert_tests.rs | 21 |  |  |  | 🟢 |
| src/bitcask_backend/m3_cache_bounds.rs | 4 |  |  |  | 🟡 |
| src/bitcask_backend/open_tests.rs | 8 |  |  |  | 🟡 |
| src/bitcask_backend/region_prune.rs | 1 |  |  |  | 🟡 |
| src/bitcask_backend/scan/scan_tests.rs | 11 |  |  |  | 🟢 |
| src/bitcask_backend/secure.rs | 12 |  |  |  | 🟢 |
| src/bitcask_backend/serialize/fast_scan_tests.rs | 11 |  |  |  | 🟢 |
| src/bitcask_backend/serialize/field_match.rs | 3 |  |  |  | 🟡 |
| src/bitcask_backend/serialize/serialize_tests.rs | 13 |  |  |  | 🟢 |
| src/bitcask_backend/serialize/types_tests.rs | 14 |  |  |  | 🟢 |
| src/bitcask_backend/txn_journal/tests.rs | 13 |  |  |  | 🟢 |
| src/bitcask_backend/txn_journal/txn_journal_model.rs | 4 |  |  |  | 🟡 |
| src/bitcask_backend/txn_journal_failpoints_tests.rs | 3 |  |  |  | 🟡 |
| src/bitcask_backend/update.rs | 8 |  |  |  | 🟡 |
| src/bitcask_backend/update_tests.rs | 17 |  |  |  | 🟢 |
| src/bitcask_backend/utils_more_tests.rs | 5 |  |  |  | 🟡 |
| src/bloom.rs | 5 |  |  |  | 🟡 |
| src/bloom_more_tests.rs | 11 |  |  |  | 🟢 |
| src/camal_tuner/params.rs | 13 |  |  |  | 🟢 |
| src/camal_tuner/tests.rs | 15 |  |  |  | 🟢 |
| src/camal_tuner/tuner_tests.rs | 8 |  |  |  | 🟡 |
| src/crdt.rs | 10 |  |  |  | 🟢 |
| src/crdt_merge.rs | 7 |  |  |  | 🟡 |
| src/crypto_guard/guard.rs | 2 |  |  |  | 🟡 |
| src/gc_worker/tests_basic.rs | 19 |  |  |  | 🟢 |
| src/gc_worker/tests_data_integrity.rs | 7 |  |  |  | 🟡 |
| src/gc_worker/tests_multi_table.rs | 11 |  |  |  | 🟢 |
| src/region/tests.rs | 18 |  |  |  | 🟢 |
| src/region/types.rs | 4 |  |  |  | 🟡 |
| src/region/types_zone_more_tests.rs | 10 |  |  |  | 🟢 |
| src/secure_record/codec.rs | 3 |  |  |  | 🟡 |
| src/secure_record/gmcrypto_provider_tests.rs | 7 |  |  |  | 🟡 |
| src/secure_record/provider_utils.rs | 9 |  |  |  | 🟡 |
| src/secure_record/record_ops.rs | 2 |  |  |  | 🟡 |
| src/secure_record/selector.rs | 3 |  |  |  | 🟡 |
| src/storage_strategy/profile_tests.rs | 7 |  |  |  | 🟡 |
| src/value_compress.rs | 10 |  |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/compact_engine_tests.rs | 4 | 🟡 |
| tests/crash_recovery_undo_tests.rs | 5 | 🟡 |
| tests/field_index_proptest.rs | 9 | 🟡 |
| tests/journal_failpoints_tests.rs | 7 | 🟡 |
| tests/journal_replay_proptest.rs | 2 | 🟡 |
| tests/persistence_engine_tests.rs | 5 | 🟡 |

## pks-common

> fuzz targets: compact_value, entity_schema, filter_parse, update_op, batch_decode, pax_block*, pax_compress*, pax_multitable_opseq*, pax_opseq*, v3_scan*, wal_decode* ｜ 夜巡: module_tests / fuzz ｜ src 文件 65（🔴零测试 2）｜ tests/ 文件 0

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/backend_utils/transaction.rs |  |  |  |  | 🔴 |
| src/value_impl.rs |  |  |  |  | 🔴 |
| src/audit_config.rs | 4 |  |  |  | 🟡 |
| src/backend_utils/serialize.rs | 3 |  |  |  | 🟡 |
| src/backend_utils/timestamp.rs | 8 |  |  |  | 🟡 |
| src/backend_utils/utils/filter.rs | 92 |  |  |  | 🟢 |
| src/backend_utils/utils/project.rs | 10 |  |  |  | 🟢 |
| src/backend_utils/utils/update.rs | 23 |  |  |  | 🟢 |
| src/binary_codec/batch_decode.rs | 4 |  |  |  | 🟡 |
| src/binary_codec/decoding.rs | 15 |  |  |  | 🟢 |
| src/binary_codec/encoding.rs | 15 |  |  |  | 🟢 |
| src/binary_codec/simd.rs | 9 |  |  |  | 🟡 |
| src/change_event.rs | 4 |  |  |  | 🟡 |
| src/column_value.rs | 10 |  |  |  | 🟢 |
| src/columnar_types/column_type.rs | 5 |  |  |  | 🟡 |
| src/columnar_types/conversion.rs | 18 |  |  |  | 🟢 |
| src/columnar_types/i4_buffer.rs | 4 |  |  |  | 🟡 |
| src/columnar_types/typed_column/from_values.rs | 29 |  |  |  | 🟢 |
| src/columnar_types/typed_column/mod.rs | 17 |  |  |  | 🟢 |
| src/decimal.rs | 6 |  |  |  | 🟡 |
| src/entity/entity_boundary_tests.rs | 56 |  | 2 |  | 🟢 |
| src/entity/entity_comprehensive_execution_tests.rs | 30 |  |  |  | 🟢 |
| src/entity/entity_def.rs | 6 |  |  |  | 🟡 |
| src/entity/entity_field_tests.rs | 19 |  |  |  | 🟢 |
| src/entity/entity_graph_boundary_tests.rs | 29 |  | 1 |  | 🟢 |
| src/entity/entity_graph_bug_verification_tests.rs | 21 |  |  |  | 🟢 |
| src/entity/entity_relation_tests.rs | 20 |  |  |  | 🟢 |
| src/entity/extended_types.rs | 9 |  |  |  | 🟡 |
| src/entity/field.rs | 12 |  |  |  | 🟢 |
| src/entity/graph.rs | 9 |  |  |  | 🟡 |
| src/entity/registry.rs | 5 |  |  |  | 🟡 |
| src/entity/relation.rs | 7 |  |  |  | 🟡 |
| src/entity/schema.rs | 5 |  |  |  | 🟡 |
| src/error.rs | 5 |  |  |  | 🟡 |
| src/io_util.rs | 5 |  |  |  | 🟡 |
| src/lock_util.rs | 5 |  |  |  | 🟡 |
| src/pipeline_types.rs | 21 |  |  |  | 🟢 |
| src/pks_codec.rs | 6 |  |  |  | 🟡 |
| src/principal.rs | 2 |  |  |  | 🟡 |
| src/principal_ctx.rs |  | 2 |  |  | 🟡 |
| src/protocol_types/filter/op.rs | 5 |  |  |  | 🟡 |
| src/protocol_types/filter/parser.rs | 23 |  |  |  | 🟢 |
| src/protocol_types/filter/tests.rs | 12 |  |  |  | 🟢 |
| src/protocol_types/operation.rs | 17 |  |  |  | 🟢 |
| src/protocol_types/request.rs | 7 |  |  |  | 🟡 |
| src/protocol_types/response.rs | 16 |  |  |  | 🟢 |
| src/protocol_types/response_batch.rs | 7 |  |  |  | 🟡 |
| src/protocol_types/response_error.rs | 5 |  |  |  | 🟡 |
| src/protocol_types/response_error_code.rs | 4 |  |  |  | 🟡 |
| src/protocol_types/response_warning.rs | 3 |  |  |  | 🟡 |
| src/protocol_types/types.rs | 3 |  |  |  | 🟡 |
| src/protocol_types/update_operations.rs | 7 |  |  |  | 🟡 |
| src/saga_types.rs | 7 |  |  |  | 🟡 |
| src/storage_backend/columns.rs | 11 |  |  |  | 🟢 |
| src/storage_backend/nullmask.rs | 4 |  |  |  | 🟡 |
| src/storage_backend/storage_trait.rs | 11 |  |  |  | 🟢 |
| src/storage_backend/tests.rs | 6 |  |  |  | 🟡 |
| src/storage_backend/varlen.rs | 6 |  |  |  | 🟡 |
| src/storage_config.rs | 6 |  |  |  | 🟡 |
| src/transaction.rs | 5 |  |  |  | 🟡 |
| src/types.rs | 5 |  |  |  | 🟡 |
| src/value.rs | 15 |  |  |  | 🟢 |
| src/value_impl_tests.rs | 22 |  |  |  | 🟢 |
| src/value_tests.rs | 22 |  |  |  | 🟢 |
| src/wal.rs | 7 |  |  |  | 🟡 |

## pks-config

> fuzz targets: config_toml ｜ 夜巡: proptest / fuzz ｜ src 文件 16（🔴零测试 4）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/env_override.rs |  |  |  |  | 🔴 |
| src/merge.rs |  |  |  |  | 🔴 |
| src/override.rs |  |  |  |  | 🔴 |
| src/override_types.rs |  |  |  |  | 🔴 |
| src/cluster.rs | 10 |  |  |  | 🟢 |
| src/config_boundary_tests.rs | 29 |  |  |  | 🟢 |
| src/config_cli_boundary_tests.rs | 18 |  |  |  | 🟢 |
| src/config_comprehensive_execution_tests.rs | 35 |  |  |  | 🟢 |
| src/config_env_override_tests.rs | 20 |  |  |  | 🟢 |
| src/config_hierarchy_tests.rs | 16 |  |  |  | 🟢 |
| src/config_migration_tests.rs | 16 |  |  |  | 🟢 |
| src/config_override_tests.rs | 10 |  |  |  | 🟢 |
| src/hierarchy.rs | 6 |  |  |  | 🟡 |
| src/lib.rs | 11 |  |  |  | 🟢 |
| src/round26_config_boundary_tests.rs | 36 |  |  |  | 🟢 |
| src/subconfigs.rs | 8 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/config_proptest.rs | 9 | 🟡 |

## pks-crypto

> fuzz targets: sm9_key ｜ 夜巡: module_tests / proptest / fuzz ｜ src 文件 105（🔴零测试 41）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/crypto/big_int/u256_helpers.rs |  |  |  |  | 🔴 |
| src/crypto/big_int/u512.rs |  |  |  |  | 🔴 |
| src/crypto/big_int/u512_div.rs |  |  |  |  | 🔴 |
| src/crypto/constant_time.rs |  |  |  |  | 🔴 |
| src/crypto/ec_helpers.rs |  |  |  |  | 🔴 |
| src/crypto/ec_rcb.rs |  |  |  |  | 🔴 |
| src/crypto/field/fp12.rs |  |  |  |  | 🔴 |
| src/crypto/field/fp6.rs |  |  |  |  | 🔴 |
| src/crypto/field/montgomery/cios.rs |  |  |  |  | 🔴 |
| src/crypto/field/montgomery/cios_block_msvc.rs |  |  |  |  | 🔴 |
| src/crypto/field/montgomery/cios_bmi2.rs |  |  |  |  | 🔴 |
| src/crypto/field/montgomery/types/fp.rs |  |  |  |  | 🔴 |
| src/crypto/field/montgomery/types/fp2.rs |  |  |  |  | 🔴 |
| src/crypto/field/montgomery/types/fp6.rs |  |  |  |  | 🔴 |
| src/crypto/field/montgomery/wide.rs |  |  |  |  | 🔴 |
| src/crypto/field/sm2_solinas.rs |  |  |  |  | 🔴 |
| src/crypto/field/sm2_solinas_bmi2.rs |  |  |  |  | 🔴 |
| src/crypto/hedged_nonce.rs |  |  |  |  | 🔴 |
| src/crypto/kdf.rs |  |  |  |  | 🔴 |
| src/crypto/retry.rs |  |  |  |  | 🔴 |
| src/crypto/rng.rs |  |  |  |  | 🔴 |
| src/crypto/safegcd.rs |  |  |  |  | 🔴 |
| src/crypto/sm2/encrypt.rs |  |  |  |  | 🔴 |
| src/crypto/sm2/gpu_verify.rs |  |  |  |  | 🔴 |
| src/crypto/sm2/spki.rs |  |  |  |  | 🔴 |
| src/crypto/sm3/core.rs |  |  |  |  | 🔴 |
| src/crypto/sm3/hash_helpers.rs |  |  |  |  | 🔴 |
| src/crypto/sm4/avx2.rs |  |  |  |  | 🔴 |
| src/crypto/sm4/padding.rs |  |  |  |  | 🔴 |
| src/crypto/sm4/sbox_avx2_ct.rs |  |  |  |  | 🔴 |
| src/crypto/sm4/sbox_bitsliced.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/g2_helpers.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/hash.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/key.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/pairing/final_exp_mont.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/pairing/frobenius.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/pairing/g1_scalar.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/pairing/miller_loop.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/pairing/pairing_helpers.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/pairing/precomputed.rs |  |  |  |  | 🔴 |
| src/crypto/sm9/session.rs |  |  |  |  | 🔴 |
| src/crypto/big_int/u256.rs | 12 |  |  |  | 🟢 |
| src/crypto/crypto_bigint_boundary_tests.rs | 50 |  | 2 |  | 🟢 |
| src/crypto/crypto_boundary_tests.rs | 2 |  |  |  | 🟡 |
| src/crypto/crypto_constant_time_tests.rs | 20 |  |  |  | 🟢 |
| src/crypto/crypto_ec_ct_tests.rs | 8 |  |  |  | 🟡 |
| src/crypto/crypto_ec_jacobian_tests.rs | 5 |  |  |  | 🟡 |
| src/crypto/crypto_ec_tests.rs | 24 |  |  |  | 🟢 |
| src/crypto/crypto_field_bug_hunt.rs | 23 |  |  |  | 🟢 |
| src/crypto/crypto_fp_boundary_tests.rs | 4 |  |  |  | 🟡 |
| src/crypto/crypto_kdf_tests.rs | 13 |  | 1 |  | 🟢 |
| src/crypto/crypto_montgomery_wide_tests.rs | 11 |  |  |  | 🟢 |
| src/crypto/crypto_retry_tests.rs | 13 |  | 1 |  | 🟢 |
| src/crypto/crypto_rng_tests.rs | 12 |  | 1 |  | 🟢 |
| src/crypto/crypto_safegcd_tests.rs | 11 |  | 1 |  | 🟢 |
| src/crypto/crypto_sm2_encrypt_tests.rs | 17 |  |  |  | 🟢 |
| src/crypto/crypto_sm2_key_tests.rs | 19 |  |  |  | 🟢 |
| src/crypto/crypto_sm2_sign_coverage_supplement_tests.rs | 10 |  |  |  | 🟢 |
| src/crypto/crypto_sm2_solinas_diagnostic.rs | 3 |  |  |  | 🟡 |
| src/crypto/crypto_sm34_boundary_tests.rs | 20 |  |  |  | 🟢 |
| src/crypto/crypto_sm3_core_tests.rs | 19 |  | 1 |  | 🟢 |
| src/crypto/crypto_sm3_hash_helpers_tests.rs | 16 |  | 1 |  | 🟢 |
| src/crypto/crypto_sm3_hash_tests.rs | 13 |  | 1 |  | 🟢 |
| src/crypto/crypto_sm4_gcm_tests.rs | 13 |  |  |  | 🟢 |
| src/crypto/crypto_sm9_frobenius_tests.rs | 11 |  |  |  | 🟢 |
| src/crypto/crypto_sm9_hash_hardening_tests.rs | 15 |  | 1 |  | 🟢 |
| src/crypto/crypto_sm9_pairing_correctness_tests.rs | 7 |  |  |  | 🟡 |
| src/crypto/crypto_sm9_session_tests.rs | 17 |  |  |  | 🟢 |
| src/crypto/crypto_u256_helpers_tests.rs | 19 |  | 1 |  | 🟢 |
| src/crypto/crypto_u256_tests.rs | 73 |  | 1 |  | 🟢 |
| src/crypto/crypto_u512_div_tests.rs | 22 |  | 1 |  | 🟢 |
| src/crypto/crypto_u512_tests.rs | 80 |  | 2 |  | 🟢 |
| src/crypto/ec.rs | 8 |  |  |  | 🟡 |
| src/crypto/ec_ct.rs | 4 |  |  |  | 🟡 |
| src/crypto/ec_jacobian.rs | 4 |  |  |  | 🟡 |
| src/crypto/ec_tables.rs | 3 |  |  |  | 🟡 |
| src/crypto/field/fp.rs | 12 |  |  |  | 🟢 |
| src/crypto/field/fp4.rs | 8 |  |  |  | 🟡 |
| src/crypto/field/montgomery/cios_bench.rs | 3 |  |  |  | 🟡 |
| src/crypto/field/montgomery/cios_core.rs | 6 |  |  |  | 🟡 |
| src/crypto/field/montgomery/types/fp12.rs | 13 |  |  |  | 🟢 |
| src/crypto/field/montgomery/wide_msvc.rs | 4 |  |  |  | 🟡 |
| src/crypto/field/sm2_solinas_tests.rs | 4 |  |  |  | 🟡 |
| src/crypto/plan0_crypto_tests.rs | 19 |  |  |  | 🟢 |
| src/crypto/round23_crypto_boundary_tests.rs | 21 |  |  |  | 🟢 |
| src/crypto/sm2/der_util.rs | 43 |  |  |  | 🟢 |
| src/crypto/sm2/key.rs | 13 |  |  |  | 🟢 |
| src/crypto/sm2/pkcs8.rs | 5 |  |  |  | 🟡 |
| src/crypto/sm2/sign.rs | 7 |  |  |  | 🟡 |
| src/crypto/sm3/avx2.rs | 4 |  |  |  | 🟡 |
| src/crypto/sm3/hash.rs | 6 |  |  |  | 🟡 |
| src/crypto/sm3/optimization.rs | 10 |  |  |  | 🟢 |
| src/crypto/sm4/gcm.rs | 7 |  |  |  | 🟡 |
| src/crypto/sm4/mod.rs | 8 |  |  |  | 🟡 |
| src/crypto/sm4/sbox_table.rs | 4 |  |  |  | 🟡 |
| src/crypto/sm4/ttable.rs | 2 |  |  |  | 🟡 |
| src/crypto/sm4/xts.rs | 5 |  |  |  | 🟡 |
| src/crypto/sm9/backend/avx2.rs | 4 |  | 1 |  | 🟡 |
| src/crypto/sm9/backend/cmov.rs | 3 |  |  |  | 🟡 |
| src/crypto/sm9/backend/serial.rs | 6 |  | 1 |  | 🟡 |
| src/crypto/sm9/g2.rs | 4 |  |  |  | 🟡 |
| src/crypto/sm9/pairing/jacobian.rs | 1 |  |  |  | 🟡 |
| src/crypto/sm9/sign.rs | 5 |  |  |  | 🟡 |
| src/crypto/sm9/wrap.rs | 1 |  |  |  | 🟡 |
| src/crypto/sm_api_gpu.rs | 5 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/crypto_proptest.rs | 7 | 🟡 |

## pks-datafusion

> fuzz targets: mapping_plan ｜ 夜巡: module_tests / proptest / fuzz ｜ src 文件 24（🔴零测试 0）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/arrow_conv.rs | 50 |  |  |  | 🟢 |
| src/cache.rs | 12 |  |  |  | 🟢 |
| src/context.rs | 9 | 12 |  |  | 🟢 |
| src/copy_engine.rs | 18 | 7 |  |  | 🟢 |
| src/dml_safe_cse.rs | 5 |  |  |  | 🟡 |
| src/file_reader.rs | 14 | 4 |  |  | 🟢 |
| src/foreign_provider.rs | 10 | 3 |  |  | 🟢 |
| src/mapping_engine.rs | 35 |  |  |  | 🟢 |
| src/migration_executor.rs |  | 3 |  |  | 🟡 |
| src/migration_scheduler.rs | 9 |  |  |  | 🟡 |
| src/migration_tasks.rs | 21 | 6 |  |  | 🟢 |
| src/pks_provider.rs | 38 | 7 |  |  | 🟢 |
| src/pks_scan_exec.rs | 19 | 5 |  |  | 🟢 |
| src/projection_in_subquery.rs | 16 | 1 |  |  | 🟢 |
| src/read_arrow_table_fn.rs | 5 |  |  |  | 🟡 |
| src/read_csv_table_fn.rs | 39 | 13 |  |  | 🟢 |
| src/read_json_table_fn.rs | 1 | 2 |  |  | 🟡 |
| src/read_parquet_table_fn.rs | 1 | 2 |  |  | 🟡 |
| src/router.rs | 5 | 27 |  |  | 🟢 |
| src/router_projection.rs | 14 |  |  |  | 🟢 |
| src/router_utils.rs | 23 |  |  |  | 🟢 |
| src/semi_join_build_side.rs | 5 |  |  |  | 🟡 |
| src/txn_session_registry.rs | 6 |  |  |  | 🟡 |
| src/verification.rs | 11 | 2 |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/router_proptest.rs | 12 | 🟢 |

## pks-distributed

> fuzz targets: distributed_parse, persist_codec* ｜ 夜巡: module_tests / proptest / failpoints / fuzz ｜ src 文件 67（🔴零测试 14）｜ tests/ 文件 7

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/remote_backend/routing.rs |  |  |  |  | 🔴 |
| src/remote_backend/rpc.rs |  |  |  |  | 🔴 |
| src/replication/election.rs |  |  |  |  | 🔴 |
| src/replication/replicate.rs |  |  |  |  | 🔴 |
| src/runtime/background.rs |  |  |  |  | 🔴 |
| src/runtime/backup.rs |  |  |  |  | 🔴 |
| src/runtime/builder.rs |  |  |  |  | 🔴 |
| src/runtime/migration.rs |  |  |  |  | 🔴 |
| src/shard_router/builders.rs |  |  |  |  | 🔴 |
| src/shard_router/router.rs |  |  |  |  | 🔴 |
| src/shard_router/types.rs |  |  |  |  | 🔴 |
| src/shard_split/executor.rs |  |  |  |  | 🔴 |
| src/shard_split/manager.rs |  |  |  |  | 🔴 |
| src/tiered_rpc.rs |  |  |  |  | 🔴 |
| src/background.rs | 2 |  |  |  | 🟡 |
| src/block_persistence.rs | 3 |  |  |  | 🟡 |
| src/cdc.rs | 7 |  |  |  | 🟡 |
| src/compute_cache.rs | 6 |  |  |  | 🟡 |
| src/cxl_memory.rs | 3 |  |  |  | 🟡 |
| src/election.rs | 3 |  |  |  | 🟡 |
| src/faulty_transport.rs | 11 |  |  |  | 🟢 |
| src/grpc_node_client.rs | 6 | 1 |  |  | 🟡 |
| src/grpc_transport/mod.rs | 3 |  |  | 1 | 🟡 |
| src/grpc_transport/tests.rs | 5 |  |  |  | 🟡 |
| src/hlc.rs | 8 |  |  |  | 🟡 |
| src/integration_tests.rs | 7 |  |  |  | 🟡 |
| src/leader_lease.rs | 4 |  |  |  | 🟡 |
| src/leader_redirect.rs | 4 |  |  |  | 🟡 |
| src/membership.rs | 11 |  |  |  | 🟢 |
| src/node_auth.rs | 3 |  |  |  | 🟡 |
| src/proto.rs | 10 |  |  |  | 🟢 |
| src/raft_log/config_tests.rs | 5 |  |  |  | 🟡 |
| src/raft_log/state_store.rs | 6 |  |  |  | 🟡 |
| src/raft_log/state_store_tests.rs | 3 |  |  |  | 🟡 |
| src/raft_log/store.rs | 7 |  |  | 2 | 🟡 |
| src/raft_log/tests.rs | 10 |  |  |  | 🟢 |
| src/reconciliation.rs | 2 |  |  |  | 🟡 |
| src/remote_backend/storage_impl.rs | 1 |  |  |  | 🟡 |
| src/remote_backend/tests.rs | 32 |  |  |  | 🟢 |
| src/replication/failpoint_tests.rs | 27 |  |  |  | 🟢 |
| src/replication/follower.rs | 5 |  |  | 1 | 🟡 |
| src/replication/replicate_deep_tests.rs | 7 |  |  |  | 🟡 |
| src/replication/snapshot.rs | 2 |  |  | 2 | 🟡 |
| src/replication/tests.rs | 13 |  |  |  | 🟢 |
| src/runtime/setup.rs | 5 |  |  |  | 🟡 |
| src/runtime/shard_ops.rs | 6 |  |  |  | 🟡 |
| src/runtime/tests.rs | 28 |  |  |  | 🟢 |
| src/scaler.rs | 5 |  |  |  | 🟡 |
| src/shard_router/builders_tests.rs | 5 |  |  |  | 🟡 |
| src/shard_router/tests.rs | 12 |  |  |  | 🟢 |
| src/shard_router/types_tests.rs | 7 |  |  |  | 🟡 |
| src/shard_split/tests.rs | 13 |  |  |  | 🟢 |
| src/shared_wal/local.rs | 3 |  |  |  | 🟡 |
| src/shared_wal/palf.rs | 8 |  |  |  | 🟡 |
| src/shared_wal/tests.rs | 9 |  |  |  | 🟡 |
| src/snapshot.rs | 3 |  |  |  | 🟡 |
| src/state_machine.rs | 7 |  |  |  | 🟡 |
| src/stateless_compute.rs | 5 |  |  |  | 🟡 |
| src/tiered_rpc_tests.rs | 6 |  |  |  | 🟡 |
| src/transport.rs | 3 |  |  |  | 🟡 |
| src/two_phase/coordinator.rs | 7 |  |  |  | 🟡 |
| src/two_phase/tests.rs | 11 |  |  |  | 🟢 |
| src/two_phase/types.rs | 9 |  |  |  | 🟡 |
| src/txn_id.rs | 3 |  |  |  | 🟡 |
| src/types.rs | 5 |  |  |  | 🟡 |
| src/w3c_trace.rs | 15 |  |  |  | 🟢 |
| src/wal_hook.rs | 3 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/failpoints_tests.rs | 3 | 🟡 |
| tests/hlc_proptest.rs | 4 | 🟡 |
| tests/partition_injection_tests.rs | 3 | 🟡 |
| tests/reconciliation_tests.rs | 1 | 🟡 |
| tests/three_node_cluster_tests.rs | 9 | 🟡 |
| tests/two_node_network_tests.rs | 3 | 🟡 |
| tests/wal_divergence_tests.rs | 3 | 🟡 |

## pks-engine

> fuzz targets: — ｜ 夜巡: module_tests / failpoints ｜ src 文件 43（🔴零测试 10）｜ tests/ 文件 3

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/alter.rs |  |  |  |  | 🔴 |
| src/hooks/adapters/access_log.rs |  |  |  |  | 🔴 |
| src/hooks/adapters/hot_region.rs |  |  |  |  | 🔴 |
| src/hooks/adapters/jwt.rs |  |  |  |  | 🔴 |
| src/hooks/adapters/raft_flow.rs |  |  |  |  | 🔴 |
| src/hooks/adapters/util.rs |  |  |  |  | 🔴 |
| src/learner.rs |  |  |  |  | 🔴 |
| src/plugin/index.rs |  |  |  |  | 🔴 |
| src/plugin/index_impl/rtree.rs |  |  |  |  | 🔴 |
| src/plugin/storage.rs |  |  |  |  | 🔴 |
| src/builder.rs | 10 |  |  |  | 🟢 |
| src/config_holder.rs | 5 |  |  |  | 🟡 |
| src/dual_engine_probe_tests.rs | 13 |  |  |  | 🟢 |
| src/engine_backup_restore_failpoints_tests.rs | 3 |  |  |  | 🟡 |
| src/engine_config.rs | 3 |  |  |  | 🟡 |
| src/engine_config_holder_tests.rs | 10 |  |  |  | 🟢 |
| src/engine_config_tests.rs | 12 |  | 1 |  | 🟢 |
| src/engine_entity_persist_tests.rs | 20 |  |  |  | 🟢 |
| src/ffx_engine_boundary_tests.rs | 52 |  |  |  | 🟢 |
| src/hooks/adapters/alert_webhook.rs | 3 |  |  |  | 🟡 |
| src/hooks/adapters/audit.rs | 3 |  |  |  | 🟡 |
| src/hooks/adapters/authz.rs | 4 |  |  |  | 🟡 |
| src/hooks/adapters/cdc.rs | 1 |  |  |  | 🟡 |
| src/hooks/adapters/freshness.rs | 1 |  |  |  | 🟡 |
| src/hooks/adapters/query_hooks.rs | 3 |  |  |  | 🟡 |
| src/hooks/adapters/rls.rs | 19 |  |  |  | 🟢 |
| src/hooks/adapters/tests.rs | 27 | 2 |  |  | 🟢 |
| src/hooks/write_logger.rs | 4 |  |  |  | 🟡 |
| src/lib.rs | 3 |  |  | 2 | 🟡 |
| src/memory_arbiter.rs | 3 |  |  |  | 🟡 |
| src/plugin/tests/embedding_plugin_boundary_tests.rs | 9 |  |  |  | 🟡 |
| src/plugin/tests/embedding_plugin_response_parse_tests.rs | 13 |  |  |  | 🟢 |
| src/plugin/tests/embedding_plugin_tests.rs | 17 |  |  |  | 🟢 |
| src/plugin/tests/plan0_plugin_anti_regression_tests.rs | 5 |  |  |  | 🟡 |
| src/plugin/tests/plugin_integration_tests.rs | 11 |  |  |  | 🟢 |
| src/plugin/tests/plugin_protocol_tests.rs | 6 |  |  |  | 🟡 |
| src/plugin/tests/plugin_registry_invariant_tests.rs | 6 |  | 6 |  | 🟡 |
| src/plugin/tests/plugin_registry_tests.rs | 47 |  |  |  | 🟢 |
| src/round16_ffx_engine_boundary_tests.rs | 33 |  | 7 |  | 🟢 |
| src/round34_engine_boundary_tests.rs | 31 |  |  |  | 🟢 |
| src/svfusion_engine_tests.rs | 18 |  |  |  | 🟢 |
| src/table_handles.rs | 1 |  |  |  | 🟡 |
| src/vector_persist.rs | 2 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/distributed_sql_e2e.rs | 1 | 🟡 |
| tests/engine_config_expand_tests.rs | 2 | 🟡 |
| tests/table_handles_tests.rs | 9 | 🟡 |

## pks-executor

> fuzz targets: — ｜ 夜巡: module_tests / proptest ｜ src 文件 164（🔴零测试 15）｜ tests/ 文件 2

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/agent_memory_helpers.rs |  |  |  |  | 🔴 |
| src/aggregate/aggregate_helpers.rs |  |  |  |  | 🔴 |
| src/audit/audit_log_helpers.rs |  |  |  |  | 🔴 |
| src/cache/ttl_bridge.rs |  |  |  |  | 🔴 |
| src/columnar_ops/columnar_write.rs |  |  |  |  | 🔴 |
| src/compound/join.rs |  |  |  |  | 🔴 |
| src/paper_ops/helpers.rs |  |  |  |  | 🔴 |
| src/pipeline/pipeline_ops.rs |  |  |  |  | 🔴 |
| src/planner/types.rs |  |  |  |  | 🔴 |
| src/secondary_index/equality.rs |  |  |  |  | 🔴 |
| src/secondary_index/global.rs |  |  |  |  | 🔴 |
| src/secondary_index/types.rs |  |  |  |  | 🔴 |
| src/select_gsi.rs |  |  |  |  | 🔴 |
| src/trace_id.rs |  |  |  |  | 🔴 |
| src/vector_ops/text_hybrid_ops.rs |  |  |  |  | 🔴 |
| src/actuate.rs | 15 |  |  |  | 🟢 |
| src/actuate_cov_tests.rs | 6 |  |  |  | 🟡 |
| src/actuate_helpers.rs | 2 |  |  |  | 🟡 |
| src/admin/admin_cov_tests.rs | 8 |  |  |  | 🟡 |
| src/admin/ddl.rs | 8 |  |  |  | 🟡 |
| src/admin/intent_policy.rs | 7 |  |  |  | 🟡 |
| src/admin/mod.rs | 7 |  |  |  | 🟡 |
| src/agent_memory.rs | 2 |  |  |  | 🟡 |
| src/agent_memory_helpers_cov_tests.rs | 9 |  |  |  | 🟡 |
| src/aggregate/aggregate_helpers_tests.rs | 20 |  |  |  | 🟢 |
| src/aggregate/aggregate_join_cov_tests.rs | 5 |  |  |  | 🟡 |
| src/aggregate/mod.rs | 5 |  |  |  | 🟡 |
| src/arrow_util.rs | 2 |  |  |  | 🟡 |
| src/audit/audit_log.rs | 13 |  |  |  | 🟢 |
| src/audit/audit_log_cov_tests.rs | 5 |  |  |  | 🟡 |
| src/audit/audit_log_helpers_tests.rs | 18 |  |  |  | 🟢 |
| src/audit/audit_log_tests.rs | 7 |  |  |  | 🟡 |
| src/audit/audit_table.rs | 5 |  |  |  | 🟡 |
| src/auto_embed.rs | 6 |  |  |  | 🟡 |
| src/backup_helpers.rs | 10 |  |  |  | 🟢 |
| src/backup_ops.rs | 8 |  |  |  | 🟡 |
| src/backup_v3_sections.rs | 8 |  |  |  | 🟡 |
| src/cache/adaptive_cache_tests.rs | 32 |  |  |  | 🟢 |
| src/cache/approx_query_cache_tests.rs | 8 |  | 1 |  | 🟡 |
| src/cache/cache_api_tests.rs | 11 |  |  |  | 🟢 |
| src/cache/cache_concurrency_bug_verification_tests.rs | 11 |  |  |  | 🟢 |
| src/cache/cache_filter_plan_tests.rs | 33 |  | 1 |  | 🟢 |
| src/cache/cache_result_cache_semantics_tests.rs | 3 |  |  |  | 🟡 |
| src/cache/cache_result_cache_tests.rs | 19 |  |  |  | 🟢 |
| src/cache/cache_ttl_bridge_tests.rs | 10 |  | 1 |  | 🟢 |
| src/cache/cov_r9_cache.rs | 16 |  |  |  | 🟢 |
| src/cache/filter_plan.rs | 4 |  |  |  | 🟡 |
| src/cache/filter_plan_cache_clear_tests.rs | 1 |  |  |  | 🟡 |
| src/cache/fingerprint.rs | 10 |  |  |  | 🟢 |
| src/cache/pattern_cache_unit_test.rs | 6 |  |  |  | 🟡 |
| src/cache/plan_cache.rs | 5 |  |  |  | 🟡 |
| src/cache/plan_cache_invariant_tests.rs | 10 |  | 10 |  | 🟢 |
| src/cache/plan_cache_tests.rs | 6 |  |  |  | 🟡 |
| src/cache/r18_adaptive_cache_bug_verification_tests.rs | 5 |  |  |  | 🟡 |
| src/cache/result_cache.rs | 5 |  |  |  | 🟡 |
| src/cache/ttl_bridge_cov_tests.rs | 3 |  |  |  | 🟡 |
| src/call.rs | 7 |  |  |  | 🟡 |
| src/column_security_hook.rs | 2 |  |  |  | 🟡 |
| src/columnar_ops/columnar_join.rs | 5 |  |  |  | 🟡 |
| src/columnar_ops/columnar_read.rs | 5 |  |  |  | 🟡 |
| src/columnar_ops/columnar_write_cov_tests.rs | 10 |  |  |  | 🟢 |
| src/columnar_ops/mod.rs | 5 |  |  |  | 🟡 |
| src/compound/helpers.rs | 10 |  |  |  | 🟢 |
| src/compound/join_e2e_cov_tests.rs | 5 |  |  |  | 🟡 |
| src/compound/join_tests.rs | 19 |  |  |  | 🟢 |
| src/compound/mod.rs | 3 |  |  |  | 🟡 |
| src/compound/single_table.rs | 6 |  |  |  | 🟡 |
| src/concurrency_cache_poisoning_tests.rs | 4 |  |  |  | 🟡 |
| src/concurrency_dirty_read_tests.rs | 4 |  |  |  | 🟡 |
| src/concurrency_pk_toctou_tests.rs | 3 |  |  |  | 🟡 |
| src/dedup_graph_altindex_camal/camal_ops.rs | 5 |  |  |  | 🟡 |
| src/dedup_graph_altindex_camal/dedup_ops.rs | 4 |  |  |  | 🟡 |
| src/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs | 11 |  |  |  | 🟢 |
| src/delete.rs | 11 |  |  |  | 🟢 |
| src/diskann_ops.rs | 2 |  |  |  | 🟡 |
| src/dispatch.rs | 12 |  |  |  | 🟢 |
| src/dispatch_cov_tests.rs | 6 |  |  |  | 🟡 |
| src/dispatch_guard.rs | 2 |  |  |  | 🟡 |
| src/dispatch_m_cov_tests.rs | 8 |  |  |  | 🟡 |
| src/dispatch_post.rs | 6 |  |  |  | 🟡 |
| src/dispatch_validate.rs | 4 |  |  |  | 🟡 |
| src/dispatch_validate_cov_tests.rs | 9 |  |  |  | 🟡 |
| src/dsqp_vector_e2e_tests.rs | 1 |  |  |  | 🟡 |
| src/entity_persist.rs | 6 |  |  |  | 🟡 |
| src/execution/ffx_engine.rs | 7 |  |  |  | 🟡 |
| src/executor_boundary_tests.rs | 8 |  |  |  | 🟡 |
| src/executor_bug_hunt_boundary_tests.rs | 14 |  |  |  | 🟢 |
| src/executor_concurrent_tests.rs | 3 |  |  |  | 🟡 |
| src/executor_core_coverage_supplement_tests.rs | 29 |  |  |  | 🟢 |
| src/executor_exception_tests.rs | 5 |  |  |  | 🟡 |
| src/executor_field_security_tests.rs | 28 |  |  |  | 🟢 |
| src/executor_integration_tests.rs | 4 |  |  |  | 🟡 |
| src/executor_kg_reasoning_tests.rs | 32 |  |  |  | 🟢 |
| src/executor_learning_tests.rs | 5 |  |  |  | 🟡 |
| src/executor_module_tests.rs | 13 |  |  |  | 🟢 |
| src/field_security.rs | 8 |  |  |  | 🟡 |
| src/gpu_executor_tests.rs | 24 |  |  |  | 🟢 |
| src/graph_ops.rs | 8 |  |  |  | 🟡 |
| src/graph_query.rs | 3 |  |  |  | 🟡 |
| src/graph_rag.rs | 2 |  |  |  | 🟡 |
| src/hybrid_search.rs | 4 |  |  |  | 🟡 |
| src/insert.rs | 16 |  |  |  | 🟢 |
| src/insert_b8_ttl_cov_tests.rs | 3 |  |  |  | 🟡 |
| src/intent_gate/approval.rs | 1 |  |  |  | 🟡 |
| src/intent_gate/gate.rs | 7 |  |  |  | 🟡 |
| src/intent_gate/gate_confirm_cov_tests.rs | 8 |  |  |  | 🟡 |
| src/intent_gate/impact.rs | 5 |  |  |  | 🟡 |
| src/intent_gate/intent_gate_cov_tests.rs | 5 |  |  |  | 🟡 |
| src/intent_gate/policy.rs | 9 |  |  |  | 🟡 |
| src/intent_gate/stamp.rs | 2 |  |  |  | 🟡 |
| src/intent_gate/tokens.rs | 9 |  |  |  | 🟡 |
| src/join/helpers.rs | 3 |  |  |  | 🟡 |
| src/join/mod.rs | 2 |  |  |  | 🟡 |
| src/kg_ops.rs | 4 |  |  |  | 🟡 |
| src/kg_reasoning.rs | 3 |  |  |  | 🟡 |
| src/learning.rs | 1 |  |  |  | 🟡 |
| src/lib.rs | 5 |  |  |  | 🟡 |
| src/multi_instance_tests.rs | 4 |  |  |  | 🟡 |
| src/paper_ops/drop_table.rs | 5 |  |  |  | 🟡 |
| src/paper_ops/mod.rs | 3 |  |  |  | 🟡 |
| src/paper_ops/paper_ops_helpers_tests.rs | 15 |  |  |  | 🟢 |
| src/pipeline/pipeline_ops_cov_tests.rs | 5 |  |  |  | 🟡 |
| src/pipeline/pipeline_parallel.rs | 3 |  |  |  | 🟡 |
| src/pipeline/pipeline_result.rs | 9 |  |  |  | 🟡 |
| src/pipeline/pipeline_serial.rs | 3 |  |  |  | 🟡 |
| src/pipeline/pipeline_serial_cov_tests.rs | 6 |  |  |  | 🟡 |
| src/pipeline/saga_comp_cov_tests.rs | 5 |  |  |  | 🟡 |
| src/pipeline/saga_ops.rs | 10 |  |  |  | 🟢 |
| src/pipeline/saga_ops_helpers.rs | 1 |  |  |  | 🟡 |
| src/planner/planner_core.rs | 2 |  |  |  | 🟡 |
| src/planner/tests_advanced.rs | 5 |  |  |  | 🟡 |
| src/planner/tests_basic.rs | 8 |  |  |  | 🟡 |
| src/planner/tests_edge_cases.rs | 5 |  |  |  | 🟡 |
| src/planner/tests_zone_cache.rs | 6 |  |  |  | 🟡 |
| src/planner/types_cov_tests.rs | 4 |  |  |  | 🟡 |
| src/round79_saga_executor_boundary_tests.rs | 17 |  |  |  | 🟢 |
| src/saga_executor_tests.rs | 23 |  |  |  | 🟢 |
| src/secondary_index/gsi_cov_tests.rs | 11 |  |  |  | 🟢 |
| src/secondary_index/range.rs | 5 |  |  |  | 🟡 |
| src/select.rs | 20 |  |  |  | 🟢 |
| src/select_gsi_cov_tests.rs | 10 |  |  |  | 🟢 |
| src/select_hooks_cov_tests.rs | 3 |  |  |  | 🟡 |
| src/select_insert_cov_tests.rs | 17 |  |  |  | 🟢 |
| src/select_postprocess.rs | 9 |  |  |  | 🟡 |
| src/spatial_ops/ops.rs | 10 |  |  |  | 🟢 |
| src/state.rs | 9 |  |  |  | 🟡 |
| src/state_batch_fp_tests.rs | 1 |  |  |  | 🟡 |
| src/state_cov_tests.rs | 14 |  |  |  | 🟢 |
| src/state_select_cov_tests.rs | 8 |  |  |  | 🟡 |
| src/table_lock.rs | 7 |  |  |  | 🟡 |
| src/trace_id_cov_tests.rs | 4 |  |  |  | 🟡 |
| src/transaction.rs | 6 |  |  | 2 | 🟡 |
| src/transaction_state_fp_tests.rs | 8 |  |  |  | 🟡 |
| src/transaction_tests.rs | 12 |  |  |  | 🟢 |
| src/transaction_txn_writes_tests.rs | 9 |  |  |  | 🟡 |
| src/uid.rs | 7 |  |  |  | 🟡 |
| src/update.rs | 12 |  |  |  | 🟢 |
| src/utils.rs | 5 |  |  |  | 🟡 |
| src/vector_ops/index_ops.rs | 2 |  |  |  | 🟡 |
| src/vector_ops/search_ops.rs | 3 |  |  |  | 🟡 |
| src/vector_ops/search_ops_helpers.rs | 4 |  |  |  | 🟡 |
| src/vector_ops/text_hybrid_cov_tests.rs | 7 |  |  |  | 🟡 |
| src/vector_search.rs | 2 |  |  |  | 🟡 |
| src/write_buffer.rs | 5 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/aggregate_proptest.rs | 6 | 🟡 |
| tests/compound_filter_proptest.rs | 6 | 🟡 |

## pks-fulltext

> fuzz targets: fulltext_tokenize ｜ 夜巡: proptest / fuzz ｜ src 文件 10（🔴零测试 1）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/bm25/index/index_ops.rs |  |  |  |  | 🔴 |
| src/bm25/index/search.rs | 9 |  |  |  | 🟡 |
| src/bm25/index/types.rs | 3 |  |  |  | 🟡 |
| src/bm25/predictor.rs | 7 |  |  |  | 🟡 |
| src/bm25/rrf.rs | 11 |  |  |  | 🟢 |
| src/tokenizer/adaptive.rs | 4 |  |  |  | 🟡 |
| src/tokenizer/aho_corasick.rs | 4 |  |  |  | 🟡 |
| src/tokenizer/char_util.rs | 27 |  |  |  | 🟢 |
| src/tokenizer/cooccurrence.rs | 7 |  |  |  | 🟡 |
| src/tokenizer/tests.rs | 28 |  |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/tokenizer_proptest.rs | 12 | 🟢 |

## pks-gpu

> fuzz targets: — ｜ 夜巡: module_tests ｜ src 文件 22（🔴零测试 3）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/gpu/context/init.rs |  |  |  |  | 🔴 |
| src/gpu/context/pipeline.rs |  |  |  |  | 🔴 |
| src/gpu/sm3_gpu.rs |  |  |  |  | 🔴 |
| src/gpu/buffer_ops.rs | 1 |  |  |  | 🟡 |
| src/gpu/buffer_pool.rs | 6 |  | 1 |  | 🟡 |
| src/gpu/distance_gpu.rs | 5 |  |  |  | 🟡 |
| src/gpu/drop_impl.rs | 2 |  |  |  | 🟡 |
| src/gpu/executor.rs | 4 |  |  |  | 🟡 |
| src/gpu/executor_helpers.rs | 13 |  |  |  | 🟢 |
| src/gpu/fence_sync.rs | 11 |  |  |  | 🟢 |
| src/gpu/gpu_threshold_rl.rs | 7 |  |  |  | 🟡 |
| src/gpu/order_preserving_encode.rs | 10 |  | 1 |  | 🟢 |
| src/gpu/pipeline.rs | 7 |  |  |  | 🟡 |
| src/gpu/pipelined_distance.rs | 6 |  |  |  | 🟡 |
| src/gpu/public_api.rs | 4 |  |  |  | 🟡 |
| src/gpu/reduce_gpu.rs | 6 |  |  |  | 🟡 |
| src/gpu/scan_filter_gpu.rs | 9 |  |  |  | 🟡 |
| src/gpu/sm_gpu.rs | 5 |  |  |  | 🟡 |
| src/gpu/tests.rs | 14 |  |  |  | 🟢 |
| src/gpu/thresholds.rs | 5 |  |  |  | 🟡 |
| src/gpu/topk_gpu.rs | 8 |  |  |  | 🟡 |
| src/gpu/types.rs | 9 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/gpu_threshold_rl_proptests.rs | 5 | 🟡 |

## pks-graph

> fuzz targets: graph_embedding ｜ 夜巡: module_tests / fuzz ｜ src 文件 54（🔴零测试 24）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/plugin/embedding_impl/cohere.rs |  |  |  |  | 🔴 |
| src/plugin/embedding_impl/ollama.rs |  |  |  |  | 🔴 |
| src/plugin/embedding_impl/openai.rs |  |  |  |  | 🔴 |
| src/plugin/embedding_impl/response_parse.rs |  |  |  |  | 🔴 |
| src/plugin/embedding_impl/volcengine.rs |  |  |  |  | 🔴 |
| src/plugin/embedding_impl/zhipu.rs |  |  |  |  | 🔴 |
| src/storage/auto_embed/config.rs |  |  |  |  | 🔴 |
| src/storage/auto_embed/manager.rs |  |  |  |  | 🔴 |
| src/storage/auto_embed/plugin_adapter.rs |  |  |  |  | 🔴 |
| src/storage/graph_rag/engine_build.rs |  |  |  |  | 🔴 |
| src/storage/graph_rag/engine_helpers.rs |  |  |  |  | 🔴 |
| src/storage/graph_rag/engine_insert.rs |  |  |  |  | 🔴 |
| src/storage/graph_rag/extractor.rs |  |  |  |  | 🔴 |
| src/storage/graph_rag/rerank.rs |  |  |  |  | 🔴 |
| src/storage/graph_rag/ripple.rs |  |  |  |  | 🔴 |
| src/storage/graph_store/cypher_parser/cursor.rs |  |  |  |  | 🔴 |
| src/storage/graph_store/cypher_parser/fmt.rs |  |  |  |  | 🔴 |
| src/storage/graph_store/cypher_parser/parse.rs |  |  |  |  | 🔴 |
| src/storage/graph_store/query.rs |  |  |  |  | 🔴 |
| src/storage/graph_stream/types.rs |  |  |  |  | 🔴 |
| src/storage/kg_reasoner/batch.rs |  |  |  |  | 🔴 |
| src/storage/kg_reasoner/manager.rs |  |  |  |  | 🔴 |
| src/storage/kg_reasoner/query.rs |  |  |  |  | 🔴 |
| src/storage/kg_reasoner/types.rs |  |  |  |  | 🔴 |
| src/plugin/embedding_impl/tongyi.rs | 1 |  |  |  | 🟡 |
| src/storage/auto_embed/presets.rs | 5 |  |  |  | 🟡 |
| src/storage/auto_embed/provider.rs | 4 |  |  |  | 🟡 |
| src/storage/graph_rag/community.rs | 7 |  |  |  | 🟡 |
| src/storage/graph_rag/community_tests.rs | 15 |  |  |  | 🟢 |
| src/storage/graph_rag/engine.rs | 7 |  |  |  | 🟡 |
| src/storage/graph_rag/gnn_search.rs | 4 |  |  |  | 🟡 |
| src/storage/graph_rag/graph_rag_extractor_tests.rs | 22 |  |  |  | 🟢 |
| src/storage/graph_rag/rerank_tests.rs | 10 |  |  |  | 🟢 |
| src/storage/graph_rag/storage_graph_rag_tests.rs | 18 |  |  |  | 🟢 |
| src/storage/graph_rag/tests.rs | 18 |  |  |  | 🟢 |
| src/storage/graph_sketch_boundary_tests.rs | 10 |  |  |  | 🟢 |
| src/storage/graph_store/csr.rs | 6 |  |  |  | 🟡 |
| src/storage/graph_store/cypher_parser/tests.rs | 27 |  |  |  | 🟢 |
| src/storage/graph_store/pattern.rs | 6 |  |  |  | 🟡 |
| src/storage/graph_store/pattern_engine.rs | 8 |  |  |  | 🟡 |
| src/storage/graph_store/pattern_engine_tests.rs | 9 |  |  |  | 🟡 |
| src/storage/graph_store/persist.rs | 8 |  |  |  | 🟡 |
| src/storage/graph_store/tests.rs | 27 |  |  |  | 🟢 |
| src/storage/graph_store/types.rs | 14 |  |  |  | 🟢 |
| src/storage/graph_stream/index.rs | 7 |  |  |  | 🟡 |
| src/storage/graph_stream/sketch.rs | 11 |  |  |  | 🟢 |
| src/storage/graph_stream/tests.rs | 13 |  |  |  | 🟢 |
| src/storage/graph_stream_boundary_tests.rs | 9 |  | 1 |  | 🟡 |
| src/storage/graph_stream_sketch_boundary_tests.rs | 28 |  | 1 |  | 🟢 |
| src/storage/kg_reasoner/batch_tests.rs | 8 |  |  |  | 🟡 |
| src/storage/kg_reasoner/graph.rs | 10 |  |  |  | 🟢 |
| src/storage/kg_reasoner/kg_reasoner_manager_tests.rs | 16 |  |  |  | 🟢 |
| src/storage/kg_reasoner/reasoning.rs | 9 |  |  |  | 🟡 |
| src/storage/kg_reasoner/tests.rs | 21 |  |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/graph_proptests.rs | 6 | 🟡 |

## pks-hooks

> fuzz targets: — ｜ 夜巡: proptest ｜ src 文件 1（🔴零测试 0）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/lib.rs | 17 |  |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/registry_proptest.rs | 9 | 🟡 |

## pks-learned-index

> fuzz targets: — ｜ 夜巡: module_tests ｜ src 文件 17（🔴零测试 7）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/storage/learned_index.rs |  |  |  |  | 🔴 |
| src/storage/learned_index/learned_index_helpers.rs |  |  |  |  | 🔴 |
| src/storage/learned_index_pla/hire.rs |  |  |  |  | 🔴 |
| src/storage/learned_index_pla/lipp.rs |  |  |  |  | 🔴 |
| src/storage/learned_index_pla/pla.rs |  |  |  |  | 🔴 |
| src/storage/learned_index_pla/self_designing.rs |  |  |  |  | 🔴 |
| src/storage/learned_index_pla/walden.rs |  |  |  |  | 🔴 |
| src/storage/learned_index_pla/hire_tests.rs | 23 |  |  |  | 🟢 |
| src/storage/learned_index_pla/learned_index_hire_tests.rs | 15 |  | 1 |  | 🟢 |
| src/storage/learned_index_pla/learned_index_lipp_tests.rs | 9 |  | 1 |  | 🟡 |
| src/storage/learned_index_pla/learned_index_pla_tests.rs | 18 |  | 1 |  | 🟢 |
| src/storage/learned_index_pla/learned_index_self_designing_walden_boundary_tests.rs | 31 |  | 5 |  | 🟢 |
| src/storage/learned_index_pla/learned_index_tests.rs | 48 |  |  |  | 🟢 |
| src/storage/learned_index_pla/learned_index_tiny_model_tests.rs | 11 |  | 1 |  | 🟢 |
| src/storage/learned_index_pla/learned_index_walden_tests.rs | 11 |  | 1 |  | 🟢 |
| src/storage/learned_index_pla/storage_learned_index_tests.rs | 19 |  |  |  | 🟢 |
| src/storage/learned_index_pla/tiny_model.rs | 5 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/pla_proptests.rs | 5 | 🟡 |

## pks-loom-models

> fuzz targets: — ｜ 夜巡: 未挂载 ｜ src 文件 6（🔴零测试 0）｜ tests/ 文件 0

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/batch_window.rs | 2 |  |  |  | 🟡 |
| src/broken_vs_cas.rs | 3 |  |  |  | 🟡 |
| src/occ_txn_journal.rs | 2 |  |  |  | 🟡 |
| src/raft_replication.rs | 8 |  |  |  | 🟡 |
| src/txn_journal_full.rs | 4 |  |  |  | 🟡 |
| src/wal_group_commit.rs | 3 |  |  |  | 🟡 |

## pks-matview

> fuzz targets: — ｜ 夜巡: proptest ｜ src 文件 2（🔴零测试 0）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/materialized_view.rs | 11 |  |  |  | 🟢 |
| src/materialized_view_helpers.rs | 21 |  |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/matview_consistency_proptest.rs | 3 | 🟡 |

## pks-mcp

> fuzz targets: — ｜ 夜巡: module_tests / proptest ｜ src 文件 71（🔴零测试 25）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/admin/audit.rs |  |  |  |  | 🔴 |
| src/admin/backup.rs |  |  |  |  | 🔴 |
| src/admin/export.rs |  |  |  |  | 🔴 |
| src/admin/gpu.rs |  |  |  |  | 🔴 |
| src/admin/hooks.rs |  |  |  |  | 🔴 |
| src/admin/import/foreign.rs |  |  |  |  | 🔴 |
| src/admin/import/helpers.rs |  |  |  |  | 🔴 |
| src/admin/import/task.rs |  |  |  |  | 🔴 |
| src/admin/import/template.rs |  |  |  |  | 🔴 |
| src/admin/import/upload.rs |  |  |  |  | 🔴 |
| src/admin/limits.rs |  |  |  |  | 🔴 |
| src/admin/migration.rs |  |  |  |  | 🔴 |
| src/admin/monitoring.rs |  |  |  |  | 🔴 |
| src/admin/sessions.rs |  |  |  |  | 🔴 |
| src/admin/storage.rs |  |  |  |  | 🔴 |
| src/admin/transql.rs |  |  |  |  | 🔴 |
| src/dsqp_test_support.rs |  |  |  |  | 🔴 |
| src/http_sql.rs |  |  |  |  | 🔴 |
| src/http_static.rs |  |  |  |  | 🔴 |
| src/server/registry.rs |  |  |  |  | 🔴 |
| src/server/rmcp_engine.rs |  |  |  |  | 🔴 |
| src/server/tools.rs |  |  |  |  | 🔴 |
| src/server/tools_admin.rs |  |  |  |  | 🔴 |
| src/server/tools_route.rs |  |  |  |  | 🔴 |
| src/sql_http_handler.rs |  |  |  |  | 🔴 |
| src/admin/auth.rs | 3 |  |  |  | 🟡 |
| src/admin/auth_changes.rs | 2 |  |  |  | 🟡 |
| src/admin/cluster.rs |  | 4 |  |  | 🟡 |
| src/admin/config.rs |  | 2 |  |  | 🟡 |
| src/admin/config_effective.rs |  | 1 |  |  | 🟡 |
| src/admin/config_snapshot.rs |  | 3 |  |  | 🟡 |
| src/admin/crypto.rs |  | 4 |  |  | 🟡 |
| src/admin/roles.rs |  | 4 |  |  | 🟡 |
| src/admin/schema.rs |  | 1 |  |  | 🟡 |
| src/admin/system.rs |  | 4 |  |  | 🟡 |
| src/admin/users.rs |  | 4 |  |  | 🟡 |
| src/admin/wal.rs |  | 2 |  |  | 🟡 |
| src/http.rs |  | 3 |  |  | 🟡 |
| src/http_attack_tests.rs | 71 |  |  |  | 🟢 |
| src/http_dsqp.rs |  | 3 |  |  | 🟡 |
| src/http_helpers.rs |  | 1 |  |  | 🟡 |
| src/http_security.rs | 10 |  |  |  | 🟢 |
| src/http_session.rs | 4 |  |  |  | 🟡 |
| src/http_tls.rs | 3 |  |  |  | 🟡 |
| src/mcp_audit_backup_attack_tests.rs | 11 |  |  |  | 🟢 |
| src/mcp_concurrency_boundary_attack_tests.rs | 10 |  |  |  | 🟢 |
| src/mcp_cpu_dos_attack_tests.rs | 9 |  |  |  | 🟡 |
| src/mcp_dsqp_routing_attack_tests.rs | 29 |  |  |  | 🟢 |
| src/mcp_dsqp_semantic_consistency_tests.rs | 28 |  |  |  | 🟢 |
| src/mcp_field_security_attack_tests.rs | 10 |  |  |  | 🟢 |
| src/mcp_input_validation_attack_tests.rs | 57 |  |  |  | 🟢 |
| src/mcp_input_validation_tests.rs | 30 |  |  |  | 🟢 |
| src/mcp_production_stability_tests.rs | 13 |  |  |  | 🟢 |
| src/mcp_registry_boundary_tests.rs | 10 |  |  |  | 🟢 |
| src/mcp_registry_tests.rs | 10 |  |  |  | 🟢 |
| src/mcp_security_hardening_tests.rs | 14 |  |  |  | 🟢 |
| src/mcp_server_tools_route_tests.rs | 97 |  |  |  | 🟢 |
| src/mcp_server_tools_tests.rs | 42 |  |  |  | 🟢 |
| src/mcp_tools_admin_tests.rs | 25 |  |  |  | 🟢 |
| src/mcp_tools_call_dsqp_tests.rs | 34 |  |  |  | 🟢 |
| src/mcp_tools_import_export_tests.rs |  | 23 |  |  | 🟢 |
| src/mcp_tools_migration_tests.rs |  | 23 |  |  | 🟢 |
| src/mcp_tools_route_tests.rs | 84 |  | 1 |  | 🟢 |
| src/mcp_tools_transact_tests.rs | 34 |  |  |  | 🟢 |
| src/mcp_tools_translate_coverage_supplement_tests.rs | 38 |  |  |  | 🟢 |
| src/mcp_tools_translate_deep_tests.rs | 31 |  |  |  | 🟢 |
| src/plan35_version_negotiation_tests.rs | 3 |  |  |  | 🟡 |
| src/round05_http_security_tests.rs | 17 | 3 |  |  | 🟢 |
| src/server/tools_transact.rs | 3 |  |  |  | 🟡 |
| src/server/tools_translate.rs | 5 |  |  |  | 🟡 |
| src/sm9_auth_middleware.rs |  | 5 |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/dsqp_input_proptest.rs | 6 | 🟡 |

## pks-obs

> fuzz targets: — ｜ 夜巡: 未挂载 ｜ src 文件 10（🔴零测试 0）｜ tests/ 文件 0

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/k8s/operator.rs | 4 |  |  |  | 🟡 |
| src/metrics.rs | 11 |  |  |  | 🟢 |
| src/monitoring/api.rs | 8 |  |  |  | 🟡 |
| src/monitoring/histogram.rs | 9 |  |  |  | 🟡 |
| src/monitoring/logger.rs | 3 |  |  |  | 🟡 |
| src/monitoring/metrics.rs | 12 |  |  |  | 🟢 |
| src/monitoring/metrics_tests.rs | 34 |  |  |  | 🟢 |
| src/monitoring/tracer.rs | 8 |  |  |  | 🟡 |
| src/net_guard.rs | 16 |  |  |  | 🟢 |
| src/net_guard_core.rs | 15 |  |  |  | 🟢 |

## pks-pgwire

> fuzz targets: pgwire_frame ｜ 夜巡: module_tests / proptest / fuzz ｜ src 文件 4（🔴零测试 0）｜ tests/ 文件 0

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/encode.rs | 12 |  | 1 |  | 🟢 |
| src/handlers.rs | 41 |  | 1 |  | 🟢 |
| src/pg_catalog.rs | 3 |  |  |  | 🟡 |
| src/serve.rs | 5 |  |  |  | 🟡 |

## pks-plugin-core

> fuzz targets: — ｜ 夜巡: 未挂载 ｜ src 文件 10（🔴零测试 4）｜ tests/ 文件 0

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/ext.rs |  |  |  |  | 🔴 |
| src/observability.rs |  |  |  |  | 🔴 |
| src/optimizer.rs |  |  |  |  | 🔴 |
| src/storage_engine.rs |  |  |  |  | 🔴 |
| src/embedding.rs | 5 |  |  |  | 🟡 |
| src/index.rs | 7 |  |  |  | 🟡 |
| src/protocol.rs | 1 |  |  |  | 🟡 |
| src/registry.rs | 10 |  |  |  | 🟢 |
| src/security.rs | 1 |  |  |  | 🟡 |
| src/types.rs | 5 |  |  |  | 🟡 |

## pks-protocol

> fuzz targets: dsqp_json, operation_fromstr ｜ 夜巡: module_tests / proptest / fuzz ｜ src 文件 7（🔴零测试 0）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/idempotency_cache.rs | 5 |  |  |  | 🟡 |
| src/idempotency_cache_tests.rs | 14 |  |  |  | 🟢 |
| src/rate_limiter.rs | 9 |  |  |  | 🟡 |
| src/rate_limiter_tests.rs | 6 |  |  |  | 🟡 |
| src/system_tables.rs | 3 |  |  |  | 🟡 |
| src/validate.rs | 18 |  |  |  | 🟢 |
| src/validate_coverage_tests.rs | 41 |  | 1 |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/validate_proptest.rs | 11 | 🟢 |

## pks-spatial

> fuzz targets: spatial_pksr ｜ 夜巡: proptest / fuzz ｜ src 文件 7（🔴零测试 0）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/rtree/build_str.rs | 5 |  |  |  | 🟡 |
| src/rtree/geom.rs | 15 |  |  |  | 🟢 |
| src/rtree/insert.rs | 7 |  |  |  | 🟡 |
| src/rtree/persist.rs | 8 |  |  |  | 🟡 |
| src/rtree/search.rs | 13 |  |  |  | 🟢 |
| src/rtree/types.rs | 5 |  |  |  | 🟡 |
| src/rtree_plugin.rs | 5 |  |  |  | 🟡 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/rtree_proptest.rs | 2 | 🟡 |

## pks-sql-compat

> fuzz targets: copy_rewrite, sql_parse ｜ 夜巡: module_tests / proptest / fuzz ｜ src 文件 10（🔴零测试 0）｜ tests/ 文件 1

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/array_enum_uuid_functions.rs | 12 |  |  |  | 🟢 |
| src/date_functions.rs | 23 |  |  |  | 🟢 |
| src/decimal_functions.rs | 9 |  |  |  | 🟡 |
| src/functions.rs | 1 |  |  |  | 🟡 |
| src/lib.rs | 13 |  |  |  | 🟢 |
| src/math_functions.rs | 4 |  |  |  | 🟡 |
| src/parser.rs | 15 |  |  |  | 🟢 |
| src/spatial_functions.rs | 12 |  |  |  | 🟢 |
| src/translator.rs | 25 |  |  |  | 🟢 |
| src/translator_filters.rs | 12 |  |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/rewrite_proptest.rs | 28 | 🟢 |

## pks-storage

> fuzz targets: pax_block*, pax_compress*, pax_multitable_opseq*, pax_opseq*, persist_codec*, wal_codec, wal_decode* ｜ 夜巡: module_tests / proptest / failpoints / fuzz ｜ src 文件 175（🔴零测试 26）｜ tests/ 文件 51

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/alt_index/index/types.rs |  |  |  |  | 🔴 |
| src/alt_index/manager.rs |  |  |  |  | 🔴 |
| src/columnar_store/manager.rs |  |  |  |  | 🔴 |
| src/columnar_store/types.rs |  |  |  |  | 🔴 |
| src/columnar_store/zero_copy.rs |  |  |  |  | 🔴 |
| src/columnar_store/zone_map.rs |  |  |  |  | 🔴 |
| src/filter_optimizer/scalar.rs |  |  |  |  | 🔴 |
| src/pax_backend/mod_helpers.rs |  |  |  |  | 🔴 |
| src/pax_backend/pax_block_cache.rs |  |  |  |  | 🔴 |
| src/pax_backend/pax_lazy_stream.rs |  |  |  |  | 🔴 |
| src/pax_backend/sharded_key_index.rs |  |  |  |  | 🔴 |
| src/pax_backend/utils/pax_io_table.rs |  |  |  |  | 🔴 |
| src/pax_compress/compress.rs |  |  |  |  | 🔴 |
| src/pipeline_core/wal.rs |  |  |  |  | 🔴 |
| src/saga/executor.rs |  |  |  |  | 🔴 |
| src/saga/types.rs |  |  |  |  | 🔴 |
| src/table/handle.rs |  |  |  |  | 🔴 |
| src/table/stats.rs |  |  |  |  | 🔴 |
| src/tiered_store/persistence.rs |  |  |  |  | 🔴 |
| src/tiered_store/store/core.rs |  |  |  |  | 🔴 |
| src/tiered_store/store/stats.rs |  |  |  |  | 🔴 |
| src/tiered_store/store/tier_ops.rs |  |  |  |  | 🔴 |
| src/tiered_store/warm_block.rs |  |  |  |  | 🔴 |
| src/wal/group_commit.rs |  |  |  |  | 🔴 |
| src/wal/group_commit_batch.rs |  |  |  | 1 | 🔴 |
| src/wal/group_commit_io.rs |  |  |  |  | 🔴 |
| src/adaptive_cache.rs | 9 |  |  |  | 🟡 |
| src/aeris_filter.rs | 9 |  |  |  | 🟡 |
| src/aeris_filter_tests.rs | 5 |  |  |  | 🟡 |
| src/alt_index/art.rs | 4 |  |  |  | 🟡 |
| src/alt_index/art_tests.rs | 7 |  |  |  | 🟡 |
| src/alt_index/gpl.rs | 8 |  |  |  | 🟡 |
| src/alt_index/gpl_tests.rs | 7 |  |  |  | 🟡 |
| src/alt_index/index/ops.rs | 8 |  |  |  | 🟡 |
| src/alt_index/index/tests.rs | 10 |  |  |  | 🟢 |
| src/alt_index/manager_tests.rs | 5 |  |  |  | 🟡 |
| src/alt_index/ops_more_tests.rs | 4 |  |  |  | 🟡 |
| src/alt_index_cache_tests.rs | 7 |  |  |  | 🟡 |
| src/codec_and_stream_tests.rs | 9 |  |  |  | 🟡 |
| src/column_chunk_secure.rs | 5 |  |  |  | 🟡 |
| src/column_chunk_secure_tests.rs | 4 |  |  |  | 🟡 |
| src/columnar_store/block/block_more_tests.rs | 7 |  |  |  | 🟡 |
| src/columnar_store/block/encoding_select.rs | 10 |  |  |  | 🟢 |
| src/columnar_store/block/encoding_select_tests.rs | 11 |  |  |  | 🟢 |
| src/columnar_store/block/mod.rs | 6 |  |  |  | 🟡 |
| src/columnar_store/block/tests.rs | 11 |  |  |  | 🟢 |
| src/columnar_store/block_tests.rs | 8 |  |  |  | 🟡 |
| src/columnar_store/manager_table_tests.rs | 7 |  |  |  | 🟡 |
| src/columnar_store/table.rs | 10 |  |  |  | 🟢 |
| src/columnar_store/tests.rs | 32 |  |  |  | 🟢 |
| src/columnar_store/zero_copy_tests.rs | 4 |  |  |  | 🟡 |
| src/field_index/bitmap.rs | 8 |  |  |  | 🟡 |
| src/field_index/bitmap_index_tests.rs | 7 |  |  |  | 🟡 |
| src/field_index/index.rs | 6 |  |  |  | 🟡 |
| src/field_index/tests.rs | 8 |  |  |  | 🟡 |
| src/filter_optimizer/conditions.rs | 8 |  |  |  | 🟡 |
| src/filter_optimizer/context.rs | 10 |  |  |  | 🟢 |
| src/filter_optimizer/optimizer.rs | 9 |  |  |  | 🟡 |
| src/filter_optimizer/region_bridge.rs | 4 |  |  |  | 🟡 |
| src/filter_optimizer/scalar_tests.rs | 6 |  |  |  | 🟡 |
| src/filter_optimizer/stats.rs | 12 |  |  |  | 🟢 |
| src/filter_optimizer/stats_tests.rs | 8 |  |  |  | 🟡 |
| src/misc_low_coverage_tests.rs | 13 |  |  |  | 🟢 |
| src/observe.rs | 6 |  |  |  | 🟡 |
| src/observe_pubsub_tests.rs | 4 |  |  |  | 🟡 |
| src/observer.rs | 9 |  |  |  | 🟡 |
| src/observer_tests.rs | 4 |  |  |  | 🟡 |
| src/pax_backend/backend_helper_more_tests.rs | 4 |  |  |  | 🟡 |
| src/pax_backend/backend_helpers.rs | 6 |  |  |  | 🟡 |
| src/pax_backend/backend_impl.rs | 9 |  |  |  | 🟡 |
| src/pax_backend/backend_impl_api2_tests.rs | 7 |  |  |  | 🟡 |
| src/pax_backend/backend_impl_api_tests.rs | 6 |  |  |  | 🟡 |
| src/pax_backend/backend_impl_deep_tests.rs | 7 |  |  |  | 🟡 |
| src/pax_backend/backup.rs | 2 |  |  |  | 🟡 |
| src/pax_backend/core.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/cv_roundtrip_tests.rs | 7 |  |  |  | 🟡 |
| src/pax_backend/hot_region.rs | 7 |  |  |  | 🟡 |
| src/pax_backend/lazy_stream_tests.rs | 4 |  |  |  | 🟡 |
| src/pax_backend/low_coverage_tests.rs | 11 |  |  |  | 🟢 |
| src/pax_backend/mod.rs | 14 |  |  | 1 | 🟢 |
| src/pax_backend/mod_helpers_tests.rs | 12 |  |  |  | 🟢 |
| src/pax_backend/mod_tests.rs | 7 |  |  |  | 🟡 |
| src/pax_backend/pax_backend_mod_surface_tests.rs | 3 |  |  |  | 🟡 |
| src/pax_backend/pax_blocks.rs | 25 |  |  |  | 🟢 |
| src/pax_backend/pax_blocks_tests.rs | 6 |  |  |  | 🟡 |
| src/pax_backend/pax_scan_filter.rs | 9 |  |  |  | 🟡 |
| src/pax_backend/pax_scan_more_tests.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/pax_table.rs | 13 |  |  |  | 🟢 |
| src/pax_backend/pax_table_aggregate.rs | 21 |  |  |  | 🟢 |
| src/pax_backend/pax_table_lifecycle_tests.rs | 6 |  |  |  | 🟡 |
| src/pax_backend/pax_table_scan.rs | 14 |  |  |  | 🟢 |
| src/pax_backend/pax_table_scan_facade_tests.rs | 4 |  |  |  | 🟡 |
| src/pax_backend/pax_table_scan_gather_tests.rs | 6 |  |  |  | 🟡 |
| src/pax_backend/pax_table_scan_normalize_tests.rs | 2 |  |  |  | 🟡 |
| src/pax_backend/pax_table_tiered.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/pax_table_write.rs | 27 |  |  |  | 🟢 |
| src/pax_backend/pax_table_write_raw_decode_tests.rs | 8 |  |  |  | 🟡 |
| src/pax_backend/pax_table_write_slowpath_tests.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/pax_write_tests.rs | 8 |  |  |  | 🟡 |
| src/pax_backend/reopen_cycle_tests.rs | 4 |  |  |  | 🟡 |
| src/pax_backend/rotation_cluster.rs | 6 |  |  |  | 🟡 |
| src/pax_backend/scan_filter_tests.rs | 9 |  |  |  | 🟡 |
| src/pax_backend/sharded_key_index_tests.rs | 6 |  |  |  | 🟡 |
| src/pax_backend/speculative_columns.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/tests.rs | 27 |  |  |  | 🟢 |
| src/pax_backend/utils/filter.rs | 12 |  |  |  | 🟢 |
| src/pax_backend/utils/filter_simd_tests.rs | 7 |  |  |  | 🟡 |
| src/pax_backend/utils/pax_io.rs | 6 |  |  | 2 | 🟡 |
| src/pax_backend/utils/pax_io_column.rs | 18 |  |  |  | 🟢 |
| src/pax_backend/utils/pax_io_column_guards_tests.rs | 12 |  |  |  | 🟢 |
| src/pax_backend/utils/pax_io_read.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/utils/pax_io_read_err_tests.rs | 3 |  |  |  | 🟡 |
| src/pax_backend/utils/pax_io_read_tests.rs | 4 |  |  |  | 🟡 |
| src/pax_backend/utils/pax_io_write_tests.rs | 9 |  |  |  | 🟡 |
| src/pax_backend/utils/pax_lazy.rs | 6 |  |  |  | 🟡 |
| src/pax_backend/utils/pax_stream.rs | 8 |  |  |  | 🟡 |
| src/pax_backend/utils/pax_stream_column_tests.rs | 16 |  |  |  | 🟢 |
| src/pax_backend/utils/two_phase_roundtrip_tests.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/utils/type_convert.rs | 4 |  |  |  | 🟡 |
| src/pax_backend/utils/type_convert_tests.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/utils/zone_map.rs | 5 |  |  |  | 🟡 |
| src/pax_backend/utils/zone_map_compute_tests.rs | 10 |  |  |  | 🟢 |
| src/pax_backend/wal_codec.rs | 20 |  |  |  | 🟢 |
| src/pax_backend/write_agg_tests.rs | 20 |  |  |  | 🟢 |
| src/pax_compress/codec.rs | 10 |  |  |  | 🟢 |
| src/pax_compress/codec_proptests.rs | 3 |  | 1 |  | 🟡 |
| src/pax_compress/codec_roundtrip_tests.rs | 16 |  |  |  | 🟢 |
| src/pax_compress/compress_deep_tests.rs | 13 |  |  |  | 🟢 |
| src/pax_compress/encoding/codec.rs | 7 |  |  |  | 🟡 |
| src/pax_compress/encoding/codec_guard_tests.rs | 4 |  |  |  | 🟡 |
| src/pax_compress/encoding/tests.rs | 16 |  |  |  | 🟢 |
| src/pax_compress/tests.rs | 5 |  |  |  | 🟡 |
| src/pax_compress/types.rs | 5 |  |  |  | 🟡 |
| src/pax_core_and_handle_tests.rs | 5 |  |  |  | 🟡 |
| src/pax_double_buffer.rs | 9 |  |  |  | 🟡 |
| src/pax_incremental/block_dirty_map.rs | 7 |  |  |  | 🟡 |
| src/pax_incremental/delta.rs | 7 |  |  |  | 🟡 |
| src/pax_incremental/delta_tests.rs | 8 |  |  |  | 🟡 |
| src/pax_incremental/double_buffer.rs | 6 |  |  |  | 🟡 |
| src/pax_incremental/incremental_checkpoint.rs | 15 |  |  |  | 🟢 |
| src/pax_incremental/incremental_tests.rs | 10 |  |  |  | 🟢 |
| src/pax_incremental/stats.rs | 4 |  |  |  | 🟡 |
| src/pax_parallel.rs | 5 |  |  |  | 🟡 |
| src/pax_parallel_tests.rs | 6 |  |  |  | 🟡 |
| src/pipeline_core/builder.rs | 7 |  |  |  | 🟡 |
| src/pipeline_core/compress.rs | 5 |  |  |  | 🟡 |
| src/pipeline_core/crypto.rs | 3 |  |  |  | 🟡 |
| src/pipeline_core/pipe_stage_tests.rs | 1 |  |  |  | 🟡 |
| src/pipeline_core/wal_tests.rs | 4 |  |  |  | 🟡 |
| src/saga/saga_journal_tests.rs | 8 |  |  |  | 🟡 |
| src/saga/tests.rs | 8 |  |  |  | 🟡 |
| src/sandbox.rs | 8 |  |  |  | 🟡 |
| src/sandbox/sandbox_helpers.rs | 10 |  |  |  | 🟢 |
| src/table_and_tiered_stats_tests.rs | 3 |  |  |  | 🟡 |
| src/text_dedup.rs | 8 |  |  |  | 🟡 |
| src/tiered_config_tests.rs | 5 |  |  |  | 🟡 |
| src/tiered_store/backends/local_file.rs | 3 |  |  |  | 🟡 |
| src/tiered_store/backends/object_store.rs | 3 |  |  |  | 🟡 |
| src/tiered_store/config.rs | 4 |  |  |  | 🟡 |
| src/tiered_store/local_file_more_tests.rs | 4 |  |  |  | 🟡 |
| src/tiered_store/store/core_tests.rs | 17 |  |  |  | 🟢 |
| src/tiered_store/tests.rs | 12 |  |  |  | 🟢 |
| src/ttl.rs | 9 |  |  |  | 🟡 |
| src/wal/batch_window_model.rs | 3 |  |  |  | 🟡 |
| src/wal/group_commit_failpoints_tests.rs | 2 |  |  |  | 🟡 |
| src/wal/group_commit_io_tests.rs | 4 |  |  |  | 🟡 |
| src/wal/group_commit_mutation_tests.rs | 17 |  |  |  | 🟢 |
| src/wal/loom_model.rs | 4 |  |  |  | 🟡 |
| src/wal/reader.rs | 11 |  |  |  | 🟢 |
| src/wal/tests.rs | 6 |  |  |  | 🟡 |
| src/wal/types.rs | 4 |  |  |  | 🟡 |
| src/zone_map.rs | 8 |  |  |  | 🟡 |
| src/zone_map_pruning_tests.rs | 8 |  |  |  | 🟡 |
| src/zset_view.rs | 12 |  |  |  | 🟢 |
| src/zset_view_tests.rs | 13 |  |  |  | 🟢 |

**tests/ 集成**

| 文件 | 用例数 | 状态 |
|------|--------|------|
| tests/adaptive_cache_boundary_tests.rs | 19 | 🟢 |
| tests/aeris_filter_boundary_tests.rs | 25 | 🟢 |
| tests/aeris_filter_hardening_tests.rs | 11 | 🟢 |
| tests/aeris_filter_large_i64_precision_tests.rs | 12 | 🟢 |
| tests/aeris_filter_tests.rs | 61 | 🟢 |
| tests/alt_index_art_tests.rs | 8 | 🟡 |
| tests/alt_index_boundary_tests.rs | 15 | 🟢 |
| tests/alt_index_gpl_tests.rs | 8 | 🟡 |
| tests/alt_index_index_tests.rs | 10 | 🟢 |
| tests/alt_index_manager_tests.rs | 1 | 🟡 |
| tests/backend_count_hot_zone_tests.rs | 4 | 🟡 |
| tests/column_chunk_secure_no_provider_tests.rs | 1 | 🟡 |
| tests/column_chunk_secure_tests.rs | 17 | 🟢 |
| tests/columnar_store_block_tests.rs | 44 | 🟢 |
| tests/columnar_store_boundary_tests.rs | 57 | 🟢 |
| tests/columnar_store_manager_tests.rs | 12 | 🟢 |
| tests/columnar_store_types_invariant_tests.rs | 10 | 🟢 |
| tests/columnar_store_types_tests.rs | 43 | 🟢 |
| tests/deep_targets_mutation_tests.rs | 28 | 🟢 |
| tests/field_index_bitmap_tests.rs | 31 | 🟢 |
| tests/field_index_index_tests.rs | 20 | 🟢 |
| tests/field_index_tests.rs | 6 | 🟡 |
| tests/filter_optimizer_scalar_tests.rs | 45 | 🟢 |
| tests/observe_tests.rs | 6 | 🟡 |
| tests/pax_compress_codec_tests.rs | 28 | 🟢 |
| tests/pax_double_buffer_tests.rs | 5 | 🟡 |
| tests/pax_failpoints_tests.rs | 3 | 🟡 |
| tests/pax_format_fuzz_tests.rs | 2 | 🟡 |
| tests/pax_incremental_tests.rs | 12 | 🟢 |
| tests/pax_io_column_v4_matrix_tests.rs | 5 | 🟡 |
| tests/pax_lazy_tests.rs | 14 | 🟢 |
| tests/pax_parallel_tests.rs | 3 | 🟡 |
| tests/pax_roundtrip_proptest.rs | 3 | 🟡 |
| tests/pax_scan_5121_repro.rs | 1 | 🟡 |
| tests/pax_stream_tests.rs | 7 | 🟡 |
| tests/pax_v4_dict_tests.rs | 7 | 🟡 |
| tests/pax_v5_forbp_tests.rs | 9 | 🟡 |
| tests/sandbox_tests.rs | 11 | 🟢 |
| tests/text_dedup_boundary_tests.rs | 14 | 🟢 |
| tests/tiered_store_core_tests.rs | 31 | 🟢 |
| tests/ttl_boundary_tests.rs | 14 | 🟢 |
| tests/ttl_tests.rs | 28 | 🟢 |
| tests/wal_reader_tests.rs | 30 | 🟢 |
| tests/wal_tests.rs | 18 | 🟢 |
| tests/zone_map_bug_verification_tests.rs | 4 | 🟡 |
| tests/zone_map_mutation_tests.rs | 9 | 🟡 |
| tests/zone_map_round09_boundary_tests.rs | 16 | 🟢 |
| tests/zone_map_tests.rs | 33 | 🟢 |
| tests/zset_view_boundary_tests.rs | 33 | 🟢 |
| tests/zset_view_invariant_tests.rs | 20 | 🟢 |
| tests/zset_view_round16_boundary_tests.rs | 21 | 🟢 |

## pks-vector

> fuzz targets: vector_quant, vector_vec0 ｜ 夜巡: module_tests / proptest / fuzz ｜ src 文件 161（🔴零测试 49）｜ tests/ 文件 0

**src/ 内嵌**

| 文件 | #[test] | tokio::test | proptest! | fail_point! | 状态 |
|------|---------|-------------|-----------|-------------|------|
| src/storage/bm25/hybrid.rs |  |  |  |  | 🔴 |
| src/storage/diskann/helpers.rs |  |  |  |  | 🔴 |
| src/storage/diskann/index_helpers.rs |  |  |  |  | 🔴 |
| src/storage/diskann/pq/kmeans.rs |  |  |  |  | 🔴 |
| src/storage/diskann/vamana/config.rs |  |  |  |  | 🔴 |
| src/storage/diskann/vamana/graph.rs |  |  |  |  | 🔴 |
| src/storage/vector/crack_ivf/core.rs |  |  |  |  | 🔴 |
| src/storage/vector/distance_neon.rs |  |  |  |  | 🔴 |
| src/storage/vector/engine_router/adaptive.rs |  |  |  |  | 🔴 |
| src/storage/vector/engine_router/router_search_helpers.rs |  |  |  |  | 🔴 |
| src/storage/vector/ensemble_bloom/bloom.rs |  |  |  |  | 🔴 |
| src/storage/vector/graph_gnn_rag/differentiable.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw/merge.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw/optimize.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw/search.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw/search_adaptive.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw/search_mips.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw/search_navi.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw/search_shg.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw/types.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw_ops/bitset_helpers.rs |  |  |  |  | 🔴 |
| src/storage/vector/hnsw_ops/compact.rs |  |  |  |  | 🔴 |
| src/storage/vector/hybrid_optimizer/optimizer.rs |  |  |  |  | 🔴 |
| src/storage/vector/hybrid_optimizer/scan.rs |  |  |  |  | 🔴 |
| src/storage/vector/ivf2_helpers.rs |  |  |  |  | 🔴 |
| src/storage/vector/ivf_pq/core.rs |  |  |  |  | 🔴 |
| src/storage/vector/ivf_pq/public.rs |  |  |  |  | 🔴 |
| src/storage/vector/ivf_pq/search.rs |  |  |  |  | 🔴 |
| src/storage/vector/learning_params.rs |  |  |  |  | 🔴 |
| src/storage/vector/litune/core.rs |  |  |  |  | 🔴 |
| src/storage/vector/litune/q_learning_helpers.rs |  |  |  |  | 🔴 |
| src/storage/vector/meta_codec.rs |  |  |  |  | 🔴 |
| src/storage/vector/pdx_layout/layout.rs |  |  |  |  | 🔴 |
| src/storage/vector/quake_adaptive/selector.rs |  |  |  |  | 🔴 |
| src/storage/vector/rbac.rs |  |  |  |  | 🔴 |
| src/storage/vector/self_learning/core.rs |  |  |  |  | 🔴 |
| src/storage/vector/self_learning/drift_adwin.rs |  |  |  |  | 🔴 |
| src/storage/vector/self_learning/es_tune.rs |  |  |  |  | 🔴 |
| src/storage/vector/self_learning/few_shot.rs |  |  |  |  | 🔴 |
| src/storage/vector/self_learning/unified.rs |  |  |  |  | 🔴 |
| src/storage/vector/self_learning/workload_helpers.rs |  |  |  |  | 🔴 |
| src/storage/vector/store/lifecycle.rs |  |  |  |  | 🔴 |
| src/storage/vector/store/search_helpers.rs |  |  |  |  | 🔴 |
| src/storage/vector/transql/intent.rs |  |  |  |  | 🔴 |
| src/storage/vector/transql/rl_tuning.rs |  |  |  |  | 🔴 |
| src/storage/vector/turbo_quant/scheduler.rs |  |  |  |  | 🔴 |
| src/storage/vector/vector_stream.rs |  |  |  |  | 🔴 |
| src/storage/vector/vector_stream_helpers.rs |  |  |  |  | 🔴 |
| src/storage/vector/watermark_helpers.rs |  |  |  |  | 🔴 |
| src/storage/bm25/tests.rs | 16 |  |  |  | 🟢 |
| src/storage/diskann/index.rs | 8 |  |  |  | 🟡 |
| src/storage/diskann/pq/codec.rs | 13 |  | 2 |  | 🟢 |
| src/storage/diskann/pq/config.rs | 5 |  |  |  | 🟡 |
| src/storage/diskann/tests.rs | 19 |  |  |  | 🟢 |
| src/storage/diskann/vamana/graph_helpers.rs | 6 |  |  |  | 🟡 |
| src/storage/hnsw_persist.rs | 6 |  |  |  | 🟡 |
| src/storage/quotient_filter.rs | 10 |  |  |  | 🟢 |
| src/storage/quotient_filter/quotient_filter_helpers.rs | 9 |  |  |  | 🟡 |
| src/storage/vector/bitpack_boundary_tests.rs | 13 |  |  |  | 🟢 |
| src/storage/vector/crack_ivf/partitioning.rs | 15 |  |  |  | 🟢 |
| src/storage/vector/crack_ivf/search.rs | 4 |  |  |  | 🟡 |
| src/storage/vector/diskann_boundary_tests.rs | 20 |  |  |  | 🟢 |
| src/storage/vector/distance/distance_simd.rs | 4 |  |  |  | 🟡 |
| src/storage/vector/engine_router/router_core.rs | 7 |  |  |  | 🟡 |
| src/storage/vector/engine_router/router_search.rs | 9 |  |  |  | 🟡 |
| src/storage/vector/ensemble_bloom/learner.rs | 2 |  |  |  | 🟡 |
| src/storage/vector/ensemble_bloom_boundary_tests.rs | 28 |  |  |  | 🟢 |
| src/storage/vector/gptuner.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/gptuner_helpers.rs | 18 |  |  |  | 🟢 |
| src/storage/vector/graph_gnn_rag/digra.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/graph_gnn_rag/digra_tests.rs | 3 |  |  |  | 🟡 |
| src/storage/vector/graph_gnn_rag/retriever.rs | 10 |  |  |  | 🟢 |
| src/storage/vector/graph_vector/graph_vector_helpers.rs | 11 |  |  |  | 🟢 |
| src/storage/vector/graph_vector_boundary_tests.rs | 11 |  |  |  | 🟢 |
| src/storage/vector/hnsw/insert.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/hnsw/pq.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/hnsw/search_adaptive_helpers.rs | 12 |  |  |  | 🟢 |
| src/storage/vector/hnsw/search_budget.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/hnsw/search_leann.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/hnsw_budget_pq_rerank_boundary_tests.rs | 7 |  |  |  | 🟡 |
| src/storage/vector/hnsw_diskann_boundary_tests.rs | 65 |  | 1 |  | 🟢 |
| src/storage/vector/hnsw_insert_tests.rs | 28 |  |  |  | 🟢 |
| src/storage/vector/hnsw_litune_quake_tests.rs | 66 |  |  |  | 🟢 |
| src/storage/vector/hnsw_merge_tests.rs | 10 |  |  |  | 🟢 |
| src/storage/vector/hnsw_ops/bitset.rs | 11 |  |  |  | 🟢 |
| src/storage/vector/hnsw_persist_tests.rs | 4 |  |  |  | 🟡 |
| src/storage/vector/hnsw_search_tests.rs | 16 |  | 1 |  | 🟢 |
| src/storage/vector/hnsw_types_shg_tests.rs | 4 |  |  |  | 🟡 |
| src/storage/vector/hnsw_types_tests.rs | 13 |  |  |  | 🟢 |
| src/storage/vector/hybrid_optimizer/partition.rs | 17 |  |  |  | 🟢 |
| src/storage/vector/hybrid_optimizer/scan_tests.rs | 7 |  |  |  | 🟡 |
| src/storage/vector/hybrid_optimizer/tests.rs | 3 |  |  |  | 🟡 |
| src/storage/vector/id_compression/ans.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/id_compression/bitpack.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/id_compression/compressor.rs | 12 |  |  |  | 🟢 |
| src/storage/vector/ivf2.rs | 3 |  |  |  | 🟡 |
| src/storage/vector/ivf_pq/train.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/litune/q_learning.rs | 8 |  |  |  | 🟡 |
| src/storage/vector/litune/tuning.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/pdx_layout/pruning.rs | 10 |  |  |  | 🟢 |
| src/storage/vector/pdx_layout/pruning_tests.rs | 3 |  |  |  | 🟡 |
| src/storage/vector/persist.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/plan0_vector_diskann_tests.rs | 17 |  |  |  | 🟢 |
| src/storage/vector/plan0_vector_equiv_tests.rs | 29 |  |  |  | 🟢 |
| src/storage/vector/plan0_vector_ivf_store_router_tests.rs | 11 |  |  |  | 🟢 |
| src/storage/vector/plan0_vector_ivfpq_tests.rs | 14 |  |  |  | 🟢 |
| src/storage/vector/plan0_vector_persist_tests.rs | 9 |  |  |  | 🟡 |
| src/storage/vector/plan0_vector_router_litune_tests.rs | 14 |  |  |  | 🟢 |
| src/storage/vector/plan0_vector_router_tests.rs | 21 |  |  |  | 🟢 |
| src/storage/vector/quake_adaptive/partition.rs | 7 |  |  |  | 🟡 |
| src/storage/vector/quake_adaptive/predictor.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/self_learning/core/core_tests.rs | 22 |  |  |  | 🟢 |
| src/storage/vector/self_learning/core_helpers.rs | 13 |  |  |  | 🟢 |
| src/storage/vector/self_learning/drift.rs | 9 |  |  |  | 🟡 |
| src/storage/vector/self_learning/query_plan.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/self_learning/workload.rs | 7 |  |  |  | 🟡 |
| src/storage/vector/semantic_cache/cache_core.rs | 8 |  |  |  | 🟡 |
| src/storage/vector/semantic_cache/rl_rag.rs | 7 |  |  |  | 🟡 |
| src/storage/vector/sq.rs | 9 |  | 2 |  | 🟡 |
| src/storage/vector/storage_vector_distance_neon_tests.rs | 10 |  | 1 |  | 🟢 |
| src/storage/vector/storage_vector_hnsw_merge_tests.rs | 12 |  | 1 |  | 🟢 |
| src/storage/vector/storage_vector_hnsw_search_adaptive_tests.rs | 12 |  |  |  | 🟢 |
| src/storage/vector/storage_vector_persist_tests.rs | 23 |  |  |  | 🟢 |
| src/storage/vector/storage_vector_vector_stream_tests.rs | 16 |  |  |  | 🟢 |
| src/storage/vector/store/core.rs | 8 |  |  |  | 🟡 |
| src/storage/vector/store/features.rs | 13 |  |  |  | 🟢 |
| src/storage/vector/store/features_helpers.rs | 18 |  |  |  | 🟢 |
| src/storage/vector/store/meta.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/store/search.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/store/search_alt.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/store/search_extra.rs | 15 |  |  |  | 🟢 |
| src/storage/vector/svfusion/async_prefetch.rs |  | 5 |  |  | 🟡 |
| src/storage/vector/svfusion/engine.rs | 14 | 4 |  |  | 🟢 |
| src/storage/vector/svfusion/engine_helpers.rs | 7 |  |  |  | 🟡 |
| src/storage/vector/svfusion/types.rs | 3 |  |  |  | 🟡 |
| src/storage/vector/svfusion/vector_store.rs |  | 4 |  |  | 🟡 |
| src/storage/vector/tests/advantage_report.rs | 1 |  |  |  | 🟡 |
| src/storage/vector/tests/bench_hybrid.rs | 1 |  |  |  | 🟡 |
| src/storage/vector/tests/bench_scale.rs | 4 |  |  |  | 🟡 |
| src/storage/vector/tests/distance_basic.rs | 4 |  |  |  | 🟡 |
| src/storage/vector/tests/hnsw_ops.rs | 10 |  |  |  | 🟢 |
| src/storage/vector/tests/pgvector_distance.rs | 5 |  |  |  | 🟡 |
| src/storage/vector/tests/recall_eval.rs | 1 |  |  |  | 🟡 |
| src/storage/vector/tests/sift1m_recall.rs | 1 |  |  |  | 🟡 |
| src/storage/vector/tests/tuner_integration.rs | 1 |  |  |  | 🟡 |
| src/storage/vector/tests/tuner_ivf2.rs | 1 |  |  |  | 🟡 |
| src/storage/vector/tests/v5_advantage_report.rs | 1 |  |  |  | 🟡 |
| src/storage/vector/transql/inference.rs | 6 |  |  |  | 🟡 |
| src/storage/vector/transql/inference_helpers.rs | 15 |  |  |  | 🟢 |
| src/storage/vector/turbo_quant/compressor.rs | 8 |  |  |  | 🟡 |
| src/storage/vector/turbo_quant/quantizer.rs | 5 |  | 3 |  | 🟡 |
| src/storage/vector/turbo_quant/scheduler_tests.rs | 3 |  |  |  | 🟡 |
| src/storage/vector/vector_differentiable_retriever_tests.rs | 12 |  |  |  | 🟢 |
| src/storage/vector/vector_distance_boundary_tests.rs | 22 |  | 1 |  | 🟢 |
| src/storage/vector/vector_ivf2_tests.rs | 33 |  |  |  | 🟢 |
| src/storage/vector/vector_meta_codec_boundary_tests.rs | 10 |  | 1 |  | 🟢 |
| src/storage/vector/vector_rbac_tests.rs | 33 |  | 1 |  | 🟢 |
| src/storage/vector/vector_store_search_tests.rs | 26 |  |  |  | 🟢 |
| src/storage/vector/vector_stream_tests.rs | 27 |  | 1 |  | 🟢 |
| src/storage/vector/vector_tests.rs | 26 |  |  |  | 🟢 |
| src/storage/vector/watermark.rs | 7 |  |  |  | 🟡 |

---

> 全仓 src 零测试文件（不含 lib.rs/mod.rs）合计：288 个；其中 >300 行（原始行数口径）的见各 crate 分节。
> 注意与 plan41-coverage-closure.md「38 个 >300 行零内嵌测试文件」数字不可直接对表——对方口径按 R1-R9 后余量/有效代码行统计，本清单为原始行数全仓扫描，两套数字各自内部自洽。
> 零测试文件 Top3：pks-vector / pks-bitcask / pks-crypto——与 crate 级覆盖率排名（executor 最低）不同维度：executor 是「测过的文件不够深」，vector/bitcask 是「没测的文件多」。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `scripts/compare-llvm-cov-ab.py:74`
- **登记册 note**：plan41.1 子文档 文件级测试矩阵明细(存档)
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

