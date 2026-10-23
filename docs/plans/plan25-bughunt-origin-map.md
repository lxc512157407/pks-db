# B2-1 bughunt 文件原位映射（自动提取，仅含当前两个归档目录，按目标取最新迁移）

> 生成方式：`git log --diff-filter=R --name-status` 全部重命名对，过滤目标为 tests/bughunt/ 与 tests/audit_archive/ 的行，按目标去重保留最新。
> 用途：迁回 src/ 恢复原位与 `#[cfg(test)] mod` 声明；改名去 bughunt 前缀后即恢复回归编译。

| 现路径（tests/） | 原位（src/） |
|:---|:---|
| `tests/bughunt/bughunt02_aeris_filter_boundary.rs` | `src/storage/bughunt02_aeris_filter_boundary_tests.rs` |
| `tests/bughunt/bughunt02_bloom_boundary.rs` | `src/storage/bughunt02_bloom_boundary_tests.rs` |
| `tests/bughunt/bughunt02_crdt_boundary.rs` | `src/storage/bughunt02_crdt_boundary_tests.rs` |
| `tests/bughunt/bughunt02_protocol_boundary.rs` | `src/protocol/bughunt02_protocol_boundary_tests.rs` |
| `tests/bughunt/bughunt02_quotient_filter_boundary.rs` | `src/storage/bughunt02_quotient_filter_boundary_tests.rs` |
| `tests/bughunt/bughunt03_crdt_boundary.rs` | `src/storage/bughunt03_crdt_boundary_tests.rs` |
| `tests/bughunt/bughunt03_join_boundary.rs` | `src/storage/bughunt03_join_boundary_tests.rs` |
| `tests/bughunt/bughunt04_bitpack_boundary.rs` | `src/storage/bughunt04_bitpack_boundary_tests.rs` |
| `tests/bughunt/bughunt04_cost_model_boundary.rs` | `src/storage/bughunt04_cost_model_boundary_tests.rs` |
| `tests/bughunt/bughunt04_graph_sketch_boundary.rs` | `src/storage/bughunt04_graph_sketch_boundary_tests.rs` |
| `tests/bughunt/bughunt05_aeris_filter_boundary.rs` | `src/storage/bughunt05_aeris_filter_boundary_tests.rs` |
| `tests/bughunt/bughunt05_quotient_filter_boundary.rs` | `src/storage/bughunt05_quotient_filter_boundary_tests.rs` |
| `tests/bughunt/bughunt06_graph_vector_boundary.rs` | `src/storage/vector/bughunt06_graph_vector_boundary_tests.rs` |
| `tests/bughunt/bughunt06_pla_boundary.rs` | `src/storage/bughunt06_pla_boundary_tests.rs` |
| `tests/bughunt/bughunt07_bloom_boundary.rs` | `src/storage/bughunt07_bloom_boundary_tests.rs` |
| `tests/bughunt/bughunt09_ttl_boundary.rs` | `src/storage/bughunt09_ttl_boundary_tests.rs` |
| `tests/bughunt/bughunt09_zone_map_boundary.rs` | `src/storage/bughunt09_zone_map_boundary_tests.rs` |
| `tests/bughunt/bughunt10_ensemble_bloom_boundary.rs` | `src/storage/bughunt10_ensemble_bloom_boundary_tests.rs` |
| `tests/bughunt/bughunt11_filter_boundary.rs` | `src/storage/bughunt11_filter_boundary_tests.rs` |
| `tests/bughunt/bughunt11_watermark_boundary.rs` | `src/storage/bughunt11_watermark_boundary_tests.rs` |
| `tests/bughunt/bughunt14_diskann.rs` | `src/storage/bughunt14_diskann_tests.rs` |
| `tests/bughunt/bughunt16_adaptive_cache_boundary.rs` | `src/cache/bughunt16_adaptive_cache_boundary_tests.rs` |
| `tests/bughunt/bughunt16_aggregation_boundary.rs` | `src/storage/bughunt16_aggregation_boundary_tests.rs` |
| `tests/bughunt/bughunt16_zset_view_boundary.rs` | `src/storage/bughunt16_zset_view_boundary_tests.rs` |
| `tests/bughunt/bughunt17_cli_boundary.rs` | `src/cli/bughunt17_cli_boundary_tests.rs` |
| `tests/bughunt/bughunt17_ffi_boundary.rs` | `src/storage/bughunt17_ffi_boundary_tests.rs` |
| `tests/bughunt/bughunt17_net_guard_boundary.rs` | `src/storage/bughunt17_net_guard_boundary_tests.rs` |
| `tests/bughunt/bughunt18_bloom_aeris.rs` | `src/storage/bughunt18_bloom_aeris_tests.rs` |
| `tests/bughunt/bughunt19_basic_scan_boundary.rs` | `src/storage/bughunt19_basic_scan_boundary_tests.rs` |
| `tests/bughunt/bughunt19_bitcask_scan_boundary.rs` | `src/storage/bitcask/bughunt19_bitcask_scan_boundary_tests.rs` |
| `tests/bughunt/bughunt19_dispatch_boundary.rs` | `src/storage/bughunt19_dispatch_boundary_tests.rs` |
| `tests/bughunt/bughunt19_field_query_boundary.rs` | `src/storage/bughunt19_field_query_boundary_tests.rs` |
| `tests/bughunt/bughunt19_filtered_scan_boundary.rs` | `src/storage/bughunt19_filtered_scan_boundary_tests.rs` |
| `tests/bughunt/bughunt19_graph_ops_boundary.rs` | `src/storage/bughunt19_graph_ops_boundary_tests.rs` |
| `tests/bughunt/bughunt19_join_boundary.rs` | `src/storage/bughunt19_join_boundary_tests.rs` |
| `tests/bughunt/bughunt19_kg_ops_boundary.rs` | `src/storage/bughunt19_kg_ops_boundary_tests.rs` |
| `tests/bughunt/bughunt19_learner_boundary.rs` | `src/storage/bughunt19_learner_boundary_tests.rs` |
| `tests/bughunt/bughunt19_pax_core_boundary.rs` | `src/storage/bughunt19_pax_core_boundary_tests.rs` |
| `tests/bughunt/bughunt19_single_table_boundary.rs` | `src/storage/bughunt19_single_table_boundary_tests.rs` |
| `tests/bughunt/bughunt21_hybrid_search_boundary.rs` | `src/storage/bughunt21_hybrid_search_boundary_tests.rs` |
| `tests/bughunt/bughunt22_hnsw_litune_quake.rs` | `src/storage/vector/bughunt22_hnsw_litune_quake_tests.rs` |
| `tests/bughunt/bughunt_batch_evaluate_filter_skip.rs` | `src/storage/bughunt_batch_evaluate_filter_skip.rs` |
| `tests/bughunt/bughunt_fingerprint_boundary_tests.rs` | `src/storage/bughunt_fingerprint_boundary_tests.rs` |
| `tests/bughunt/bughunt_net_guard_ipv6_range_ssrf_tests.rs` | `src/storage/bughunt_net_guard_ipv6_range_ssrf_tests.rs` |
| `tests/bughunt/bughunt_net_guard_ipv6_uflow.rs` | `src/storage/bughunt_net_guard_ipv6_uflow.rs` |
| `tests/bughunt/bughunt_pipeline_condition_invariant_tests.rs` | `src/storage/bughunt_pipeline_condition_invariant_tests.rs` |
| `tests/bughunt/bughunt_r10_hnsw_boundary_tests.rs` | `src/storage/vector/bughunt_r10_hnsw_boundary_tests.rs` |
| `tests/bughunt/bughunt_r2_binary_codec_tests.rs` | `src/storage/bughunt_r2_binary_codec_tests.rs` |
| `tests/bughunt/bughunt_r2_columnar_store_tests.rs` | `src/storage/bughunt_r2_columnar_store_tests.rs` |
| `tests/bughunt/bughunt_text_dedup_boundary_tests.rs` | `src/storage/bughunt_text_dedup_boundary_tests.rs` |
| `tests/bughunt/bughunt_value_compress_boundary_tests.rs` | `src/storage/bughunt_value_compress_boundary_tests.rs` |
| `tests/audit_archive/BUGHUNT-18-cli-findings.md` | `tests/BUGHUNT-18-cli-findings.md` |
| `tests/audit_archive/bughunt02_learned_index_zone_tests.rs` | `tests/bughunt02_learned_index_zone_tests.rs` |
| `tests/audit_archive/bughunt02_zone_map_learned_index_tests.rs` | `tests/bughunt02_zone_map_learned_index_tests.rs` |
| `tests/audit_archive/bughunt10_turbo_quant_id_compression_tests.rs` | `tests/bughunt10_turbo_quant_id_compression_tests.rs` |
| `tests/audit_archive/bughunt10_validate_boundary_tests.rs` | `tests/bughunt10_validate_boundary_tests.rs` |
| `tests/audit_archive/bughunt11_hybrid_optimizer_camal_tests.rs` | `tests/bughunt11_hybrid_optimizer_camal_tests.rs` |
| `tests/audit_archive/bughunt12_litune_quake_tests.rs` | `tests/bughunt12_litune_quake_tests.rs` |
| `tests/audit_archive/bughunt13_distance_sq_gptuner_tests.rs` | `tests/bughunt13_distance_sq_gptuner_tests.rs` |
| `tests/audit_archive/bughunt15_pax_columnar_graphstream_tests.rs` | `tests/bughunt15_pax_columnar_graphstream_tests.rs` |
| `tests/audit_archive/bughunt16_bm25_tokenizer_approx_tests.rs` | `tests/bughunt16_bm25_tokenizer_approx_tests.rs` |
| `tests/audit_archive/bughunt17_pla_filter_tests.rs` | `tests/bughunt17_pla_filter_tests.rs` |
| `tests/audit_archive/bughunt18_materialized_view_aggregate_tests.proptest-regressions` | `tests/bughunt18_materialized_view_aggregate_tests.proptest-regressions` |
| `tests/audit_archive/bughunt18_materialized_view_aggregate_tests.rs` | `tests/bughunt18_materialized_view_aggregate_tests.rs` |
| `tests/audit_archive/bughunt19_pax_table_boundary_tests.rs` | `tests/bughunt19_pax_table_boundary_tests.rs` |
| `tests/audit_archive/bughunt19_pax_write_boundary_tests.rs` | `tests/bughunt19_pax_write_boundary_tests.rs` |
| `tests/audit_archive/bughunt19_sq_bitpack_codec_tests.rs` | `tests/bughunt19_sq_bitpack_codec_tests.rs` |
| `tests/audit_archive/bughunt19_state_boundary_tests.rs` | `tests/bughunt19_state_boundary_tests.rs` |
| `tests/audit_archive/bughunt19_transaction_boundary_tests.rs` | `tests/bughunt19_transaction_boundary_tests.rs` |
| `tests/audit_archive/bughunt20_delete_boundary_tests.rs` | `tests/bughunt20_delete_boundary_tests.rs` |
| `tests/audit_archive/bughunt20_insert_boundary_tests.rs` | `tests/bughunt20_insert_boundary_tests.rs` |
| `tests/audit_archive/bughunt20_integrity_types_boundary_tests.rs` | `tests/bughunt20_integrity_types_boundary_tests.rs` |
| `tests/audit_archive/bughunt20_ivfpq_crackivf_altindex_tests.rs` | `tests/bughunt20_ivfpq_crackivf_altindex_tests.rs` |
| `tests/audit_archive/bughunt20_select_boundary_tests.rs` | `tests/bughunt20_select_boundary_tests.rs` |
| `tests/audit_archive/bughunt21_admin_boundary_tests.rs` | `tests/bughunt21_admin_boundary_tests.rs` |
| `tests/audit_archive/bughunt21_backup_ops_boundary_tests.rs` | `tests/bughunt21_backup_ops_boundary_tests.rs` |
| `tests/audit_archive/bughunt21_call_boundary_tests.rs` | `tests/bughunt21_call_boundary_tests.rs` |
| `tests/audit_archive/bughunt21_fusion_transql_boundary_tests.rs` | `tests/bughunt21_fusion_transql_boundary_tests.rs` |
| `tests/audit_archive/bughunt21_graph_rag_boundary_tests.rs` | `tests/bughunt21_graph_rag_boundary_tests.rs` |
| `tests/audit_archive/bughunt21_transaction_boundary_tests.rs` | `tests/bughunt21_transaction_boundary_tests.rs` |
| `tests/audit_archive/bughunt21_turboquant_hybrid_compact_tests.rs.disabled` | `tests/bughunt21_turboquant_hybrid_compact_tests.rs.disabled` |
| `tests/audit_archive/bughunt21_update_boundary_tests.rs` | `tests/bughunt21_update_boundary_tests.rs` |
| `tests/audit_archive/bughunt21_vector_search_boundary_tests.rs` | `tests/bughunt21_vector_search_boundary_tests.rs` |
| `tests/audit_archive/bughunt_batch_evaluate_filter_skip.rs` | `tests/bughunt_batch_evaluate_filter_skip.rs` |
| `tests/audit_archive/bughunt_delete_hash_collision_tests.rs` | `tests/bughunt_delete_hash_collision_tests.rs` |
| `tests/audit_archive/bughunt_entity_persist_path_traversal_tests.rs.disabled` | `tests/bughunt_entity_persist_path_traversal_tests.rs.disabled` |
| `tests/audit_archive/bughunt_net_guard_ipv6_uflow.rs` | `tests/bughunt_net_guard_ipv6_uflow.rs` |
| `tests/audit_archive/bughunt_r3_boundary_tests.rs` | `tests/bughunt_r3_boundary_tests.rs` |
| `tests/audit_archive/bughunt_r4_boundary_tests.rs` | `tests/bughunt_r4_boundary_tests.rs` |
| `tests/audit_archive/bughunt_r8_boundary_tests.rs` | `tests/bughunt_r8_boundary_tests.rs` |
| `tests/audit_archive/bughunt_r9_boundary_tests.rs` | `tests/bughunt_r9_boundary_tests.rs` |
| `tests/audit_archive/bughunt_round2_boundary_tests.rs` | `tests/bughunt_round2_boundary_tests.rs` |
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-executor/src/compound/join_tests.rs:5`
  - `crates/pks-storage/tests/ttl_boundary_tests.rs:16`
  - `crates/pks-storage/tests/aeris_filter_large_i64_precision_tests.rs:18`
- **登记册 note**：plan25 子文档 自动生成的重命名映射(存档底稿)
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

