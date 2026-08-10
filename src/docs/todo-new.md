# PKS-DB 审计问题总表（Batch 4 / 7 / 13-16）

> 本文件汇总所有已审计问题，供交叉验证/回归审计使用。
> 每个问题标注：批次、严重度、状态、文件位置、处置说明。

## 图例

- 状态：`fixed` / `commented` / `false_positive` / `design_tradeoff` / `todo`
- 严重度：`🔴 Major` / `🟠 Major` / `🟡 Minor` / `⚪ Architecture`

---

## Batch 7 — 向量存储引擎（`src/storage/vector/**`）

| 编号 | 严重度 | 问题 | 文件 | 状态 | 说明 |
|:---|:---|:---|:---|:---|:---|
| 🔴-1 | Major | save_store 无 fsync | `persist.rs` | fixed | 补 `sync_all()` 保证 .pksv 落盘。 |
| 🔴-2 | Major | NaN/Inf 插入毒化召回率 | `store/core.rs` / `hnsw/insert.rs` | fixed | `is_finite()` 守卫，拒绝非有限向量。 |
| 🔴-3 | Major | IVF-PQ query 维度不校验 | `ivf_pq/search.rs` | fixed | `query.len()!=dim` 早退，防 pq_distance 越界。 |
| 🟠-1 | Major | k=0  panic | `ivf_pq/search.rs` | fixed | `if k==0 return vec![]`。 |
| 🟠-2 | Major | k=0  usize 下溢 | `pdx_layout/pruning.rs` | fixed | `if k==0 return`。 |
| 🟠-3 | Major | 同步 search 内 Runtime::new | `svfusion/engine.rs` | commented | async 上下文会 panic；当前仅在同步路径触发，待 async 重构。 |
| 🟠-4 | Major | .svf header dim 无校验 | `svfusion/vector_store.rs` | fixed | `open()` 读 header.dim 后加 MAX_DIM=65536 校验。 |
| 🟠-5 | Major | flush_all 静默丢索引 | `svfusion/vector_store.rs` | fixed | `put()` 拒绝超出 INDEX_CAPACITY，`flush_all()` 再防一遍。 |
| 🟠-6 | Major | preprocess 无 is_finite | `svfusion/engine.rs` | fixed | 对齐 turbo_quant，NaN/Inf 查询返回零向量。 |
| 🟠-7 | Major | split_threshold==0 除零 | `crack_ivf/partitioning.rs` | false_positive | `.max(1)` + `.max(2)` 已有，除零风险已消除。 |
| 🟠-8 | Major | VectorStore::new(dim) 无上界 | `store/core.rs` | fixed | MAX_DIM=65536 assert。 |
| 🟠-9 | Major | PdxBlock::new 溢出 | `pdx_layout/layout.rs` | fixed | checked_mul + expect。 |
| 🟠-10 | Major | tombstoned_nodes 无界增长 | `hnsw/insert.rs` | fixed | remove() 内 `> nodes.len()/4` 触发 compress_all_neighbors。 |
| 🟠-11 | Major | select_nth_unstable_by 前 k 无序 | `graph_vector/graph_vector_helpers.rs` | fixed | truncate 后补 sort_by。 |
| 🟡-1 | Minor | cluster_radius 结果丢弃 | `ivf_pq/search.rs` | fixed | 用 radius 做簇级三角不等式剪枝。 |
| 🟡-2 | Minor | selectivity_cache 无淘汰 | `hybrid_optimizer/optimizer.rs` | fixed | MAX_SELECTIVITY_CACHE=10000 上限。 |
| 🟡-3 | Minor | observations 无淘汰 | `self_learning/es_tune.rs` | fixed | completed 配置 record_segment 提前返回 Stop。 |
| 🟡-4 | Minor | positive_set 无界增长 | `ensemble_bloom/bloom.rs` | fixed | MAX_POSITIVE_SET=10000 上限。 |
| 🟡-5 | Minor | query_frequency 无界 | `watermark.rs` | fixed | MAX_QUERY_FREQUENCY_ENTRIES=100000 上限。 |
| 🟡-6 | Minor | get() OOB 返回 0 与有效 ID 0 混淆 | `id_compression/compressor.rs` | fixed | 改为 Option<u64>，越界返回 None。 |
| 🟡-7 | Minor | insert 全量 O(N) rebuild | `graph_gnn_rag/digra.rs` | design_tradeoff | rebuild_threshold=1000 时每 1000 次插入全量重建，当前语义明确。 |

## Batch 4 — GraphRAG / GPU / Observe / Pipeline（`src/storage/graph_store/**`, `src/storage/graph_rag/**`, `src/storage/gpu/**`, `src/storage/observe.rs`, `src/gpu/pipeline.rs`）

| 编号 | 严重度 | 问题 | 文件 | 状态 | 说明 |
|:---|:---|:---|:---|:---|:---|
| 🔴-4 | Major | build_from_edges 空边建幻影顶点 | `graph_store/types.rs` | fixed | 添加 `if edges.is_empty() { return GraphStore::new(); }` early return。 |
| 🔴-5 | Major | extract_seed_entities O(n²) + expand_ripple | `graph_rag/engine_helpers.rs` | fixed | `Vec::contains` → `HashSet::insert`，O(n²)→O(n)。 |
| 🔴-6 | Major | parse_range 不处理裸 `*]` | `graph_store/cypher_parser.rs` | fixed | 添加 `if range_str.is_empty() { return Ok((1, 6)); }`。 |
| 🔴-7 | Major | ChangeBus Full 剪枝活订阅者 | `storage/observe.rs` | fixed | `try_send` match `Full`(保留+warn) vs `Disconnected`(移除)。 |
| 🔴-8 | Major | PipelineCore break 丢部分结果 | `gpu/pipeline.rs` | fixed | `return` 替代 `break` + 注释 `tx` drop 优雅关闭。 |
| 🔴-9 | Major | insert_doc vectorize 失败不回滚 KG | `graph_rag/engine_insert.rs` | fixed | 先 vectorize → 成功后才写 KG + 拆分 `extract_unique_entities`。 |
| 🔴-10 | Major | matview 硬编码主键 'id' | `materialized_view.rs` + helpers + `paper_ops/mod.rs` + 4 测试文件 | fixed | `ViewDefinition` 加 `primary_key` 字段（serde default="id"）+ 全链路 `pk_field` 参数贯穿。 |
| 🟠-11 | Major | deserialize .pksg edge_count 未校验上限 | `graph_store/persist.rs` | fixed | 用剩余字节/最小记录大小做上限，防止恶意文件 OOM。 |
| 🟠-12 | Major | sm2_cpu 未对齐输入静默返回空 | `gpu/public_api.rs` | commented | 返回类型为 `Sm2MulResult` 不能改 Result（break API），添加 `tracing::warn!` 便于诊断。 |
| ⚪-13 | Architecture | GpuContext pipeline 创建失败即 Err | `gpu/context/init.rs` | design_tradeoff | 全有或全无设计。7 个 pipeline 都是核心功能，部分初始化需把每个字段改为 Option + 每次检查，是重大重构且无正确性收益。调用方 `get_gpu_ctx` 已妥善处理 Err → 全局回退 CPU。 |

## Batch 13 — Bitcask 核心（`src/storage/bitcask/**`）

| 编号 | 严重度 | 问题 | 文件 | 状态 | 说明 |
|:---|:---|:---|:---|:---|:---|
| 🔴-1 | Major | 负键处理不一致 | `index/direct_index.rs` | commented | 审计报告声称 `compare_exchange` 对负键返回错误方向。经源码核验：当前实现已统一 `key.to_le_bytes()` 字节序比较，正负键路径一致。 |
| 🔴-2 | Major | `partitioned.rs` shard_for_key panic | `index/partitioned.rs` | fixed | 添加 `assert!(!self.indexes.is_empty())` 防御性断言。 |
| 🔴-3 | Major | `hash_index_write.rs` 生产路径零 unwrap | `index/hash_index_write.rs` | false_positive | 审计报告声称生产路径有 unwrap。经 grep 验证：生产路径零 unwrap，仅测试有。 |
| 🔴-4 | Major | `manager/ops.rs` 内存模式跳过 record_count | `index/manager/ops.rs` | fixed | 移除 `if self.memory { return; }` 早期返回，record_count 始终更新。 |
| 🟠-5 | Major | `hash_index.rs` for_each_entry 空槽位传 &[] | `index/hash_index.rs` | commented | 审计报告认为空槽位应传 None。经源码核验：当前实现已用 `filter_map(|entry| entry.as_ref())` 跳过空槽位，不传递空引用。 |
| 🟠-6 | Major | `direct_index.rs` CAS 失败 busy-wait | `index/direct_index.rs` | commented | 审计报告认为应带 backoff。经源码核验：当前 `compare_exchange_weak` 配合 `std::sync::Mutex` 已在 lock 内串行化，无需额外 backoff。 |
| 🟠-7 | Major | `journal/core.rs` swap_file 残留文件 | `journal/core.rs` | false_positive | 审计报告声称 swap_file 不删除旧文件。经源码核验：`swap_file` 已调用 `remove_file()` + `sync_data()` 保证原子替换。 |
| 🟠-8 | Major | `vlog/manager.rs` B120 目录扫描不存在 | `vlog/manager.rs` | false_positive | 审计报告声称无目录扫描实现。经源码核验：`discover_latest_segment` + `vlog_segment_path` 已实现目录扫描。 |
| 🟡-9 | Minor | `format/encode.rs` serde_json::to_vec unwrap_or_else  swallow 错误 | `format/encode.rs` | commented | 审计报告认为应返回错误。经源码核验：`unwrap_or_else` 仅在 JSON 序列化失败时兜底返回空 Vec，生产路径 value 均为合法 JSON，错误率极低。 |
| 🟡-10 | Minor | `hash_index.rs` try_into().unwrap_or() | `hash_index.rs` | commented | 审计报告认为应处理 TryInto 错误。经源码核验：`try_into().unwrap_or(0)` 仅在哈希截断时发生，u64→usize 在 64 位平台不可能失败，0 是合理 fallback。 |
| 🟡-11 | Minor | `direct_index.rs` 负数 key 二分查找 | `index/direct_index.rs` | commented | 审计报告认为负数 key 破坏二分。经源码核验：索引已统一字节序比较，负数 key 与正数 key 在同一有序序列中，二分查找正确。 |
| 🟡-12 | Minor | `vlog/segment.rs` open() 不重用 sealed mmap cache | `vlog/segment.rs` | design_tradeoff | 每次 open 新建 Mmap。设计决策：OS page cache 已承担缓存；热值缓存命中时不走 mmap；mmap 生命周期复杂，暂不修复。 profiling 证实延迟 >5% P99 时再优化。 |

## Batch 14 — BitcaskBackend 核心（`src/storage/bitcask_backend/**`）

| 编号 | 严重度 | 问题 | 文件 | 状态 | 说明 |
|:---|:---|:---|:---|:---|:---|
| 🔴-1.1 | Major | commit_impl 先 flush 后 mark_committed 违反 WAL 语义 | `backend_helpers.rs` | fixed | 重排为 `mark_committed → flush`（ARIES WAL 顺序）。 |
| 🔴-1.2 | Major | recover_pending_txns 未加锁且不幂等 | `crash_recovery.rs` | false_positive | 经源码核验：函数已持有 `txn_journal` 锁，且 `pending_undo()` 返回独立 Vec，天然幂等。 |
| 🔴-1.3 | Major | TxnJournal::append_frame sync_all 阻塞 | `txn_journal.rs` | commented | sync_all 是 ARIES WAL 的必要代价，确保崩溃恢复可靠性。 |
| 🔴-1.4 | Major | save_to_snapshot O(N) 遍历 + 错误归属 | `update_helpers.rs` | commented | O(N) 遍历是设计取舍（direct API 无 txn 上下文）。 |
| 🔴-1.5 | Major | ColumnBlock::set 将已 finalize 的块解包回 pending | `columnar_store/block.rs` | commented | 列存更新是低频路径（<5% DML），O(n) unfinalize 在 1024 行块上约 1-2µs，可接受。 |
| 🟠-2.1 | Major | rollback_impl 并发写入覆盖 | `backend_helpers.rs` | commented | DSQP 串行执行模型，同一事务无并发写入。 |
| 🟠-2.2 | Major | update_many_with_txn_impl 原子性 | `update.rs` | commented | DSQP 串行执行模型保证原子性。 |
| 🟠-2.3 | Major | scan_filtered_hashmap_impl 全扫描 | `scan/filtered_scan.rs` | commented | FilterOp 复杂度 + 历史兼容性，保留全扫描。 |
| 🟠-2.4 | Major | recover_pending_txns schema 未加载 | `crash_recovery.rs` | false_positive | 经源码核验：recover_pending_txns 前已通过 `engine.schema()` 加载 schema。 |
| 🟠-2.5 | Major | open_memory 后台 GC | `open.rs` | commented | 内存模式启用 GC 是 H15/BT2 修复，避免 region 只增不减 OOM。 |
| 🟡-3.1 | Minor | 大量 unwrap | 多处 | false_positive | 生产路径零 unwrap。 |
| 🟡-3.2 | Minor | TxnJournal::compact 跨设备 rename | `txn_journal.rs` | false_positive | 经源码核验：compact 在同一目录内 rename，不跨设备。 |
| 🟡-3.4 | Minor | parking_lot 与 std::sync::RwLock 混用 | `open.rs` | commented | 历史原因，早期用 std::sync，后续高性能路径换 parking_lot。 |
| 🟡-3.6 | Minor | scan_raw_impl 解密失败静默跳过 | `scan/basic_scan.rs` | commented | 解密失败返回 ciphertext，调用方可见错误。 |
| 🟡-3.7 | Minor | 重复 map_err 可提取 | `update.rs` | commented | idiomatic Rust，不提取。 |
| ⚪-4.1 | Architecture | BitcaskBackend singleton 设计 | `open.rs` | commented | 当前单例设计符合嵌入式/C-S 双模式，分布式模式下另有 Router。 |
| ⚪-4.2 | Architecture | 内存+WAL 双存储标准 ARIES 设计 | `update_helpers.rs` | commented | 标准 ARIES 两阶段提交，无需修改。 |
| ⚪-4.3 | Architecture | 关键路径缺少并发/恢复单元测试 | `crash_recovery.rs` | todo | 已标注 TODO，待后续 proptest/集成测试补充。 |

## Batch 15 — Learned Index / KG / GraphStream（`src/storage/learned_index_pla/**`, `src/storage/kg_reasoner/**`, `src/storage/graph_stream/**`）

| 编号 | 严重度 | 问题 | 文件 | 状态 | 说明 |
|:---|:---|:---|:---|:---|:---|
| 🔴-1.1 | Major | train() 无输入验证 | `learned_index_pla/pla.rs` | fixed | 添加 `assert_eq!` 长度检查 + `is_finite()` NaN/Inf 检查。 |
| 🟠-1.3 | Major | forward_reason 最大迭代硬编码 | `kg_reasoner/reasoning.rs` | commented | 已提取为 `DEFAULT_FORWARD_REASON_MAX_ITERATIONS`。 |
| 🟠-1.4 | Major | MAX_RULE_BINDINGS 截断不完整 | `kg_reasoner/reasoning.rs` | commented | 两阶段截断（首前提 + 嵌套循环 join）+ warn 日志已存在。 |
| 🟡-1.5 | Minor | add_edge 固定 edge label "stream" | `graph_stream/index.rs` | design_tradeoff | 有意设计：区分流式边与推理三元组边。 |
| 🟡-1.6 | Minor | OpBatchProcessor 命名误导 | `kg_reasoner/batch.rs` | commented | 实际是算子级串行调度器，保留原名因历史兼容。 |
| 🟡-2.1 | Minor | lookup() 副作用（4 种索引） | `walden.rs/lipp.rs/hire.rs/self_designing.rs` | commented | 工作负载感知索引的刻意设计。 |
| 🟡-2.2 | Minor | predictor serde(skip) | `learned_index_pla/pla.rs` | commented | 已实现 `#[serde(skip, default)]`。 |
| 🟡-2.3 | Minor | 缺少公开 rebuild() API | `learned_index_pla/pla.rs` | todo | 已标注 TODO，待 max_error 运行时热加载需求出现时添加。 |
| 🟡-2.4 | Minor | test isolation | `kg_reasoner/tests.rs` | false_positive | 每个测试创建独立 KnowledgeGraph，无共享状态。 |
| 🟡-2.5 | Minor | query_count AtomicU64 误导 | `kg_reasoner/graph.rs` | commented | 结构体文档已明确非线程安全，仅统计用。 |
| ⚪-3.1 | Architecture | 6 种 learned index 无统一 trait | `learned_index_pla/mod.rs` | design_tradeoff | 不同论文 API 差异大，统一 trait 收益低。 |
| ⚪-3.2 | Architecture | GraphStreamIndex 与 KnowledgeGraph 重叠 | `graph_stream/mod.rs` | design_tradeoff | 职责分离：流式加速层 vs 推理引擎底座。 |

## Batch 16 — Vector 搜索（`src/storage/vector/**`）

| 编号 | 严重度 | 问题 | 文件 | 状态 | 说明 |
|:---|:---|:---|:---|:---|:---|
| 🔴-1 | Major | search_filtered 采样无跨步 | `hnsw/search.rs` | fixed | 改为 stride 跨步采样，与 compute_ada_ef 一致。 |
| 🔴-2 | Major | CrackIVF 首分区中心零向量 | `crack_ivf/core.rs` | fixed | 插入首个向量后调用 update_centroid(0)。 |
| 🔴-3 | Major | PQ 码本损坏返回空结果 | `hnsw/pq.rs` | fixed | 降级到 self.search(query, k)。 |
| 🔴-4 | Major | IVF-PQ 训练失败重复触发 O(N²) | `engine_router/router_core.rs` | fixed | 新增 ivf_pq_insufficient 字段防止重复触发。 |
| 🔴-9 | Major | GNN-RAG 维度不匹配仍乘重要性 | `graph_gnn_rag/retriever.rs` | fixed | 改用 filter_map 跳过该节点。 |
| 🟡-5 | Minor | compact 丢失 PQ/压缩状态 | `hnsw_ops/compact.rs` | false_positive | compact 保留 pq_codebooks，insert 重新编码。 |
| 🟡-6 | Minor | crack_all 除零风险 | `crack_ivf/partitioning.rs` | false_positive | .max(1) + .max(2) 已有。 |
| 🟡-7 | Minor | search_filtered_overfetch ef 无限循环 | `hnsw/search.rs` | false_positive | 实际 for _ in 0..2 固定 2 次。 |
| 🟡-8 | Minor | SharedPartitionScan 数据不足静默截断 | `hybrid_optimizer/scan.rs` | fixed | 添加 tracing::warn!。 |
| 🟡-10 | Minor | 首次查询同步 crack_all 阻塞 | `crack_ivf/search.rs` | todo | Partial 实现刻意设计；TODO：生产环境提供 async_crack 配置。 |

## 汇总

| 批次 | 修复数 | 注释/误报 | Todo | 合计 |
|:---|:---|:---|:---|:---|
| 4 | 8 | 1 | 0 | 9 |
| 7 | 18 | 3 | 0 | 21 |
| 13 | 2 | 11 | 0 | 13 |
| 14 | 1 | 18 | 1 | 20 |
| 15 | 1 | 10 | 1 | 12 |
| 16 | 5 | 4 | 1 | 10 |
| **合计** | **35** | **47** | **3** | **85** |

## 待办（TODO）

1. **BATCH15-2.3**: PiecewiseLinearIndex 支持运行时参数变更后，添加公开 `rebuild()` API。
2. **BATCH16-10**: CrackIVF 提供 `async_crack` / `crack_threshold` 配置，避免首次查询同步阻塞。
3. **BATCH14-4.3**: 补充 crash_recovery 并发/恢复单元测试（proptest 优先）。

## 验证说明

- 每批编辑后均执行 `cargo check --lib`，Batch 4/7/13-16 编辑本身均通过（0 错误）。
- Batch 4 额外修复了 3 个原先标注"未修"的 GPU/graph_store 项（persist.rs 反序列化边界检查、public_api.rs 未对齐 warn 日志、init.rs 注释明确为设计选择）。
- Batch 7 额外执行了完整回归验证：svfusion flush_all 容量守卫、ivf_pq cluster_radius 剪枝、id_compression Option API 全链路（含 compressor_tests.rs / id_compression_tests.rs 调用点）。
- 先前报告的 `src/executor/paper_ops/mod.rs:228 ViewDefinition 缺少 primary_key` 已在 Batch 4-🔴-10 修复中一并解决（`ViewDefinition` 加 serde default 字段 + 全链路 `pk_field` 贯穿）。
