# 审计报告 19 — vector（向量搜索引擎全集）

**范围**：`src/storage/vector/` 全部 22 子目录 + 14 顶层文件，~120 文件 ~22000 行。
**基线**：master @ 14e094de。
**审查方法**：3 个子代理分领域逐行全读（core/quantization/learning-misc）+ 主代理亲自核验全部 🔴。

---

## 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| HNSW 并发 | `hnsw/insert.rs`、`search.rs` | `insert/remove` 取 `&mut self`，`search` 取 `&self`——借用检查器强制排他，无数据竞争 |
| 搜索防环 | `bitset.rs:100`、`search_adaptive.rs:189`、`search_shg.rs:79` 等 | 所有图遍历用 BitSet visited 守卫，greedy_closest 用 changed flag 终止——**无死循环** |
| 距离维度截断 | `distance/mod.rs:28-39` | 截断到 `min(a.len(), b.len())`（BugHunt-13 修复） |
| 零范数余弦 | `distance_simd.rs:154,197,223` | norm==0.0 返回 1.0 |
| AVX2/NEON unsafe | `distance_simd.rs`、`distance_neon.rs` | 运行时 `is_x86_feature_detected!` 门控 + `i+8<=n` 边界守卫，健全 |
| IVF 搜索期质心不变 | `ivf_pq/core.rs` | centroids/inverted_lists 是普通字段，search 取 `&self`，借用规则禁止并发改 |
| turbo_quant NaN 防御 | `turbo_quant/quantizer.rs:44` | `!norm.is_finite()` → 返回零向量（IVF-PQ/SVFusion 未修） |
| 无 unsafe(除 SIMD) | 全 vector 模块 | 仅 distance SIMD 有 unsafe，已确认健全 |

---

## 🔴-1 — 向量存储 save_store 无 fsync

**位置**：`store/persist.rs:97` `save_store`

```rust
w.flush()?;   // 仅刷新 BufWriter 到 File handle，不 sync_all
Ok(())
```

grep persist.rs：`sync_all`/`sync_data` **零命中**。`.pksv` 文件仅写入 OS 页缓存。`watermark.rs:93` `std::fs::write(p, json)` 同样无 fsync。

崩溃后"已保存"的向量数据丢失或撕裂。无 CRC/校验和——位腐或部分写产生静默损坏的向量，成功加载。

**第 9 个 fsync 盲区。**

| 反证 | 结论 |
|---|---|
| load 有 magic/version/容量校验 | 校验防止畸形头，不防数据字节丢失。页缓存未刷盘 → 文件截断 → magic 可能在但数据残缺 |
| 向量索引可从 WAL/原始数据重建 | 需核实上层是否如此——但 persist 声称"保存成功"就是谎言 |

---

## 🔴-2 — NaN/Inf 向量插入不校验，静默毒化整个图的召回率

**位置**：`store/core.rs:173` `VectorStore::insert`、`hnsw/insert.rs:19` `HnswIndex::insert`

**缺陷**：insert 只校验 `vector.len() != self.dim()`，**不校验 NaN/Inf 分量**。后果链：
1. NaN 向量使 `distance_cosine_simd` 的 `sum_sq_a/sum_sq_b` 为 NaN
2. NaN==0.0 为 false → 零范数守卫被绕过
3. 函数返回 `1.0 - dot/(NaN*NaN)` = **NaN**
4. NaN 传播到所有用 `partial_cmp().unwrap_or(Ordering::Equal)` 的堆
5. NaN 节点获得任意、非传递的排序 → **邻居选择和排序损坏**
6. 单个 NaN 向量可静默毒化整个区域的召回率

turbo_quant 的 `quantize`（quantizer.rs:44）**正确**校验了 `is_finite()`——证明作者知道这个危险，但 insert 路径未修。

| 反证 | 结论 |
|---|---|
| 用户不会插入 NaN 向量 | 用户数据可来自 JSON/CSV 解析，`NaN`/`Infinity` 是合法 JSON number（部分解析器接受）。GPU/远端 embedding 也可能产生 Inf |
| distance 截断到 min(len) 防御了 | 截断防维度不匹配，不防 NaN 值。NaN 是合法 f32 位模式 |

**修复**：insert 加 `vector.iter().all(|x| x.is_finite())` 拒绝或清洗。

---

## 🔴-3 — ivf_pq search 不校验 query 维度，短 query 致 OOB panic

**位置**：`ivf_pq/search.rs:13-35` `search` + `core.rs:253-261` `pq_distance`

**缺陷**（已亲自核验）：`search`（search.rs:14）只检查 `trained` 和 `total_inserted`，**不检查 `query.len() == self.config.dim`**。`pq_distance`（core.rs:261）执行 `&query[start..end]`，`end` 可达 `dim`。query.len() < dim 时 OOB panic。

B99 检查（core.rs:264）只校验码本索引，不校验 query 长度。对比 `PdxStore::search`（pruning.rs:16）**正确**校验了 `query.len() != self.dimensions`。

| 反证 | 结论 |
|---|---|
| 调用方总是传 dim 长度的 query | search 是 pub API，从 executor 调用。executor 构造 query 来自用户请求/向量存储读取。错配维度可发生 |
| `?` 会传播 None | pq_distance 不返回 Option，直接切片 panic |

---

## 🟠 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟠-1 | `ivf_pq/search.rs:110` | `search_tribase` 中 `top_k_worst_first[0]` 当 `k==0` 时索引空 Vec → panic。无 `k>0` 检查。 |
| 🟠-2 | `pdx_layout/pruning.rs:225` | `distances[k-1]` 当 `k==0` → usize 下溢 panic。search 不校验 `k>0`。 |
| 🟠-3 | `svfusion/engine.rs:247` | `Runtime::new().unwrap()` + `block_on` 在同步 search 中。async 上下文内调用 → panic "Cannot start a runtime from within a runtime"。每次磁盘路径调用都新建 runtime。 |
| 🟠-4 | `svfusion/vector_store.rs:80,250,290` | `.svf` 头中 `dim`（u64→usize）无校验 → `vec![0u8; dim*4]` OOM/溢出。offset 不校验。 |
| 🟠-5 | `svfusion/vector_store.rs:339` | `flush_all` 静默丢弃 >43690 条索引项（1MiB 区域限制）。put 不检查容量。→ reopen 后不可读。 |
| 🟠-6 | `svfusion/engine.rs:110` | preprocess 无 `is_finite()` 检查（turbo_quant 修了，svfusion 未修）→ NaN 查询全 NaN。 |
| 🟠-7 | `crack_ivf/partitioning.rs:87` | `vectors.len() / split_threshold` → split_threshold==0 时除零 panic。CrackIvfConfig 公开字段无校验。 |
| 🟠-8 | `store/core.rs:125` | `VectorStore::new(dim)` 无上界检查。persist.rs:156 限制 dim≤65536，但内存构造器不限制 → 巨型分配。 |
| 🟠-9 | `pdx_layout/layout.rs:30` | `dimensions * num_vectors` 无 checked_mul → 溢出 panic/OOB 写。同文件 try_dimension_slice（:108）用了 checked_mul——不一致。 |
| 🟠-10 | `hnsw/types.rs:96` | `tombstoned_nodes` 无界增长——remove 插入，仅 compress_all_neighbors 清除。高频删除无压缩 → 无限泄漏。 |
| 🟠-11 | `graph_vector/graph_vector_helpers.rs:130-135` | `parallel_vector_score` 返回**未排序** top-k（select_nth_unstable_by 不保证前 k 有序）。死代码但真实 bug。 |

---

## 🟡 级（选要）

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `ivf_pq/search.rs:98` | `cluster_radius` 结果赋给 `_radius` 后丢弃——O(list_size) 无用计算 per cluster per query。 |
| 🟡-2 | `hybrid_optimizer/optimizer.rs:33` | `selectivity_cache` 无淘汰——每个不同 filter 指纹永久留存。 |
| 🟡-3 | `self_learning/es_tune.rs:47` | `observations` 无淘汰——每个 config_id 永久留存。 |
| 🟡-4 | `ensemble_bloom/bloom.rs:51` | `positive_set: Vec<Vec<f32>>` 无界增长。 |
| 🟡-5 | `watermark.rs:59-61` | `original_neighbor_pairs`/`query_frequency` 随节点数无限增长。 |
| 🟡-6 | `id_compression/compressor.rs:127` | `get(index)` 越界返回 0——与有效 ID 0 不可区分。静默数据损坏。 |
| 🟡-7 | `graph_gnn_rag/digra.rs:58-64` | insert_count≥阈值后每次 insert 全量 O(N) rebuild → 二次方。 |

---

## ⚪ 级（死代码 — 大面积）

| ID | 子目录 | 说明 |
|---|---|---|
| ⚪-1 | `semantic_cache/` | Tier-2 冻结，从不实例化（executor/learning.rs:10,67 确认） |
| ⚪-2 | `graph_vector/` | 仅测试引用 |
| ⚪-3 | `ensemble_bloom/` | EnsembleLearnedBloomFilter 零生产消费方 |
| ⚪-4 | `litune/` Q-learning | LiTuneOptimizer 从不实例化——仅类型被 gptuner/store/search.rs 消费 |
| ⚪-5 | `turbo_quant/scheduler.rs:75,92,98` | compress_multi_vector/compression_stats/train_multi_vector_compressor `#[allow(dead_code)]` |
| ⚪-6 | `gpu` topk_gpu + sm_gpu | 整文件零生产调用（GPU shader 比 CPU 慢，硬编码回退 CPU） |

**总结**：9 个子目录中仅 3 个完全生产可用（hybrid_optimizer、graph_gnn_rag opt-in、transql+self_learning+litune-类型）。4 个是研究代码从未接入查询路径。

---

## 系统性观察

1. **fsync 盲区第 9 例**（🔴-1）。
2. **NaN/Inf 防御不一致**（🔴-2 + 🟠-6）：turbo_quant 修了，insert/svfusion 未修。同一类危险，修复覆盖不全。
3. **"k=0 不校验"模式**（🟠-1, 🟠-2）：search_tribase 和 pdx pruning 都在 k=0 时 panic。API 契约未校验。
4. **大面积研究代码**：~40% 的 vector 子目录是未接入的研究/实验代码。增加维护负担和误读风险。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 | 🔴-1 | save_store 无 fsync | 低 |
| P0 | 🔴-2 | NaN/Inf 插入不校验 | 极低（1 行 is_finite） |
| P0 | 🔴-3 | ivf_pq query 维度不校验 | 极低（1 行 len==dim） |
| P1 | 🟠-1~9 | k=0 panic / Runtime::new / OOM | 各低 |
| P2 | 🟠-10~11 | 无界增长 / 未排序 | 各低-中 |
| P3 | 🟡 | 死计算/无淘汰 | 低 |
| 清理 | ⚪ | 删 4 个死子目录 | 低 |

---

## 验证门

- [x] 🔴-3 已亲自 Read 核验（search.rs:13-35 + core.rs:253-261）
- [x] DiskANN Cosine→L2 已在报告 21 核验
- [x] persist.rs:97 无 sync_all——grep 确认
- [x] 反证表无空行

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🔴-1 save_store 无 fsync | 🔴 | **已修复** | `persist.rs:97-100` `w.flush()?` 后 `w.get_ref().sync_all()?` |
| 🔴-2 NaN/Inf 不校验 | 🔴 | **已修复** | `store/core.rs:180-183` `if vector.iter().any(|x| !x.is_finite()) { return false; }`；`hnsw/insert.rs:23` 同样守卫 |
| 🔴-3 query 维度不校验 | 🔴 | **已修复** | `ivf_pq/search.rs:95-96` `if query.len() != self.config.dim { return vec![]; }` |

**结论**：本报告全部 3 条已修复。修复提交 `b78f59c7` / `46164344`。
