# executor/graph_rag + storage/graph_rag 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：
> - `src/executor/graph_rag.rs` (269L) — GraphRAG 入口（insert/search/communities/batch_search）
> - `src/storage/graph_rag/` (1461L) — 融合引擎 + 实体抽取 + GNN/DIGRA + 重排序 + 涟漪 + 社区
> 合计约 1730 行

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | GraphRAG 文档插入 → 实体抽取 → 向量化 → 语义涟漪 → RRF 融合 → GNN 三路 → DIGRA 过滤 → 图重排序 → 社区发现 |
| 生产入口 | `execute_graph_rag_insert` / `execute_graph_rag_search` / `execute_graph_rag_communities` / `execute_graph_rag_batch_search` |
| 调用方 | `dispatch.rs` (`GraphRagInsert` / `GraphRagSearch` / `GraphRagCommunities` / `GraphRagBatchSearch`) |
| 对外 API | `GraphRagEngine`（`new` / `with_shared_kg` / `insert_doc` / `search` / `get_communities` / `enable_gnn_rag` / `feedback_search`） |
| 测试 | `graph_rag_extractor_tests.rs` / `rerank_tests.rs` / `community_tests.rs` / `round49_graph_rag_boundary_tests.rs` / `storage_graph_rag_tests.rs` / `tests.rs` |

---

## 1. 架构与调用链验证

### 1.1 执行路径

```
dispatch.rs (DsqpOperation::GraphRag*)
  ├─ graph_rag.rs:23   execute_graph_rag_insert       ← graph_rag_insert
  ├─ graph_rag.rs:84   execute_graph_rag_search       ← graph_rag_search
  ├─ graph_rag.rs:146  execute_graph_rag_communities  ← graph_rag_communities
  └─ graph_rag.rs:180  execute_graph_rag_batch_search ← graph_rag_batch_search

搜索流程 (GraphRagEngine::search):
  1. engine_helpers.rs:18 extract_seed_entities()       → 种子实体
  2. ripple.rs:56     semantic_ripple()                  → 涟漪扩散
  3. engine.rs:191   embed_manager.embed(query)         → 查询向量
  4. engine.rs:193   doc_vectors.search()                → 向量候选
  5. engine_helpers.rs:56 entity_match_search()          → 实体匹配候选
  6. engine.rs:206   bm25::reciprocal_rank_fusion()     → RRF 融合
  7. gnn_search.rs:85 gnn_retrieve_and_fuse()            → GNN 三路融合
  8. gnn_search.rs:165 digra_filter_docs()               → DIGRA 范围过滤
  9. rerank.rs:61    graph_rerank()                      → 图感知重排序
  10. engine_build.rs build_results()                    → 最终响应
```

### 1.2 反证（铁律 3）

- `execute_graph_rag_*` **唯一**生产调用点 = `dispatch.rs`（grep 全仓共 4 处）。
- `GraphRagEngine::with_shared_kg` **唯一**调用点 = `graph_rag.rs:56`（自构造 + `or_insert_with`）。
- `GraphRagEngine::new` **唯一**调用点 = `graph_rag.rs` 注释标注"向后兼容"，生产路径用 `with_shared_kg`。
- `semantic_ripple` **唯一**外部调用点 = `engine_helpers.rs:41` / `engine_helpers.rs:90`。
- `graph_rerank` **唯一**调用点 = `engine.rs:240`。
- `detect_communities` **唯一**外部调用点 = `engine.rs:271`。

**结论**：GraphRAG 全链路接线完整。搜索流程 10 步均为活代码。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| 双图漂移修复 | `graph_rag.rs:46-56` / `manager.rs:54-60` | `shared_arc` 返回 Arc，GraphRagEngine 与 KgManager 共享同一份 KnowledgeGraph |
| poison 恢复 | `engine.rs:265-266` / `engine.rs:269-270` / `engine.rs:275-276` | `unwrap_or_else(|e| e.into_inner())` 三处 communities 锁均处理 poison |
| 批量搜索降级 | `graph_rag.rs:214-251` | `catch_unwind` 包装单个 query，一个 panic 不中断整个 batch |
| GNN 自动启用 | `graph_rag.rs:111-120` | `is_gnn_enabled` 检查，首次 search 自动初始化 GNN-RAG |
| B91 空嵌入边界 | `gnn_search.rs:43-51` | `embeddings.is_empty()` / `dim == 0` 提前返回空检索器 |
| CSR 加速社区发现 | `community.rs:88-121` | `build_adjacency` 走 `kg.neighbor_entities` 而非 `all_triples()` |
| HourglassSketch 热点追踪 | `engine_insert.rs:37` / `ripple.rs:114-118` | `sketch.add_edge` + `sketch.query_degree` 热点加成 |
| D-RAG 可微反馈 | `gnn_search.rs:128-148` | `apply_diff_feedback` 基于排名的均匀分布初始分数（B92 修复） |
| seed_entities fallback | `engine_helpers.rs:29-33` | extractor 无实体时取查询前 3 个 token 作为种子 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟡-1 — `extract_cooccurrence` 与 `extract_patterns` 分词策略不一致

**位置**：`extractor.rs:95-100` / `extractor.rs:127-128`

```rust
// extract_cooccurrence: 非 alphanumeric/_/- 为分隔符
text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')

// extract_patterns: 仅空白为分隔符
let lower = text.to_lowercase();
let words: Vec<&str> = lower.split_whitespace().collect();
```

**问题**：两种策略对同一文本的分词结果不同：
- `"state-of-the-art"` → cooccurrence 拆分为 `["state","of","the","art"]`，patterns 视为 `["state-of-the-art"]`
- `"hello_world"` → cooccurrence 视为 `["hello_world"]`，patterns 视为 `["hello_world"]`（一致）
- `"C++_programming"` → cooccurrence 拆分为 `["C","programming"]`，patterns 视为 `["c++_programming"]`

**影响**：同一文档中，`extract_cooccurrence` 可能抽取 `(hello, co_occurs_with, world)`，而 `extract_patterns` 可能抽取 `(hello_world, is, ...)` — 实体粒度不一致。对于后续 GraphRAG 检索，这会导致实体匹配不稳定（取决于用户查询恰好命中哪种粒度）。

**修复建议**：统一分词策略（优先 `extract_cooccurrence` 的细粒度），或在 `extract` 入口处 tokenize 一次复用。

---

### 🟡-2 — `digra_filter_docs` 使用 `Vec<u64>` 做 `contains` 查找，O(N) 复杂度

**位置**：`engine.rs:226-235` / `gnn_search.rs:170-189`

```rust
let valid_docs = gnn_search::digra_filter_docs(digra, &self.entity_doc_map, 2.0, f64::MAX);
fused
    .into_iter()
    .filter(|(id, _)| valid_docs.contains(id))  // ← Vec::contains = O(N)
    .collect()
```

**问题**：`digra_filter_docs` 返回 `Vec<u64>`，`Vec::contains` 为 O(N)。`fused` 经 RRF + GNN 融合后可能含数百到数千文档，对每个文档做 O(N) `contains`，整体 O(N*M)。

**影响**：搜索延迟随候选集和 DIGRA 过滤结果线性增长。在 `top_k=10000` 时，`fused` 可能含数千条目，`valid_docs` 也可能数千，乘积可达百万级操作。

**修复建议**：`digra_filter_docs` 返回 `HashSet<u64>` 或 `Box<[u64]>`（调用方 `sort + dedup + binary_search`）。

---

### 🟡-3 — `insert_triples_to_kg` 实体去重使用 `Vec::contains`，O(M^2) 复杂度

**位置**：`engine_insert.rs:28-46`

```rust
let mut entities: Vec<String> = Vec::new();
for triple in triples {
    ...
    if !entities.contains(&triple.subject) { entities.push(triple.subject.clone()); }
    if !entities.contains(&triple.object) { entities.push(triple.object.clone()); }
}
```

**问题**：`Vec::contains` 为 O(N)，对 M 个三元组做 2M 次检查，总复杂度 O(M^2)。虽然 extractor 已去重三元组，但同一实体可能出现在数十到数百条三元组中（如中心实体）。

**影响**：长文档（数千 token）经 `extract_cooccurrence` 可能生成数千条三元组，`insert_triples_to_kg` 的实体去重阶段成为热点。

**修复建议**：改用 `HashSet<String>` 或 `HashMap<String, usize>` 收集实体，最后 `.into_keys().collect()`。

---

### 🟡-4 — `graph_rag_engines` 写锁持有整个 `search()` 生命周期

**位置**：`graph_rag.rs:98-142` / `graph_rag.rs:198-267`

```rust
let mut engines = self.graph_rag_engines().write()?;
let engine = engines.get_mut(&req.table)?;
let results = engine.search(query, top_k)?;  // ← 写锁全程持有
```

**问题**：`search()` 内部执行向量搜索 + GNN 推理 + 图重排序 + 社区发现（惰性），可能耗时数百毫秒。`graph_rag_engines` 写锁在此期间阻塞其他 `graph_rag_search` / `graph_rag_insert` / `graph_rag_batch_search` 请求（即使它们操作不同表）。

**影响**：并发场景下，单表慢查询可导致全库 GraphRAG 操作排队。与 `kg_graphs()` 的 `Arc<RwLock>` 可并发读相比，`graph_rag_engines` 的粒度较粗。

**修复建议**：
- 将 `graph_rag_engines` 拆分为 `DashMap<String, GraphRagEngine>` 或 `RwLock<HashMap<...>>` + 按表 sharding。
- 或将 `search()` 拆分为 `engine` 借用阶段（短持有）和 执行阶段（无锁），但 `engine.search()` 内部仍需 `&mut self`（因为 `communities_cache` 惰性更新 + `doc_entity_map` 只读访问）。

---

### 🟡-5 — `entity_hash` 在 `engine.rs` 和 `gnn_search.rs` 中重复实现

**位置**：`engine.rs:291-298` / `gnn_search.rs:21-28`

```rust
// engine.rs
pub(crate) fn entity_hash(entity: &str) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &byte in entity.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01B3);
    }
    hash | (1u64 << 63)
}

// gnn_search.rs — 完全相同的实现
fn entity_hash(entity: &str) -> u64 { ... }
```

**问题**：维护两份相同实现，若将来修改算法（如更换 hash seed 或去掉 `| (1 << 63)`），极可能只改一处导致 `entity_hash("X")` 在 `engine` 和 `gnn_search` 中返回不同值，DIGRA / GNN 检索不到对应文档。

**影响**：代码维护风险，当前无功能影响（实现完全一致）。

**修复建议**：提取到 `graph_rag::entity_hash` 公共函数，两处统一引用。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| `graph_rag_extractor_tests.rs` | ~15 | EntityExtractor::extract / extract_cooccurrence / extract_patterns / extract_batch | **不覆盖** 中英文混合 / 标点边界 / `extract_cooccurrence` 与 `extract_patterns` 分词一致性（🟡-1） |
| `rerank_tests.rs` | ~8 | graph_rerank / has_path / RerankConfig | 覆盖路径验证 / 社区匹配 / 连接度，不覆盖 NaN 排序 / 空 query_entities |
| `community_tests.rs` | ~6 | detect_communities / build_adjacency / optimize_round | 覆盖空图 / 单社区 / 多社区，不扩展到 `build_adjacency` 的大图性能 |
| `round49_graph_rag_boundary_tests.rs` | ~10 | 空文档 / 超长文档 / 空实体 / 社区缓存并发 | 覆盖 B34  poison 恢复，不覆盖 GNN 启用边界 |
| `storage_graph_rag_tests.rs` | ~5 | GraphRagEngine::new / insert_doc / search 基础路径 | 覆盖 happy path，不覆盖 DIGRA 过滤 / GNN 融合 / batch_search panic 降级 |

**缺口说明**：
- 🟡-1（分词不一致）无回归测试。
- 🟡-2（`digra_filter_docs` O(N)）无性能测试。
- 🟡-4（写锁粒度）无并发压力测试。
- `insert_triples_to_kg` 实体去重正确性无边界测试（如 10000 条三元组含 500 个中心实体）。

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 0 | 无内存安全 / 崩溃 / 数据丢失级缺陷 |
| 🟠 P1 | 0 | 无安全绕过 / 事务一致性破坏 |
| 🟡 P2 | 5 | 分词一致性 (1)、性能 (2)、并发粒度 (1)、维护风险 (1) |
| ⚪ P3 | 0 | 无 |

**整体评价**：GraphRAG 架构完整，10 步搜索流程 + GNN/DIGRA 增强 + 社区发现 + 涟漪扩散均已接线。主要风险集中在实体抽取策略不一致（🟡-1）导致检索粒度不稳定，以及两个 O(N/M) 性能热点（🟡-2/🟡-3）。写锁粒度（🟡-4）在低并发场景下不影响正确性，但限制水平扩展。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/graph_rag.rs` | 269 | 已读 |
| `src/storage/graph_rag/mod.rs` | 43 | 已读 |
| `src/storage/graph_rag/engine.rs` | 301 | 已读 |
| `src/storage/graph_rag/engine_insert.rs` | 73 | 已读 |
| `src/storage/graph_rag/engine_helpers.rs` | 102 | 已读 |
| `src/storage/graph_rag/extractor.rs` | 161 | 已读 |
| `src/storage/graph_rag/gnn_search.rs` | 190 | 已读 |
| `src/storage/graph_rag/rerank.rs` | 182 | 已读 |
| `src/storage/graph_rag/ripple.rs` | 160 | 已读 |
| `src/storage/graph_rag/community.rs` | 269 | 已读 |
| `src/storage/graph_rag/engine_build.rs` | ~80 | 已 grep（build_results 调用方） |
| `src/executor/dispatch.rs` | :331-336 + graph_rag ops | 已 grep（生产接线） |
| 合计 | ~1730 | — |
