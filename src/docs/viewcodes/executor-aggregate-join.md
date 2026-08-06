# executor/aggregate + executor/join 审计报告

> 审核日期: 2026-08-07 | 审核人: AUDIT-SOP 逐模块复核
> 覆盖文件: executor/aggregate/{mod.rs,aggregate_helpers.rs} + executor/join/{mod.rs,helpers.rs}
> 注: executor/columnar_ops 与 executor/compound 已在 INDEX.md 注册，不重复报告

---

## 模块概览

| 模块 | 文件数 | 总行数 | 职责 |
|------|--------|--------|------|
| executor/aggregate | 2 (+ tests) | ~481 | COUNT/SUM/AVG/MIN/MAX 聚合 + GROUP BY + HAVING |
| executor/join | 2 | ~286 | Hash Join / Left Join / Multi-hop Join / FFX 向量化 JOIN |

---

## 审计发现

### 🟡-1: `execute_aggregate_joined` 缺少 GROUP BY 基数上限

**文件**: `src/executor/aggregate/mod.rs:175-218`
**严重度**: 🟡 低 (仅 pub 接口暴露，实际调用方有隐式上限)

**描述**:
`build_grouped_response` 有 `MAX_GROUP_KEYS=1_000_000` 基数上限保护（mod.rs:136），但 `execute_aggregate_joined` 没有对应的上限检查。该函数是 `pub` 方法，理论上可被外部调用方传入无界行集。

**实际风险**:
- 唯一调用方是 `execute_aggregate_joined_route`（mod.rs:61-79），其输入来自 `execute_select_joined`，后者被 `MAX_JOIN_RESULT_ROWS=100_000` 和 `match_and_merge_rows` 上限双重保护
- 当前调用路径不会触发 OOM，但防御深度不足

**建议**: 对该函数添加与 `build_grouped_response` 同等级的 `MAX_GROUP_KEYS` 检查，或改为 `pub(super)` 限制可见性。

---

### 🟡-2: `execute_vectorized_join` 空 filter 时无条件 `to_vec` 全量克隆

**文件**: `src/executor/join/mod.rs:197-203`
**严重度**: 🟡 低 (上游数据量受 JOIN 路径约束)

**描述**:
```rust
let filtered_rows = if target_filters.is_empty() {
    target_rows.to_vec()  // 全量克隆
} else {
    let bitmap = ...;
    bitmap.materialize_hashmap_rows(target_rows)
};
```
当 `target_filters` 为空时，`target_rows.to_vec()` 将整个目标行集克隆一份。下游 `match_and_merge_rows` 有 100k 上限，但克隆发生在上限之前。

**实际风险**:
- `target_rows` 来自 `fetch_hop_target_rows`（join/mod.rs:134-157），使用 `scan_filtered` + `$in` 查询
- 中间跳的 `fetch_hop_target_rows` 没有 `$in` 过滤（`is_last_hop=false` 时），返回全表 → 可能触发大内存分配
- 最终跳有 `$in` 限制，但中间跳的全表扫描结果直接传给 `execute_vectorized_join`

**建议**: 在 `fetch_hop_target_rows` 中为非最终跳也添加行数上限，或对 `target_rows` 长度做 `MAX_JOIN_RESULT_ROWS` 保护。

---

### 🟡-3: `op_passes` 对非数值 HAVING 操作数返回 true（静默通过）

**文件**: `src/executor/aggregate/aggregate_helpers.rs:164-179`
**严重度**: 🟡 低 (文档已标注为有意设计)

**描述**:
```rust
fn op_passes(op: &str, rv: &Value, threshold: &Value) -> bool {
    let (r, t) = match (rv.as_f64(), threshold.as_f64()) {
        (Some(r), Some(t)) => (r, t),
        _ => return true,  // 非数值：保守通过
    };
    ...
}
```
当 HAVING 条件引用的聚合结果或阈值不是数值时，所有比较运算符（`>=`, `>`, `<=`, `<`, `!=`, `=`）都返回 true。例如 `HAVING AVG(name) > 100` 会静默通过而非报错。

**建议**: 至少对 `=` 和 `!=` 运算符做更严格的类型检查（字符串 vs 字符串比较），而非一律返回 true。

---

## 正面发现（已正确实现）

1. **COUNT(*) O(1) 快速路径** (mod.rs:30-42): 正确检测 `COUNT(*)` 无 GROUP BY/HAVING/filter 场景，直接调用 `storage.count()` 返回 O(1) 结果，无需扫描任何行。

2. **GROUP BY 基数上限** (mod.rs:136-157): `build_grouped_response` 在 `MAX_GROUP_KEYS=1_000_000` 时拒绝查询并返回 `CapacityExceeded` 错误，而非静默 OOM。

3. **JOIN 结果集上限** (helpers.rs:159): `MAX_JOIN_RESULT_ROWS=100_000` 在 `match_and_merge_rows` 中每行检查，防止笛卡尔积爆炸。

4. **FFX 位图预过滤 + Hash Join 两阶段** (mod.rs:174-210): 向量化 JOIN 先用 FFX 位图过滤目标行，再构建 hash map，减少内存分配。

5. **$or 去重使用结构化行键** (join.rs:143-144): 使用 `canonical_row_key` (BTreeMap 排序后的 JSON Object) 做去重，避免 Debug 字符串指纹碰撞。

6. **HAVING 过滤在聚合后应用** (aggregate_helpers.rs:256 / mod.rs:212): 两处聚合路径均正确在 `build_grouped_results` 和 `execute_aggregate_joined` 中应用 HAVING 过滤。

---

## 总结

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 must-fix | 0 | - |
| 🟠 should-fix | 0 | - |
| 🟡 suggestion | 3 | 防御深度/类型检查/内存优化 |

**整体评价**: 两个模块整体质量良好。聚合路径有明确的基数上限和 OOM 保护，JOIN 路径有结果集上限保护。三个 🟡 发现均为防御深度不足，不影响当前调用路径的正确性。

---

## 第二轮深度审计补充（2026-08-07）

> 以下发现由 Explore agent 全量源码复核 + advisor 二次确认，追加至原报告。

### 🟠-1 LEFT JOIN 全量丢行（join/mod.rs:97-99）

**Category**: Logic bug

`execute_multi_hop_join_for_target` 在 `join_values` 为空时直接 `return Ok(vec![])`，未检查 `is_left_join`。当所有主表行都缺失 join key 字段时，LEFT JOIN 应保留所有主表行并填充 NULL 目标列，但当前实现返回空结果集，等同于 SEMI JOIN 行为。

**Fix**: 当 `is_left_join && !result_rows.is_empty()` 时，继续走 `execute_vectorized_join`，传入空 `target_map` + 构造含全部目标字段的 `null_row`。

---

### 🟠-2 GROUP BY 缺失字段被静默丢弃（aggregate/mod.rs:143-148）

**Category**: Logic bug

`build_grouped_response` 使用 `filter_map(|f| row.get(f).map(...))` 构建 group key。当行缺少 GROUP BY 字段时，该字段从 key 中消失而非填充 NULL。导致：缺少不同字段的行被分到不同组（应为同一 NULL 组），聚合结果错误。

**Fix**: 改用 `map(|f| (f.clone(), row.get(f).map(|v| v.to_json_value()).unwrap_or(Value::Null)))`。

---

### 🟠-3 JOIN 后聚合缺失字段同样被丢弃（aggregate/mod.rs:185-189）

**Category**: Logic bug

`execute_aggregate_joined` 使用与 `build_grouped_response` 相同的 `filter_map` 模式构建 GROUP BY key，JOIN 后聚合同样存在缺失字段分组错误问题。

**Fix**: 同 🟠-2。

---

### 🟠-4 JOIN 后聚合 HashMap 无上限（aggregate/mod.rs:180-192）

**Category**: Unbounded allocations / OOM risk

`execute_aggregate_joined` 构建 `groups: HashMap<...>` 无基数限制。常规 scan 路径的 `build_grouped_response` 有 `MAX_GROUP_KEYS = 1_000_000` 保护，但 JOIN 聚合路径缺少此守卫。高基数 GROUP BY + JOIN 结果可导致 HashMap 无界增长、OOM。

**Fix**: 在 `groups.entry(group_key).or_default().push(row)` 前增加 `MAX_GROUP_KEYS` 检查，与 `build_grouped_response` lines 150-157 对称。

---

### 🟠-5 HAVING 对 NULL 聚合结果和非数值操作数静默通过（aggregate/aggregate_helpers.rs:164-168）

**Category**: Logic bug / Inconsistent error handling

`op_passes` 的 `_ => return true` catch-all 导致两个问题：
1. `HAVING {"age": {"$gt": "string"}}` 匹配所有行而非被拒绝
2. 聚合结果为 NULL 时（如 SUM over all-NULLs），`rv.as_f64()` 返回 None，wildcard arm 触发，HAVING 通过。SQL 语义应为 UNKNOWN/FALSE。

**Fix**: 对未知操作符和非数值/NULL 操作数返回 `false`。

---

### 🟡-4 COUNT(DISTINCT col) 错误计数 NULL 值（aggregate/aggregate_helpers.rs:58-65）

**Category**: Logic bug

`CountDistinct` 将 `Value::Null` 序列化为字符串 `"null"` 后插入 HashSet。SQL `COUNT(DISTINCT col)` 应忽略 NULL。

**Fix**: 在 `serde_json::to_string` 前加 `.filter(|v| !v.is_null())`。

---

### 🟡-5 COUNT(col) 将 NULL 字段值计入（aggregate/aggregate_helpers.rs:57）

**Category**: Logic bug

`Count` arm 无条件返回 `json!(group_rows.len() as u64)`，忽略 `field` 参数。SQL `COUNT(col)` 应只计数非 NULL 值，`COUNT(*)` 才计数全量。当前 `COUNT(col)` 与 `COUNT(*)` 行为相同。

**Fix**: `field` 为 `Some(col)` 且 `col != "*"` 时，只计数 `r.json_field(col)` 非 NULL 的行。

---

### 🟡-6 LEFT JOIN 目标表无匹配行时缺少 NULL 列模板（join/helpers.rs:139-153）

**Category**: Logic bug

`build_null_row_template` 在 `target_map` 为空时返回 `HashMap::new()`。LEFT JOIN 结果缺少目标表 NULL 填充列，调用方无法知道应填充哪些列。

**Fix**: `is_left_join && target_map.is_empty()` 时，从已知 schema（`target_fields` / `JoinHop.target_key`）构造 `null_row`。

---

### ⚪-1 死代码：execute_smart_join（join/mod.rs:163-172）

**Category**: Dead code

`execute_smart_join` 是 `pub` 方法但全仓库零调用（grep 验证）。注释声称"向量化路径始终更优"，该方法只委托到 `execute_vectorized_join`。

**Fix**: 删除死方法，或作为公开 API 添加文档和测试。

---

### ⚪-2 resolve_hop_join_key_field 缺少空切片检查（join/helpers.rs:68-73）

**Category**: Missing bounds check

函数在 `hop_idx == 0` 时索引 `path[0]` 未先检查 `path.is_empty()`。当前唯一调用点在 `path.iter().enumerate()` 循环内，保证 `path.len() > 0`，但函数签名 `pub(super)` 允许同模块其他代码传入空切片。

**Fix**: 加 `if path.is_empty() { return String::new(); }` 保护。

---

## 接线验证

| 方法 | 调用方 | 状态 |
|---|---|---|
| execute_aggregate | dispatch.rs:269 | ✅ |
| execute_select_joined | select.rs:55, compound/join.rs:38,140 | ✅ |
| execute_aggregate_joined | aggregate/mod.rs:68 (内部) | ✅ |
| execute_aggregate_joined_route | aggregate/mod.rs:26 (内部) | ✅ |
| execute_vectorized_join | join/mod.rs:114,171 (内部) | ✅ |
| execute_smart_join | 无 | ⚪ 死代码 |
