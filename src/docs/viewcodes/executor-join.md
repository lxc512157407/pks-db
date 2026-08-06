# executor/join 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：`src/executor/join/` 全目录 2 文件（mod.rs / helpers.rs），约 416 行

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | 跨表关联查询（Hash Join / Left Hash Join）；多跳路径 JOIN；FFX 位图预过滤 + 行式 Hash Join |
| 生产入口 | `execute_select_joined`（`mod.rs:32`） |
| 调用方 | `select.rs:55` / `compound/join.rs:38,140` / `aggregate/mod.rs:67` |
| 对外 API | `JoinSpec`（`executor/mod.rs:47` re-export） |
| 测试 | `compound/join_tests.rs`（仅测试 JOIN 结果后处理纯函数，不覆盖核心 join 逻辑） |

---

## 1. 架构与调用链验证

### 1.1 执行路径

```
dispatch.rs (DsqpOperation::Select / Aggregate)
  ├─ select.rs:55 execute_select_joined()          ← SELECT ... JOIN
  ├─ compound/join.rs:38,140 execute_select_joined() ← 复合 JOIN
  └─ aggregate/mod.rs:67 execute_select_joined()    ← 聚合后 JOIN

join/mod.rs:32 execute_select_joined()
  → join/mod.rs:42 execute_join_inner()
      ├─ helpers.rs:13 validate_join_paths()
      ├─ mod.rs:75 scan_main_table_filtered()
      ├─ helpers.rs:33 collect_join_keys()
      ├─ helpers.rs:42 build_initial_result_rows()
      └─ for target_table in join_tables:
          mod.rs:85 execute_multi_hop_join_for_target()
              ├─ helpers.rs:68 resolve_hop_join_key_field()
              ├─ helpers.rs:77 collect_join_values()
              ├─ mod.rs:134 fetch_hop_target_rows()
              │     └─ storage.scan_filtered(target_table, {$in: join_values})
              └─ mod.rs:182 execute_vectorized_join()
                    ├─ mod.rs:197 FFX batch_evaluate_hashmap(target_filters)
                    ├─ helpers.rs:106 build_target_hash_map()
                    ├─ helpers.rs:139 build_null_row_template()
                    └─ helpers.rs:165 match_and_merge_rows()
```

### 1.2 反证（铁律 3）

- `execute_select_joined` **唯一**生产调用点 = `select.rs:55` + `compound/join.rs:38,140` + `aggregate/mod.rs:67`（grep 全仓共 4 处）。
- `execute_smart_join` **唯一**调用点 = `join/mod.rs:171`（自调用，从未被外部模块直接调用）。
- `execute_vectorized_join` **唯一**调用点 = `execute_multi_hop_join_for_target` + `execute_smart_join`（同文件）。
- `JoinSpec` 通过 `executor/mod.rs:47` re-export，但全仓无外部构造点（仅 `join/mod.rs:117` 内部构造）。

**结论**：核心 JOIN 路径接线完整，但 `JoinSpec` + `execute_smart_join` / `execute_vectorized_join` 对外暴露过度。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| 路径验证 | `helpers.rs:13-30` | 调用 `entity::find_join_paths` + 逐一检查 `paths.contains_key(t)` |
| JOIN key 投影 | `helpers.rs:42-65` | `build_initial_result_rows` 保留用户指定字段 + join_keys |
| 多跳 key 命名 | `helpers.rs:68-74` | `resolve_hop_join_key_field` 对 hop_idx>0 生成 `"prev_table.key"` 格式 |
| $in 过滤推送 | `mod.rs:142-148` | `fetch_hop_target_rows` 将 join_values 作为 `$in` 过滤下推 |
| FFX 预过滤 | `mod.rs:197-203` | `batch_evaluate_hashmap(target_rows, target_filters)` 向量化过滤 |
| hash map 容量预分配 | `helpers.rs:112` | `estimated_cap = (len * 4 / 3).max(64)` |
| 结果集上限 | `helpers.rs:159` / `mod.rs:178,186,194` | `MAX_JOIN_RESULT_ROWS = 100_000` 三处守卫 |
| LEFT JOIN null 填充 | `helpers.rs:139-153` | 从 target_map 采样生成 null_row 模板 |
| INNER JOIN 缺 join_key | `helpers.rs:174` | `row.get(join_key)` 为 None 时直接跳过 |
| 列式 JOIN 类型安全 | `columnar_ops/columnar_join.rs:19-54` | i64/String 独立实现，无 Value 装箱 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟡-1 — `serde_json::Value` 作为 HashMap key 存在类型等价性问题

**位置**：`helpers.rs:106-136` `build_target_hash_map`

```rust
pub(super) fn build_target_hash_map(
    target_rows: &[HashMap<String, Value>],
    target_key: &str,
    ...
) -> HashMap<Value, Vec<HashMap<String, Value>>> {
    ...
    target_map.entry(key_val.clone()).or_default().push(projected);
}
```

**问题**：`serde_json::Value` 的 `Hash` 实现基于内部 `Number` 表示：
- `json!(1)`（整数）和 `json!(1.0)`（浮点）**不相等**（`PartialEq` 区分 Number::U64/ I64 / Float）
- 因此 `json!(1).hash()` ≠ `json!(1.0).hash()`，它们在 HashMap 中属于不同 key

**影响**：若主表 join key 为整数 `1`，目标表为浮点 `1.0`（或反之），JOIN 匹配失败，结果集丢失应匹配的行。这在从 CSV/JSON 导入数据时极易触发（JSON 数字默认为 `Number::Float`）。

**根因**：`columnar_join.rs` 通过独立 i64 / String 实现规避了此问题，但行式 Hash Join 走通用 `Value` 路径未做类型归一化。

**修复建议**：在 `build_target_hash_map` 和 `collect_join_values` 中对数字做类型归一化（如 `as_f64()` 统一比较，或 `is_i64()/is_u64()/is_f64()` 显式转换）。

---

### 🟡-2 — `build_null_row_template` 在 target_map 为空时生成空 null_row

**位置**：`helpers.rs:139-153`

```rust
pub(super) fn build_null_row_template(
    target_map: &HashMap<Value, Vec<HashMap<String, Value>>>,
    is_left_join: bool,
) -> HashMap<String, Value> {
    if is_left_join {
        target_map
            .values()
            .flatten()
            .next()
            .map(|sample| sample.keys().map(|k| (k.clone(), Value::Null)).collect())
            .unwrap_or_default()  // ← target_map 为空时返回空 HashMap
    } else {
        HashMap::new()
    }
}
```

**问题**：当 `target_filters` 过于严格或 `join_values` 无匹配时，`target_map` 可能为空。此时 `null_row` 为空 HashMap。

**影响**：LEFT JOIN 未匹配行执行 `merged.extend(null_row.clone())` 时，不扩展任何列。结果行缺少目标表所有字段（`orders.*` 完全缺失），下游聚合/投影可能 panic（字段不存在）或返回错误结果。

**示例**：
```sql
SELECT users.name, orders.amount
FROM users LEFT JOIN orders ON users.id = orders.user_id
WHERE orders.amount > 10000  -- 过滤掉所有 orders 行
```
结果中 `orders.amount` 字段完全不存在（而非为 `Null`）。

**修复建议**：若 `target_map.is_empty()`，应返回包含所有 target_fields 的 Null 行（已知 target_fields 来自 `JoinSpec`），而非空 HashMap。

---

### 🟡-3 — `collect_join_values` 静默跳过缺失 join_key 的行

**位置**：`helpers.rs:77-85`

```rust
pub(super) fn collect_join_values(
    result_rows: &[HashMap<String, Value>],
    join_key_field: &str,
) -> Vec<Value> {
    result_rows
        .iter()
        .filter_map(|row| row.get(join_key_field).cloned())
        .collect()
}
```

**问题**：`filter_map` 跳过 `join_key_field` 缺失的行。这些行的 join_values 不会被包含在 `$in` 过滤中。

**影响**：
- 对于 INNER JOIN：`match_and_merge_rows` 同样用 `row.get(join_key)` 判断，缺失的行也不会匹配到 target_rows。但 `join_values` 缺少这些值意味着 `fetch_hop_target_rows` 的 `$in` 过滤可能返回更少 target_rows（如果 target 表有对应 key 的行），导致后续 `match_and_merge_rows` 找不到匹配。
- 对于 LEFT JOIN：缺失 join_key 的主行在 `match_and_merge_rows` 中会得到 null_row 扩展，但 `$in` 过滤不包含该 key，不影响 target_rows 查询。

**根因**：`collect_join_values` 和 `match_and_merge_rows` 对"缺失 key"的语义不一致——前者跳过、后者保留（LEFT JOIN 时）或丢弃（INNER JOIN 时）。在 INNER JOIN + target 表有匹配行的情况下，主表行因 key 缺失而被 `collect_join_values` 间接导致 target_rows 查询不全，最终该主行在 `match_and_merge_rows` 中因 target_map 无匹配而被丢弃。行为上最终结果一致，但中间查询效率更低。

**修复建议**：改为 `flat_map` + `Option::map_or` 显式处理缺失，或保留 `filter_map` 但添加注释说明与 `match_and_merge_rows` 的语义对齐。

---

### 🟡-4 — `execute_smart_join` 和 `execute_vectorized_join` 对外暴露过度

**位置**：
- `mod.rs:163` `pub fn execute_smart_join`
- `mod.rs:182` `pub fn execute_vectorized_join`
- `mod.rs:21` `pub struct JoinSpec<'a>`（`Copy + Clone`）

**问题**：
- `execute_smart_join` / `execute_vectorized_join` 被声明为 `pub`，但全仓无外部调用点（仅 `execute_multi_hop_join_for_target` 和 `execute_smart_join` 自身调用）。
- `JoinSpec` 通过 `executor/mod.rs:47` re-export，外部模块可构造任意 `JoinSpec` 直接调用 `execute_vectorized_join`，跳过分片路由、权限检查、路径验证。

**影响**：
- API 表面污染，增加维护负担。
- 若未来外部模块误用 `execute_vectorized_join`，可能绕过 `validate_join_paths` 和 `scan_main_table_filtered`，产生未授权数据访问。

**修复建议**：将 `execute_smart_join` / `execute_vectorized_join` 改为 `pub(crate)` 或私有 `fn`；将 `JoinSpec` 的 re-export 改为 `pub(crate)` 或移除。

---

### 🟢-5 — MAX_JOIN_RESULT_ROWS 截断无用户感知

**位置**：`helpers.rs:159` / `mod.rs:178,186,194`

**说明**：结果集达到 100,000 行时静默截断返回，`total` 字段反映截断后数量，但无错误码或 warning 字段提示截断。与聚合模块的 `MAX_GROUP_KEYS` 行为一致（`aggregate/mod.rs:150` 报错拒绝），但 JOIN 选择"截断而非拒绝"。

**评价**：低优先级。截断避免 OOM，但用户可能不知结果不完整。可在 `DsqpResponse` 增加 `truncated: bool` 字段，本期不急。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| `compound/join_tests.rs` | ~20 | apply_not/nor/and_on_join_response / compare_join_order_values / sort_join_response / paginate_join_response / canonical_row_key | **不覆盖** `join/mod.rs` 核心路径（validate_join_paths / execute_join_inner / execute_vectorized_join / match_and_merge_rows） |

**缺口说明**：
- `execute_select_joined` 全链路无单元测试。
- `build_target_hash_map` / `match_and_merge_rows` / `build_null_row_template` 无测试。
- 🟡-1（Value 类型等价性）无回归测试。
- 🟡-2（target_map 为空）无回归测试。
- 列式 JOIN（`columnar_join.rs`）有独立测试文件 `columnar_join_tests.rs`（已读），覆盖 i64/String/LEFT JOIN，但未覆盖与行式 JOIN 的行为一致性。

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 0 | 无内存安全 / 崩溃 / 数据丢失级缺陷 |
| 🟠 P1 | 0 | 无安全绕过 / 事务一致性破坏 |
| 🟡 P2 | 4 | 结果正确性 (2)、API 卫生 (1)、测试缺口 (1，见 §4) |
| 🟢 P3 | 1 | 截断无感知（功能增强） |

**整体评价**：`executor/join/` 架构清晰，多跳路径验证 + FFX 预过滤 + 结果集上限保护均到位。主要风险集中在 `serde_json::Value` 类型系统的语义陷阱（🟡-1），在跨系统数据集成场景下可能导致静默的匹配失败。其次是 `build_null_row_template` 在极端过滤条件下的行为（🟡-2），可能产生字段缺失的畸形行。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/join/mod.rs` | 212 | 已读 |
| `src/executor/join/helpers.rs` | 204 | 已读 |
| `src/executor/columnar_ops/columnar_join.rs` | 78 | 已读（参照） |
| `src/executor/compound/join.rs` | ~200 | 已 grep（调用方） |
| 合计 | ~694 | — |
