# Plan34 S6 storage 测试归位 rename map

| 旧位置 | 新位置/处置 | 说明 |
|---|---|---|
| src/storage/actuate_security_boundary_tests.rs | actuate_security_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/actuate_simple_boundary_tests.rs | actuate_simple_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/adaptive_cache_boundary_tests.rs | adaptive_cache_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/aeris_filter_boundary_tests.rs | aeris_filter_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/aeris_filter_hardening_tests.rs | aeris_filter_hardening_tests.rs | crates/pks-storage/tests/ |
| src/storage/aeris_filter_large_i64_precision_tests.rs | aeris_filter_large_i64_precision_tests.rs | crates/pks-storage/tests/ |
| src/storage/aeris_filter_tests.rs | aeris_filter_tests.rs | crates/pks-storage/tests/ |
| src/storage/alt_index_art_tests.rs | alt_index_art_tests.rs | crates/pks-storage/tests/ |
| src/storage/alt_index_boundary_tests.rs | alt_index_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/alt_index_gpl_tests.rs | alt_index_gpl_tests.rs | crates/pks-storage/tests/ |
| src/storage/alt_index_index_tests.rs | alt_index_index_tests.rs | crates/pks-storage/tests/ |
| src/storage/alt_index_manager_tests.rs | alt_index_manager_tests.rs | crates/pks-storage/tests/ |
| src/storage/approximate_query_tests.rs | approximate_query_tests_tests.rs | root tests/ (dead→live) |
| src/storage/auto_embed_tests.rs | auto_embed_tests_tests.rs | root tests/ (dead→live) |
| src/storage/camal_tuner_boundary_tests.rs | camal_tuner_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/column_chunk_secure_tests.rs | column_chunk_secure_tests.rs | crates/pks-storage/tests/ |
| src/storage/columnar_store_block_tests.rs | columnar_store_block_tests.rs | crates/pks-storage/tests/ |
| src/storage/columnar_store_boundary_tests.rs | columnar_store_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/columnar_store_manager_tests.rs | columnar_store_manager_tests.rs | crates/pks-storage/tests/ |
| src/storage/columnar_store_types_invariant_tests.rs | columnar_store_types_invariant_tests.rs | crates/pks-storage/tests/ |
| src/storage/columnar_store_types_tests.rs | columnar_store_types_tests.rs | crates/pks-storage/tests/ |
| src/storage/common_tests.rs | common_tests_tests.rs | root tests/ (dead→live) |
| src/storage/crash_recovery_tests.rs | crash_recovery_tests.rs [root已有同名,待迁版删] | collision |
| src/storage/crdt_tests.rs | crdt_tests_tests.rs | root tests/ (dead→live) |
| src/storage/exit_code_behavior_tests.rs | exit_code_behavior_tests_tests.rs | root tests/ (dead→live) |
| src/storage/field_index_bitmap_tests.rs | field_index_bitmap_tests.rs | crates/pks-storage/tests/ |
| src/storage/field_index_index_tests.rs | field_index_index_tests.rs | crates/pks-storage/tests/ |
| src/storage/field_index_tests.rs | field_index_tests.rs | crates/pks-storage/tests/ |
| src/storage/filter_optimizer_scalar_tests.rs | filter_optimizer_scalar_tests.rs | crates/pks-storage/tests/ |
| src/storage/format_decode_invariant_tests.rs | format_decode_invariant_tests_tests.rs | root tests/ (dead→live) |
| src/storage/format_encode_tests.rs | format_encode_tests_tests.rs | root tests/ (dead→live) |
| src/storage/global_index_tests.rs | global_index_tests_tests.rs | root tests/ (dead→live) |
| src/storage/namespace_race_condition_tests.rs | namespace_race_condition_tests_tests.rs | root tests/ (dead→live) |
| src/storage/observe_tests.rs | observe_tests.rs | crates/pks-storage/tests/ |
| src/storage/pax_compress_codec_tests.rs | pax_compress_codec_tests.rs | crates/pks-storage/tests/ |
| src/storage/pax_double_buffer_tests.rs | pax_double_buffer_tests.rs | crates/pks-storage/tests/ |
| src/storage/pax_incremental_tests.rs | pax_incremental_tests.rs | crates/pks-storage/tests/ |
| src/storage/pax_parallel_tests.rs | pax_parallel_tests.rs | crates/pks-storage/tests/ |
| src/storage/pipeline_core_wal_boundary_tests.rs | pipeline_core_wal_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/pipeline_tests.rs | pipeline_tests_tests.rs | root tests/ (dead→live) |
| src/storage/q_learning_boundary_tests.rs | q_learning_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/response_error_bug_hunting_tests.rs | response_error_bug_hunting_tests_tests.rs | root tests/ (dead→live) |
| src/storage/round21_coverage_comprehensive_tests.rs | coverage_comprehensive_tests_tests.rs | root tests/ (dead→live) |
| src/storage/round22_wal_boundary_tests.rs | wal_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/round23_storage_insert_boundary_tests.rs | storage_insert_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/round24_graph_boundary_tests.rs | graph_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/round24_storage_update_boundary_tests.rs | storage_update_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/round31_saga_boundary_tests.rs | saga_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/round32_serialization_boundary_tests.rs | serialization_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/round38_bug_hunt_boundary_tests.rs | bug_hunt_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/sandbox_tests.rs | sandbox_tests.rs | crates/pks-storage/tests/ |
| src/storage/secondary_index_tests.rs | secondary_index_tests_tests.rs | root tests/ (dead→live) |
| src/storage/sm4_encrypt_tests.rs | （删除） | 死文件测已删 API：生产模块 `sm4_encrypt.rs` 已于 332d750e 删除（A51 双实现裁定，storage 侧 GCM 版废弃），等价能力在 `pks-crypto::sm4` + `pks-bitcask::secure_record::provider_utils` |
| src/storage/storage_bitcask_engine_direct_scan_tests.rs | storage_bitcask_engine_direct_scan_tests_tests.rs | root tests/ (dead→live) |
| src/storage/storage_bitcask_format_basic_tests.rs | storage_bitcask_format_basic_tests_tests.rs | root tests/ (dead→live) |
| src/storage/storage_bitcask_format_extended_tests.rs | storage_bitcask_format_extended_tests_tests.rs | root tests/ (dead→live) |
| src/storage/storage_bitcask_journal_advanced_tests.rs | storage_bitcask_journal_advanced_tests_tests.rs | root tests/ (dead→live) |
| src/storage/storage_bitcask_region_zone_tests.rs | storage_bitcask_region_zone_tests_tests.rs | root tests/ (dead→live) |
| src/storage/storage_columnar_store_tests.rs | storage_columnar_store_tests_tests.rs | root tests/ (dead→live) |
| src/storage/storage_crdt_merge_tests.rs | storage_crdt_merge_tests.rs [root已有同名,待迁版删] | collision |
| src/storage/storage_observer_tests.rs | storage_observer_tests_tests.rs | root tests/ (dead→live) |
| src/storage/storage_region_storage_tests.rs | storage_region_storage_tests_tests.rs | root tests/ (dead→live) |
| src/storage/table_handles_tests.rs | table_handles_tests.rs | crates/pks-storage/tests/ |
| src/storage/text_dedup_boundary_tests.rs | text_dedup_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/text_dedup_tests.rs | text_dedup_tests_tests.rs | root tests/ (dead→live) |
| src/storage/tiered_store_core_tests.rs | tiered_store_core_tests.rs | crates/pks-storage/tests/ |
| src/storage/ttl_boundary_tests.rs | ttl_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/ttl_tests.rs | ttl_tests.rs | crates/pks-storage/tests/ |
| src/storage/u256_tests.rs | u256_tests_tests.rs | root tests/ (dead→live) |
| src/storage/wal_layer_bug_verification_tests.rs | wal_layer_bug_verification_tests_tests.rs | root tests/ (dead→live) |
| src/storage/wal_reader_tests.rs | wal_reader_tests.rs | crates/pks-storage/tests/ |
| src/storage/wal_tests.rs | wal_tests.rs | crates/pks-storage/tests/ |
| src/storage/zone_map_boundary_tests.rs | zone_map_boundary_tests_tests.rs | root tests/ (dead→live) |
| src/storage/zone_map_bug_verification_tests.rs | zone_map_bug_verification_tests.rs | crates/pks-storage/tests/ |
| src/storage/zone_map_mutation_tests.rs | zone_map_mutation_tests.rs | crates/pks-storage/tests/ |
| src/storage/zone_map_round09_boundary_tests.rs | zone_map_round09_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/zone_map_tests.rs | zone_map_tests.rs | crates/pks-storage/tests/ |
| src/storage/zset_view_boundary_tests.rs | zset_view_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/zset_view_invariant_tests.rs | zset_view_invariant_tests.rs | crates/pks-storage/tests/ |
| src/storage/zset_view_round16_boundary_tests.rs | zset_view_round16_boundary_tests.rs | crates/pks-storage/tests/ |
| src/storage/zsetview_mutation_tests.rs | zsetview_mutation_tests_tests.rs | root tests/ (dead→live) |

## 死副本清理（2026-08-25 补，Plan34 §4 伪装者/死文件清单收尾）

7 个 src/storage 下零挂载死副本（无 mod 声明/无 #[path]/无 include!，函数集与活版本逐一对账一致后删除，零丢失）：

| 删除文件 | 活版本 | 说明 |
|---|---|---|
| src/storage/bitcask_memory_test.rs | tests/bitcask_memory_test.rs | 死副本（crate:: 旧路径版） |
| src/storage/golden_test.rs | tests/golden_test.rs | 同上（4 测试） |
| src/storage/sm2_gpu_mod_test.rs | tests/sm2_gpu_mod_test.rs | 同上（4 测试） |
| src/storage/sm2_gpu_step_test.rs | tests/sm2_gpu_step_test.rs | 同上（4 测试） |
| src/storage/pattern_cache_unit_test.rs | tests/pattern_cache_unit_test.rs | 同上（6 测试；cache+storage 双份伪装者，plan34 §4 在案） |
| src/storage/bitcask_debug_test.rs | tests/audit_archive/bitcask_debug_test.rs | [[bin]] path 属性指向 archive 版（Cargo.toml:815），src/ 副本零引用 |
| src/storage/h1_debug_test.rs | tests/audit_archive/h1_debug_test.rs | [[bin]] path 属性指向 archive 版（Cargo.toml:1105），src/ 副本零引用 |

验证门：`cargo check -p pks-db --lib` 绿 + `--tests` 0 错误（删除后复跑）。
src/ 残余测试形态文件：engine_tests/engine_plan4_tests/engine_admin_tests（#[path] 有意保留，裁定在 rename map cli/crypto/auth 批附录）+ src/bin/sm3_sm4_perf_test.rs（合法 [[bin]]）。
