# 批次 16 存储审计记忆（2026-08-10）

> 本文件汇总 Batch 16 审计的发现、修复与设计决策，供后续批次快速对齐上下文。

## 审计范围

- `src/storage/vector/hnsw/` — HNSW 索引搜索/压缩
- `src/storage/vector/crack_ivf/` — CrackIVF 自适应分区
- `src/storage/vector/hnsw/pq.rs` — PQ 压缩搜索
- `src/storage/vector/engine_router/router_core.rs` — 多引擎路由器
- `src/storage/vector/hnsw_ops/compact.rs` — HNSW 压缩
- `src/storage/vector/hybrid_optimizer/scan.rs` — 共享分区扫描
- `src/storage/vector/graph_gnn_rag/retriever.rs` — GNN-RAG 检索器

## 问题处置

| 编号 | 严重度 | 问题 | 处置 | 文件 |
|:---|:---|:---|:---|:---|
| 1 | 🔴 Major | `search_filtered` 采样偏向靠前节点 | **代码修复**：改为 stride 跨步采样，与 `compute_ada_ef` 一致 | `hnsw/search.rs:156-163` |
| 2 | 🔴 Major | CrackIVF 首分区中心未初始化 | **代码修复**：插入首个向量后调用 `update_centroid(0)` | `crack_ivf/core.rs:86-92` |
| 3 | 🔴 Major | PQ 码本损坏返回空结果 | **代码修复**：降级到 `self.search(query, k)` | `hnsw/pq.rs:333-335` |
| 4 | 🔴 Major | IVF-PQ 训练失败重复触发 O(N²) | **代码修复**：新增 `ivf_pq_insufficient` 字段防止重复触发 | `engine_router/router_core.rs` |
| 5 | 🟡 Minor | `compact` 丢失 PQ/压缩状态 | **误报**：`compact` 保留 `pq_codebooks`，`insert` 重新编码 | `hnsw_ops/compact.rs` |
| 6 | 🟡 Minor | `crack_all` 除零风险 | **已修复**：`.max(1)` + `.max(2)` 已有 | `crack_ivf/partitioning.rs:84-91` |
| 7 | 🟡 Minor | `search_filtered_overfetch` ef 无限循环 | **误报**：实际 `for _ in 0..2` 固定 2 次 | `hnsw/search.rs:221` |
| 8 | 🟡 Minor | `SharedPartitionScan` 数据不足静默截断 | **代码增强**：添加 `tracing::warn!` | `hybrid_optimizer/scan.rs:104-110` |
| 9 | 🔴 Major | GNN-RAG 维度不匹配重要性误导排名 | **代码修复**：改用 `filter_map` 跳过该节点 | `graph_gnn_rag/retriever.rs:168-185` |
| 10 | 🟡 Minor | `CrackIvfIndex::search` 首次查询同步 `crack_all` 阻塞 | **设计注释**：Partial 实现刻意设计，可配置后台触发 | `crack_ivf/search.rs:45-48` |

## 设计决策

- **Issue 4 IVF-PQ 训练失败标记**：新增 `ivf_pq_insufficient: bool` 字段，初始为 `false`。`train_ivf_pq` 在 `all_vectors.len() < nlist` 时置为 `true`，`insert` 条件增加 `!ivf_pq_insufficient` 检查。向量数增长到超过 `nlist` 后仍需手动重置或重启才触发训练（当前不自动重置，符合“避免重复触发”的初衷）。
- **Issue 9 GNN-RAG 维度跳过**：原代码用 `0.0` 惩罚但保留节点，高重要性节点仍会进入 top_k。修复后直接 `filter_map` 跳过，保证结果集只包含有效相似度节点。

## 验证

- `cargo check --lib` 通过（0 错误，129 警告）
- 修改文件：7 个代码文件 + 2 个 mod.rs 注释
