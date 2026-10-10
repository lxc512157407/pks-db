# viewcodes: executor/select_gsi + select_postprocess + vector_search + hybrid_search

审核时间: 2026-08-07
审核范围:
- `src/executor/select_gsi.rs` (70L) — GSI 记录构建 + 维护
- `src/executor/select_postprocess.rs` (146L) — 排序 / 投影 / 安全过滤
- `src/executor/vector_search.rs` (125L) — 范围搜索 + 近重复检测
- `src/executor/hybrid_search.rs` (69L) — RRF 融合核心算法

---

## select_gsi.rs — GSI 记录构建与维护

### 调用链验证（grep 全仓）

| 符号 | 生产调用点 |
|------|-----------|
| `gsi_update` | `insert.rs:135`(INSERT 行后) / `update.rs:176`(UPDATE 行后) / `select_gsi.rs:66`(自调用, ensure) |
| `gsi_remove` | `delete.rs:102`(DELETE 行) / `insert.rs:232`(UPSERT 旧行) |
| `ensure_global_secondary_index` | `select.rs:66`(SELECT 有 filters 时) |
| `build_gsi_records` | 仅 `select_gsi.rs:49`(gsi_update 内部) |
| `gsi_record_ptr` | `select_gsi.rs:39`(build_gsi_records) / `select_gsi.rs:57`(gsi_remove) |

结论: 4 个函数全部在生产路径中调用，无死代码。

### 🟡-1 ensure_global_secondary_index 跨表初始化短路

**位置**: `select_gsi.rs:61-69`

```rust
pub(super) fn ensure_global_secondary_index(&self, table: &str) -> PksResult<()> {
    if self.gsi.read().total_entries() > 0 {  // ← 全局计数，不区分表
        return Ok(());
    }
    for row in self.storage.scan(table)? {
        self.gsi_update(&row);
    }
    Ok(())
}
```

**问题**: `GlobalSecondaryIndex` 已实现 `is_table_initialized` / `mark_table_initialized`（`global.rs:35-42`），
但 `ensure_global_secondary_index` 不使用。它检查 `total_entries() > 0`（全库 GSI 条目总数）。

**触发场景**:
1. 冷启动后，表 A 有 100 行（GSI 已填充，total_entries > 0）
2. 客户端查询表 B（有新数据但从未 INSERT/UPDATE）
3. `ensure_global_secondary_index("table_b")` 被调用
4. `total_entries() > 0` 为 true → 直接返回
5. 表 B 的 GSI 未构建，filter 查询走全表 scan

**影响**: 冷启动 + filter 查询对"只读表"或"刚 restored 未发生写"的表返回不完整结果。
severity 🟡 因为正常 OLTP 表会持续 INSERT/UPDATE，GSI 会逐行自填充。

**修复建议**:
```rust
pub(super) fn ensure_global_secondary_index(&self, table: &str) -> PksResult<()> {
    if self.gsi.read().is_table_initialized(table) {
        return Ok(());
    }
    for row in self.storage.scan(table)? {
        self.gsi_update(&row);
    }
    self.gsi.write().mark_table_initialized(table);
    Ok(())
}
```

### 其他观察

- `gsi_record_ptr`: `key.max(0) as u64 & 0xFFFF_FFFF_FFFF` — 负数 key 映射到 0，与 `RangeIndex::remove_ptr` 的 region=0 默认一致。测试 `executor_bug_hunt_boundary_tests.rs:225` 已覆盖 i64::MAX 边界。
- `build_gsi_records`: 跳过 `_id`/`id` 字段，其余字段同时建等值 + 范围索引。`json.as_f64()` 对非数值类型返回 `None`，range index 正确跳过。
- GSI 读写锁: `self.gsi.write()` 在 `gsi_update` 中持写锁构建整批记录，同一时刻仅一个写入者。与 `select.rs:135` 的 `self.gsi.read()` 点查兼容（读写锁）。

---

## select_postprocess.rs — 排序 / 投影 / 安全过滤

### 调用链验证

| 符号 | 生产调用点 |
|------|-----------|
| `apply_sorting` | `select.rs`(post_process_select) |
| `apply_projection` | `select.rs`(post_process_select) |
| `apply_security_filter` | `select.rs`(post_process_select) |
| `row_to_json` | `select.rs:325`(try_pk_short_circuit) |
| `row_to_map` | `select_postprocess.rs:50/70/83`(内部) |
| `compact_value_opt_cmp` | `select_postprocess.rs:25`(apply_sorting) |

结论: 全部在生产路径中调用。

### 🟡-2 row_to_map 投影字段线性扫描 O(F*P)

**位置**: `select_postprocess.rs:94-99`

```rust
.filter(|(k, _)| {
    if let Some(fl) = field_list {
        if !fl.iter().any(|f| f.as_str() == *k) {  // ← 每个字段遍历 fl
            return false;
        }
    }
    true
})
```

`field_list` 是 `Vec<String>`，`row` 有 P 个字段。投影阶段对每行每字段做 `any()`，复杂度 O(P*F)。
典型 case: P=20, F=5 → 100 次字符串比较/行。在 scan 返回 10K 行时 = 100K 次比较。

**影响**: 低。10K 行 × 20 字段 × 5 比较 = 1M 次 `&str == &str` 在现代 CPU < 1ms。
但若 row 有 100+ 字段 + 返回 100K 行，投影成为瓶颈。

**优化方向**: 将 `field_list` 转为 `HashSet<&str>` 将复杂度降到 O(P)。

### 🟡-3 compact_value_opt_cmp fallback format! 分配

**位置**: `select_postprocess.rs:137-139`

```rust
_ => format!("{:?}", va).cmp(&format!("{:?}", vb)),
```

不同类型 CompactValue（如 Bool vs I64）的比较通过 `Debug` 格式化实现，每次比较分配 2 个临时 String。
仅在不匹配前 6 种同类型分支时触发，典型 row 字段类型一致不会触发。

**影响**: 极低。仅混合类型行触发，且 sort 比较次数 = O(P log P)。

### 无 Bug 结论

`apply_sorting` / `apply_projection` / `apply_security_filter` 三个函数逻辑清晰：
- sort: 多字段稳定排序，Desc 通过 `cmp.reverse()` 实现
- projection: field_list 空 = 全字段返回
- security: `is_empty()` 快速路径跳过遍历

---

## vector_search.rs — 范围搜索 + 近重复检测

### 调用链验证

| 符号 | 生产调用点 |
|------|-----------|
| `execute_vector_range_search` | `dispatch.rs:364`(`VectorRangeSearch`) |
| `execute_vector_dedup` | `dispatch.rs:365`(`DedupVector`) |

结论: 两个操作均通过 dispatch 接线，活代码。

### 代码质量

两个函数结构镜像：读锁获取 store_arc → 内层 mutex lock → 执行搜索 → 构建响应。

- `execute_vector_range_search`: 使用 `store.search_radius(query, radius)` 返回半径内所有向量，结果通过 `build_search_results_public` 构建。
- `execute_vector_dedup`: 使用 `store.find_near_duplicate(query, threshold)` 返回第一个近重复，响应仅含 `is_duplicate` + `duplicate_id` + `distance`。

### 🟡-4 range search / dedup 均为 O(N) 全量扫描

`search_radius` 和 `find_near_duplicate` 需要遍历 VectorStore 全量向量（HNSW 索引不支持范围查询）。
向量数 > 100K 时延迟线性增长。

**影响**: 已知架构限制。HNSW 只支持 KNN 不支持 range query。用户选择 `VectorRangeSearch` 时默认接受 O(N)。

### 🟡-5 并发注释澄清

`vector_search.rs:73-77` 注释明确指出 C4 修复结论：
> `store_arc.lock()` 仍然会序列化对**同一** VectorStore 的并发访问

这是正确的。外层 `vector_stores().read()` 只保护 HashMap 查找，内层 `store_arc.lock()` 保护 VectorStore 内部状态。

---

## hybrid_search.rs — RRF 融合核心算法

### 调用链验证

生产路径: **无调用方**。

`hybrid_search.rs` 的函数（`fuse_rrf` / `oversample_count` / `HybridSearchParams` / `HybridSearchResult`）
仅在以下位置使用:
- `storage/bughunt21_hybrid_search_boundary_tests.rs`（BugHunt 边界测试）
- `storage/hybrid_search_tests.rs`（单元测试）

实际 DSQP 路径的混合搜索通过 `executor/vector_ops/text_hybrid_ops.rs::execute_hybrid_search` 实现，
直接调用 `crate::storage::bm25::reciprocal_rank_fusion`，不经过 `hybrid_search::fuse_rrf`。

### 🟡-6 生产死代码（仅测试引用）

`#![allow(dead_code)]` 明确标注。模块注释（行 5-8）说明原计划统一混合搜索算法，但实际 `text_hybrid_ops.rs`
沿用了 `storage::bm25::reciprocal_rank_fusion` 直接调用，两处 RRF 实现规则漂移风险已存在。

**影响**: 无运行时影响。维护风险：若 `storage::bm25::reciprocal_rank_fusion` 修改，`hybrid_search::fuse_rrf`
的测试覆盖 stale 逻辑。

---

## 汇总

| 模块 | 🔴 | 🟠 | 🟡 | 结论 |
|------|----|----|-----|------|
| `select_gsi.rs` | 0 | 0 | 1 | `ensure_global_secondary_index` 跨表初始化短路 |
| `select_postprocess.rs` | 0 | 0 | 2 | 投影 O(F*P) + format! fallback 分配 |
| `vector_search.rs` | 0 | 0 | 2 | O(N) range/dedup + 并发注释澄清 |
| `hybrid_search.rs` | 0 | 0 | 1 | 生产死代码（仅测试引用） |

### 可立即修复

🟡 `select_gsi.rs:61-69` — `ensure_global_secondary_index` 改用 `is_table_initialized` 判定。
该修复自包含（`GlobalSecondaryIndex` 已有 `mark_table_initialized`），不改变其他模块行为。
