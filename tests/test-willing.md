# PKS-DB 覆盖率驱动测试注册表

> **铁律 16/17**：集成测试放 `tests/`，AAA + 精确断言 + proptest 不变量。
> 目标：≥99%，三轮无增量换模块。

## 规则
1. 认领前检查状态，避免重复；2. `⏳ 认领中 — Agent — 日期`；3. `✅ 已完成 — XX% — 日期`

---

## protocol/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/protocol/filter.rs | 317 | ✅ 已完成 | ~100%（290/290 可达行，含 L290/L344 单元测试覆盖） | tests/protocol_filter_tests.rs + src/protocol/filter.rs #[cfg(test)] | main Agent 2026-06-26 |
| src/protocol/types.rs | ~200 | ⬜ | - | - |
| src/protocol/validate.rs | ~100 | ⬜ | - | - |
| src/protocol/request.rs | ~200 | ⬜ | - | - |
| src/protocol/response.rs | ~150 | ⬜ | - | - |
| src/protocol/response_batch.rs | ~200 | ⬜ | - | - |
| src/protocol/response_builders.rs | ~100 | ⬜ | - | - |
| src/protocol/response_error.rs | ~100 | ⬜ | - | - |
| src/protocol/response_error_code.rs | ~50 | ⬜ | - | - |
| src/protocol/response_warning.rs | ~30 | ⬜ | - | - |
| src/protocol/operation.rs | ~100 | ⬜ | - | - |
| src/protocol/operation_helpers.rs | ~100 | ⬜ | - | - |
| src/protocol/audit_log.rs | ~100 | ⬜ | - | - |
| src/protocol/audit_log_helpers.rs | ~100 | ⬜ | - | - |
| src/protocol/event.rs | ~50 | ⬜ | - | - |

## error / ffi / metrics / lock_util / net_guard

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/error.rs | ~150 | ⬜ | - | - |
| src/ffi.rs | ~100 | ⬜ | - | - |
| src/metrics.rs | ~200 | ⬜ | - | - |
| src/lock_util.rs | ~100 | ⬜ | - | - |
| src/net_guard.rs | ~50 | ⬜ | - | - |

## cache/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/cache/filter_plan.rs | ~300 | ⬜ | - | - |
| src/cache/fingerprint.rs | ~200 | ⬜ | - | - |
| src/cache/plan_cache.rs | ~300 | ⬜ | - | - |
| src/cache/result_cache.rs | ~200 | ⬜ | - | - |
| src/cache/row_cache.rs | ~150 | ⬜ | - | - |
| src/cache/ttl_bridge.rs | ~100 | ⬜ | - | - |

## config/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/config/env_override.rs | ~200 | ⬜ | - | - |
| src/config/hierarchy.rs | ~100 | ⬜ | - | - |
| src/config/merge.rs | ~20 | ⬜ | - | - |
| src/config/override.rs | ~300 | ⬜ | - | - |
| src/config/override_types.rs | ~100 | ⬜ | - | - |
| src/config/subconfigs.rs | ~100 | ⬜ | - | - |

## crypto/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/crypto/constant_time.rs | ~200 | ⬜ | - | - |
| src/crypto/ec.rs | ~300 | ⬜ | - | - |
| src/crypto/ec_helpers.rs | ~200 | ⬜ | - | - |
| src/crypto/ec_rcb.rs | ~150 | ⬜ | - | - |
| src/crypto/hedged_nonce.rs | ~200 | ⬜ | - | - |
| src/crypto/kdf.rs | ~50 | ⬜ | - | - |
| src/crypto/retry.rs | ~50 | ⬜ | - | - |
| src/crypto/rng.rs | ~100 | ⬜ | - | - |
| src/crypto/safegcd.rs | ~100 | ⬜ | - | - |
| src/crypto/big_int/u256.rs | ~200 | ⬜ | - | - |
| src/crypto/big_int/u256_helpers.rs | ~150 | ⬜ | - | - |
| src/crypto/big_int/u512.rs | ~200 | ⬜ | - | - |
| src/crypto/big_int/u512_div.rs | ~100 | ⬜ | - | - |

## crypto/field/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/crypto/field/fp.rs | ~200 | ⬜ | - | - |
| src/crypto/field/fp12.rs | ~300 | ⬜ | - | - |
| src/crypto/field/fp4.rs | ~150 | ⬜ | - | - |
| src/crypto/field/fp6.rs | ~150 | ⬜ | - | - |
| src/crypto/field/montgomery/cios.rs | ~100 | ⬜ | - | - |
| src/crypto/field/montgomery/cios_core.rs | ~200 | ⬜ | - | - |
| src/crypto/field/montgomery/cios_bmi2.rs | ~200 | ⬜ | - | - |
| src/crypto/field/montgomery/cios_block_msvc.rs | ~100 | ⬜ | - | - |
| src/crypto/field/montgomery/cios_msvc.rs | ~100 | ⬜ | - | - |
| src/crypto/field/montgomery/wide.rs | ~200 | ⬜ | - | - |
| src/crypto/field/montgomery/wide_msvc.rs | ~100 | ⬜ | - | - |
| src/crypto/field/montgomery/types/fp.rs | ~100 | ⬜ | - | - |
| src/crypto/field/montgomery/types/fp12.rs | ~200 | ⬜ | - | - |
| src/crypto/field/montgomery/types/fp2.rs | ~200 | ⬜ | - | - |
| src/crypto/field/montgomery/types/fp6.rs | ~150 | ⬜ | - | - |

## crypto/sm2-sm4/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/crypto/sm2/encrypt.rs | ~200 | ⬜ | - | - |
| src/crypto/sm2/key.rs | ~150 | ⬜ | - | - |
| src/crypto/sm2/sign.rs | ~200 | ⬜ | - | - |
| src/crypto/sm3/core.rs | ~150 | ⬜ | - | - |
| src/crypto/sm3/hash.rs | ~100 | ⬜ | - | - |
| src/crypto/sm3/hash_helpers.rs | ~100 | ⬜ | - | - |
| src/crypto/sm4/gcm.rs | ~100 | ⬜ | - | - |
| src/crypto/sm4/sbox_bitsliced.rs | ~200 | ⬜ | - | - |

## crypto/sm9/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/crypto/sm9/g2.rs | ~200 | ⬜ | - | - |
| src/crypto/sm9/g2_helpers.rs | ~100 | ⬜ | - | - |
| src/crypto/sm9/hash.rs | ~150 | ⬜ | - | - |
| src/crypto/sm9/key.rs | ~150 | ⬜ | - | - |
| src/crypto/sm9/session.rs | ~100 | ⬜ | - | - |
| src/crypto/sm9/sign.rs | ~200 | ⬜ | - | - |
| src/crypto/sm9/wrap.rs | ~100 | ⬜ | - | - |
| src/crypto/sm9/pairing/final_exp_mont.rs | ~200 | ⬜ | - | - |
| src/crypto/sm9/pairing/frobenius.rs | ~100 | ⬜ | - | - |
| src/crypto/sm9/pairing/g1_scalar.rs | ~100 | ⬜ | - | - |
| src/crypto/sm9/pairing/jacobian.rs | ~200 | ⬜ | - | - |
| src/crypto/sm9/pairing/miller_loop.rs | ~300 | ⬜ | - | - |
| src/crypto/sm9/pairing/pairing_helpers.rs | ~100 | ⬜ | - | - |
| src/crypto/sm9/pairing/precomputed.rs | 287 | ⬜ | - | - |

## engine/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/engine/builder.rs | ~200 | ⬜ | - | - |
| src/engine/config.rs | ~100 | ⬜ | - | - |
| src/engine/config_holder.rs | ~50 | ⬜ | - | - |
| src/engine/entity_persist.rs | ~100 | ⬜ | - | - |
| src/engine/table_handles.rs | ~300 | ⬜ | - | - |
| src/engine/vector_persist.rs | ~100 | ⬜ | - | - |

## entity/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/entity/entity_def.rs | ~200 | ⬜ | - | - |
| src/entity/field.rs | ~150 | ⬜ | - | - |
| src/entity/graph.rs | ~100 | ⬜ | - | - |
| src/entity/registry.rs | ~200 | ⬜ | - | - |
| src/entity/relation.rs | ~100 | ⬜ | - | - |
| src/entity/schema.rs | ~100 | ⬜ | - | - |

## executor/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/executor/actuate.rs | ~300 | ⬜ | - | - |
| src/executor/actuate_helpers.rs | ~200 | ⬜ | - | - |
| src/executor/admin.rs | ~100 | ⬜ | - | - |
| src/executor/agent_memory.rs | ~200 | ⬜ | - | - |
| src/executor/agent_memory_helpers.rs | ~200 | ⬜ | - | - |
| src/executor/auto_embed.rs | ~100 | ⬜ | - | - |
| src/executor/backup_helpers.rs | ~100 | ⬜ | - | - |
| src/executor/backup_ops.rs | ~200 | ⬜ | - | - |
| src/executor/backup_v3_sections.rs | ~100 | ⬜ | - | - |
| src/executor/call.rs | ~100 | ⬜ | - | - |
| src/executor/delete.rs | ~150 | ⬜ | - | - |
| src/executor/diskann_ops.rs | ~150 | ⬜ | - | - |
| src/executor/dispatch.rs | ~200 | ⬜ | - | - |
| src/executor/dispatch_guard.rs | ~100 | ⬜ | - | - |
| src/executor/dispatch_post.rs | ~100 | ⬜ | - | - |
| src/executor/dispatch_validate.rs | ~100 | ⬜ | - | - |
| src/executor/field_security.rs | ~100 | ⬜ | - | - |
| src/executor/graph_ops.rs | ~150 | ⬜ | - | - |
| src/executor/graph_rag.rs | ~150 | ⬜ | - | - |
| src/executor/hybrid_search.rs | ~200 | ⬜ | - | - |
| src/executor/insert.rs | ~200 | ⬜ | - | - |
| src/executor/intent.rs | ~100 | ⬜ | - | - |
| src/executor/kg_ops.rs | ~150 | ⬜ | - | - |
| src/executor/kg_reasoning.rs | ~150 | ⬜ | - | - |
| src/executor/learner.rs | ~200 | ⬜ | - | - |
| src/executor/learning.rs | ~200 | ⬜ | - | - |
| src/executor/select.rs | ~300 | ⬜ | - | - |
| src/executor/select_gsi.rs | ~200 | ⬜ | - | - |
| src/executor/select_postprocess.rs | ~150 | ⬜ | - | - |
| src/executor/state.rs | ~100 | ⬜ | - | - |
| src/executor/transaction.rs | ~200 | ⬜ | - | - |
| src/executor/update.rs | ~150 | ⬜ | - | - |
| src/executor/utils.rs | ~100 | ⬜ | - | - |
| src/executor/vector_search.rs | ~200 | ⬜ | - | - |
| src/executor/aggregate/aggregate_helpers.rs | ~100 | ⬜ | - | - |
| src/executor/columnar_ops/columnar_join.rs | ~150 | ⬜ | - | - |
| src/executor/columnar_ops/columnar_read.rs | ~150 | ⬜ | - | - |
| src/executor/columnar_ops/columnar_write.rs | ~150 | ⬜ | - | - |
| src/executor/compound/helpers.rs | ~100 | ⬜ | - | - |
| src/executor/compound/join.rs | ~200 | ⬜ | - | - |
| src/executor/compound/single_table.rs | ~150 | ⬜ | - | - |
| src/executor/dedup_graph_altindex_camal/camal_ops.rs | ~100 | ⬜ | - | - |
| src/executor/dedup_graph_altindex_camal/dedup_ops.rs | ~100 | ⬜ | - | - |
| src/executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs | ~150 | ⬜ | - | - |
| src/executor/join/helpers.rs | ~100 | ⬜ | - | - |
| src/executor/paper_ops/drop_table.rs | ~50 | ⬜ | - | - |
| src/executor/paper_ops/helpers.rs | ~50 | ⬜ | - | - |
| src/executor/pipeline/pipeline_ops.rs | ~200 | ⬜ | - | - |
| src/executor/pipeline/pipeline_parallel.rs | ~150 | ⬜ | - | - |
| src/executor/pipeline/pipeline_result.rs | ~100 | ⬜ | - | - |
| src/executor/pipeline/pipeline_serial.rs | ~100 | ⬜ | - | - |
| src/executor/pipeline/saga_ops.rs | ~200 | ⬜ | - | - |
| src/executor/pipeline/saga_ops_helpers.rs | ~100 | ⬜ | - | - |
| src/executor/vector_ops/index_ops.rs | ~150 | ⬜ | - | - |
| src/executor/vector_ops/search_ops.rs | ~200 | ⬜ | - | - |
| src/executor/vector_ops/search_ops_helpers.rs | ~150 | ⬜ | - | - |
| src/executor/vector_ops/text_hybrid_ops.rs | ~100 | ⬜ | - | - |

## mcp/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/mcp/http.rs | ~200 | ⬜ | - | - |
| src/mcp/http_helpers.rs | ~100 | ⬜ | - | - |
| src/mcp/http_session.rs | ~200 | ⬜ | - | - |
| src/mcp/http_sse.rs | ~100 | ⬜ | - | - |
| src/mcp/server/handlers.rs | ~300 | ⬜ | - | - |
| src/mcp/server/handlers_helpers.rs | ~200 | ⬜ | - | - |
| src/mcp/server/jsonrpc.rs | ~150 | ⬜ | - | - |
| src/mcp/server/registry.rs | ~100 | ⬜ | - | - |
| src/mcp/server/tools.rs | ~200 | ⬜ | - | - |
| src/mcp/server/tools_admin.rs | ~150 | ⬜ | - | - |
| src/mcp/server/tools_route.rs | ~100 | ⬜ | - | - |
| src/mcp/server/tools_transact.rs | ~100 | ⬜ | - | - |
| src/mcp/server/tools_translate.rs | ~100 | ⬜ | - | - |

## plugin/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/plugin/index.rs | ~100 | ⬜ | - | - |
| src/plugin/observability.rs | ~100 | ⬜ | - | - |
| src/plugin/optimizer.rs | ~100 | ⬜ | - | - |
| src/plugin/protocol.rs | ~100 | ⬜ | - | - |
| src/plugin/registry.rs | 469 | ⬜ | - | - |
| src/plugin/security.rs | ~100 | ⬜ | - | - |
| src/plugin/security_policy.rs | ~100 | ⬜ | - | - |
| src/plugin/storage.rs | ~100 | ⬜ | - | - |

## storage/ (顶层)

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/storage/adaptive_cache.rs | ~150 | ⬜ | - | - |
| src/storage/aeris_filter.rs | ~200 | ⬜ | - | - |
| src/storage/agent_memory.rs | ~100 | ⬜ | - | - |
| src/storage/bloom.rs | ~200 | ⬜ | - | - |
| src/storage/column_chunk_secure.rs | ~100 | ⬜ | - | - |
| src/storage/core.rs | ~200 | ⬜ | - | - |
| src/storage/crdt.rs | ~200 | ⬜ | - | - |
| src/storage/crdt_merge.rs | ~100 | ⬜ | - | - |
| src/storage/hnsw_persist.rs | ~150 | ⬜ | - | - |
| src/storage/learned_index.rs | ~200 | ⬜ | - | - |
| src/storage/materialized_view.rs | ~200 | ⬜ | - | - |
| src/storage/materialized_view_helpers.rs | ~100 | ⬜ | - | - |
| src/storage/observe.rs | ~100 | ⬜ | - | - |
| src/storage/observer.rs | ~100 | ⬜ | - | - |
| src/storage/pax_double_buffer.rs | ~150 | ⬜ | - | - |
| src/storage/pax_parallel.rs | ~150 | ⬜ | - | - |
| src/storage/pipeline.rs | ~200 | ⬜ | - | - |
| src/storage/pipeline_condition.rs | ~100 | ⬜ | - | - |
| src/storage/quotient_filter.rs | ~300 | ⬜ | - | - |
| src/storage/sandbox.rs | ~100 | ⬜ | - | - |
| src/storage/snapshot.rs | ~100 | ⬜ | - | - |
| src/storage/text_dedup.rs | ~200 | ⬜ | - | - |
| src/storage/ttl.rs | ~200 | ✅ 已完成 | ~95% | tests/ttl_tests.rs: 19 AAA + 5 proptest。main Agent 2026-06-26 | 未覆盖：锁中毒防御路径 |
| src/storage/value_compress.rs | ~150 | ⬜ | - | - |
| src/storage/zone_map.rs | ~200 | ⬜ | - | - |
| src/storage/zset_view.rs | ~100 | ⬜ | - | - |

## storage/bitcask/ + bitcask_backend/ + pax_backend/ + pks_backend/

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/storage/bitcask/core.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask/engine/delete.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask/engine/direct_scan.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask/engine/direct_scan_helpers.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask/engine/field_query.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask/engine/get.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask/engine/insert.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask/engine/open.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask/engine/scan.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask/field_index/manager.rs | ~300 | ⬜ | - | - |
| src/storage/bitcask/field_index/posting.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask/format/decode.rs | ~200 | ✅ 已完成 | 100% (107/107 行) | tests/format_decode_tests.rs + tests/format_decode_invariant_tests.rs | coverage-frame-reader-agent 2026-06-26 |
| src/storage/bitcask/format/encode.rs | ~200 | ✅ 已完成 | 90.8% (108/119 行，可达行 100%) | tests/format_encode_tests.rs + tests/format_encode_invariant_tests.rs | coverage-frame-reader-agent 2026-06-26 |
| src/storage/bitcask/format/frame_reader.rs | ~150 | ✅ 已完成 | 100% (41/41 行) | tests/frame_reader_tests.rs + tests/frame_reader_invariant_tests.rs | coverage-frame-reader-agent 2026-06-26 |
| src/storage/bitcask/format/constants.rs | ~20 | ⬜ | - | - |
| src/storage/bitcask/index/hash_index.rs | ~300 | ⬜ | - | - |
| src/storage/bitcask/index/hash_index_batch.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask/index/hash_index_write.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask/index/shard.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask/index/slot.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask/journal/core.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask/journal/reader.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask/region/manager/core.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask/region/manager/ops.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask/region/types/sorted_index.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask/vlog/manager.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask/vlog/segment.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask_backend/backend_impl.rs | ~300 | ⬜ | - | - |
| src/storage/bitcask_backend/delete.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask_backend/get.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask_backend/insert.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask_backend/open.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask_backend/secure.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask_backend/update.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask_backend/scan/basic_scan.rs | ~100 | ⬜ | - | - |
| src/storage/bitcask_backend/scan/filtered_scan.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask_backend/scan/range_scan.rs | ~150 | ⬜ | - | - |
| src/storage/bitcask_backend/serialize/row_codec.rs | ~200 | ⬜ | - | - |
| src/storage/bitcask_backend/serialize/fast_scan.rs | ~150 | ⬜ | - | - |
| src/storage/pax_backend/backend_impl.rs | ~300 | ⬜ | - | - |
| src/storage/pax_backend/pax_blocks.rs | ~200 | ⬜ | - | - |
| src/storage/pax_backend/pax_scan_filter.rs | ~200 | ⬜ | - | - |
| src/storage/pax_backend/pax_table.rs | ~300 | ⬜ | - | - |
| src/storage/pax_backend/pax_table_scan.rs | ~200 | ⬜ | - | - |
| src/storage/pax_backend/pax_table_write.rs | ~200 | ⬜ | - | - |
| src/storage/pks_backend/serialize.rs | ~200 | ⬜ | - | - |
| src/storage/pks_backend/transaction.rs | ~100 | ⬜ | - | - |
| src/storage/pks_backend/utils/filter.rs | ~200 | ⬜ | - | - |

## storage/ 其余子目录

| 源文件 | 行数 | 状态 | 覆盖率 | 测试文件 | 认领人 |
|--------|------|------|--------|---------|--------|
| src/storage/binary_codec/pks_codec.rs | ~200 | ✅ 已完成 | - | pks_codec_tests.rs | main Agent 2026-06-26 |
| src/storage/binary_codec/encoding.rs | ~200 | ✅ 已完成 | - | binary_codec_encoding_tests.rs, binary_codec_encoding_invariant_tests.rs | main Agent 2026-06-26 |
| src/storage/binary_codec/decoding.rs | ~200 | ✅ 已完成 | - | binary_codec_decoding_tests.rs | main Agent 2026-06-26 |
| src/storage/binary_codec/simd.rs | ~100 | ✅ 已完成 | - | binary_codec_batch_decode_tests.rs | main Agent 2026-06-26 |
| src/storage/bm25/hybrid.rs | ~200 | ✅ 已完成 | - | bm25_tests.rs（14 新增 hybrid 测试） | main Agent 2026-06-26 |
| src/storage/bm25/rrf.rs | ~100 | ✅ 已完成 | - | bm25_tests.rs（6 新增 + plan0_bm25_equiv_tests.rs 5） | main Agent 2026-06-26 |
| src/storage/bm25/index/index_ops.rs | ~200 | ✅ 已完成 | - | bm25_tests.rs（9 新增） | main Agent 2026-06-26 |
| src/storage/bm25/index/search.rs | ~200 | ✅ 已完成 | - | bm25_tests.rs（12 新增 + plan0_bm25_equiv_tests.rs 7） | main Agent 2026-06-26 |
| src/storage/columnar_store/block.rs | ~200 | ✅ 已完成 | - | columnar_store_block_tests.rs（44 测试） + columnar_store_zero_copy_tests.rs（已有） | main Agent 2026-06-26 |
| src/storage/columnar_store/manager.rs | ~200 | ⬜ | - | - |
| src/storage/columnar_store/types.rs | ~100 | ✅ 已完成 | 100% (42/42 行) | tests/columnar_store_types_tests.rs + tests/columnar_store_types_invariant_tests.rs | coverage-frame-reader-agent 2026-06-26 |
| src/storage/columnar_store/zero_copy.rs | ~100 | ✅ 已完成 | 100% (51/51 行) | tests/columnar_store_zero_copy_tests.rs + tests/columnar_store_zero_copy_invariant_tests.rs | coverage-frame-reader-agent 2026-06-26 |
| src/storage/crypto_guard/guard.rs | ~200 | ⬜ | - | - |
| src/storage/crypto_guard/integrity.rs | ~100 | ⬜ | - | - |
| src/storage/diskann/index.rs | ~200 | ⬜ | - | - |
| src/storage/diskann/pq/codec.rs | ~150 | ⬜ | - | - |
| src/storage/diskann/vamana/graph.rs | ~200 | ⬜ | - | - |
| src/storage/field_index/index.rs | ~100 | ⬜ | - | - |
| src/storage/field_index/bitmap.rs | ~100 | ⬜ | - | - |
| src/storage/filter_optimizer/optimizer.rs | ~200 | ⬜ | - | - |
| src/storage/gc_worker/worker.rs | ~200 | ⬜ | - | - |
| src/storage/gpu/buffer_ops.rs | ~150 | ⬜ | - | - |
| src/storage/gpu/buffer_pool.rs | ~150 | ⬜ | - | - |
| src/storage/gpu/distance_gpu.rs | ~200 | ⬜ | - | - |
| src/storage/gpu/executor.rs | ~200 | ⬜ | - | - |
| src/storage/gpu/pipeline.rs | ~150 | ⬜ | - | - |
| src/storage/gpu/pipelined_distance.rs | ~200 | ⬜ | - | - |
| src/storage/gpu/sm_gpu.rs | ~200 | ⬜ | - | - |
| src/storage/gpu/topk_gpu.rs | ~150 | ⬜ | - | - |
| src/storage/graph_rag/engine.rs | ~300 | ⬜ | - | - |
| src/storage/graph_rag/gnn_search.rs | ~200 | ⬜ | - | - |
| src/storage/graph_rag/extractor.rs | ~150 | ⬜ | - | - |
| src/storage/kg_reasoner/reasoning.rs | ~200 | ⬜ | - | - |
| src/storage/kg_reasoner/manager.rs | ~200 | ⬜ | - | - |
| src/storage/learned_index_pla/pla.rs | ~200 | ⬜ | - | - |
| src/storage/learned_index_pla/hire.rs | ~200 | ⬜ | - | - |
| src/storage/learned_index_pla/lipp.rs | ~200 | ⬜ | - | - |
| src/storage/pax_compress/compress.rs | ~200 | ⬜ | - | - |
| src/storage/pax_compress/codec.rs | ~100 | ⬜ | - | - |
| src/storage/pax_incremental/delta.rs | ~150 | ⬜ | - | - |
| src/storage/pax_incremental/double_buffer.rs | ~100 | ⬜ | - | - |
| src/storage/pax_wal/manager.rs | ~150 | ⬜ | - | - |
| src/storage/pipeline_core/builder.rs | ~200 | ⬜ | - | - |
| src/storage/planner/planner_core.rs | ~300 | ⬜ | - | - |
| src/storage/saga/executor.rs | ~200 | ⬜ | - | - |
| src/storage/secondary_index/equality.rs | ~200 | ⬜ | - | - |
| src/storage/secondary_index/global.rs | ~200 | ⬜ | - | - |
| src/storage/secondary_index/range.rs | ~250 | ⏳ 认领中 — main Agent 2026-06-26 | - | - |
| src/storage/secondary_index/types.rs | ~50 | ⬜ | - | - |
| src/storage/secure_record/provider.rs | ~150 | ⬜ | - | - |
| src/storage/secure_record/internal_provider.rs | ~200 | ⬜ | - | - |
| src/storage/secure_record/codec.rs | ~100 | ⬜ | - | - |
| src/storage/table/handle.rs | ~300 | ⬜ | - | - |
| src/storage/tiered_store/store/core.rs | ~200 | ⬜ | - | - |
| src/storage/tokenizer/adaptive.rs | ~200 | ⬜ | - | - |
| src/storage/tokenizer/cooccurrence.rs | ~100 | ⬜ | - | - |
| src/storage/vector/distance_neon.rs | ~100 | ⬜ | - | - |
| src/storage/vector/gptuner.rs | ~200 | ⬜ | - | - |
| src/storage/vector/ivf2.rs | ~300 | ⬜ | - | - |
| src/storage/vector/persist.rs | ~100 | ⬜ | - | - |
| src/storage/vector/sq.rs | ~200 | ⬜ | - | - |
| src/storage/vector/vector_stream.rs | ~200 | ⬜ | - | - |
| src/storage/vector/crack_ivf/core.rs | ~200 | ⬜ | - | - |
| src/storage/vector/engine_router/adaptive.rs | ~200 | ⬜ | - | - |
| src/storage/vector/engine_router/router_core.rs | ~200 | ⬜ | - | - |
| src/storage/vector/graph_gnn_rag/differentiable.rs | ~200 | ⬜ | - | - |
| src/storage/vector/hnsw/search.rs | ~300 | ⬜ | - | - |
| src/storage/vector/hnsw/search_adaptive.rs | ~200 | ⬜ | - | - |
| src/storage/vector/hnsw/insert.rs | ~200 | ⬜ | - | - |
| src/storage/vector/hnsw/merge.rs | ~150 | ⬜ | - | - |
| src/storage/vector/hnsw/types.rs | ~150 | ⬜ | - | - |
| src/storage/vector/id_compression/compressor.rs | ~200 | ⬜ | - | - |
| src/storage/vector/ivf_pq/core.rs | ~300 | ⬜ | - | - |
| src/storage/vector/litune/core.rs | ~200 | ⬜ | - | - |
| src/storage/vector/pdx_layout/layout.rs | ~200 | ⬜ | - | - |
| src/storage/vector/quake_adaptive/selector.rs | ~200 | ⬜ | - | - |
| src/storage/vector/self_learning/core.rs | ~200 | ⬜ | - | - |
| src/storage/vector/store/core.rs | ~300 | ⬜ | - | - |
| src/storage/vector/store/search.rs | ~300 | ⬜ | - | - |
| src/storage/vector/svfusion/engine.rs | ~200 | ⬜ | - | - |
| src/storage/vector/transql/inference.rs | ~200 | ⬜ | - | - |
| src/storage/vector/turbo_quant/compressor.rs | ~200 | ⬜ | - | - |
| src/storage/vector/turbo_quant/scheduler.rs | ~200 | ⬜ | - | - |
| src/storage/wal/group_commit.rs | ~200 | ⬜ | - | - |
| src/storage/wal/group_commit_batch.rs | ~150 | ⬜ | - | - |
| src/storage/wal/reader.rs | ~150 | ⬜ | - | - |

## 已完成

| 模块 | 覆盖率 | 测试文件 | 完成日期 |
|------|--------|---------|---------|
| binary_codec/encoding.rs | 58 测试（45 编码 + 13 不变量） | binary_codec_encoding_tests.rs, binary_codec_encoding_invariant_tests.rs | 2026-06-26 |
| binary_codec/decoding.rs | 65 测试 | binary_codec_decoding_tests.rs | 2026-06-26 |
| binary_codec/pks_codec.rs | 30 测试 | pks_codec_tests.rs | 2026-06-26 |
| binary_codec/simd.rs (batch_decode) | 22 测试 + 3 处 f64 解码公式修复 | binary_codec_batch_decode_tests.rs | 2026-06-26 |
| bm25/hybrid.rs | 14 新增 HybridSearcher 测试（共 36） | bm25_tests.rs | 2026-06-26 |
| bm25/rrf.rs | 6 新增 RRF 精确/边界测试 | bm25_tests.rs | 2026-06-26 |
| bm25/index_ops.rs | 9 新增 remove/insert_fields 测试 | bm25_tests.rs | 2026-06-26 |
| bm25/index/search.rs | 12 新增 search API 全覆盖 | bm25_tests.rs | 2026-06-26 |
| columnar_store/block.rs | 44 测试 + 1 处 scan_range panic 修复 | columnar_store_block_tests.rs | 2026-06-26 |
| protocol/filter.rs | 79 测试（77 集成 AAA+proptest + 2 单元测试覆盖 fallback 路径） | protocol_filter_tests.rs + src/protocol/filter.rs | 2026-06-26 |

> **统计**：共约 280 个模块。按 99% 目标逐模块推进。filter.rs 已完成。
