# Plan34 S6 cli/crypto/auth 测试归位 rename map

> 与 [storage 批 rename map](plan34_s6_storage_tests_rename_map.md)、protocol 批（mod.rs 清理时逐条对账）合为 S6 全量。
> 迁移脚本：`scripts/migrate_cli_crypto_auth_tests.py`（PLAN 表为事实源）。

## cli 域（9 文件 → root tests/）

| 旧位置 | 新位置 | 说明 |
|---|---|---|
| src/cli/cli_boundary_attack_tests.rs | tests/cli_boundary_attack_tests.rs | 死文件救活 |
| src/cli/cli_boundary_tests.rs | tests/cli_boundary_tests.rs | |
| src/cli/cli_command_tests.rs | tests/cli_command_tests.rs | 6 处 i18n 陈旧断言对齐（消息已英文化） |
| src/cli/cli_comprehensive_boundary_tests.rs | tests/cli_comprehensive_boundary_tests.rs | 2 处行为对齐（stats 报错 Bug#2 + init 建父目录） |
| src/cli/cli_round17_boundary_tests.rs | tests/cli_round17_boundary_tests.rs | 3 处对齐（UNC 消息/路径泄露观测注释 BUG-16/set_current_dir 竞态改绝对路径） |
| src/cli/cli_tests.rs | tests/cli_tests.rs | |
| src/cli/round18_cli_boundary_tests.rs | tests/round18_cli_boundary_tests.rs | |
| src/cli/round22_ffi_and_cli_boundary_tests.rs | tests/round22_ffi_and_cli_boundary_tests.rs | |
| src/cli/round30_cli_boundary_tests.rs | tests/round30_cli_boundary_tests.rs | |

## crypto 域（5 文件 → root tests/，跨域集成留根）

| 旧位置 | 新位置 | 说明 |
|---|---|---|
| src/crypto/crypto_deep_bug_verification_tests.rs | tests/crypto_deep_bug_verification_tests.rs | `#![cfg(feature = "crypto-gm")]` 文件级门 |
| src/crypto/crypto_guard_guard_tests.rs | tests/crypto_guard_guard_tests.rs | 同上 |
| src/crypto/crypto_guard_integrity_tests.rs | tests/crypto_guard_integrity_tests.rs | 同上 |
| src/crypto/crypto_guard_tests.rs | tests/crypto_guard_tests.rs | 同上 |
| src/crypto/round48_crypto_guard_boundary_tests.rs | tests/crypto_guard_boundary_tests.rs | 去前缀 round48 |

## auth 域（1 文件 → root tests/）

| 旧位置 | 新位置 | 说明 |
|---|---|---|
| src/auth/auth_domain_integration_tests.rs | tests/auth_domain_integration_tests.rs | 跨 crate 集成（engine/executor/storage） |

## 附：engine 域裁定（不迁，留档）

- `src/engine_tests.rs` + `src/engine_plan4_tests.rs`（#[path] 子模块）：依赖 lib.rs cfg(test) 上下文 + TEST_LOCK 共享，不迁。
  S6 三档检查时补 `#![cfg(feature = "fulltext")]`（text_indexes 访问器门控跟随）。

## 附：S6 三档检查新增 feature 门（36 文件，2026-08-25）

no-default 档首次全检暴露的存量缺口——测试依赖 feature 门控 API 但自身无门。全部加文件级 `#![cfg]`，与生产侧 `#[cfg]` 对齐：

- **fulltext**（11）：storage_bm25_tests、crypto_tests（CryptoGuard 面）、storage_bm25_rrf_tests、plan0_bm25_equiv_tests、bm25_predictor_tests、plan0_bm25_tests、storage_tokenizer_char_util_tests、storage_tokenizer_tests、round27_tokenizer_boundary_tests、golden_tests、bm25_tests、storage_submodules_boundary_tests（tokenizer）、hybrid_search_boundary_tests
- **vector-search**（12）：kg_ops 除外见 graph；storage_diskann_tests、pq_codec_tests、vamana_graph_boundary_tests、plan0_vector_tests、diskann_tests、diskann_index_tests、diskann_kmeans_boundary_tests、vector_core_boundary_tests、learning_bug_hunting_tests、self_learning_executor_boundary_tests、hybrid_search_tests、text_hybrid_boundary_tests、executor_text_hybrid_ops_tests、executor_insert_tests、storage_hnsw_persist_tests、vector_search_tests、agent_memory 系除外
- **crypto-gm**（7）：dispatch_guard_tests、kdf_kat_tests、security_hunt_hardening_tests、sm2_gpu_batch_scale、crypto_sm2_gpu_kernel_kat_tests、round8_p2_security_tests、audit_fix_verification_tests、gpu_tests
- **graph**（5）：kg_ops_tests、graph_ops_tests、storage_kg_reasoner_tests、executor_graph_rag_tests、storage_graph_stream_tests、kg_reasoner_reasoning_tests
- **learned-index**（5）：learned_router_boundary_tests、r18_alt_index_bug_verification_tests、alt_index_config_tests、pla_boundary_tests、pla_tests、alt_index_config_invariant_tests
- **approx-query**（4）：approximate_query_tests_tests、r17_approximate_query_bug_verification_tests、misc_submodules_boundary_tests、aggregation_boundary_tests、audit_reports_24_27_regression、bm25_approx_boundary_tests（all: fulltext+approx-query）
- **ai-native**（2）：agent_memory_tests、storage_agent_memory_tests、executor_auto_embed_tests
- **mat-view**（3）：round31_materialized_view_boundary_tests、storage_materialized_view_tests、materialized_view_tests
- **组合门**（2）：executor_graph_altindex_camal_ops_tests（graph+learned-index）、vector_tokenizer_bm25_boundary_tests（vector-search+fulltext）
- **distributed**（1）：tcp_network_tests；**http-server**（1）：plan26_dashboard_static

另有 6 文件剥 UTF-8 BOM（diskann_index/bm25/binary_codec_decoding/pdx_layout/pks_codec/select_gsi/storage_hnsw_persist），3 处 API 漂移修复（sqlparser 0.62 mut、pattern_cache 跨 mod、ChunkColumn Shared* 变体）。
