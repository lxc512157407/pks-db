# executor/compound/ 审计报告

**审计日期**: 2026-08-07  
**审计范围**: 4 文件（mod.rs, helpers.rs, single_table.rs, join.rs）  
**总行数**: ~600 行  
**审计方法**: AUDIT-SOP §3 全量源码阅读 + grep 交叉引用

## 发现汇总

| 严重度 | 数量 | 类别 |
|---|---|---|
| 🔴 | 2 | 逻辑错误(2) |
| 🟠 | 1 | CPU DoS(1) |
| 🟡 | 1 | 静默过滤丢弃(1) |
| ⚪ | 0 | — |

---

## 🔴 发现

### 🔴-1 `value_matches_filter_op` catch-all `_ => true` 导致过滤器绕过

**文件**: `src/executor/compound/helpers.rs:147`  
**Category**: Logic bug / filter bypass

`value_matches_filter_op` 的最后一个 arm 是 `_ => true`，对所有未显式处理的 `FilterOp` 变体返回"匹配"。未处理的变体包括：`Type`, `All`, `Size`, `Within`, `Intersects`, `Near`。

当复合查询包含如 `{"age": {"$type": "number"}}` 或 `{"location": {"$within": [1,2,3,4]}}` 时，这些条件被解析为对应的 `FilterOp` 变体，但在 `value_matches_filter_op` 中落入 `_ => true`，导致行**无条件通过**过滤器。主扫描路径的 `eval_filter_op`（`filter.rs`）正确处理了所有这些变体；复合路径未同步。

**Fix**: 将 catch-all 改为 `_ => false`（默认拒绝未知/不可评估的条件），或对可实现的变体（`Type`/`Within`/`Intersects`/`Near`）补充实现。

---

### 🔴-2 `data_row_matches_conditions` 缺失逻辑运算符分发（JOIN 路径）

**文件**: `src/executor/compound/helpers.rs:75-86`  
**Category**: Logic bug

`data_row_matches_conditions` 是 JOIN 结果行的条件求值器，接收 `&HashMap<String, Value>`。它对每个 `(field, op)` 直接执行 `row.get(field)`，未检查 `op` 是否为逻辑运算符（`And`/`Or`/`Nor`/`Not`）。

当复合条件包含嵌套逻辑运算符时（如 `{"$and": [{"name":"alice"}, {"$or":[{"city":"NYC"}]}]}`），解析后条件列表中会出现 `("$or", FilterOp::Or(...))` 这样的条目。JOIN 结果行的字段名是真实列名（如 `name`, `city`），不含 `$or`，因此 `row.get("$or")` 返回 `None`，整个条件组被判定为 `false`，**合法行被静默丢弃**。

单表路径的 `row_matches_conditions`（同文件 L53-71）已正确处理：在 `row.get(field)` 前检查 `FilterOp::And|Or|Nor|Not` 并委托 `eval_filter_op_logical`。JOIN 路径未同步此修复。

**Fix**: 在 `data_row_matches_conditions` 的闭包开头添加逻辑运算符分发：
```rust
match op {
    FilterOp::And(_) | FilterOp::Or(_) | FilterOp::Nor(_) | FilterOp::Not(_) => {
        return crate::storage::pks_backend::utils::filter::eval_filter_op_logical(row, op);
    }
    _ => {}
}
```

---

## 🟠 发现

### 🟠-1 `$or` 条件组数量无上限（CPU DoS）

**文件**: `src/executor/compound/single_table.rs:156-167` 和 `src/executor/compound/join.rs:154-167`  
**Category**: Unbounded loops / allocations (CPU DoS)

`apply_compound_or`（单表）和 `apply_or_on_join_response`（JOIN）均遍历所有 `$or` 条件组 + 全表/JOIN 结果：`O(|$or_branches| * N)`。解析器的 `MAX_TOTAL_CONDITIONS`（10,000）不约束空条件组 `{}`（贡献 0 个叶子条件）。攻击者可发送 `{"$or": [{}, {}, ..., {}]}` 百万级空对象，循环次数仅受数组元素数量限制。每次迭代虽轻量（空条件组立即匹配），但百万次循环仍构成 CPU DoS。

**Fix**: 在 executor 层增加 `$or`/`$and`/`$nor` 条件组数量硬上限（如 `MAX_COMPOUND_BRANCHES = 1000`），在 `parse_compound_conditions` / `parse_compound_conditions_from_value` 进入行迭代前检查。

---

## 🟡 发现

### 🟡-1 `parse_compound_conditions` 静默丢弃带表名前缀的字段

**文件**: `src/executor/compound/helpers.rs:18-24`  
**Category**: Error swallowing / logic bug

`parse_compound_conditions` 对包含 `.` 的 key 执行 `parts[0] != table` 检查，不匹配时 `continue` 跳过。调用方（单表路径）接收不到任何反馈。用户查询中的字段名拼写错误（如 `"users.name"` 在单表查询中）会被静默忽略，导致查询返回过多行（过滤器被省略）。

**安全影响**: 不泄露跨表数据（单表 executor 只扫描主表），但用户得不到"过滤器被忽略"的提示。

**Fix**: 至少增加 `tracing::warn!` 日志，让操作员能发现被跳过的字段。

---

## 已确认修复项（审计过程中已正确修复）

| 项目 | 说明 | 位置 |
|------|------|------|
| LIKE/NotLike regex 缓存 | 改用 `get_or_compile_regex` 线程级缓存，消除 per-row 编译 | helpers.rs:103-113 |
| `row_matches_conditions` 逻辑运算符 | Row 路径已正确委托 `eval_filter_op_logical` | helpers.rs:59-64 |

---

## 接线验证

| 方法 | 调用方 | 状态 |
|---|---|---|
| execute_compound_query | dispatch.rs → select.rs:50 | ✅ |
| execute_compound_query_single_table | mod.rs:82 (内部) | ✅ |
| execute_compound_query_with_join | mod.rs:68 (内部) | ✅ |
| parse_compound_conditions | single_table.rs, helpers.rs | ✅ |
| parse_compound_conditions_from_value | join.rs | ✅ |
| row_matches_conditions | single_table.rs | ✅ |
| data_row_matches_conditions | join.rs | ✅（有 🔴-2 bug） |
| value_matches_filter_op | helpers.rs 内部 | ✅（有 🔴-1 bug） |
