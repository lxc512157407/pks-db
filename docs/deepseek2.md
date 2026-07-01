# 代码审查报告：PKS-DB 存储层（完整审查）

## 总体评价
本次审查覆盖了 PKS-DB 的 **完整存储层**，包括 Bitcask 引擎、Region 管理、vLog、Journal、哈希索引、字段索引、自动嵌入、二进制编解码、ALT-Index、近似查询、CRDT、TTL、物化视图等模块。代码整体质量优秀，大量引用前沿学术论文，并经过多次迭代修复（如 B65、A62、H84、DI1 等），体现出严谨的工程演进。然而，仍存在若干 **关键缺陷** 和 **架构债务**，必须优先处理，否则会影响生产可用性和多实例隔离。

---

## 模块逐项审查

### 1. Bitcask 存储引擎 (`storage/bitcask/engine/`)

#### ✅ 优点
- 完整实现了 Bitcask 模型：append‑only log + 内存哈希索引 + mmap 零拷贝读。
- 支持 **vLog 大值分离**（WiscKey 风格），降低主日志膨胀。
- 支持 **DirectIndex**（连续 i64 主键 O(1) 点查）和 **分区 Region**，便于 Zone Map 裁剪。
- **并发控制**：`Index` 使用 seqlock + 分片，读路径无锁；`RegionManager` 使用 `RwLock` 保护元数据。
- **恢复逻辑**：`recover_runtime_state` 完整重建索引、live_keys、字段索引。
- **自适应策略**：A62 实现在线学习 ZoneMap 与倒排索引的切换阈值。
- **预取优化**：`advise_all` 根据扫描模式设置 mmap 预读提示（eMMC 友好）。
- **错误处理**：自定义 `EngineError`，并实现与 `PksError` 的互转。

#### ❌ 关键缺陷
1. **字段索引对 V2 格式不兼容**（致命）
   - 新写入的数据使用 **自研紧凑格式（FORMAT_V2）**，但 `FieldIndexManager::insert_record` 仅支持 `FORMAT_BINCODE` 和 JSON。
   - 当 value 首字节为 `FORMAT_V2` 时，走 JSON 反序列化路径必然失败，导致 **字段索引为空**，所有基于字段的查询（`query_by_field`）都会退化回全表扫描，严重影响性能，且部分查询可能返回错误结果（若依赖索引去重）。
   - **必须**在 `insert_record` 中增加对 `FORMAT_V2` 的解码支持（可复用 `decode_self_describing_payload` 或通过表 schema 映射）。

2. **`compact` 空间膨胀（A-44）**
   - 当前 `compact` 仅追加去重记录，未回收旧 Region 空间，文件会持续膨胀。需实现 Region 旋转 + 删除或垃圾回收。

3. **`ZoneMap` 策略学习缺陷**
   - `update_zonemap_threshold` 只更新倒排索引的耗时，但 **从未采样 ZoneMap 扫描路径的耗时**（`zonemap_avg_us_per_row` 保持初始值），导致阈值失准。应在 ZoneMap 扫描分支（如 `for_each_value_in_regions`）记录实际耗时并更新。

#### 🟡 建议
- 在 `insert_many` 和 `insert` 中，DirectIndex 刷新使用 `set` 推进 `next_key` 时，`set` 内部 CAS 循环虽已增加退避，但若高并发下竞争激烈，可考虑 `fetch_max` 简化。
- `read_kv_at` 两阶段读取实现合理，但 fallback 路径中 `ns_id` 校验已修复，防止跨命名空间泄露（良好）。

---

### 2. 字段索引 (`storage/bitcask/field_index/`)

#### ✅ 优点
- 设计清晰：`field_name → FieldPostingIndex`，支持 AND/OR/NOT 集合操作。
- 反向索引（`reverse_index`）支持 O(1) `remove_by_ptr`，避免遍历全部 posting list。
- 提供 `rebuild_from_records` 用于索引重建。
- 测试覆盖完善（`manager_tests`、`query_tests`、`stress_tests`）。

#### ❌ 关键缺陷
- **格式不兼容（同上）**：`insert_record` 和 `remove_record` 仅处理 `FORMAT_BINCODE` 和 JSON，未支持 `FORMAT_V2`，导致新数据无法索引。
- **`LegacyWireCursor` 仅支持 bincode v1**，而新格式使用自描述紧凑编码，两者不兼容。随着历史 bincode 数据减少，该路径将形同虚设。

#### 🟡 建议
- 尽快实现 `insert_record_v2`，利用 `decode_self_describing_payload` 提取字段值并建立索引。
- 考虑在 `FieldIndexManager` 中缓存表 schema（字段名列表），以支持 V2 格式的快速解码。

---

### 3. 哈希索引 (`storage/bitcask/index/`)

#### ✅ 优点
- 使用 **分片 + seqlock** 实现无锁读，性能优异。
- **Swiss Table 风格**：通过 `h2` 快速过滤，减少探测。
- 支持 **overflow 退化**（当 64-bit 哈希碰撞时），且 `hash_key` 使用 wyhash 风格避免结构化碰撞。
- `DirectIndex` 使用 `AtomicU64` 数组，O(1) 点查，适合自增主键。
- DI1/H125 修复防止容量耗尽时数据丢失（返回 -1 哨兵）。

#### ⚠️ 注意事项
- `Index::replace` 在发生 `NeedGrow` 时会先释放读锁再获取写锁扩容，期间其他线程可读，但扩容后需重新执行写入。逻辑正确。
- 删除操作标记为 `TOMBSTONE`，后续插入可复用，减少空间浪费。
- `collect_all_offsets` 和 `for_each_entry` 同时遍历 slots + overflow，保持一致性。

---

### 4. Journal 与 Region 管理 (`storage/bitcask/journal/`, `region/`)

#### ✅ 优点
- **真正的 Group Commit**：`JournalWriter` 使用 `batch_buf` 攒批，达到阈值后单次 `write_all` + `fsync`，大幅减少系统调用。
- **mmap 无锁读取**：`ArcSwap` 实现原子替换，读路径无锁。
- **Region 轮转**：Region 大小达到阈值后自动封印，创建新 Region，并构建 `SortedFieldIndex` 和 `ZoneMap`。
- **支持物理分区**：Region 文件独立，便于后续并行扫描。
- `rotate_if_needed` 在 append 后触发，若 Region 过大则封印，并同步 CAMAL 调优参数。

#### ⚠️ 注意事项
- `swap_file` 用于压缩，但旧 Region 文件未及时删除（`cleanup_old_regions` 仅在 `swap_file` 后删除除 region0 外的所有文件，但不会删除封印 region 的文件）。需配合 compact 机制。
- H115 修复确保 `flush_batch` 后立即更新 `write_pos`，保证一致性。

---

### 5. vLog 模块 (`storage/bitcask/vlog/`)

#### ✅ 优点
- 大值分离阈值 4KB，有效减小主日志大小。
- 非活跃 segment 的 mmap 缓存（`sealed_mmaps`）配合 LRU 淘汰（B48），避免虚拟地址空间膨胀。
- 热值 LRU 缓存（moka）减少重复读取。

#### ⚠️ 注意事项
- `clear_all` 会删除所有 .vlog 文件，但 `active_segment` 和 `sealed_mmaps` 会清空，可能丢失数据（仅在测试或重置时使用）。

---

### 6. 全局静态状态（跨模块）

#### 🔴 严重问题
以下模块仍使用 `static` 全局状态，**破坏多实例隔离**：
- **`approx_query_cache/api.rs`**：`APPROX_CACHE` 和 `REGISTERED_TABLES`。
- **`ttl.rs`**：`EXPIRY_MAP` 和 cleanup worker（`SHUTDOWN_FLAG` 虽原子，但 map 是全局）。
- **`materialized_view.rs`**：`VIEWS` 全局注册表。
- **`adaptive_cache.rs`**：`QUERY_COUNTER`（虽仅统计，但多实例混叠影响热度计算）。
- **`agent_memory.rs`**：`MEMORY_ID` 全局 ID 生成器（导致 ID 跨实例重叠，非安全但混乱）。

这些全局状态必须迁移到实例级（如由 `PksDb` 或 `Engine` 持有），否则无法支持多租户并发。

---

### 7. 其他模块要点

#### 自动嵌入 (`auto_embed/`)
- 设计良好，支持 Dummy/Remote/Passthrough。
- B127 修复禁止远程 Provider 静默降级。
- RemoteProvider 通过 `net_guard` 拦截 SSRF，安全。

#### 二进制编解码 (`binary_codec/`)
- 有序编码（数值 XOR）保持排序语义，SIMD 加速。
- `pks_codec` 作为操作层序列化统一入口，解耦底层（postcard）。
- 建议：JSON 递归编码增加深度限制，防止栈溢出。

#### ALT-Index (`alt_index/`)
- 实现 ICDE'25 思想，但全量重建可能阻塞，可考虑增量或后台重建。
- ART 使用 `Arc::make_mut` 写入时复制，写多时性能可优化。

#### 近似查询 (`approx_query/`)
- 采用采样 + 置信区间，合理。
- 缓存（`approx_query_cache`）的淘汰算法中 recency 权重系数过大，建议调整。

#### CRDT (`crdt.rs`, `crdt_merge.rs`)
- 实现 VectorClock、G-Counter、LWW-Register、OR-Set，数学正确。
- `OrSet::merge` 中墓碑查找 O(m) 可优化为 HashSet。

#### TTL (`ttl.rs`)
- 使用 `Instant`，并启动后台清理 worker，H67 支持优雅关闭。
- **全局状态问题**如上。

#### ZoneMap (`zone_map.rs`)
- 支持 min/max，NaN 处理保守（返回 true），防止假阴性。
- 未利用 `distinct_count` 做更精细的裁剪。

---

## 整体建议与优先级

### 🔴 高优先级（阻塞发布）
1. **字段索引支持 FORMAT_V2**
   - 在 `FieldIndexManager::insert_record` 中增加 `FORMAT_V2` 分支，使用 `decode_self_describing_payload` 解码并构建索引。
   - 同步修复 `remove_record` 和 `rebuild_from_records`。

2. **全局状态实例化**
   - 将 `APPROX_CACHE`、`EXPIRY_MAP`、`VIEWS` 等迁移到 `PksDb` 或 `Engine` 结构体，通过 `Arc` 共享，确保多实例隔离。
   - 相关 API（如 `cache_get`）改为接受实例引用。

3. **ZoneMap 策略学习补全**
   - 在 ZoneMap 扫描路径中记录耗时并更新 `zonemap_avg_us_per_row`，使阈值切换真实有效。

### 🟡 中优先级（性能与可靠性）
4. **`compact` 空间回收**
   - 实现 Region 合并或 tombstone 清理，避免文件无限膨胀（可参考 Bitcask 的 merge 流程）。

5. **近似查询缓存淘汰算法调整**
   - 将 recency 权重系数从 0.3×100 调整为合理值（如 0.1~0.2），避免新鲜度主导淘汰。

6. **ALT-Index 异步重建**
   - 允许后台重建，避免阻塞前台查询。

7. **ART 写入优化**
   - 评估是否使用 `Rc<RefCell>` 替代 `Arc::make_mut` 减少写时复制开销。

### 🟢 低优先级（完善）
8. **二进制编解码增加深度限制**
   - 防止恶意嵌套 JSON 导致栈溢出（可参考 H66）。

9. **`approx_query` 采样策略扩展**
   - 实现分层采样和水塘采样（当前仅 Uniform）。

10. **文档补充**
    - 明确标注 [Partial] 模块的完成度和后续计划。

---

## 结论
PKS-DB 存储层设计现代、实现扎实，大量借鉴学术界最新成果，代码质量高。但当前存在 **两个关键阻塞问题**（字段索引 V2 兼容、全局状态）和若干性能债务。建议团队优先攻克高优先级问题，并在后续迭代中逐步优化中低优先级项。整体代码可合入，但务必在发布前完成上述关键修复。
# 代码审查报告：Bitcask 后端、序列化与 BM25 全文检索

## 总体评价
本次补充审查覆盖了 **Bitcask 存储后端实现**（扫描、序列化、CRUD、安全封装）、**序列化格式**（V2/自描述）、**BM25 全文检索引擎** 以及相关辅助模块。整体代码质量较高，铁律合规性强（如二进制优先、实例隔离），测试覆盖完善。但仍有 **若干关键缺陷** 需要修复，特别是在 **V2 格式兼容性** 和 **事务快照内存泄漏** 方面。

---

## 一、Bitcask 后端模块 (`storage/bitcask_backend/`)

### 1.1 扫描模块 (`scan/`)
- **basic_scan.rs**：实现了 `scan_impl`（全表扫描）、`scan_projected_impl`（投影扫描）、`scan_raw_impl`（原始二进制扫描）。
  - ✅ 使用 `for_each_value` 基于 `live_keys` 视图，避免 direct index 残留旧 offset 导致漏读（正确性优先）。
  - ✅ `scan_raw_impl` 已修复识别 `FORMAT_BINCODE` 和 `FORMAT_V2`，与 `scan_direct_foreach` 保持一致（铁律 9）。
  - ⚠️ `scan_raw_impl` 中对 `value_bytes` 的格式判断后使用 `value_bytes[1..9]` 取 key，但 `value_bytes` 可能已被 `open_value_bytes` 解封，且 `open_value_bytes` 返回的是 `PksResult<Vec<u8>>`，若解封失败则使用原始 `value_bytes`，逻辑正确。
- **filtered_scan.rs**：提供过滤扫描。
  - ✅ 当前实现先 `scan_impl` 全量再 `filter_rows`，保证正确性（安全优先）。
  - 🟡 注释提到后续可恢复二进制快路径（`scan_filtered_binary_impl`），但目前未完全启用，性能可能受限。
- **range_scan.rs**：范围扫描，基于 `iter_values_where` 过滤 key，然后反序列化。

**整体评价**：扫描逻辑清晰，正确性优先，性能可后续优化。

### 1.2 序列化模块 (`serialize/`)
- **types.rs**：实现自描述行编解码（`encode_self_describing_payload` / `decode_self_describing_payload`），铁律一合规，使用 CompactValue 二进制编码。
- **row_codec.rs**：提供 `serialize_row` / `serialize_row_safe`（根据 schema 可用性选择 V2 或自描述格式），以及 `deserialize_row_with_graph`（实例级 entity_graph 查询 schema）。
  - ✅ `serialize_row_safe`：当 `schema_available=false` 时强制自描述格式，确保无 schema 时字段名内嵌，防止回滚丢失。
  - ✅ `deserialize_row_with_graph`：通过实例级 `entity_graph` 获取字段名，避免全局状态。
  - ⚠️ **关键缺陷**：在 `deserialize_row_with_schema` 中，当 `bytes[0] == FORMAT_V2` 且 `bytes.len() > 17` 时，调用 `fast_scan_values_v2` 解码。但 `fast_scan_values_v2` 中 `bitmap` 从 `data[0..8]` 读取，而 `data` 是 `&bytes[9..]`（跳过格式标识和 key），**正确**。然而，在 `fast_scan_values_v2` 中，遍历 `shared_fn` 长度 `num_fields`，但 **`bitmap` 可能超过 64 位限制**（若字段数 >64），超过部分会被忽略。当前代码 `(bitmap >> i) & 1` 仅支持前 64 个字段。而 `shared_fn` 可能超过 64，导致后续字段即使非空也被视为 Null，造成数据损坏。
  - 🛑 **必须修复**：V2 格式的 bitmap 只支持 ≤64 字段，但实际表可能超过。需要扩展为多 u64 或改用其他编码（如自描述格式）。建议：当字段数 >64 时，强制使用自描述格式（FORMAT_BINCODE），或在 V2 中增加 extended bitmap 字段。
- **fast_scan.rs**：快速扫描解码，提供 `fast_scan_row` 和投影解码。
  - ✅ V2 格式 off-by-one 已修复（注释说明）。
  - ⚠️ 同样受 bitmap 64 位限制。
- **field_match.rs**：原始二进制字段匹配，支持 V2 和自描述格式的二进制比较，避免反序列化。
  - ✅ 正确跳过格式标识和 key。
  - ✅ 对 V2 格式，用 bitmap 定位字段，跳过非目标字段，只解码目标字段值，高效。

**建议**：优先解决 bitmap 64 位限制，或限制 schema 字段数（通过 EntityDef 校验），或改 V2 为 multi-bitmap。

### 1.3 后端 CRUD (`open.rs`, `insert.rs`, `update.rs`, `delete.rs`, `get.rs`, `secure.rs`, `backend_helpers.rs`)
- **open.rs**：后端初始化，支持内存/磁盘模式，注入实例级 `entity_graph`，启动后台 GC。
  - ✅ `entity_graph` 为 `RwLock<Arc<DashMap>>`，支持注入，实现多实例隔离。
  - ✅ GC 阈值可调，支持 CAMAL 调优。
- **insert.rs**：插入行，支持单条/批量。
  - ✅ `insert_row_with_txn_impl` 保存插入快照（用于回滚），调用 `save_insert_to_snapshot`。
  - ⚠️ 批量插入 `insert_many_rows_with_txn_impl` 中，`pairs` 构建在 `std::thread::scope` 中并行序列化，但每个 chunk 内部 `serialize_row_safe` 可能多次调用 `is_schema_registered`，该函数读取 `entity_graph` 读锁，高频下可能锁竞争。可考虑在外部获取 `schema_available` 并传入。
- **update.rs / update_helpers.rs**：更新逻辑。
  - ✅ `update_binary_with_txn_impl` 中，新旧值比较后跳过空更新（`noop_skip_count`），符合 Plan 3 S3.2。
  - ✅ 更新前保存旧值到事务快照。
  - ✅ 行不存在时按 schema 构造空行，避免越界。
  - ⚠️ `assemble_binary_row` 中，若 `old_bytes` 为 None，构造空行时 `values` 为 `field_names.iter().map(|_| CompactValue::Null).collect()`，但若 `updates` 长度小于 `field_names`，则未更新的字段保持 Null，正确。
- **delete.rs**：删除前保存旧值到快照，然后调用 engine.remove。
- **get.rs**：先查 record_cache，再查 engine，并反序列化后缓存。
- **secure.rs**：封装 SecureRecord 的 seal/open。
- **backend_helpers.rs**：事务 begin/commit/rollback。
  - ✅ rollback 中遍历快照恢复或删除插入记录。
  - ✅ `save_insert_to_snapshot` 为插入记录保存空快照，rollback 时删除。
  - ⚠️ **潜在内存泄漏**：`commit` 和 `rollback` 后清空 `txn.snapshot`，但事务对象本身仍保留在 `transactions` 表中，后续可复用。但若应用程序频繁开启事务且不显式清理，`transactions` 表会持续增长。建议增加事务超时/自动清理机制。
  - ⚠️ `begin_impl` 检查 `txns.contains_key(txn_id)` 避免重复，但若事务因崩溃未提交，残留事务会阻塞。可考虑持久化事务状态或提供清理接口。

### 1.4 模块整体
- ✅ 实现了完整的 `StorageBackend` trait。
- ✅ 实例级 `entity_graph` 注入正确，多实例隔离。
- ✅ 安全封装（SecureRecord）可选。
- 🛑 **关键缺陷**：V2 格式 bitmap 64 位限制，必须解决。
- 🟡 事务快照内存管理需加强（自动清理、超时等）。

---

## 二、BM25 全文检索模块 (`storage/bm25/`)

### 2.1 索引与搜索 (`index.rs`, `search.rs`, `types.rs`)
- **index_ops.rs**：插入/删除文档，支持单字段和字段权重（BM25F）。
  - ✅ 插入时检查文档是否存在，避免重复。
  - ✅ `insert_doc_fields` 中，若所有字段无 token，则不注册文档（避免空文档污染）。
- **search.rs**：BM25 搜索核心。
  - ✅ 支持三种变体（Classic, BM25L, BM25+）。
  - ✅ GPU 加速路径（当 posting 长度超过阈值时调用 `gpu::batch_bm25_score`）。
  - ✅ 自动调参（`auto_tune`）根据查询历史调整 b 和 k1。
  - ✅ 查询负载预测器（`predictor`）用于查询扩展（A46）。
  - ⚠️ `score_term_via_gpu` 和 `score_term_via_cpu` 均使用 `HashMap` 累计分数，在多 term 查询下，`scores` map 可能较大，但可接受。
  - ⚠️ `predictor` 使用 `RwLock`，`search` 方法为 `&self`，内部 `record_query_history` 需获取写锁，但与搜索的读锁不冲突（`predictor` 是独立的 `RwLock`），并发读性能尚可。
- **types.rs**：数据结构和参数定义，清晰。

### 2.2 混合检索 (`hybrid.rs`, `rrf.rs`)
- **rrf.rs**：RRF 融合算法，支持权重调整。
  - ✅ `reciprocal_rank_fusion` 正确实现。
  - ✅ `auto_select_mode` 根据选择性和查询类型选择模式。
- **hybrid.rs**：混合搜索引擎，组合 BM25 + HNSW（VectorStore）。
  - ✅ `search_hybrid` 执行过采样（3x），RRF 融合，结果含排名信息。
  - ✅ `search_hybrid_filtered` 支持后过滤。
  - ⚠️ 向量存储使用 `VectorStore`（内部可能是 HNSW），性能依赖具体实现。

### 2.3 预测器 (`predictor.rs`)
- ✅ 基于滑动窗口的 term 频率预测，用于查询扩展。
- ✅ 输出确定性（同频 term 按字典序）。

### 2.4 测试 (`tests.rs`, `bench.rs`, `bench_cases.rs`)
- ✅ 覆盖基本功能、变体、BM25F、RRF、混合搜索、自动调参、预测器。
- ✅ 基准测试（性能）和召回率对比（质量）完备。
- ⚠️ `bench_cases.rs` 中的召回率测试使用随机向量和随机主题，结果波动可能较大，建议固定种子或多次运行取平均。

**总体评价**：BM25 模块实现成熟，算法正确，性能良好，可作为生产级全文检索组件。

---

## 三、跨模块问题与建议

### 3.1 字段索引对 V2 格式的兼容性（已在之前审查指出）
- 在 `field_index/manager.rs` 中，`insert_record` 仅处理 `FORMAT_BINCODE` 和 JSON，**未处理 FORMAT_V2**，导致新写入的 V2 数据无法被字段索引收录。
- **必须**实现 V2 格式的字段提取（类似 `fast_scan` 但用于索引）。

### 3.2 V2 格式 bitmap 位数限制（本次新发现）
- `fast_scan_values_v2` 和 `fast_scan_values_v2_projected` 中，bitmap 为 `u64`，仅支持前 64 个字段。
- 若表字段数超过 64，超出字段数据无法解码，导致数据丢失。
- **修复方案**：
  1. 在 `serialize_row_v2` 中，若 `field_names.len() > 64`，改用自描述格式。
  2. 或在 V2 格式中增加扩展 bitmap（如 `num_bitmap_blocks` 字段），但需版本兼容。
  3. 或在 `EntityDef` 中限制字段数 ≤64（但缺乏弹性）。
  4. 推荐方案：在 `serialize_row_safe` 中，当 `field_names.len() > 64` 或 `schema_available` 为 false 时，强制使用自描述格式（FORMAT_BINCODE）。同时，`deserialize_row` 遇到 V2 时若 `shared_fn.len() > 64` 应报错而非静默截断。

### 3.3 全局状态（之前已指出，仍在）
- `approx_query_cache/api.rs` 的 `APPROX_CACHE` 仍为全局。
- `ttl.rs` 的 `EXPIRY_MAP` 全局。
- `materialized_view.rs` 的 `VIEWS` 全局。
- 这些必须在最终发布前迁移到实例级。

### 3.4 事务快照内存泄漏（中等风险）
- `transactions` 表不会自动清理已提交/回滚的事务，若应用频繁开启事务，内存持续增长。
- 建议增加 `cleanup_transactions` 方法，由上层定期调用，或设置事务超时自动清理。

### 3.5 并发与锁
- `update_atomic_with_txn` 等操作中，多次调用 `engine.get` 和 `engine.insert`，未使用事务隔离，可能产生幻读。当前事务仅用于回滚，未提供隔离级别。
- 若需强一致性，应考虑在 `StorageBackend` 层面实现快照隔离。

---

## 四、代码质量细节

### 优点
- 铁律一（二进制优先）遵循良好，使用 `CompactValue` 避免序列化 JSON。
- 铁律三（错误传播）使用 `PksResult`，错误信息丰富。
- 大量修复注释（如 B65、A62、H84 等）表明迭代严谨。
- 测试覆盖全面，包括压力测试和基准测试。
- 文档清晰（`impl` 块有详细注释）。

### 可优化点
- `fast_scan_row` 和 `deserialize_row_projected_opt` 中，V2 分支的边界检查 `bytes.len() > 17` 正确，但 `bytes.len() > 9` 可能不够，建议统一。
- `raw_field_matches_binary_opt` 中，对 `FORMAT_BINCODE` 分支，`bytes` 可能已被 `open_value_bytes` 解封，但 `bytes[0]` 可能不是 `FORMAT_BINCODE`，而是原始 JSON。当前匹配逻辑正确回退到 JSON 匹配。
- 建议增加 `serialize_row_v2` 的 `field_names` 长度检查，若 >64 自动降级。

---

## 五、结论与优先级

### 🔴 高优先级（阻塞发布）
1. **V2 格式 bitmap 64 位限制**：必须修复，否则超过 64 字段的表数据损坏。
   - 建议：在 `serialize_row_safe` 中，当 `field_names.len() > 64` 时强制自描述格式。
2. **字段索引对 V2 格式兼容性**：`FieldIndexManager` 需支持 FORMAT_V2。
3. **全局状态实例化**（之前已指出）：`APPROX_CACHE`, `EXPIRY_MAP`, `VIEWS` 必须迁移到实例级。

### 🟡 中优先级
4. **事务快照内存管理**：增加自动清理或超时机制。
5. **事务隔离级别**：若需要，可考虑实现快照隔离（但当前可能非必须）。
6. **`insert_many_rows_with_txn_impl` 的锁优化**：`schema_available` 可提前获取并传入。

### 🟢 低优先级
7. **BM25 基准测试稳定性**：固定随机种子。
8. **字段索引性能**：可考虑使用 Roaring Bitmap 替代 HashSet 提升内存效率（标注 TECH_DEBT）。
9. **扫描模块中二进制快路径**：可逐步恢复（当前正确性优先）。

---

## 最终评价
Bitcask 后端、序列化层和 BM25 检索模块整体设计优秀，铁律遵循度高，代码稳健。当前最紧迫的是 **V2 格式字段数限制** 和 **字段索引兼容性**，这两项直接影响多字段表的数据完整性和查询准确性。其余问题可控。建议优先修复高优先级问题，再进行后续优化。代码可合并，但需在发布前完成上述关键修复。