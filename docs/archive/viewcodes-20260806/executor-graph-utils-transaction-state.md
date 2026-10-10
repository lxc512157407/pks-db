# viewcodes: executor/graph_ops + graph_query + utils + transaction + state

审核时间: 2026-08-07
审核范围:
- `src/executor/graph_ops.rs` (182L) — 图流索引边操作
- `src/executor/graph_query.rs` (363L) — GraphStore 原生查询 (Cypher/K-hop/最短路径/PageRank)
- `src/executor/utils.rs` (214L) — 过滤条件解析 + 索引清理 + 自动嵌入
- `src/executor/transaction.rs` (199L) — BEGIN/COMMIT/ROLLBACK 事务生命周期
- `src/executor/state.rs` (894L) — DsqpExecutor 结构体定义 + 构造函数 + 访问器 + 2PC 批量事务

---

## graph_ops.rs — 图流索引边操作

### 调用链验证

| 符号 | 生产调用点 |
|------|-----------|
| `execute_graph_add_edge` | `dispatch.rs` (`GraphAddEdge`) |
| `execute_graph_query_edge` | `dispatch.rs` (`GraphQueryEdge`) |

结论: 两个操作通过 dispatch 接线，活代码。

### 代码质量

- `execute_graph_add_edge`: 解析 `from`/`to` 支持 string 和 i64 两种格式，`weight` 验证完整（负数/NaN/Inf/溢出），保留 3 位小数精度。
- `execute_graph_query_edge`: 未传 `from`/`to` 时返回空结果（非错误），仅同时传两者时执行 `query_edge`。

### 🟡-1 weight 边界: 大数溢出为 Inf 后通过检查

**位置**: `graph_ops.rs:60-78`

```rust
if weight.is_sign_negative() { ... }  // -0.0 被正确拒绝
if weight.is_nan() { ... }
if weight.is_infinite() { ... }
let weight_scaled = weight * 1000.0;  // 1.8e305 * 1000 = Inf
if weight_scaled > u64::MAX as f64 { ... }  // Inf > 任何数 = false，绕过
let weight_u64 = weight_scaled.round() as u64;  // Inf as u64 = u64::MAX (饱和)
```

`weight` 本身为有限大数（如 `1.8e305`）时，`is_infinite()` 返回 `false`，但 `weight * 1000.0` 溢出为 `Inf`。
此时 `Inf > u64::MAX as f64` 为 `false`，绕过上限检查，`Inf as u64` 在 Rust 中饱和为 `u64::MAX`。

**影响**: 极低。需要 weight > 1.8e305 才触发，非正常业务场景。但这是"检查在乘法后"的经典模式错误。

---

## graph_query.rs — GraphStore 原生查询

### 调用链验证

| 符号 | 生产调用点 |
|------|-----------|
| `execute_graph_match` | `dispatch.rs` (`GraphMatch`) |
| `execute_graph_khop` | `dispatch.rs` (`GraphKhop`) |
| `execute_graph_shortest_path` | `dispatch.rs` (`GraphShortestPath`) |
| `execute_graph_pagerank` | `dispatch.rs` (`GraphPageRank`) |

结论: 全部通过 dispatch 接线，活代码。

### 🔴-1 四个操作成功响应中 `error` 字段误填信息性消息

**位置**: `graph_query.rs:87,172,273,358`

```rust
// graph_match — line 87
Ok(DsqpResponse {
    status: "success".into(),
    error: Some(format!("匹配 {} 行\n{}", count, formatted)),  // ← 这不是 error！
    error_code: None,
    ...
})

// graph_khop — line 172
error: Some(format!("从 '{}' 展开 {} 跳，到达 {} 个节点", node, k, count)),

// graph_shortest_path — line 273-278
error: Some(format!("最短路径：{} → {}（{} 跳）", src, dst, vids.len().saturating_sub(1))),

// graph_pagerank — line 358
error: Some(format!("PageRank Top-{}（{} 次迭代）", count, max_iter)),
```

**问题**: 所有四个 GraphStore 查询操作在 `status: "success"` 时，`error` 字段仍为 `Some(...)`。
客户端若检查 `resp.error.is_some()` 判断失败，这四个操作**永远被误判为失败**。

**对比**: 代码库其他所有操作（`kg_ops.rs`, `kg_reasoning.rs`, `graph_rag.rs`, `transaction.rs` 等）成功时均设 `error: None`。`graph_query.rs` 是唯一违反此约定的模块。

**修复**: 四条成功路径的 `error` 字段改为 `None`。信息性消息移至 `data` 或删除。

### 🟡-2 PageRank damping factor 硬编码

**位置**: `graph_query.rs:332`

```rust
let scores = store.pagerank(max_iter, 0.85);  // ← 0.85 硬编码
```

`req.data` 无可配置 damping factor 的字段。用户无法调整为 0.90/0.95 等常用值。

**影响**: 低。0.85 是 PageRank 默认值，但某些场景需要调整。

### 其他观察

- 四个操作均使用 `kg_graphs().read()` 读锁，与 `kg_ops.rs` 的写操作锁兼容。
- `execute_graph_khop` 的 `edge_filter` 参数从 `req.predicates` 读取，可选（`None` 时不过滤边）。
- `execute_graph_shortest_path` 不可达时返回 `error: Some(...)`（错误消息），与成功路径一致——但不可达路径的 `error` 语义正确。
- `execute_graph_match` 的 `pattern.returns` 格式 `var.split('.')` 假设 `RETURN a.name` 格式，若 `RETURN count(*)` 则 `split('.')` 为 `["count(*)"]`，`r.get("count(*)")` 返回 None——不报错但静默丢失列。

---

## utils.rs — 过滤条件 + 索引清理 + 自动嵌入

### 调用链验证

| 符号 | 生产调用点 |
|------|-----------|
| `extract_table_filters` (独立函数) | `select.rs:302`(try_pk_short_circuit) |
| `has_compound_filters` | `compound/mod.rs`(entry) |
| `detect_join_tables` | `select.rs`(execute_select) |
| `remove_vector_index` | `delete.rs:104` / `update.rs:154` / `insert.rs:246` / `agent_memory.rs:223` |
| `remove_text_index` | `delete.rs:105` |
| `rebuild_indexes` | `insert.rs` / `update.rs` |
| `auto_embed_if_needed` | `utils.rs:141`(rebuild_indexes 内部) |

结论: 全部在生产路径中调用。

### 🟡-3 remove_vector_index / remove_text_index 锁中毒静默返回

**位置**: `utils.rs:89-99, 117-127`

```rust
let mut stores = match self.vector_stores().write() {
    Ok(s) => s,
    Err(e) => {
        tracing::error!(...);
        return;  // ← 索引残留
    }
};
```

若 `vector_stores` 或 `text_indexes` 的 `RwLock` 中毒（poisoned），删除操作静默返回，不清理索引。
调用方（delete/update）不感知索引残留，后续查询可能返回已删除行的索引条目。

**影响**: 低。锁中毒通常发生在线程 panic 时，此时更关注 panic 恢复而非索引一致性。

### 🟡-4 auto_embed_if_needed 递归风险

**位置**: `utils.rs:155-213`

`rebuild_indexes` → `auto_embed_if_needed` → `embed_manager.try_embed(text)` → 可能触发网络请求。
若嵌入服务超时/失败，`try_embed` 返回 `Err`，被 `tracing::error!` 记录后跳过。无递归风险。

**影响**: 无。

### 无 Bug 结论

`extract_table_filters` 逻辑正确：
- 多表格式：`filters[table]` 是 `Value::Object` 时直接提取
- 单表格式：排除表名本身 + `$` 前缀运算符 + 其他表的实体名

`detect_join_tables` 从 `filters` + `fields` 两个维度检测跨表，覆盖 JOIN 场景。

---

## transaction.rs — 事务生命周期

### 调用链验证

| 符号 | 生产调用点 |
|------|-----------|
| `execute_begin` | `dispatch.rs` (`Begin`) |
| `execute_commit` | `dispatch.rs` (`Commit`) |
| `execute_rollback` | `dispatch.rs` (`Rollback`) |
| `check_txn_ttl` | `transaction.rs:82,133`(commit/rollback 入口) |

结论: 全部通过 dispatch 接线，活代码。

### 代码质量

- `execute_begin`: 服务端生成 txn_id（M7 防伪造），记录开始时间用于 TTL 检查。
- `execute_commit`: TTL 检查 → storage.commit → release_all_write_locks → 清理 txn_start_times。完整正确。
- `execute_rollback`: 同 commit 结构，调用 storage.rollback。
- `check_txn_ttl`: 超过 TXN_TTL_SECS 秒的事务拒绝 commit/rollback，避免僵尸事务。

### 🟡-5 事务开始时间 RwLock 中毒恢复

**位置**: `transaction.rs:180-186`

```rust
let elapsed = match self.txn_start_times().read() {
    Ok(times) => times.get(txn_id).map(|t| t.elapsed()),
    Err(poisoned) => {
        tracing::error!(txn_id = %txn_id, "事务时间表读锁中毒，恢复后继续 TTL 检查");
        poisoned.into_inner().get(txn_id).map(|t| t.elapsed())
    }
};
```

RwLock 中毒恢复后继续检查，但恢复后的 HashMap 可能已被 panic 线程部分修改（如 remove 了其他 txn_id）。当前仅读取自身 txn_id，风险可控。

**影响**: 极低。

---

## state.rs — DsqpExecutor 结构体 + 2PC 批量事务

### 结构体字段（894L 中 ~200L 为字段定义）

DsqpExecutor 包含 50+ 个字段，涵盖：
- 存储后端 (`storage`)
- 实体注册表 (`entity_graph`)
- 向量/文本/图索引 (`vector_stores`, `text_indexes`, `graph_indexes`)
- 缓存 (`idempotency_cache`, `plan_cache`, `cache_manager`, `approx_cache`)
- 并发隔离 (`table_locks`, `table_generations`, `txn_write_guards`, `held_write_tables`)
- 审计/监控 (`audit_manager`, `metrics`, `observers`)
- 事务 (`txn_start_times`, `txn_id_counter`)

### 构造函数 new() 验证

`new()` 初始化所有字段为默认值。关键默认值：
- `max_limit: 10_000`
- `max_scan_rows: 1_000_000`
- `TABLE_LOCK_TIMEOUT: 5s`
- `TXN_TTL_SECS`（从 `state.rs` 顶部常量读取）

### 2PC 批量事务 `execute_batch_transaction`

**位置**: `state.rs:632-788`

已实现完整的两阶段提交：
1. `check_needs_two_phase` 检测跨分片
2. 跨分片路径: `prepare_two_phase` → 逐条 DML → `commit_two_phase` / `rollback_two_phase`
3. 单分片路径: `storage.begin` → 逐条 DML → `storage.commit` / `rollback`

已知限制（文档化在代码中）：二级索引 / 向量 / 文本 / dedup / graph 索引不在存储快照回滚范围内。

### 访问器方法

50+ 个 `pub(crate) fn xxx(&self) -> &Type` 访问器，全部直接返回字段引用，无逻辑。

---

## 汇总

| 模块 | 🔴 | 🟠 | 🟡 | 结论 |
|------|----|----|-----|------|
| `graph_ops.rs` | 0 | 0 | 1 | weight 溢出边界 |
| `graph_query.rs` | 1 | 0 | 2 | **🔴-1 error 字段误用（4 处）** |
| `utils.rs` | 0 | 0 | 2 | 锁中毒静默 + auto_embed 无递归 |
| `transaction.rs` | 0 | 0 | 1 | RwLock 中毒恢复 |
| `state.rs` | 0 | 0 | 0 | 纯结构体 + 2PC 已完善 |

### 可立即修复

🔴 `graph_query.rs:87,172,273,358` — 四条成功路径的 `error` 字段改为 `None`。
该修复自包含，不改变其他模块行为。
