# DeepSeek 审核包

- 源目录: `src/`
- 文件总数: 1586
- 批次数: 32（每批 50）
- 生成时间: 2026-08-04 22:18:38
- 变更指纹算法: `sha256sum`

## 批次索引

| 批次 | 文件数 | 路径范围（相对 src/） |
|------|-------:|----------------------|
| batch_01 | 50 | `lib.rs` … `cache/cache_filter_plan_tests.rs` |
| batch_02 | 50 | `cache/cache_result_cache_semantics_tests.rs` … `crypto/crypto_field_bug_hunt.rs` |
| batch_03 | 50 | `crypto/crypto_fp_boundary_tests.rs` … `crypto/field/sm2_solinas.rs` |
| batch_04 | 50 | `crypto/field/sm2_solinas_bmi2.rs` … `crypto/sm9/backend/serial.rs` |
| batch_05 | 50 | `crypto/sm9/cp_abe/mod.rs` … `distributed/transport.rs` |
| batch_06 | 50 | `distributed/two_phase.rs` … `executor/concurrency_pk_toctou_tests.rs` |
| batch_07 | 50 | `executor/delete.rs` … `executor/columnar_ops/columnar_write.rs` |
| batch_08 | 50 | `executor/compound/mod.rs` … `mcp/mcp_production_stability_tests.rs` |
| batch_09 | 50 | `mcp/mcp_protocol_attack_tests.rs` … `plugin/plan0_plugin_anti_regression_tests.rs` |
| batch_10 | 50 | `plugin/plugin_integration_tests.rs` … `protocol/protocol_operation_helpers_tests.rs` |
| batch_11 | 50 | `protocol/protocol_operation_tests.rs` … `storage/aeris_filter_tests.rs` |
| batch_12 | 50 | `storage/agent_memory.rs` … `storage/bughunt16_aggregation_boundary_tests.rs` |
| batch_13 | 50 | `storage/bughunt16_zset_view_boundary_tests.rs` … `storage/crdt_merge_data_tests.rs` |
| batch_14 | 50 | `storage/crdt_orset_merge_tests.rs` … `storage/golden_test.rs` |
| batch_15 | 50 | `storage/gptuner_tests.rs` … `storage/pax_incremental_tests.rs` |
| batch_16 | 50 | `storage/pax_parallel.rs` … `storage/round16_pipeline_condition_debug.rs` |
| batch_17 | 50 | `storage/round16_pipeline_condition_edge_cases.rs` … `storage/round43_filter_optimizer_boundary_tests.rs` |
| batch_18 | 50 | `storage/round44_secondary_index_boundary_tests.rs` … `storage/simple_handle_tests.rs` |
| batch_19 | 50 | `storage/sm2_gpu_mod_test.rs` … `storage/storage_crdt_tests.rs` |
| batch_20 | 50 | `storage/storage_engine_deep_tests.rs` … `storage/vlog_manager_tests.rs` |
| batch_21 | 50 | `storage/vlog_tests.rs` … `storage/bitcask/bitcask_hash_index_boundary_tests.rs` |
| batch_22 | 50 | `storage/bitcask/bitcask_insert_tests.rs` … `storage/bitcask/index/direct_index.rs` |
| batch_23 | 50 | `storage/bitcask/index/hash.rs` … `storage/bitcask_backend/serialize/field_match.rs` |
| batch_24 | 50 | `storage/bitcask_backend/serialize/row_codec.rs` … `storage/filter_optimizer/conditions.rs` |
| batch_25 | 50 | `storage/filter_optimizer/context.rs` … `storage/graph_rag/tests.rs` |
| batch_26 | 50 | `storage/graph_store/mod.rs` … `storage/pax_backend/pax_blocks.rs` |
| batch_27 | 50 | `storage/pax_backend/pax_scan_filter.rs` … `storage/planner/mod.rs` |
| batch_28 | 50 | `storage/planner/planner_core.rs` … `storage/tiered_store/store/core.rs` |
| batch_29 | 50 | `storage/tiered_store/store/core_tests.rs` … `storage/vector/vector_rbac_tests.rs` |
| batch_30 | 50 | `storage/vector/vector_sq_tests.rs` … `storage/vector/hybrid_optimizer/partition.rs` |
| batch_31 | 50 | `storage/vector/hybrid_optimizer/scan.rs` … `storage/vector/store/search_helpers.rs` |
| batch_32 | 36 | `storage/vector/svfusion/mod.rs` … `storage/wal/wal_manager.rs` |

## 使用方法

1. 每次审核一个 `batch_XX` 文件夹（内含 ``.rs`` 文件 + `_BATCH_MANIFEST.md` 清单）。
2. 把整个文件夹的 ``.rs`` 文件发给 DeepSeek 审核。
3. 按 DeepSeek 意见回到 `src/` 改**原始文件**（文件名前缀即模块路径：`a__b__c.rs` → `src/a/b/c.rs`）。
4. 改完后重新运行 `bash scripts/audit_pack.sh`（旧副本自动删除），查看 `CHANGES.md` 聚焦复审本轮改动。
