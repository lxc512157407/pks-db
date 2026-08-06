# Viewcodes 审计报告索引

> 按 `AUDIT-SOP.md` 对未在 `docs/audit-reports/01-27` 注册的模块进行逐模块源码复核。
> 已注册模块（01-27 覆盖）不在此重复列出。

---

## 已注册模块（docs/audit-reports/01-27，不再审核）

| 报告 | 模块 |
|------|------|
| 01 | datafusion |
| 02 | executor |
| 03 | mcp |
| 04 | distributed |
| 05 | storage-core |
| 06 | engine |
| 07 | protocol |
| 08 | cache |
| 09 | crypto |
| 10 | config / consistency / execution / cli |
| 11 | entity |
| 12 | plugin |
| 13 | monitoring |
| 14 | sql_compat |
| 15 | bitcask-core |
| 16 | bitcask_backend |
| 17 | wal-pax_wal |
| 18 | pax_backend + pax_compress + pax_incremental |
| 19 | vector |
| 20 | columnar_store + binary_codec |
| 21 | index-structures (rtree/bloom/diskann/secondary/learned/quotient) |
| 22 | bm25 + tokenizer + field_index |
| 23 | graph_store + graph_rag + graph_stream + kg_reasoner |
| 24 | pks_backend + gc_worker + tiered_store + camal_tuner |
| 25 | secure_record + crypto_guard + sandbox + saga |
| 26 | auto_embed + gpu + approximate_query |
| 27 | planner + region + table + storage_strategy + pipeline_core + filter_optimizer + alt_index + approx_query_cache |

---

## 新增审核模块（viewcodes）

| 模块 | 文件 | 状态 | 审核日期 |
|------|------|------|----------|
| auth/ | 8 文件 | 已审核 | 2026-08-06 |
| net_guard + net_guard_core | src/net_guard.rs + src/net_guard_core.rs | 已审核 | 2026-08-06 |
| cache/ | 6 文件 | 已审核 | 2026-08-06 |
| ffi + lib | src/ffi.rs + src/lib.rs | 已审核 | 2026-08-06 |
| lib (补审) | src/lib.rs C ABI 遗留入口 | 已审核 | 2026-08-07 |
| main | src/main.rs | 已审核 | 2026-08-06 |
| metrics | src/metrics.rs | 已审核 | 2026-08-06 |
| lock_util | src/lock_util.rs | 已审核 | 2026-08-06 |
| error | src/error.rs | 已审核 | 2026-08-06 |
| storage-aux | 14 文件 | 已审核 | 2026-08-06 |
| bench/ | 9 文件 | 已审核 | 2026-08-06 |
| bin/ | 18 文件 | 已审核 | 2026-08-06 |
| doc/ | 1 文件 | 已审核 | 2026-08-06 |
| compact + agent_memory | src/storage/compact.rs + src/storage/agent_memory.rs + executor/agent_memory.rs + executor/agent_memory_helpers.rs | 已审核 | 2026-08-06 |
| storage-ttl + io_util + core | src/storage/ttl.rs + src/storage/io_util.rs + src/storage/core.rs | 已审核 | 2026-08-06 |
| tiered_store + region_prune + zone_map_pruner + region_bridge + plugin_adapter | 6 文件（local_file/object_store 冷层后端 + Region 裁剪链路 + Embedding 插件适配） | 已审核 | 2026-08-07 |
| observer + observe | src/storage/observer.rs + src/storage/observe.rs | 已审核 | 2026-08-06 |
| pax_parallel | src/storage/pax_parallel.rs | 已审核 | 2026-08-06 |
| crdt + crdt_merge | src/storage/crdt.rs + src/storage/crdt_merge.rs | 已审核 | 2026-08-06 |
| region/manager + region/helpers + region/types | 9 文件（RegionManager + 学习索引 + ZoneMap + 指针编解码） | 已审核 | 2026-08-07 |
| protocol/validate + filter | src/protocol/validate.rs + src/protocol/filter.rs | 已审核 | 2026-08-06 |
| protocol/audit_log + audit_table + helpers | src/protocol/audit_log.rs + src/protocol/audit_table.rs + src/protocol/audit_log_helpers.rs | 已审核 | 2026-08-06 |
| protocol/system_tables | src/protocol/system_tables.rs | 已审核 | 2026-08-06 |
| protocol/supplement | 14 文件（event/idempotency_cache/operation/operation_helpers/rate_limiter/request/response*/types/update_operations） | 已审核 | 2026-08-07 |
| config/override_types + storage/gpu_diag | src/config/override_types.rs + src/storage/gpu_diag.rs | 已审核 | 2026-08-06 |
| config/env_override + hierarchy + override | 3 文件（EnvReader trait + 三级配置查找 + ConfigOverride apply 宏） | 已审核 | 2026-08-07 |
| storage-small-crypto | bloom.rs + quotient_filter.rs + quotient_filter_helpers.rs + learned_index.rs + column_chunk_secure.rs | 已审核 | 2026-08-07 |
| storage-auto_embed | src/storage/auto_embed/ 6 文件（config/manager/presets/provider/plugin_adapter/mod） | 已审核 | 2026-08-07 |
| storage-uncovered-dead | src/storage/hnsw_persist.rs + pax_double_buffer.rs + adaptive_cache.rs + snapshot.rs + persistence.rs | 已审核 | 2026-08-07 |
| execution-ffx-engine | src/execution/ffx_engine.rs + src/execution/mod.rs | 已审核 | 2026-08-07 |
| execution/ | 2 文件 | 已审核 | 2026-08-07 |
| storage-materialized-view | src/storage/materialized_view.rs + src/storage/materialized_view_helpers.rs | 已审核 | 2026-08-07 |
| storage-uncovered-wired | src/storage/pipeline_condition.rs + src/storage/aeris_filter.rs + src/storage/zset_view.rs + src/storage/value_compress.rs + src/storage/zone_map.rs + src/storage/text_dedup.rs | 已审核 | 2026-08-07 |
| storage-aux3 | diskann/tests + gpu(24) + graph_rag(16) + graph_store(9) + graph_stream(5) + kg_reasoner(10) + learned_index_pla(18) | 已审核 | 2026-08-07 |
| storage-orphan-files | src/storage/*.rs 10 个未声明孤儿文件（debug_*/golden_test/pattern_cache_unit_test/crypto_field_bug_hunt） | 已审核 | 2026-08-07 |
| distributed/hlc + membership + election + leader_redirect + scaler + cxl_memory | 6 子模块（HLC/成员变更/选举/重定向/扩缩容/CXL 池化） | 已审核 | 2026-08-06 |
| distributed/background + transport + stateless_compute | 3 子模块（后台任务/传输抽象/存算分离计算节点） | 已审核 | 2026-08-07 |
| distributed/remaining | 18 文件（runtime/replication/raft_log/remote_backend/grpc_transport/shard_split/state_machine/two_phase/shared_wal/proto/node_auth/wal_hook/grpc_node_client/block_persistence/cdc/snapshot/txn_id/types） | 已审核 | 2026-08-07 |
| misc-config-cache-cli | cov_r9_cache.rs + cli/main.rs + config/cluster.rs + config/merge.rs + config/subconfigs.rs | 已审核 | 2026-08-07 |
| cli/ | 4 文件 | 已审核 | 2026-08-06 |
| crypto/ec-module | constant_time.rs + ec.rs + ec_ct.rs + ec_helpers.rs + ec_jacobian.rs + ec_rcb.rs + ec_tables.rs | 已审核 | 2026-08-07 |
| engine/ | 14 文件 | 已审核 | 2026-08-06 |
| bitcask/engine | 14 文件（mod/error/insert/get/scan/delete/direct_scan*3/field_query/value_reader/mod_helpers/namespace*2/open） | 已审核 | 2026-08-06 |
| crypto/big_int | u256.rs + u256_helpers.rs + u512.rs + u512_div.rs | 已审核 | 2026-08-06 |
| crypto/field-core | fp.rs + fp2/fp4/fp6/fp12 (核心域类型) | 已审核 | 2026-08-06 |
| crypto/field-montgomery | montgomery/* + sm2_solinas* (CIOS/Solinas 约简) | 已审核 | 2026-08-06 |
| crypto/sm4 | mod + gcm + xts + padding + sbox_bitsliced/table/ttable + avx2/sbox_avx2_ct (9 files) | 已审核 | 2026-08-06 |
| crypto/sm9 | sign + wrap + key + session + hash + g2 + g2_helpers + pairing/* (15 files) | 已审核 | 2026-08-06 |
| crypto/remaining (sm2/sm3/core) | 21 文件 | 已审核 | 2026-08-07 |
| storage/wal | 6 文件（GroupCommit WAL + 攒批/轮转/Reader + CRC32） | 已审核 | 2026-08-06 |
| monitoring/ | 7 文件 | 已审核 | 2026-08-06 |
| entity/ | 15 文件 | 已审核 | 2026-08-06 |
| sql_compat/ | 10 文件 | 已审核 | 2026-08-06 |
| plugin/ | 13 文件 | 已审核 | 2026-08-06 |
| mcp/ | 29 文件 | 已审核 | 2026-08-06 |
| executor/vector_ops + spatial_ops | 7 文件 (search_ops + index_ops + text_hybrid_ops + search_ops_helpers + mod + spatial_ops/mod + ops) | 已审核 | 2026-08-07 |
| executor/dispatch_validate + executor/uid | 2 文件 (dry_run/explain + _pks_uid 生成与回填) | 已审核 | 2026-08-07 |
| executor/field_security + storage/field_index | 5 文件 (hidden/sensitive + 倒排索引/位图) | 已审核 | 2026-08-07 |
| executor/dispatch + dispatch_post | 2 文件 (核心路由 + 后置处理) | 已审核 | 2026-08-07 |
| executor/dispatch_guard | 1 文件 (沙箱 + RBAC + SM3 完整性守卫) | 已审核 | 2026-08-07 |
| executor/select | 1 文件 (SELECT 执行路径) | 已审核 | 2026-08-07 |
| executor/dml (insert + update + delete) | 3 文件 (304L + 215L + 124L) | 已审核 | 2026-08-07 |
| executor/compound/ (complex queries) | 4 文件 (mod + single_table + join + helpers，~600L，2🔴/1🟠/1🟡) | 已审核 | 2026-08-07 |
| executor/select_gsi + select_postprocess + vector_search + hybrid_search | 4 文件 (GSI维护 + 投影排序 + 范围/去重搜索 + RRF融合) | 已审核 | 2026-08-07 |
| executor/pipeline (pipeline + saga) | 7 文件 (pipeline_ops/parallel/serial/result + saga_ops/helpers，~1905L含storage/pipeline) | 已审核 | 2026-08-07 |
| executor/columnar_ops | 4 文件 (mod + columnar_read/write/join，530L，2🟠/5🟡/2⚪) | 已审核 | 2026-08-07 |
| executor/paper_ops | 4 文件 (mod + helpers + drop_table + tests，~1100L) | 已审核 | 2026-08-07 |
| mcp/admin | 11 文件 (mod/config/cluster/crypto/gpu/system/transql/export/import/migration) | 已审核 | 2026-08-07 |
| mcp/http*.rs | 9 文件 (http/http_dsqp/http_helpers/http_mcp/http_security/http_session/http_sse/sm9_auth_middleware/http_sql) | 已审核 | 2026-08-07 |
| storage/filter_optimizer | 7 文件 (conditions/context/optimizer/region_bridge/scalar/stats/mod，~900L) | 已审核 | 2026-08-07 |
| storage/pipeline_core | 5 文件 (mod/builder/compress/crypto/wal，~600L) | 已审核 | 2026-08-07 |
| storage/planner | 3 生产文件 + 4 测试文件 (planner_core/types/mod + tests_*，~630L) | 已审核 | 2026-08-07 |
| executor/spatial_ops | 2 文件 (mod + ops，330L) | 已审核 | 2026-08-07 |
| executor/actuate + transaction + table_lock + call + intent | 6 文件（actuate/actuate_helpers/transaction/table_lock/call/intent，1198L） | 已审核 | 2026-08-07 |
| executor/admin + backup*/diskann_ops + learner*/learning + dedup_graph_altindex_camal | 9 文件（admin/backup_helpers/backup_ops/backup_v3_sections/diskann_ops/learner/learning/dedup_graph_altindex_camal，1841L） | 已审核 | 2026-08-07 |
| executor/tests (17 test files) | concurrency_pk_toctou/cache_poisoning/dirty_read + boundary/concurrent/core_coverage/e2e/exception/field_security/integration/kg_reasoning/learning/module/gpu/multi_instance/round79_saga/saga (~5716L) | 已审核 | 2026-08-07 |
| executor/kg + graph_rag + graph + utils + txn + state | 7 文件（kg_ops/kg_reasoning/graph_rag/graph_ops/graph_query/utils/transaction/state，2580L） | 已审核 | 2026-08-07 |
| executor/select_gsi + select_postprocess + vector_search + hybrid_search | 4 文件（GSI维护 + 投影排序 + 范围/去重搜索 + RRF融合） | 已审核 | 2026-08-07 |
| executor/aggregate + executor/join | 4 文件 (mod + aggregate_helpers + join/mod + helpers，~767L) | 已审核 | 2026-08-07 |
| executor/utils + auto_embed | 2 文件 (utils.rs + auto_embed.rs，~700L) | 已审核 | 2026-08-07 |
| executor/dispatch_optimized (dead code) | 1 文件 (~9549L，mod.rs 注释禁用) | 已审核 | 2026-08-07 |
| storage/pipeline.rs | 1 文件 (Pipeline DTO + PipelineExecutor facade，163L) | 已审核 | 2026-08-07 |
| storage/planner | 3 生产文件 + 4 测试文件 (planner_core/types/mod + tests_*，~630L) | 已审核 | 2026-08-07 |
| storage/table | 3 文件 (handle/stats/mod，~65L) | 已审核 | 2026-08-07 |
| storage/storage_strategy | 2 文件 (profile/mod，~380L) | 已审核 | 2026-08-07 |
| config/mod.rs | 1 文件 (PksConfig facade + load/save/validate，181L) | 已审核 | 2026-08-07 |
| storage-sandbox-secure_record | sandbox.rs + sandbox_helpers.rs + secure_record/{mod,codec,provider,provider_utils,record_ops,selector,types,gmcrypto,internal} (10 files) | 已审核 | 2026-08-07 |
| storage-aux2 | alt_index/manager/index/art/gpl + approximate_query/aggregation/sampling + approx_query_cache/api/cache + binary_codec/encoding/decoding/batch_decode/pks_codec/simd + camal_tuner/tuner/cost_model/params + columnar_store/types/block/manager/table/zero_copy/zone_map + crypto_guard/guard/guard_helpers/integrity (27 files) | 已审核 | 2026-08-07 |
| storage-bitcask-journal | src/storage/bitcask/journal/{mod,core,reader,types}.rs (4 files) | 已审核 | 2026-08-07 |
| storage-bitcask-vlog-format-index-scan | vlog/{mod,manager,segment,types} + format/{mod,constants,encode,decode} + index/{mod,hash,direct_index,hash_index,hash_index_batch,hash_index_write,hash_index_write_helpers,partitioned,shard,slot} + bitcask_backend/scan/{mod,basic_scan,filtered_scan,range_scan} (24 files) | 已审核 | 2026-08-07 |
| storage-saga | saga/{mod,types,executor,tests} + executor/pipeline/saga_ops + saga_ops_helpers (~1100L) | 已审核 | 2026-08-07 |
| storage-approx-query-cache | approx_query_cache/{mod,api,cache} (485L) | 已审核 | 2026-08-07 |
| storage-camal_tuner | camal_tuner/{mod,cost_model,params,tuner,tests} (820L) | 已审核 | 2026-08-07 |
| mcp/server | 9 文件 (mod/handlers/handlers_helpers/jsonrpc/registry/tools/tools_admin/tools_route/tools_transact/tools_translate，2169L) | 已审核 | 2026-08-07 |
| storage/gc_worker | 3 文件 (mod/worker/noop，~260L) | 已审核 | 2026-08-07 |
| executor/dispatch | src/executor/dispatch.rs (392L，核心路由 + 幂等/缓存/危险操作确认) | 已审核 | 2026-08-07 |
| executor/transaction | src/executor/transaction.rs (199L，Begin/Commit/Rollback + TTL 僵尸检测) | 已审核 | 2026-08-07 |
| distributed/runtime | src/distributed/runtime.rs (1662L，PkdRuntime + Multi-Raft + split/rebalance/merge) | 已审核 | 2026-08-07 |
| distributed/state_machine | src/distributed/state_machine.rs (1091L，PksDbStateMachine + ParallelApplier) | 已审核 | 2026-08-07 |
| distributed/two_phase | src/distributed/two_phase.rs (1194L，TwoPhaseCoordinator + CommitLog + recover) | 已审核 | 2026-08-07 |

---

## 跳过的文件（非模块/测试/调试工具）

以下文件不属于 `mod.rs` 声明的生产模块，或仅为测试/调试/覆盖率工具文件，不单独审计：

| 文件 | 性质 |
|------|------|
| `src/storage/debug_*.rs` (7 文件) | 调试工具，非模块声明 |
| `src/storage/crypto_field_bug_hunt.rs` | 诊断工具 |
| `src/storage/crypto_sm2_solinas_diagnostic.rs` | 诊断工具 |
| `src/storage/golden_test.rs` / `h1_debug_test.rs` | 单文件测试 |
| `src/storage/round16_*.rs` / `simple_actuate_debug.rs` | 调试遗留 |
| `src/storage/cov_r*.rs` (4 文件) | 覆盖率测试 |
| `src/engine_tests.rs` + `engine_admin_tests.rs` + `engine_plan4_tests.rs` | 测试文件（`#[path]` 引入） |

---

## 审核进度

- [x] auth/
- [x] bench/
- [x] bin/
- [x] doc/
- [x] net_guard + net_guard_core
- [x] ffi + lib
- [x] main + metrics + lock_util + error
- [x] storage-aux（14 文件）
- [x] compact + agent_memory
- [x] storage-ttl + io_util + core
- [x] tiered_store + region_prune + zone_map_pruner + region_bridge + plugin_adapter
- [x] observer + observe
- [x] pax_parallel
- [x] region/manager + region/helpers + region/types
- [x] misc-config-cache-cli
- [x] crypto/ec-module
- [x] engine/
- [x] execution-ffx-engine
- [x] storage-materialized-view
- [x] storage-uncovered-wired
- [x] storage-uncovered-dead
- [x] bitcask/engine (14 files, 2613 lines)
- [x] crypto/big_int (5 files, ~800 lines)
- [x] crypto/field-core (5 files: fp/fp2/fp4/fp6/fp12)
- [x] crypto/field-montgomery (montgomery/* + sm2_solinas*, 10 files)
- [x] crypto/sm4 (9 files: mod/gcm/xts/padding/sbox_bitsliced/table/ttable/avx2/sbox_avx2_ct)
- [x] crypto/sm9 (15 files: sign/wrap/key/session/hash/g2/g2_helpers/pairing/*)
- [x] crypto/remaining (sm2/sm3/core, 21 files)
- [x] monitoring/ (7 files)
- [x] entity/
- [x] execution/
- [x] datafusion/
- [x] distributed-hlc-membership-election-leader_redirect-scaler-cxl_memory
- [x] distributed-background-transport-stateless_compute
- [x] plugin/

---

## 2026-08-07 验证复核记录

本session对 legacy viewcodes 报告做 100% 源码复核，结论如下：

### 确认仍有效（无需修改）

| 报告 | 关键 finding | 核验方式 |
|------|-------------|---------|
| `auth.md` | 🔴-1 accumulated_privileges 资源粒度脱落 / 🔴-2 resolve_principal 无条件信任 via | grep `src/auth/rbac.rs:328-338` / `src/executor/dispatch_guard.rs:30-59` 确认仍存在 |
| `datafusion.md` | 🔴-1 validate_condition 子查询绕过 / 🔴-2 verify_migration SQL 注入 / 🔴-3 spawn_background_localization fire-and-forget | grep copy_engine.rs:888 / verification.rs:130 / router.rs:174 确认仍存在 |
| `distributed-hlc-...md` | 🟠-1 last_log_term = term-1 简化 / 🟠-2 HLC encode 截断 | 原文已标注"零调用方"/"理论不可达"，结论仍成立 |
| `distributed-background-...md` | 🔴-1 StatelessComputeNode 恒本地读 / 🟠-1 new_pair 单向通道 | grep stateless_compute.rs:337-341 / transport.rs:281 确认仍存在 |
| `monitoring.md` | F1 Prometheus 格式错误 / F2 Logger JSON 注入 / F3 功能标志接线缺失 / F4 直方图窗口不一致 | grep monitoring/metrics.rs:355 / logger.rs:48 / metrics.rs:254-272 / histogram.rs 确认仍存在 |
| `entity.md` | 🔴-1 mod.rs 未声明两个测试模块 | grep src/entity/mod.rs:33-46 确认 5 个声明不变，2 个大测试文件未声明 |
| `storage-ttl-io_core.md` | 🔴-1 cleanup worker spawned 但不干活 / 🟠-1 pks_sync_write 死代码 | grep ttl.rs:58-75 确认线程闭包无 self，cleanup_expired 仅显式调用 |
| `storage-uncovered-wired.md` | 🟠-1 text_dedup insert O(n) / 🟠-2 densify O(n²) | grep text_dedup.rs:201 / :130-143 确认仍存在 |
| `storage-uncovered-dead.md` | 🟠-1 QUERY_COUNTER 全局分母 / 🟠-2 adaptive_cache built-not-wired / 🟠-3 hnsw_persist built-not-wired | grep adaptive_cache.rs:124 / hnsw_persist.rs 确认仍存在 |
| `storage-materialized-view.md` | 🟠-2 projection_update 不清理旧字段 / 🟠-3 GLOBAL_VIEW_MANAGER 静态全局 | grep materialized_view_helpers.rs:102-112 / :46 确认仍存在 |
| `execution.md` | 🟠-1 模块级注释"列式"实际行式 / 🟠-2 Object 过滤器跳过 | grep execution/mod.rs 模块 docstring + filter.rs 确认仍存在 |
| `execution-ffx-engine.md` | 🟠-1 batch_evaluate 零引用 | grep ffx_engine.rs:204 确认零外部调用 |
| `agent_memory.md` | 🟠-1 relevance_score 死代码 / 🟠-2 execute_observe 过滤条件未使用 | grep agent_memory.rs:100 / execute_observe 确认仍存在 |
| `hot-region-wal-codec.md` | 🟠-1 acquire 后 remove 导致 ref_count 泄漏 | grep hot_region.rs 确认仍存在 |
| `region-module.md` | 无 🔴/🟠（仅 🟡 历史修复记录） | 确认无新增发现 |
| `storage-pax_double_buffer.md` | 无 🔴/🟠 | 确认无新增发现 |
| `crypto-big_int.md` / `crypto-field-core.md` / `crypto-ec-module.md` | 无 🔴/🟠 | 确认无新增发现 |
| `bitcask-engine.md` | 无 🔴/🟠 | 确认无新增发现 |
| `config-override_types-gpu_diag.md` | 🟠-1 crypto_provider 文档缺失 | 确认仍存在（有白名单但文档未说明） |
| `pax_parallel.md` / `crdt.md` / `protocol-system_tables.md` | 各 🟠 发现 | 已交叉验证仍有效 |
| `compact-agent-memory.md` | 🔴-1 orphan compact.rs / 🟠-1 relevance_score | 确认仍存在 |
| `misc-config-cache-cli.md` | 🟠-1 NodeConfigEntry 缩进 / 🟡-1/2 | 确认仍存在 |
| `top-level-utils.md` | 各 🟡 发现 | 确认仍存在 |
| `storage-small-uncovered.md` | 各 🟡 发现 | 确认仍存在 |
| `protocol-validate-filter.md` | 🟡-1/2 | 确认仍存在 |
| `protocol-audit.md` | 🟠-1 tx.send 背压 / 🟠-2 全表 scan | 确认仍存在（🟠-1 已从"bug"修正为"设计意图"） |
| `tiered-store-region-bridge.md` | 🟠-1 scan_in_regions 全量物化 / 🟡-1/2/3 | 确认仍存在；Observation 1 已更新为"4 个后端" |

### 本session修正的报告（5 份）

| 报告 | 修正内容 | 原因 |
|------|---------|------|
| `observer.md` | 🔴-1 修正：`ChangeBus`/`ChangeOp` 是活代码，仅 `ChangeEvent`(存储层) + `ChangeObserver` 是死代码 | 前序报告误判 entire observe.rs 为死代码 |
| `storage-aux.md` | 🟠-1 标记 STALE：H65 tombstone fix 已应用 | 前序报告基于旧版本代码 |
| `protocol-validate-filter.md` | 🟠-1 删除：`DsqpOperation` 无 `#[serde(other)]`，未知 variant 报错 | 前序报告基于错误 serde 行为假设 |
| `protocol-audit.md` | 🟠-1 修正：背压是 intentional design，非 bug | 注释明确写"满则背压阻塞"，原报告误读 |
| `tiered-store-region-bridge.md` | Observation 1 更新：BlockPersistence 有 4 个实现 | Phase 3 新增 SharedWal/Remote 后端 |

### 验证方法

- 所有 🔴/🟠 finding 均通过 `grep -rn` 在 `src/` 全仓搜索验证生产调用点
- 涉及行号的 finding 通过 `Read` 工具直接读取对应文件确认
- tiered-store / monitoring / datafusion / auth 等安全关键模块做了完整精读
- 共处理 ~40 份报告，修正 5 处错误/过时信息，确认 ~35 份报告结论仍然有效

---

## 审核进度

- [x] auth/
- [x] bench/
- [x] bin/
- [x] doc/
- [x] net_guard + net_guard_core
- [x] ffi + lib
- [x] main + metrics + lock_util + error
- [x] storage-aux（14 文件）
- [x] compact + agent_memory
- [x] storage-ttl + io_util + core
- [x] tiered_store + region_prune + zone_map_pruner + region_bridge + plugin_adapter
- [x] observer + observe
- [x] pax_parallel
- [x] region/manager + region/helpers + region/types
- [x] misc-config-cache-cli
- [x] crypto/ec-module
- [x] engine/
- [x] execution-ffx-engine
- [x] storage-materialized-view
- [x] storage-uncovered-wired
- [x] storage-uncovered-dead
- [x] bitcask/engine (14 files, 2613 lines)
- [x] crypto/big_int (5 files, ~800 lines)
- [x] crypto/field-core (5 files: fp/fp2/fp4/fp6/fp12)
- [x] crypto/field-montgomery (montgomery/* + sm2_solinas*, 10 files)
- [x] monitoring/ (7 files)
- [x] entity/ (15 files)
- [x] execution/ (2 files)
- [x] datafusion/ (16 files)
- [x] distributed-hlc-membership-election-leader_redirect-scaler-cxl_memory (6 files)
- [x] distributed-background-transport-stateless_compute (3 files)
- [x] distributed/remaining (18 files: runtime/replication/raft_log/remote_backend/grpc_transport/shard_split/state_machine/two_phase/shared_wal/proto/node_auth/wal_hook/grpc_node_client/block_persistence/cdc/snapshot/txn_id/types)
- [x] storage/wal (6 files: GroupCommit WAL + batch/io/reader/types)
- [x] executor/dispatch (dispatch.rs, 392L)
- [x] executor/transaction (transaction.rs, 199L)
- [x] distributed/runtime (runtime.rs, 1662L)
- [x] distributed/state_machine (state_machine.rs, 1091L)
- [x] distributed/two_phase (two_phase.rs, 1194L)
- [x] mcp/admin (11 files, ~1800L)
- [x] mcp/http*.rs (9 files, ~1200L)
- [x] storage/filter_optimizer (7 files, ~900L)
- [x] storage/pipeline_core (5 files, ~600L)
- [x] storage/planner (3 prod + 4 test, ~630L)
- [x] storage/table (3 files, ~65L)
- [x] storage/storage_strategy (2 files, ~380L)
- [x] storage/secondary_index (5 files, ~397L)
- [x] storage/pax_compress (6 files, ~1283L)
- [x] storage/pax_incremental (6 files, ~952L)
- [x] storage/pks_backend (12 files, ~2066L)
- [x] storage/vector-quake_adaptive (8 files, ~700L)
- [x] storage-remaining-modules (9 files, ~1500L)

---

## 审核统计

- **新增审核模块**: 40 个
- **复核 legacy 报告**: 40 份
- **修正错误**: 5 处（observer/storage-aux/protocol-validate-filter/protocol-audit/tiered-store）
- **确认仍有效**: ~35 份
- **累计 🔴 待修**: 12 个（filter_optimizer 🔴-1 已修复；pax_compress Dictionary Null 🔴 已修复；report 27/28 无新增 🔴）
- **累计 🟠 建议修**: 44 个（含 pax_compress 🟠-1/2/3 + pax_incremental 🟠-1/2/3/4 + secondary_index 🟠-1/2/3 + vector-quake_adaptive 🟠-1/2/3 + storage-remaining 🟠-1/2/3）

