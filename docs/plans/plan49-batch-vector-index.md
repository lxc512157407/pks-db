# Plan46: DSQP 批量写路径向量索引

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
