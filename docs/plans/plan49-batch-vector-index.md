# Plan49: DSQP 批量写路径向量索引

> 终验注记（2026-09-24）：标题原误写 Plan46，已正为 Plan49（与文件名/系列编号一致）。本提案**未实施**——交付清单 4 项均未勾；`insert.rs` 批量路径仍逐条调 `index_vector_if_present`，`insert_batch`（pdx_layout）存在但 executor 无调用点。
>
> **BATCH-49a 实施（2026-09-25）**：
> - **Task 1 ✅ 落地**（`vector_ops/index_ops.rs` + `insert.rs`）：提取/元数据构造抽公共函数 `extract_vector_with_meta`（逐条/批量同源，语义漂移归零）；新增 `index_vectors_batch`——按字段分组，写锁获取 O(行×字段)→O(字段)。**诚实口径**：HNSW 本体仍逐条 insert（图结构批量构建另立项），本批收益是锁次数与提取去重，非提案设想的"100 万 <30s"（那需 HNSW 层批量 + 提案引用的 `VectorStore::insert_batch` 是 PDX 布局接口、非主路径——提案该处与现实不符）。测试 `index_vectors_batch_semantics`（入库守恒/维度不匹配 Err/不污染第一批）。
> - **Task 2 ⛔ 前置缺口登记**：初判"ColumnValue 无 Vector 变体"有误（变体 batch-3 已有、`column_value_to_json` 回程分支也有）。真实缺口 = **列存全链对 VECTOR 列零支持**：①`json_to_column_value` 无 schema 上下文、数组降级 Str → VECTOR 列插入必报类型不匹配；②`ColumnBlock::from_values`/zone_map 对 Vector 值零分派；③建表/读侧（columnar_store manager/table）对 VECTOR 零提及——建表都进不去。Task 2 前置 = **列存 VECTOR 列全链工程**（建表校验→块构建→读侧→索引接入），独立立项，非"插入后调索引"可闭环。
>   **BATCH-46 立项回填（2026-09-25）**：已立项 → [`plan59`](plan59-columnar-vector-fullchain.md)（吸收本 Task 2 为其 Task 5）。缺口清单经亲验**复核修正**：②③ 为部分成立——`from_values` 的 `fill_vector` 臂、读侧 `TypedColumn::get`/scan/JSON 出口**已在**，真缺口收敛为写侧半段（建表映射/`value_type_matches`/`json_to_column_value` schema 上下文）+ zone_map 统计语义 + 索引钩子，精确清单见 plan59 §2。
>   **plan59 落地回填（2026-09-25 同日）**：本 Task 2 已随 plan59 Task 5 实现（`index_columnar_vectors` 钩子，行号 id，`vector-search` 门控）且全链验收绿——**本 plan Task 2 就此闭环**，详见 plan59 §4/§5。
> - Task 3（100 万向量验收）：随 HNSW 层批量构建另立项。

## 背景

当前 DSQP 批量写入（BulkInsert/ColumnarInsert）不走向量索引，搜索返回空；逐条 Insert 虽索引但逐条调 `index_vector_if_present`（O(N) 开销），无法发挥批量吞吐优势。

### 现状
| 路径 | 批量吞吐 | 向量索引 | 备注 |
|:---|:---|:---|:---|
| Insert (逐条) | 3 万行/s | ✅ 逐条调用 | 测试 1000 条 0.4s |
| BulkInsert | 千万行/s | ❌ 复用 Insert 路径 | 实际逐条索引 |
| ColumnarInsert | 千万行/s | ❌ 完全无调用 | 列存表专用 |

### 目标
- **批量索引**：批量写入时 O(1) 次索引调用而非 O(N)
- **ColumnarInsert 支持**：列存批量写入后自动索引 `$vector` 字段
- **性能**：100 万向量入库时间从 ~7 分钟降至 <30 秒（对标千万行/s 批量吞吐）

## 方案

### Task 1: 批量索引优化（Insert/BulkInsert）

**改动点**：`crates/pks-executor/src/insert.rs` 的 `rebuild_insert_secondary_indexes`

现状：逐条遍历 `batch_refs`，每次调 `index_vector_if_present`

```rust
// 改前
for (key, values) in batch_refs {
    self.index_vector_if_present(&req.table, *key, values)?;
}

// 改后：批量提取向量，一次性调 VectorStore::insert_batch
let vectors: Vec<(u64, Vec<f32>)> = batch_refs
    .iter()
    .filter_map(|(key, values)| {
        let vec = values.get("$vector")?.as_array()?;
        let vec: Vec<f32> = vec.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect();
        if vec.is_empty() { return None; }
        Some((*key as u64, vec))
    })
    .collect();

if !vectors.is_empty() {
    let store_key = Self::vector_store_key(&req.table, Some("$vector"));
    let mut stores = self.vector_stores().write().map_err(...)?;
    if let Some(store) = stores.get_mut(&store_key) {
        store.insert_batch(&vectors); // layout 层批量接口
    }
}
```

**要点**：
- 复用 `VectorStore::insert_batch`（已有，PDX1 优化）
- 处理 `$vector`/`$vector_<name>` 多字段
- meta 批量处理（待定：当前逐条透传，批量可简化）
- 错误处理：部分失败是否中止 or 继续（建议：收集失败 key，返回 partial）

**工作量**：2 小时

### Task 2: ColumnarInsert 向量索引

**改动点**：`crates/pks-executor/src/columnar_ops/columnar_write.rs`

现状：`execute_columnar_insert` 只写列存，无索引调用

方案：
1. 插入完成后（`table.insert_batch` 后），提取 `$vector` 字段
2. 批量调向量索引（复用 Task 1 的批量逻辑）

```rust
// columnar_write.rs insert_batch 后追加
#[cfg(feature = "vector-search")]
if let Err(e) = self.index_columnar_vectors(&req.table, start_row, &validated_rows) {
    // 索引失败不影响数据落盘（warn only）
    tracing::warn!("columnar vector index failed: {}", e);
}
```

**key 映射**：
- 列存无主键，用行号 `start_row + idx` 作为 vector id
- 与 Select 结果的 `_id` 字段对齐

**工作量**：3 小时（含测试）

### Task 3: 验收测试

- 复用 `dsqp_vector_e2e_tests.rs`，改 `DSQP_VECTOR_E2E_MAX=1000000` 跑全量
- 门限：recall@10 ≥ 95%，插入耗时 < 60s（100 万）
- 对比：批量索引 vs 逐条索引性能

**工作量**：1 小时

## 交付

- [ ] Task 1: 批量索引优化
- [ ] Task 2: ColumnarInsert 向量索引
- [ ] Task 3: 100 万向量全量验收
- [ ] 文档：变更记录

## 风险

- meta 批量处理简化可能导致行级归属信息丢失（待评估是否需要）
- 部分失败处理策略需对齐产品语义（当前是 fail-closed）
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-executor/src/vector_ops/index_ops.rs:50`
  - `crates/pks-executor/src/columnar_ops/columnar_write.rs:186`
- **登记册 note**：Task1✅/Task2移交plan59闭环;Task3另立项
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

