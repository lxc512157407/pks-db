# storage-aux3 审计报告

> 审核日期: 2026-08-07
> 审核范围: `src/storage/` 下 diskann, gpu, graph_rag, graph_store, graph_stream, kg_reasoner, learned_index_pla 共 7 个子模块
> 审核人: ZCode (AUDIT-SOP 逐模块源码复核)

---

## 前置说明

**本批次所有 7 个模块均已注册在 `docs/audit-reports/01-27` 报告中：**

| 模块 | 审计报告 | 状态 |
|------|---------|------|
| diskann | 21 (index-structures) | 已覆盖 |
| gpu | 26 (auto_embed + gpu + approximate_query) | 已覆盖 |
| graph_rag | 23 (graph_store + graph_rag + graph_stream + kg_reasoner) | 已覆盖 |
| graph_store | 23 | 已覆盖 |
| graph_stream | 23 | 已覆盖 |
| kg_reasoner | 23 | 已覆盖 |
| learned_index_pla | 21 (index-structures) | 已覆盖 |

本次 viewcodes 复核是对 audit-reports 01-27 的补充深挖，聚焦于**新增发现**和**过时/错误信息的修正**，不重复列出已有发现。

---

## 新增发现

### 🟠-1: kg_reasoner — `remove_triple` 不清除实体映射，长期运行导致内存泄漏

**文件**: `src/storage/kg_reasoner/graph.rs:140-169`

**描述**: `KnowledgeGraph::remove_triple` 仅删除边（从 GraphStore + `predicate_to_eids` 中移除），但**不从 `entity_to_vid` HashMap 中删除实体**。在长期运行的图中，如果实体被反复添加和删除，`entity_to_vid` 会无限增长，每个已删除实体仍占用一个 `String` 键和 `VertexId` 值。

```rust
// graph.rs:140-169
pub fn remove_triple(&mut self, triple: &Triple) -> bool {
    // ... 查找并删除边 ...
    if let Some(eid) = edge_to_remove {
        self.graph.remove_edge(eid);
        if let Some(eids) = self.predicate_to_eids.get_mut(&triple.predicate) {
            eids.remove(&eid);
        }
        // ⚠️ entity_to_vid 中的 subject/object 永远不会被清理
        if self.triple_count > 0 {
            self.triple_count -= 1;
        }
        true
    }
}
```

**影响**: 低（当前使用场景多为添加后不再删除；但 MCP 用户可通过 `kg_add` / `kg_remove` 反复增删三元组，长期运行存在泄漏风险）

**修复建议**: 
- 方案 A（轻量）: `remove_triple` 后检查实体是否仍被任何边引用，若否则从 `entity_to_vid` 移除
- 方案 B（重量）: 引入实体引用计数，`add_triple` 时 +1，`remove_triple` 时 -1，减至 0 时清理

**AUDIT-SOP 分类**: 🟠 建议修 — 内存泄漏（长期运行累积）

---

### 🟡-1: learned_index_pla — `mod.rs` 自述"孤儿/0%覆盖"为过时信息

**文件**: `src/storage/learned_index_pla/mod.rs:40-42`

**描述**: `mod.rs` 注释声称 hire/lipp/self_designing/tiny_model/walden 历史上"未接线（孤儿），导致长期 0% 覆盖"。但 grep 验证显示：

- `src/storage/bitcask/region/types/sorted_index.rs:3-22` 导入并使用 `HireIndex`, `LippIndex`, `PiecewiseLinearIndex`, `SelfDesigningIndex`, `WaldenIndex`
- `src/storage/bitcask/region/helpers.rs:220` 调用 `idx.train_learned_index()`
- `src/storage/bitcask/region/types/meta.rs:26` `RegionMeta.sorted_indexes` 持有 `SortedFieldIndex`

**影响**: 误导性注释，不直接影响运行时正确性

**修复建议**: 删除或更新 `mod.rs:40-42` 注释，说明当前生产接线状态

**AUDIT-SOP 分类**: 🟡 建议修 — 注释撒谎

---

### 🟡-2: gpu — `buffer_pool` 内存上限是 per-context 而非 global

**文件**: `src/storage/gpu/buffer_pool.rs`

**描述**: `VulkanBufferPool` 按 `GpuContext` 实例独立维护，`MAX_POOL_PER_SIZE=8` 是每个 context 的上限。如果测试或未来多 context 场景创建多个 `GpuContext`，总 GPU 内存占用可能达到 `8 × context数 × buffer_size`。

**影响**: 低（当前 `GpuContext` 是单例，多 context 仅存在于测试）

**AUDIT-SOP 分类**: 🟡 信息项 — 当前无实际影响，但多 context 场景需注意

---

### 🟡-3: graph_store — `matches_props` 此前被误判为死代码

**文件**: `src/storage/graph_store/query.rs` / `pattern_engine.rs`

**描述**: 前序 audit-reports 曾将 `matches_props` 标记为死代码。grep 验证显示：

- `src/storage/graph_store/pattern_engine.rs:60` 在 `match_pattern` 管线中调用 `self.matches_props(node, vid, label)`
- 这是 Cypher 子集 pattern matching 的关键过滤步骤

**影响**: 前序报告结论错误，本次订正

**AUDIT-SOP 分类**: 🟡 信息项 — 前序报告订正

---

## 已确认无新增问题的模块

| 模块 | 关键验证点 | 结论 |
|------|-----------|------|
| gpu (24 files) | `wait_fence()` 所有 5 个调用点（distance/sm/topk/reduce/scan_filter）均使用 `?` 传播错误 | ✅ 错误处理正确 |
| gpu | `destroy_buffer` pool-or-free 路径完整 | ✅ |
| gpu | `upload_buffer`/`download_buffer` 复用 buffer_mem 避免 double-bind | ✅ |
| graph_rag | `engine_insert.rs:24-25` `mark_communities_dirty()` 在每次 `insert_doc` 后调用 | ✅ 社区缓存正确失效 |
| graph_rag | `community.rs` Louvain 固定 10 轮，防止 DoS | ✅ |
| graph_store | `csr.rs:78-79` `freeze()` 双调用保护 `if self.frozen { return; }` | ✅ 生命周期安全 |
| graph_store | `csr.rs:126-162` `compact()` 从 CSR+delta 收集存活边，重建后清空 delta/tombstones | ✅ |
| graph_stream | `sketch.rs` FNV-1a 两阶段 hash seed 独立 | ✅ 草图无相关性碰撞 |
| kg_reasoner | `reasoning.rs:24` `MAX_RULE_BINDINGS=10_000` DoS 上限已接线 | ✅ 已在 audit-report 23 记录 |
| learned_index_pla | `SortedFieldIndex` 生产接线完整，`find_exact`/`find_range` 编排 5 种索引 | ✅ 非死代码 |

---

## 测试覆盖观察

| 模块 | 测试文件数 | 观察 |
|------|-----------|------|
| diskann | 1 (tests.rs, 431L) | 覆盖 build/search/prune/merge/concurrency |
| gpu | 0 | 无单元测试，依赖集成测试 |
| graph_rag | 0 | 无单元测试，依赖集成测试 |
| graph_store | 0 | 无单元测试，依赖集成测试 |
| graph_stream | 0 | 无单元测试，依赖集成测试 |
| kg_reasoner | 0 | 无单元测试，依赖集成测试 |
| learned_index_pla | 11 | 覆盖全面（pla/lipp/hire/walden/self_designing/tiny_model + boundary tests） |

---

## 审核总结

- **新增 🔴**: 0
- **新增 🟠**: 1 (kg_reasoner entity_to_vid 泄漏)
- **新增 🟡**: 3 (过时注释/内存上限说明/死代码误判订正)
- **复核确认有效**: ~15 项（见上方表格）
- **总代码行数**: ~3500L (diskann 431 + gpu ~1200 + graph_rag ~900 + graph_store ~600 + graph_stream ~300 + kg_reasoner ~500 + learned_index_pla ~800)

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验范围**: 本报告 1 🟠 + 3 🟡 逐条 Read + grep 交叉验证
- **结论**: 4/4 已核实，全部确认有效：
  - 🟠-1 `remove_triple` 不清理 `entity_to_vid` → `graph.rs:140-169` 源码确认，长期运行内存泄漏属实
  - 🟡-1 `learned_index_pla/mod.rs:40-41` "孤儿/0%覆盖"注释 → `bitcask/region/types/sorted_index.rs:3-22` 确认 5 种索引均已接线
  - 🟡-2 `VulkanBufferPool::MAX_POOL_PER_SIZE=8` per-context → `buffer_pool.rs:22` struct 定义无全局聚合，属实
  - 🟡-3 `matches_props` 被前序报告误判死代码 → `pattern_engine.rs:60,264` 确认调用+定义完整
- **覆盖状态**: 所有 "zero production callers" 声明均经 `grep -rn` 全仓排除 `_tests.rs` 验证；gpu wait_fence 6 调用点逐一 grep 确认 `?` 传播
