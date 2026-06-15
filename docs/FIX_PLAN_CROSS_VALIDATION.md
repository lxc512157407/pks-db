# 交叉验证修复方案

> **生成日期**: 2026-06-15
> **验证方法**: 逐行源码阅读 + executor 调用链追踪
> **关联文档**: [PROJECT_STATUS.md](./PROJECT_STATUS.md), [AUDIT_REPORT2.md](./AUDIT_REPORT2.md)

---

## 问题总览

| # | 问题 | 严重度 | 类型 |
|---|------|--------|------|
| F1 | GustAnnScheduler 虚假接入 | 高 | 死代码冒充已接入 |
| F2 | SmartCache/VCache 虚假接入 | 高 | 方法存在但主链路不调用 |
| F3 | HybridOptimizerStats 未暴露 | 中 | 方法存在但 executor 不调用 |
| F4 | GNN-RAG 三件套永远 None | 高 | enable 开关无人调用 |
| F5 | id_compression 半接入 | 中 | insert 写入 search 不读 |
| F6 | 铁律二：12+ 核心文件超 300 行 | 中 | 文件拆分未完成 |
| F7 | 铁律三：search() 函数 207 行 | 中 | 函数拆分未完成 |
| F8 | 文档 warning 数量错误 | 低 | 4→2 |

---

## F1: GustAnnScheduler 虚假接入

### 现状

- [search.rs:252-254](file:///F:/datachain/pks-db/src/storage/vector/store/search.rs#L252-L254) 注释明确写 "不做假分区调度"
- `batch_search()` 第 275 行直接调 `router.batch_search(queries, k)`，gust_scheduler 不参与
- 编译器 warning: `method schedule is never used`
- `gustann_stats()` 方法（第 312 行）存在但 executor 从不调用

### 修复方案：删除虚假接入标记，改为文档诚实标注

**方案 A（推荐）— 诚实降级**：
1. [PROJECT_STATUS.md](file:///F:/datachain/pks-db/docs/PROJECT_STATUS.md) 第 433 行：将 GustANN 从 "✅ 本次 Code Review 已接入" 移到 "⚠️ 仍待接入"
2. [scheduler.rs](file:///F:/datachain/pks-db/src/storage/vector/turbo_quant/scheduler.rs) 添加 `#![allow(dead_code)]` 或删除 `schedule()` 方法
3. 删除 [search.rs:311-314](file:///F:/datachain/pks-db/src/storage/vector/store/search.rs#L311-L314) 的 `gustann_stats()` 方法（无人调用）

**方案 B — 真实接入（工作量大）**：
在 `batch_search()` 中加入分区调度逻辑：
```rust
// search.rs batch_search() 内，router.batch_search 调用前：
let partition = self.gust_scheduler.schedule();  // 选最空闲分区
// 但 router 当前无 per-partition 执行路径，需重构 router 层
```
**不推荐**：router 层需大改，嵌入式场景单 SSD 无多分区收益。

### 修复文件

| 文件 | 改动 |
|------|------|
| `docs/PROJECT_STATUS.md` | GustANN 从已接入→仍待接入 |
| `src/storage/vector/store/search.rs` | 删除 gustann_stats() 或加 `#[allow(dead_code)]` |
| `src/storage/vector/store/core.rs:40` | gust_scheduler 字段加 `#[allow(dead_code)]` 注释说明未接入原因 |

---

## F2: SmartCache / VCache 虚假接入

### 现状

- [search.rs:483](file:///F:/datachain/pks-db/src/storage/vector/store/search.rs#L483) `search_cached()` 方法完整实现 SmartCache + VCache 逻辑
- [search.rs:524](file:///F:/datachain/pks-db/src/storage/vector/store/search.rs#L524) `feedback_cache()` 方法完整
- **executor 层从不调用这两个方法**：grep `search_cached` / `feedback_cache` 在 `src/executor/` 下零命中
- 主链路 `execute_vector_search` 调的是 `store.search()`，不走缓存

### 修复方案：在 executor 向量搜索中接入缓存

**改动点 1**: [search_ops.rs:210](file:///F:/datachain/pks-db/src/executor/vector_ops/search_ops.rs#L210)

无过滤条件的默认搜索路径，将 `store.search(query, k)` 替换为 `store.search_cached(query, k)`：

```rust
// search_ops.rs 第 210 行附近
// 修改前：
store.search(query, k)

// 修改后：
store.search_cached(query, k)
```

**改动点 2**: 在 search_ops.rs 搜索完成后加入 VCache 反馈（利用已有 TransQL recall 计算）：

```rust
// search_ops.rs 第 228 行附近，transql.feedback_params 后追加：
// VCache 阈值反馈：recall > 0.8 表示结果质量好，降低阈值（更宽松）
let _ = store.feedback_cache(recall > 0.8);
```

**注意**：`search_cached()` 内部已调 `search()`，需避免双重反馈。`search_cached` 第 496 行调 `self.search(query, k)` 会触发 SelfLearning 反馈，这是可接受的（缓存命中时跳过搜索，不触发反馈）。

### 修复文件

| 文件 | 改动 |
|------|------|
| `src/executor/vector_ops/search_ops.rs` | 默认路径 search→search_cached + 添加 feedback_cache |

---

## F3: HybridOptimizerStats 未暴露

### 现状

- [meta.rs:124](file:///F:/datachain/pks-db/src/storage/vector/store/meta.rs#L124) `optimizer_stats()` 方法存在
- executor 从不调用
- 文档声称 "已接入 vector/store/meta.rs"

### 修复方案

这是统计 API，非核心搜索路径。两种选择：

**方案 A（推荐）— 诚实降级**：文档中从"已接入"改为"方法已实现，executor 层未暴露统计 DSQP 操作"。

**方案 B — 添加 DSQP 操作**：在 executor 添加 `VectorStats` 操作返回 optimizer_stats。工作量小但需改 protocol/operation.rs。

### 修复文件

| 文件 | 改动 |
|------|------|
| `docs/PROJECT_STATUS.md` | HybridOptimizerStats 标注改为"方法级接入，DSQP 操作未暴露" |

---

## F4: GNN-RAG 三件套永远 None

### 现状

- [engine.rs:96](file:///F:/datachain/pks-db/src/storage/graph_rag/engine.rs#L96) `enable_gnn_rag()` 方法完整
- [engine.rs:59-63](file:///F:/datachain/pks-db/src/storage/graph_rag/engine.rs#L59-L63) `gnn_retriever`/`diff_retriever`/`digra_index` 初始化为 None
- **executor 从不调用 `enable_gnn_rag()`**：grep 在 `src/executor/` 下零命中
- [engine.rs:218](file:///F:/datachain/pks-db/src/storage/graph_rag/engine.rs#L218) `if let Some(ref gnn)` 永远走 else 分支
- executor [graph_rag.rs:105](file:///F:/datachain/pks-db/src/executor/graph_rag.rs#L105) 调的 `feedback_search` 因 diff_retriever 为 None 是空操作

### 修复方案：在 GraphRAG 搜索中自动启用 GNN

**改动点**: [graph_rag.rs](file:///F:/datachain/pks-db/src/executor/graph_rag.rs) `execute_graph_rag_search()` 中，首次搜索前自动启用 GNN：

```rust
// graph_rag.rs execute_graph_rag_search()，engine.search(query, top_k) 之前：
// 首次搜索时自动启用 GNN-RAG（延迟初始化，避免 insert 时开销）
let needs_gnn_init = engine.gnn_retriever.is_none();  // 需暴露字段或加 is_gnn_enabled()
if needs_gnn_init && engine.entity_count() > 0 {
    engine.enable_gnn_rag(2);  // 默认 2 层 GNN
}
```

需在 GraphRagEngine 添加可见性方法：
```rust
// engine.rs 添加
pub fn is_gnn_enabled(&self) -> bool {
    self.gnn_retriever.is_some()
}
pub fn entity_count(&self) -> usize {
    self.kg.entities().len()
}
```

**替代方案**：在 `execute_graph_rag_insert()` 中，当实体数达到阈值（如 ≥5）时自动调 `enable_gnn_rag`。

### 修复文件

| 文件 | 改动 |
|------|------|
| `src/executor/graph_rag.rs` | search/insert 前自动调 enable_gnn_rag |
| `src/storage/graph_rag/engine.rs` | 添加 is_gnn_enabled() / entity_count() 公开方法 |

---

## F5: id_compression 半接入

### 现状

- **insert 端已接入**：[insert.rs:139,185](file:///F:/datachain/pks-db/src/storage/vector/hnsw/insert.rs#L139) 调用 `CompressedNeighborList::compress_neighbors()`
- [types.rs:74](file:///F:/datachain/pks-db/src/storage/vector/hnsw/types.rs#L74) HnswIndex 有 `compressed_neighbors` 字段
- **search 端未接入**：[search.rs](file:///F:/datachain/pks-db/src/storage/vector/hnsw/search.rs) 零引用压缩类型，搜索时读的是原始 Vec 邻居列表
- 文档标注"⚠️ 仍待接入"方向正确，但遗漏 insert 端已接入

### 修复方案

**方案 A（推荐）— 诚实更新文档**：
文档改为 "insert 端已接入压缩写入，search 端未接入解压读取（压缩数据写入但搜索不消费）"

**方案 B — search 端接入（工作量大）**：
需改造 search.rs 的邻居遍历逻辑，从 `CompressedNeighborList` 解压读取。涉及 `search_layer_from` 等核心热路径，风险高。

### 修复文件

| 文件 | 改动 |
|------|------|
| `docs/PROJECT_STATUS.md` | id_compression 标注更新为"insert 已接入，search 端待接入" |

---

## F6: 铁律二 — 核心文件超 300 行

### 超标文件列表（排除测试/bench）

| 行数 | 文件 | 拆分建议 |
|------|------|----------|
| 500 | [store/search.rs](file:///F:/datachain/pks-db/src/storage/vector/store/search.rs) | 拆出 `search_cached.rs`（SmartCache/VCache，~70行）+ `search_radius.rs`（范围搜索，~40行）+ `bruteforce.rs`（暴力搜索，~25行） |
| 395 | [graph_rag/engine.rs](file:///F:/datachain/pks-db/src/storage/graph_rag/engine.rs) | 拆出 `engine_insert.rs`（insert_doc + 三元组/向量化，~60行）+ `engine_build.rs`（build_results + entity_community_map，~50行） |
| 373 | [graph_vector.rs](file:///F:/datachain/pks-db/src/storage/vector/graph_vector.rs) | 拆出 `graph_vector_search.rs`（搜索逻辑）+ `graph_vector_index.rs`（索引构建） |
| 359 | [self_learning/core.rs](file:///F:/datachain/pks-db/src/storage/vector/self_learning/core.rs) | 拆出 `feedback.rs`（feedback_query 逻辑） |
| 344 | [bitcask/engine/mod.rs](file:///F:/datachain/pks-db/src/storage/bitcask/engine/mod.rs) | 拆出 `engine_meta.rs`（元数据/统计方法） |
| 329 | [vector_ops/search_ops.rs](file:///F:/datachain/pks-db/src/executor/vector_ops/search_ops.rs) | 拆出 `search_helpers.rs`（build_search_results 等辅助函数，~100行已独立） |
| 325 | [observer.rs](file:///F:/datachain/pks-db/src/storage/observer.rs) | 拆出 `observer_dispatch.rs`（事件分发逻辑） |
| 317 | [transql/inference.rs](file:///F:/datachain/pks-db/src/storage/vector/transql/inference.rs) | 拆出 `inference_model.rs`（模型权重/前向计算） |
| 314 | [store/core.rs](file:///F:/datachain/pks-db/src/storage/vector/store/core.rs) | 拆出 `store_runtime.rs`（A1 运行时负载追踪，~50行） |
| 314 | [executor/select.rs](file:///F:/datachain/pks-db/src/executor/select.rs) | 拆出 `select_project.rs`（投影/分页逻辑） |
| 309 | [executor/dispatch.rs](file:///F:/datachain/pks-db/src/executor/dispatch.rs) | 拆出 `dispatch_vector.rs`（向量操作路由，~40行） |
| 309 | [executor/agent_memory.rs](file:///F:/datachain/pks-db/src/executor/agent_memory.rs) | 拆出 `memory_ops.rs`（CRUD 操作） |

### 修复优先级

**P0（先拆 search.rs，500 行最大）**：
1. 将 `search_cached()` + `feedback_cache()`（第 483-530 行）拆到 `store/search_cached.rs`
2. 将 `search_radius()` + `search_pdx_approx()` + `pdx_stats()` + `find_near_duplicate()` 拆到 `store/search_extended.rs`
3. 将 `search_bruteforce()` + `pq_approx_distance()` 拆到 `store/search_misc.rs`

---

## F7: 铁律三 — search() 函数 207 行

### 现状

[search.rs:31-238](file:///F:/datachain/pks-db/src/storage/vector/store/search.rs#L31-L238) `VectorStore::search()` 方法 207 行。

### 修复方案：提取辅助函数

```rust
// 将 search() 拆为：
pub fn search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
    let ef_search = self.compute_search_params(query, k);  // 提取参数计算
    let raw_results = self.execute_search(query, k, ef_search);  // 提取搜索执行
    self.post_search_feedback(query, k, &raw_results);  // 提取反馈逻辑
    raw_results.into_iter().map(|(id, score)| SearchResult { id, score }).collect()
}

fn compute_search_params(&mut self, query: &[f32], k: usize) -> Option<usize> {
    // SelfLearning + GPTuner 参数计算（原第 32-97 行）
}

fn execute_search(&mut self, query: &[f32], k: usize, ef_search: Option<usize>) -> Vec<(u64, f32)> {
    // Bloom Filter + PDX + TurboQuant + Router 搜索（原第 99-171 行）
}

fn post_search_feedback(&mut self, query: &[f32], k: usize, results: &[(u64, f32)]) {
    // SelfLearning + GPTuner 反馈（原第 190-232 行）
}
```

### 修复文件

| 文件 | 改动 |
|------|------|
| `src/storage/vector/store/search.rs` | search() 拆为 3 个私有方法 |

---

## F8: 文档 warning 数量

### 修复

[PROJECT_STATUS.md](file:///F:/datachain/pks-db/docs/PROJECT_STATUS.md) 第 15 行："4 个 warnings" → "**2 个 warnings**"

---

## 修复执行顺序

| 阶段 | 任务 | 涉及文件 |
|------|------|----------|
| **1. 文档诚实化** | 修正 GustANN/SmartCache/VCache/GNN-RAG/HybridOptimizerStats 的接入标记 | `PROJECT_STATUS.md` |
| **2. 真实接入 SmartCache** | search_ops.rs 默认路径改用 search_cached | `search_ops.rs` |
| **3. 真实接入 GNN-RAG** | graph_rag.rs 自动调 enable_gnn_rag | `graph_rag.rs`, `engine.rs` |
| **4. 文件拆分 P0** | search.rs 500→3 文件 | `store/search*.rs` |
| **5. 函数拆分** | search() 207→3 方法 | `store/search.rs` |
| **6. 文件拆分 P1** | 其余 11 个超标文件 | 各文件 |

---

## 验证标准

每个修复完成后必须通过：

1. `cargo check --lib` 零错误
2. `cargo test --lib` 全部通过
3. grep 确认 executor 层有真实调用（非仅方法存在）
4. 文件行数 ≤ 300（核心业务文件）
5. 函数行数 ≤ 200（核心业务函数）
