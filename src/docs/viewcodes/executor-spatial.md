# executor/spatial_ops 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：`src/executor/spatial_ops/` 全目录 2 文件（mod.rs / ops.rs），约 330 行

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | R-Tree 空间索引 DSQP 操作（SpatialBuildIndex / SpatialSearch / SpatialKnn） |
| 生产入口 | `execute_spatial_build_index`（`ops.rs:66`）/ `execute_spatial_search`（`:132`）/ `execute_spatial_knn`（`:179`） |
| 调用方 | `src/executor/dispatch.rs` — `DsqpOperation::SpatialBuildIndex/Search/Knn` |
| 依赖 | `crate::storage::rtree::RTreeIndex` / `crate::plugin::RTreeIndexPlugin` / `crate::storage::columnar_store::ColumnValue` |
| 测试 | 无（`#[cfg(test)]` 内嵌或集成测试均不存在） |

---

## 1. 架构与调用链验证

### 1.1 执行路径

```
dispatch.rs (DsqpOperation::Spatial*)
  ├─ SpatialBuildIndex → ops.rs:66 execute_spatial_build_index()
  │     ├─ extract_spatial_column() → 从列存表提取 Point/Rect
  │     ├─ RTreeIndex::build_from_points / build_from_rects
  │     └─ built_indices.write() → 缓存索引实例
  │           └─ index_plugins.write() → 注册 RTreeIndexPlugin
  │
  ├─ SpatialSearch → ops.rs:132 execute_spatial_search()
  │     ├─ parse_f64_array("bbox", 4)
  │     ├─ built_indices.read() → tree.search_window(mbr)
  │     └─ fetch_rows_by_ids() → 从列存表按 rowid 抓取完整行
  │
  └─ SpatialKnn → ops.rs:179 execute_spatial_knn()
        ├─ parse_f64_array("point", 2) + top_k 上限
        ├─ built_indices.read() → tree.search_knn([x, y], k)
        └─ fetch_rows_by_ids() → 抓取行 + 注入 _distance
```

### 1.2 反证（铁律 3）

- `execute_spatial_build_index` **唯一**调用点 = `dispatch.rs`（grep 全仓 1 处）。
- `execute_spatial_search` / `execute_spatial_knn` **唯一**调用点 = `dispatch.rs`（grep 全仓各 1 处）。
- `extract_spatial_column` / `fetch_rows_by_ids` / `index_key` / `parse_column` / `parse_f64_array` **仅**被同文件三个公开函数调用。
- `column_value_to_json`（`:317`）**唯一**调用点 = `fetch_rows_by_ids`（`:307`）。

**结论**：核心路径接线完整，无死代码。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| rowid 作用域隔离 | `ops.rs:146-161` | `hits: Vec<u64>` 在 `{}` 作用域内完成，避免 `RwLockReadGuard` 引用跨域返回 |
| top_k 上限 | `ops.rs:190` | `req.top_k.unwrap_or(10).min(1000)` 防 KNN 爆内存 |
| bbox 长度校验 | `ops.rs:49-54` | `parse_f64_array` 强制 `arr.len() == n`，防止维度错误 |
| Plugin 幂等注册 | `ops.rs:103-109` | `entry().or_insert_with()` 多并发调用不重复创建 |
| RwLock 错误处理 | `ops.rs:94-97,150-153` | `map_err(PksError::Internal)` 不吞锁错误 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟡-1 — `column_value_to_json` 重复实现，类型覆盖不全

**位置**：`ops.rs:317-329`

```rust
fn column_value_to_json(val: &ColumnValue) -> Value {
    match val {
        ColumnValue::Point(x, y) => json!([x, y]),
        ColumnValue::Rect(a, b, c, d) => json!([a, b, c, d]),
        ColumnValue::I32(v) => json!(v),
        ColumnValue::I64(v) => json!(v),
        ColumnValue::F32(v) => json!(v),
        ColumnValue::F64(v) => json!(v),
        ColumnValue::Str(s) => json!(s),
        ColumnValue::Bool(b) => json!(b),
        other => json!(format!("{:?}", other)),  // ← Debug 降级
    }
}
```

**问题**：`columnar_ops/columnar_write.rs:190-213` 已有完整 `column_value_to_json`（覆盖 22 variant）。`spatial_ops` 重复实现仅覆盖 8 种 + 1 个 Debug 降级。

**影响**：
- `ColumnValue::Decimal128` / `Uuid` / `IPv6` / `Bytes` / `Json` / `Wkb` / `Date` / `Time` / `Timestamp` 等被 `format!("{:?}", other)` 序列化，输出如 `Decimal128("3.14")` 而非 `"3.14"`。
- 若 `extract_spatial_column` 未来支持 `ColumnValue::Str` 等属性列，序列化输出不可解析。

**修复建议**：删除 `ops.rs:317-329`，改用 `columnar_ops::columnar_write::column_value_to_json`（`pub(crate)` 需提升可见性或新增 `pub` 导出）。

---

### 🟡-2 — `fetch_rows_by_ids` 将 `u64` rowid 强转为 `usize`，32 位平台截断风险

**位置**：`ops.rs:305`

```rust
if let Some(row_data) = table_ref.get_row(rowid as usize) {
```

**问题**：`rowid: &u64`（`:302`）直接 `as usize`。32 位平台 `usize = u32`，若 rowid > u32::MAX，截断为低位 → 访问错误行或 panic。

**影响**：当前平台为 64 位（x86_64），rowid 实际为 `usize` 范围（`extract_spatial_column` 用 `i as u64`，`:266`），无溢出。但代码跨平台部署时风险隐式存在。

**修复建议**：改为 `get_row(usize::try_from(rowid).map_err(...)?` 或前置 `if rowid > usize::MAX as u64 { continue; }`。

---

### 🟡-3 — 全模块零单元测试

**位置**：`ops.rs` 全文件无 `#[cfg(test)]`

**问题**：`execute_spatial_build_index` / `execute_spatial_search` / `execute_spatial_knn` 三个公开函数及其辅助函数（`extract_spatial_column` / `fetch_rows_by_ids` / `parse_f64_array`）均无单元测试。

**影响**：
- 🟡-1（类型覆盖不全）和 🟡-2（rowid 截断）无回归测试防护。
- `RTreeIndex` 算法本身有测试，但 DSQP 操作封装层的参数解析 / 错误处理 / 响应格式未覆盖。

**修复建议**：新增 `spatial_ops_tests.rs`，mock `columnar_tables` 和 `built_indices`，覆盖三算子 happy path + 空表 / 索引不存在 / 非法 bbox / top_k 超限。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| 无 | 0 | — | 全路径零单元测试 |

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 0 | 无内存安全 / 崩溃 / 数据丢失级缺陷 |
| 🟠 P1 | 0 | 无安全绕过 / 事务一致性破坏 |
| 🟡 P2 | 3 | 类型安全 (1)、跨平台安全 (1)、测试缺口 (1) |
| 🟢 P3 | 0 | — |

**整体评价**：`executor/spatial_ops/` 架构清晰、接线完整、无安全漏洞。主要风险为 🟡-1 `column_value_to_json` 重复实现导致类型覆盖不全（与 `columnar_ops` 维护两套序列化，未来新增 `ColumnValue` variant 时必忘其一）。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/spatial_ops/mod.rs` | 12 | 已读 |
| `src/executor/spatial_ops/ops.rs` | 330 | 已读 |
| 合计 | 330 | — |
