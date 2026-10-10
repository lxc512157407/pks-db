# executor/columnar_ops 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：`src/executor/columnar_ops/` 全目录 4 文件（mod.rs / columnar_read.rs / columnar_write.rs / columnar_join.rs），约 530 行

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | 列存表 DDL/DML（create/insert）+ 扫描/聚合/过滤（scan/aggregate/filter）+ 列式 Hash Join |
| 生产入口 | `execute_columnar_create`（`columnar_write.rs:23`）/ `execute_columnar_insert`（`:91`）/ `execute_columnar_scan` / `execute_columnar_aggregate` / `execute_columnar_filter` |
| 调用方 | `src/executor/dispatch.rs:352-356` — `DsqpOperation::ColumnarCreate/Insert/Scan/Aggregate/Filter` |
| 辅助函数 | `json_to_column_value` / `column_value_to_json`（`:173,190`）/ `column_value_ordering`（`:207`） |
| 测试 | `tests/columnar_join_tests.rs`（集成测试，需 `pub mod columnar_join` 暴露） |

---

## 1. 架构与调用链验证

### 1.1 执行路径

```
dispatch.rs:352-356 (DsqpOperation::Columnar*)
  ├─ ColumnarCreate  → columnar_write.rs:23 execute_columnar_create()
  ├─ ColumnarInsert  → columnar_write.rs:91 execute_columnar_insert()
  │                     └─ json_to_column_value() / column_value_to_json()
  ├─ ColumnarScan    → columnar_read.rs:21 execute_columnar_scan()
  ├─ ColumnarAggregate → columnar_read.rs:64 execute_columnar_aggregate()
  └─ ColumnarFilter  → columnar_read.rs:120 execute_columnar_filter()
                        └─ column_value_ordering()
```

### 1.2 反证（铁律 3）

- `execute_columnar_create` / `execute_columnar_insert` / `execute_columnar_scan` / `execute_columnar_aggregate` / `execute_columnar_filter` **唯一**调用点 = `dispatch.rs:352-356`（grep 全仓各 1 处）。
- `columnar_hash_join_i64` / `columnar_hash_join_str` / `columnar_left_hash_join_i64` **生产零调用点**（grep 仅 `tests/columnar_join_tests.rs`）。
- `json_to_column_value` 在 `src/` 另有 4 个调用点（`pax_backend/utils/filter.rs` / `pax_table.rs` / `zone_map.rs` / `pax_blocks.rs`），均为列存相关路径。
- `column_value_to_json` 在 `src/` 另有 1 个调用点（`spatial_ops/ops.rs:307`），列存读取 + 空间查询共用。

**结论**：5 个生产入口接线完整；`columnar_hash_join` 系列为测试专用死代码。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| CO1 列值比较抽象 | `columnar_read.rs:201-217` | `column_value_ordering` 消除 `$gt/$lt/$gte/$lte` 4 处重复，数值优先回退字符串 |
| 类型校验守卫 | `columnar_write.rs:123-148` | `col_type_map.get(k)` 对 schema 中存在的列做类型检查，不匹配返回错误响应 |
| Nullable 守卫 | `columnar_write.rs:125` | `ColumnValue::Null => *nullable`，非 Nullable 列拒绝 Null |
| 全 variant 覆盖 | `columnar_write.rs:190-213` | `column_value_to_json` 覆盖 ColumnValue 全部 22 个 variant |
| columnar_join 集成测试暴露 | `mod.rs:15` | `pub mod columnar_join` 注释明确"铁律 16/17：集成测试需 pub mod" |
| top_k 上限 | `spatial_ops/ops.rs:190` | `req.top_k.unwrap_or(10).min(1000)` 防 KNN 爆内存 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟡-1 — `execute_columnar_insert` 静默接受 schema 外列，导致列漂移

**位置**：`columnar_write.rs:118-153`

```rust
for (k, v) in map {
    let cv = Self::json_to_column_value(v);
    if let Some((expected_type, nullable)) = col_type_map.get(k) {
        // ... 类型校验 ...
    }
    row.insert(k.clone(), cv);  // ← schema 外列无 else 分支，直接插入
}
```

**问题**：`if let Some(...)` 仅对 schema 中存在的列做校验。schema 外列跳过校验直接 `row.insert`。列存表不维护固定 schema（每行可含不同字段），导致：
- 行 A 含 `["name", "age"]`（schema 列）
- 行 B 含 `["name", "age", "extra"]`（漂移列）
- `scan_column("name")` 返回两行（正确）
- `scan_column("extra")` 返回一行（部分结果，无 schema 约束）

**影响**：数据完整性降级。列存表的 OLAP 聚合假设列集固定，漂移列使聚合结果不可预测。

**修复建议**：在 `if let Some(...)` 后增加 `else` 分支，返回 `ValidationError` 或静默丢弃漂移列（并记录 warning）。

---

### 🟡-2 — `column_value_to_json` 对 Decimal128 / Uuid / IPv6 / Bytes / Json / Wkb 类型信息序列化为字符串

**位置**：`columnar_write.rs:205-211`

```rust
ColumnValue::Decimal128(v) => json!(v.to_string()),
ColumnValue::Uuid(v) | ColumnValue::IPv6(v) => json!(format!("{:032x}", v)),
ColumnValue::Bytes(b) | ColumnValue::Json(b) | ColumnValue::Wkb(b) => {
    json!(b.iter().map(|x| format!("{:02x}", b)).collect::<String>())
}
```

**问题**：`Decimal128("3.14")` → `json!("3.14")`，与 `ColumnValue::Str("3.14")` 输出相同。`json_to_column_value`（`:172-187`）对 `Value::String("3.14")` 返回 `ColumnValue::Str`，无 reverse 路径。

**影响**：`ColumnValue → JSON → ColumnValue` 往返对这些 variant 会降级为 `Str`，丧失精度/类型信息。

**修复建议**：对 `Decimal128` 返回 `json!({"__type": "decimal128", "value": v.to_string()})`；对 `Bytes`/`Json`/`Wkb` 返回 `json!({"__type": "bytes", "hex": ...})`，`json_to_column_value` 对应增加 `__type` 分支。

---

### 🟡-3 — `columnar_left_hash_join_i64` 使用 `usize::MAX` 作为 NULL 哨兵，下游索引越界风险

**位置**：`columnar_join.rs:73`

```rust
None => {
    matches.push((l_idx, usize::MAX));  // ← NULL 侧标记
}
```

**问题**：函数签名 `Vec<(usize, usize)>` 不传达 `usize::MAX` 哨兵语义。若下游代码直接 `right_rows[usize::MAX]` 或 `right_keys[usize::MAX]`，触发 panic 或越界访问。

**影响**：当前零生产调用点（仅集成测试使用），风险可控。但若未来接线 JOIN 主链路，忘记检查哨兵即引入崩溃。

**修复建议**：改为 `Vec<(usize, Option<usize>)>` 或在函数 docstring 明确标注 `usize::MAX` 哨兵约定。

---

### 🟡-4 — `columnar_hash_join_i64` / `columnar_hash_join_str` 生产零调用点

**位置**：`columnar_join.rs:19,39`

```rust
pub fn columnar_hash_join_i64(left_keys: &[i64], right_keys: &[i64]) -> Vec<(usize, usize)> { ... }
pub fn columnar_hash_join_str(left_keys: &[String], right_keys: &[String]) -> Vec<(usize, usize)> { ... }
```

**问题**：grep 全仓 `src/` 仅 `tests/columnar_join_tests.rs` 引用。`mod.rs:15` 注释"集成测试需 pub mod"证实这是为测试暴露的 API。

**影响**：生产代码零影响。但 `columnar_left_hash_join_i64`（`:57`）同样零生产调用点，三者共 79 行死代码。

**修复建议**：若 `tests/columnar_join_tests.rs` 仍活跃维护，保留现状并注释"测试专用"。否则整体删除 `columnar_join.rs`，`mod.rs:15` 改为 `mod columnar_join;`（私有）。

---

### 🟡-5 — `execute_columnar_filter` 默认分支 `_ => false` 静默丢弃未知运算符

**位置**：`columnar_read.rs:176`

```rust
_ => false,
```

**问题**：若协议新增过滤运算符（如 `$regex`）未在此 match 补充，所有行返回 `matched: []`，用户看到空结果而非错误。

**影响**：低于 `compound/helpers.rs:147` 的 `_ => true`（后者会误匹配全表）。当前 `filter_op` 来自请求字符串，match arms 是封闭集合，新增运算符需同步更新。

**修复建议**：默认分支返回错误或记录 warning，避免静默空结果。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| `tests/columnar_join_tests.rs`（集成） | — | columnar_hash_join_i64/str/left | 无 `execute_columnar_*` 路径测试 |
| 无 `#[cfg(test)]` | 0 | — | create/insert/scan/aggregate/filter 全路径无单元测试 |

**缺口说明**：
- `execute_columnar_insert` 的 schema 漂移（🟡-1）和类型降级（🟡-2）无回归测试。
- `execute_columnar_filter` 的 `column_value_ordering` NaN 路径无测试。
- `columnar_hash_join` 三函数仅集成测试覆盖，无边界条件测试（空表/重复 key/single side）。

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 0 | 无内存安全 / 崩溃 / 数据丢失级缺陷 |
| 🟠 P1 | 0 | 无安全绕过 / 事务一致性破坏 |
| 🟡 P2 | 5 | 数据完整性 (2)、类型安全 (1)、API 卫生 (1)、死代码 (1) |
| 🟢 P3 | 0 | — |

**整体评价**：`executor/columnar_ops/` 接线完整、无安全漏洞。主要风险为 🟡-1 列漂移（数据完整性）和 🟡-2 类型信息丢失（往返降级）。`columnar_hash_join` 系列为测试专用死代码，不影响生产。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/columnar_ops/mod.rs` | 18 | 已读 |
| `src/executor/columnar_ops/columnar_read.rs` | 218 | 已读 |
| `src/executor/columnar_ops/columnar_write.rs` | 215 | 已读 |
| `src/executor/columnar_ops/columnar_join.rs` | 79 | 已读 |
| 合计 | 530 | — |
