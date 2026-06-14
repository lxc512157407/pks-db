# 修复任务清单 — 供其他智能体执行

> 生成日期: 2026-06-14
> 关联文档: [AUDIT_REPORT.md](./AUDIT_REPORT.md)
> 问题总数: 92 (A1-A92)

## 修复优先级

### P0: 数据正确性 / 安全（必须立即修复）

| ID | 文件 | 行 | 问题摘要 | 修复方案 |
|----|------|-----|---------|---------|
| A44 | `executor/delete.rs` | 66-79 | Delete 只返回第一个被删 key，后续行的 ChangeEvent 丢失 | 改为收集所有被删 key，response.data 包含全部 |
| A63 | `executor/transaction.rs` | 27-56 | 事务无隔离性——Begin 只注册 ID，写操作不缓冲 | 在 Insert/Update/Delete 中检查 txn_id，缓冲写操作到 txn.snapshot |
| A75 | `bitcask_backend/update.rs` | 36-43 | save_to_snapshot 保存到所有活跃事务 | 需要传入当前 txn_id，只保存到指定事务 |
| A76 | `bitcask_backend/insert.rs` | — | Insert 不调用 save_to_snapshot | insert_impl 中加 save_to_snapshot 调用（标记为 insert 以便 rollback 时删除） |
| A87 | `bitcask/engine/scan.rs` | 174-187 | iter_where 忽略 filter 参数，返回全部行 | 在循环中调用 `_filter(&key)` 过滤 |
| A89 | `bitcask/engine/direct_scan.rs` | 24-31 | scan_direct_foreach 只加载第一个 region 的 mmap | 按 region_id 分组，每组加载对应 journal 的 mmap |

### P1: 核心功能失效 / 数据不一致

| ID | 文件 | 行 | 问题摘要 | 修复方案 |
|----|------|-----|---------|---------|
| A1 | `vector/self_learning/workload.rs` | search.rs | WorkloadProfile 硬编码 qps=0/filter_ratio=0 | 从 SelfLearning 收集真实统计数据 |
| A7 | `vector/transql/engine.rs` | — | TransQL 丢弃 recommend_strategy（`let _recommended =`） | 用推荐值设置 ef_multiplier/nprobe |
| A35 | `storage/camal_tuner/` | — | CAMAL 调优结果只返回 JSON，不回灌引擎 | 将推荐参数写入引擎配置 |
| A39 | `storage/planner/` | — | QueryPlanner 未被生产代码使用 | 在 select.rs 中用 plan.candidate_regions 裁剪 |
| A40 | `storage/filter_optimizer/` | — | FilterOptimizer 未被生产代码使用 | 在 scan_filtered 前应用 FilterOptimizer |
| A56 | `bitcask_backend/insert.rs` | 199 | FieldIndex 只写不读（index_lookup 死代码） | 在 scan_filtered 中调用 index_lookup |
| A61 | `executor/delete.rs` | 66-79 | Delete 只返回第一个被删 key | 同 A44 修复 |
| A62 | `bitcask/engine/field_query.rs` | 8,18 | zone_map_candidates / for_each_value_in_regions 从未被调用 | 在 query_by_field 前用 zone_map_candidates 裁剪 |
| A66 | `executor/dispatch.rs` | 51 | IDEMPOTENCY_CACHE 无限增长 | 添加定期清理或 LRU 淘汰 |
| A67 | `executor/dispatch_post.rs` | 100-104 | Upsert 不清查询缓存 | 在 matches! 中加入 `DsqpOperation::Upsert` |
| A71 | `executor/update.rs` | 26-30 | Update 无全表保护 | 空 filters 时返回错误或要求 confirm |
| A88 | `bitcask/engine/insert.rs` | 56-57 | insert_many 不处理 VLog 分离 | 循环中加 should_separate 检查 |
| A91 | `bitcask/region/manager/core.rs` | 72-78 | build_meta_from_journal 用 JSON 解析 bincode | 检查 value[0]，bincode 走 BincodeCursor 路径 |

### P2: 性能问题 / 逻辑错误

| ID | 文件 | 行 | 问题摘要 | 修复方案 |
|----|------|-----|---------|---------|
| A2 | `vector/self_learning/workload.rs` | — | recommend() 每次调两次 | 缓存推荐结果 |
| A5 | `vector/transql/engine.rs` | — | batch_search 跳过 recommend_params | 批量搜索中使用推荐参数 |
| A8 | `vector/transql/engine.rs` | — | TransQL feedback 传 latency=0 | 测量真实延迟传入 |
| A9 | `vector/self_learning/sefrqo/` | — | SEFRQO strategy 固定为 "search" | 从推荐结果读取策略 |
| A12 | `vector/self_learning/drift/` | — | DriftAction 只打日志不执行 | 实现 drift action 的执行逻辑 |
| A13 | `vector/gptuner/` | — | GPTuner feedback() 从未被调用 | 在 search 后调用 feedback |
| A15 | `vector/gptuner/` | — | GPTuner DatasetProfile 传全零 | 填入真实 memory_mb/filter_selectivity |
| A23 | `vector/ensemble_bloom/` | — | insert/search 特征第一维不同 | 统一特征提取逻辑 |
| A26 | `vector/turbo_quant/` | — | 假调度：分区返回值被忽略 | 用分区结果选择量化器 |
| A27 | `vector/svfusion/` | — | GPU/CPU/Disk 三分支代码相同 | 实现三种不同的处理路径 |
| A28 | `vector/engine_router/` | — | recall=0.95 硬编码 | 从搜索结果估算真实 recall |
| A68 | `executor/dispatch_post.rs` | 40-42 | LAI selectivity 估算公式错误（total/1000） | 用 total / table_row_count |
| A69 | `executor/select.rs` | 67-86 | distinct 在分页后执行 | 先 distinct 再分页 |
| A70 | `executor/select.rs` | 157 | 只支持单字段排序 | 遍历 req.order_by 全部字段 |
| A72 | `executor/insert.rs` | 87 | Upsert 只更新第一条匹配行 | 循环更新所有匹配行或返回警告 |
| A81 | `executor/vector_search.rs` | 29-31 | VectorRangeSearch 用写锁做只读操作 | 改用 read() + 不可变引用 |
| A82 | `executor/compound_helpers.rs` | 87-88 | LIKE 不转义正则元字符 | 用 regex::escape 转义 |
| A85 | `executor/utils.rs` | 47-51 | 字段名与表名冲突时被过滤 | 改用不同的判断逻辑 |
| A86 | `executor/utils.rs` | 103-108 | remove_vector_index 不处理多向量字段 | 遍历所有 `table::*` key |

### P3: 死模块 / 低优先级

| ID | 文件 | 问题摘要 | 修复方案 |
|----|------|---------|---------|
| A4 | `vector/self_learning/es_tune/` | nprobe/batch_size/cache_size_mb 死字段 | 删除或接入 |
| A6 | `vector/store/` | search_radius 跳过自学习闭环 | 接入 recommend + feedback |
| A10 | `vector/self_learning/es_tune/` | ESTune config_id 丢失过滤信息 | 区分有/无过滤的 config_id |
| A11 | `vector/semantic_cache/` | 淘汰策略非 LRU | 改用 LRU 淘汰 |
| A20 | `vector/semantic_cache/` | SemanticCache Optimizer 未接入 | 在 search 前查询缓存 |
| A30 | `cache/` | cache stats total_hits 永远 0 | 在 get/put 时递增 |
| A31 | `vector/id_compression/` | O(n) 随机访问 | 用 HashMap 或 BTreeMap |
| A32 | `vector/graph_vector/` | 暴力扫描无索引 | 建图索引 |
| A33 | `vector/rbac/` | 先搜后滤 | 在 HNSW 搜索时内联过滤 |
| A34 | `storage/watermark.rs` | 无调用方 | 在 insert/update 中调用 |
| A42 | `cache/` | cache stats 不工作 | 同 A30 |
| A43 | `storage/observer/observe.rs` | ChangeBus 死模块 | 接入或删除 |
| A46 | `storage/bm25/` | QueryPredictor 死模块 | 接入或删除 |
| A47 | `vector/quake_adaptive/` | AdaptivePatternCache 死模块 | 接入或删除 |
| A48 | `storage/` | QuotientFilter 死模块 | 接入或删除 |
| A49 | `storage/` | CRDT GCounter 死模块 | 接入或删除 |
| A50 | `storage/sandbox/` | SandboxRegistry 死模块 | 接入或删除 |
| A52 | `execution/ffx_engine/` | FFX 向量化执行引擎死模块 | 接入或删除 |
| A53 | `vector/graph_gnn_rag/` | GraphRAG feedback_search 不被调用 | 接入 |
| A55 | `executor/actuate.rs` | 四种动作全是假实现 | 实现真实 HTTP/通知/脚本执行 |
| A57 | `crypto/sm9/` | SM9 死模块 | 接入 CryptoGuard |
| A58 | `storage/crypto_guard/` | CryptoGuard 死模块 | 在 engine 层接入 |
| A59 | `storage/secondary_index/` | GlobalSecondaryIndex 死模块 | 接入或删除 |
| A60 | `storage/approximate_query/` | approximate_query 死模块 | 接入或删除 |
| A64 | `executor/backup_ops.rs` | Backup 不备份 entity 定义 | 备份中包含 entity schema |
| A65 | `bitcask_backend/open.rs` | block_indexes 死字段 | 删除或接入 |
| A73 | `executor/update.rs` | 索引重建窗口期无锁 | 加锁保护 remove+rebuild |
| A74 | `executor/dispatch.rs` | confirm 只检查存在性 | 检查值 == "yes" |
| A77 | `executor/vector_ops/search_ops.rs` | WorkloadTuner 每次新建 | 改用全局实例 |
| A78 | `executor/vector_ops/search_ops.rs` | total 返回分页后行数 | 返回分页前行数 |
| A79 | `executor/aggregate.rs` | Avg 空值返回 0.0 | 返回 Null |
| A80 | `executor/aggregate.rs` | HAVING 运算符不一致 | 单表也支持 $gt/$gte |
| A83 | `executor/compound_helpers.rs` | 未识别 FilterOp 默认 true | 改为 false |
| A84 | `executor/agent_memory.rs` | Recall 重排序覆盖 BM25 | 用加权融合而非完全覆盖 |
| A90 | `bitcask/engine/namespace_mgmt.rs` | next_ns_id 回绕 | 检查溢出 |
| A92 | `bitcask/engine/insert.rs` | fidx 同步/异步不一致 | 统一为异步或同步 |

## 按模块分组修复建议

### 组 1: 事务系统（A63 + A75 + A76）
这是最严重的系统性问题。事务系统完全不工作：
- Begin 只注册 ID
- 写操作直接穿透到引擎
- Insert 不保存 snapshot
- save_to_snapshot 保存到所有事务

**建议**：重构事务系统，在 BitcaskBackend 层实现 MVCC 或 WAL 回滚。

### 组 2: 自学习断链（A1-A19）
6 个 SelfLearning 子模块 + GPTuner + TransQL 全部"学了不用"。

**建议**：逐一接入推理侧，确保推荐结果影响实际搜索参数。

### 组 3: 死模块清理（A20, A34, A39-A60）
约 20 个完整实现的模块从未被生产代码调用。

**建议**：逐个评估——接入生产代码或删除。保留死模块浪费维护成本。

### 组 4: 查询引擎（A56, A61, A62, A65, A87-A92）
FieldIndex、ZoneMap、iter_where 等"索引加速"功能全链路断裂。

**建议**：修复查询路径，让索引和 ZoneMap 真正参与查询裁剪。

## 统计

| 优先级 | 数量 | 说明 |
|--------|------|------|
| P0 | 6 | 数据丢失/损坏 |
| P1 | 13 | 核心功能失效 |
| P2 | 20 | 性能/逻辑错误 |
| P3 | 53 | 死模块/低优先级 |
| **合计** | **92** | — |
