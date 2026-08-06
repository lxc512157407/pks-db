# executor/aggregate 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：`src/executor/aggregate/` 全目录 3 文件（mod.rs / aggregate_helpers.rs / aggregate_helpers_tests.rs），约 696 行

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | COUNT / SUM / AVG / MIN / MAX / COUNT DISTINCT 聚合计算；单表扫描聚合 + 跨表 JOIN 后聚合；HAVING 过滤 |
| 生产入口 | `execute_aggregate`（`mod.rs:18`） |
| 调用方 | `src/executor/dispatch.rs:269` — `DsqpOperation::Aggregate => self.execute_aggregate(req)?` |
| 辅助函数 | `extract_table_filters`（`src/executor/utils.rs:20,52`）、`detect_join_tables`（`src/executor/utils.rs:66`） |
| 测试 | `aggregate_helpers_tests.rs` — 14 个单元测试（#[cfg(test)] #[path] 内嵌，不改变可见性） |

---

## 1. 架构与调用链验证

### 1.1 执行路径

```
dispatch.rs:269 (DsqpOperation::Aggregate)
  → aggregate/mod.rs:18 execute_aggregate()
      ├─ mod.rs:24 detect_join_tables() → 非空 → execute_aggregate_joined_route()
      │     ├─ mod.rs:67 execute_select_joined()      ← select.rs 的 JOIN 实现
      │     └─ mod.rs:68 execute_aggregate_joined()   ← aggregate_helpers.rs:compute_agg_value_generic
      ├─ mod.rs:39 execute_count_star_fast_path()     ← O(1) storage.count()
      ├─ mod.rs:53 build_approx_response()            ← rows > 100k 近似聚合
      └─ mod.rs:57 build_grouped_response()           ← 常规 GROUP BY
            └─ aggregate_helpers.rs:256 matches_having() → HAVING 过滤
```

### 1.2 反证（铁律 3）

- `execute_aggregate` **唯一**生产调用点 = `dispatch.rs:269`（grep 全仓仅此 1 处）。
- `execute_aggregate_joined` **唯一**调用点 = `execute_aggregate_joined_route`（`mod.rs:68`）。
- `compute_agg_value_generic` **唯一**调用点 = `compute_agg_value` / `compute_agg_value_joined`（`aggregate_helpers.rs:119,128`）。
- `matches_having` **唯一**调用点 = `build_grouped_response` / `execute_aggregate_joined`（`mod.rs:256,212`）。
- `build_approx_results` / `build_grouped_results` **唯一**调用点 = `build_approx_response` / `build_grouped_response`。

**结论**：全部核心路径均已接线，无死代码 / 写而未用。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| COUNT(*) 快速路径 | `mod.rs:83-102` | O(1) `storage.count()`，正确绕过扫描 |
| 快速路径守卫 | `mod.rs:31-42` | `stf.is_empty() && group_by.is_empty() && having.is_empty() && aggregates.len() == 1` 五重守卫，确保仅对无条件 COUNT(*) 启用 |
| 分组数上限 | `mod.rs:136` | `MAX_GROUP_KEYS = 1_000_000`，与 `max_scan_rows` 同量级，防高基数列 OOM |
| 分组数检查时机 | `mod.rs:150` | `!groups.contains_key(&group_key) && groups.len() >= MAX_GROUP_KEYS` → 新 key 达上限时拒绝，不覆盖已有 group |
| HAVING AND 语义 | `aggregate_helpers.rs:141-144` | `.all(|(k,v)| matches_having_field(...))`，任一条件失败即整体失败 |
| 近似聚合阈值 | `mod.rs:52` | `rows.len() > 100_000 && group_by.is_empty() && having.is_empty()`，仅对无条件大结果集启用 |
| Null/空集哨兵 | `aggregate_helpers.rs:71-109` | Sum/Avg 返回 `Value::Null`；Max/Min 用 `NEG_INFINITY` / `INFINITY` 哨兵区分空集 |
| 测试内嵌 | `aggregate_helpers.rs:264-266` | `#[cfg(test)] #[path = "..._tests.rs"] mod tests;` — 不暴露私有函数 |
| 泛型抽象 | `aggregate_helpers.rs:17-45` | `Aggregatable` trait 同时服务 `Row` 和 `HashMap<String, Value>`（JOIN 场景），无重复逻辑 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟡-1 — `op_passes` 对非数值 HAVING 运算数保守放行

**位置**：`aggregate_helpers.rs:164-169`

```rust
fn op_passes(op: &str, rv: &Value, threshold: &Value) -> bool {
    let (r, t) = match (rv.as_f64(), threshold.as_f64()) {
        (Some(r), Some(t)) => (r, t),
        _ => return true,  // ← 非数值直接通过
    };
```

**问题**：`serde_json::Value::as_f64()` 对 `Null`、`String`、`Bool` 返回 `None`。此时 `op_passes` 直接返回 `true`，意味着：
- `HAVING count >= 50` 在 `count = Null` 时通过（SUM/AVG 空集结果）。
- `HAVING status = "ok"` 在 `status` 为字符串时通过（因为字符串 `as_f64()` 为 None）。

**影响**：结果集包含不应通过的组，用户看到多余数据。

**根因**：注释称"保守地视为通过（与原实现 `_ => {}` 一致）"，属于为兼容旧行为保留的缺陷。

**修复建议**：Null / 非数值应明确返回 `false`（除 `!=` 外）。若需兼容旧客户端，可在 `matches_having_field` 增加类型检查。

---

### 🟡-2 — `build_approx_response` 全量物化 JSON 再近似聚合

**位置**：`aggregate_helpers.rs:184-197`（`rows_to_json_values`）

```rust
fn rows_to_json_values(rows: &[Row]) -> Vec<Value> {
    rows.iter()
        .map(|row| {
            let mut obj = serde_json::Map::new();
            obj.insert("_id".into(), json!(row.key));
            for field in row.field_names.iter() {
                if let Some(value) = row.get(field) {
                    obj.insert(field.clone(), value.to_json_value());
                }
            }
            Value::Object(obj)
        })
        .collect()
}
```

**问题**：`build_approx_response` 在 `rows > 100_000` 时调用 `rows_to_json_values`，将每行每字段的 `CompactValue` 序列化为 `serde_json::Value`。`approx_count` / `approx_sum` 等仅需单字段值，却被迫全列克隆。

**影响**：宽表（如 100 列 × 100k 行）触发 10M 次 `to_json_value()` 分配，可能使近似路径比常规路径更慢。

**修复建议**：approx 函数直接迭代 `&Row` + field name，避免中间 JSON 物化。

---

### 🟡-3 — `execute_aggregate_joined` 可见性过度暴露

**位置**：`mod.rs:175`

```rust
pub fn execute_aggregate_joined(
    &self,
    rows: &[HashMap<String, Value>],
    agg_spec: &crate::protocol::AggregateSpec,
) -> Vec<HashMap<String, Value>> {
```

**问题**：该函数仅被 `execute_aggregate_joined_route`（同文件私有）调用，但声明为 `pub`。grep 全仓无其他调用点。

**影响**：API 表面污染，外部模块可绕过 `execute_aggregate` 直接注入任意 `Vec<HashMap<String, Value>>` 进行聚合，跳过分片路由 / 权限检查。

**修复建议**：改为 `pub(crate)` 或 `fn`（私有）。

---

### 🟡-4 — GROUP BY 缺失字段导致分组键长度不一致

**位置**：`mod.rs:140-148`

```rust
let group_key: Vec<(String, Value)> = if agg_spec.group_by.is_empty() {
    vec![]
} else {
    agg_spec
        .group_by
        .iter()
        .filter_map(|f| row.get(f).map(|v| (f.clone(), v.to_json_value())))
        .collect()
};
```

**问题**：`filter_map` 跳过缺失字段。若 `group_by = ["status", "category"]`：
- 行 A（缺 `category`）→ group_key = `[("status", "active")]`
- 行 B（缺 `status`）→ group_key = `[("category", "premium")]`
- 行 C（两字段都有）→ group_key = `[("status", "active"), ("category", "premium")]`

行 A 与行 C 不会分到同一组（因为键长度不同），但语义上它们都表示"status=active 且 category 未知"。

**影响**：稀疏字段表上 GROUP BY 产生大量单行分组，聚合结果偏离用户预期。

**修复建议**：缺失字段用 `Value::Null` 填充，保证所有行生成等长 group_key。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| `aggregate_helpers_tests.rs` | 14 | compute_agg_value（6 函数）× 空集/正常值 + matches_having（SQL/MongoDB/多条件/标量/缺失字段/非数值） | 无 group_by 缺失字段测试、无 approx 路径测试、无 joined 路径测试 |

**缺口说明**：
- `build_approx_response` 路径无单元测试（需构造 >100k 行，测试环境可降阈值验证）。
- `execute_aggregate_joined_route` 路径无单元测试。
- 🟡-1 / 🟡-4 场景无回归测试。

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 0 | 无内存安全 / 崩溃 / 数据丢失级缺陷 |
| 🟠 P1 | 0 | 无安全绕过 / 事务一致性破坏 |
| 🟡 P2 | 4 | 结果正确性 (2)、性能 (1)、API 卫生 (1) |
| 🟢 P3 | 0 | — |

**整体评价**：`executor/aggregate/` 架构清晰、接线完整、无死代码。核心算法（6 种聚合 + HAVING）有单元测试覆盖且逻辑正确。主要风险集中在边缘语义：
1. 非数值 HAVING 保守放行（🟡-1）最可能导致用户困惑。
2. 缺失 GROUP BY 字段的分组行为（🟡-4）在稀疏表上会产生直观错误的结果。
3. 近似路径的全量 JSON 物化（🟡-2）是性能隐患，宽表上可能适得其反。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/aggregate/mod.rs` | 220 | 已读 |
| `src/executor/aggregate/aggregate_helpers.rs` | 267 | 已读 |
| `src/executor/aggregate/aggregate_helpers_tests.rs` | 209 | 已读 |
| 合计 | 696 | — |
