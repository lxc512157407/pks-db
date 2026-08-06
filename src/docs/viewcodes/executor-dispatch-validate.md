# AUDIT-REPORT: src/executor/dispatch_validate.rs

## 范围与基线

| 项目 | 内容 |
|---|---|
| 模块 | `src/executor/dispatch_validate.rs` |
| 文件 | `dispatch_validate.rs`(264L) |
| 总行数 | 264 |
| 审计方法 | 100% 源码精读 + AUDIT-SOP 12 类 + grep 调用点核验 |
| 调用点核验 | `execute_dry_run` → dispatch.rs:206 / `execute_explain` → dispatch.rs:209 — 全部存活 |

## 调用点核验

```text
execute_dry_run
└── src/executor/dispatch.rs:206   (DsqpRequest.dry_run == true)

execute_explain
└── src/executor/dispatch.rs:209   (DsqpRequest.explain == true)
```

## 审计发现

### 🟡-1 warnings 向量恒为空，数据流死代码

- **文件**: `dispatch_validate.rs:14`
- **代码**: `let warnings: Vec<DsqpWarning> = Vec::new();`
- **问题**: `warnings` 在函数内始终为空，既未被任何校验逻辑 push，也未被 conditional 修改。最终传入 `DsqpResponse::dry_run_result(valid, errors, warnings, ...)` 永远是空数组。
- **AUDIT-SOP 归类**: Dead code with bugs（数据流死代码，占用 API 返回结构但无实际语义）
- **影响**: 客户端永远收不到 dry_run 警告（如 "字段已废弃"、"隐式类型转换" 等潜在有用信息）
- **建议**: 移除 warnings 参数以简化 API，或补充具体 warning 生成逻辑（如 schema 中 deprecated 字段提示）

### 🟡-2 validate_operation_requirements 遗漏 Upsert 操作

- **文件**: `dispatch_validate.rs:124`
- **代码**: `if matches!(req.operation, DsqpOperation::Insert | DsqpOperation::Update)`
- **问题**: `Upsert`（若存在该枚举值）既不被 Insert 也不被 Update 匹配，因此不会校验 `data` 非空。Upsert 语义上需要 data 才能插入新行。
- **AUDIT-SOP 归类**: Logic-right, boundary-wrong（枚举分支未覆盖全量）
- **影响**: 若存在 `DsqpOperation::Upsert`，`dry_run` 对缺少 data 的 Upsert 请求不会报错
- **建议**: 增加 `DsqpOperation::Upsert` 到 data 必填分支；或先 grep 确认 DsqpOperation 枚举全量

### 🟡-3 resolve_sort_and_pagination 仅展示首个 order_by

- **文件**: `dispatch_validate.rs:245`
- **代码**: `req.order_by[0].field`
- **问题**: 多字段排序时（如 `ORDER BY a ASC, b DESC`），explain 计划仅展示第一个排序字段，丢失后续排序信息。
- **AUDIT-SOP 归类**: Comment deception（未声明仅展示首个排序字段）
- **影响**: EXPLAIN 输出不完整，用户无法从执行计划中看到完整排序策略
- **建议**: 遍历 `req.order_by` 拼接完整排序描述（如 `"by a asc, b desc"`）

### 🟡-4 explain 行数估算退化为二元判断

- **文件**: `dispatch_validate.rs:166-171`
- **代码**:
  ```rust
  let est_rows = if req.filters.is_empty() {
      "full_scan".to_string()
  } else {
      "filtered_scan".to_string()
  };
  ```
- **问题**: 估算行数未基于表统计信息（如 `count(*)` 或 zone map 选择性），仅为有无过滤条件的二元字符串。Explain 计划的诊断价值有限。
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（有统计信息但不使用）
- **影响**: EXPLAIN 无法帮助用户优化查询（无法区分 `WHERE id=1` 和 `WHERE name LIKE '%a%'` 的成本差异）
- **建议**: 接入 zone map / GSI 选择性估算（如 `entity.fields[i].zone_map` → "zone_map_filtered"）

### 🟡-5 resolve_engine 未考虑 UPDATE/DELETE 的 where 复杂度

- **文件**: `dispatch_validate.rs:184-199`
- **问题**: `resolve_engine` 仅基于 `vector`/`query_text`/`aggregate`/`fields` 判断引擎。对于 `Update`/`Delete` 操作，无论 filters 多复杂，均落入最后的 `else` 分支（若 fields 非空则 `columnar_scan`，否则 `kv_point_lookup`）。这可能误导：带复杂 filters 的 UPDATE 实际走 row-by-row 而非批量。
- **AUDIT-SOP 归类**: Comment deception（未声明 engine 策略仅适用于 SELECT 类操作）
- **建议**: 对 Update/Delete 增加基于 filters 复杂度的引擎描述（如 `"row_update_filtered"`）

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|---|---|---|
| 1. Use-after-free | ✅ 无 | 无 unsafe / 裸指针 |
| 2. Logic-right, Physics-wrong | 🟡 🟡-4 | explain 行数估算未使用统计信息 |
| 3. Built-but-not-wired | ✅ 无 | dry_run/explain 均接入 dispatch |
| 4. Fail-open | 🟡 🟡-1/🟡-2 | warnings 恒空；Upsert data 校验遗漏 |
| 5. Hash collision | ✅ 无 | 无哈希表直接使用 |
| 6. Fire-and-forget | ✅ 无 | 同步返回 |
| 7. TOCTOU | ✅ 无 | dry_run 不读数据，仅 schema 校验 |
| 8. Resume/Checkpoint | N/A | 无状态校验 |
| 9. Comment deception | 🟡 🟡-3/🟡-5 | 未声明多排序/Update 策略限制 |
| 10. Injection surface | ✅ 无 | 字段名/运算符为白名单校验，无动态执行 |
| 11. Dead code with bugs | 🟡 🟡-1 | warnings 向量死代码 |
| 12. Resource/Cache lifecycle | ✅ 无 | 无资源分配 |

## 结论

`dispatch_validate.rs` 是轻量级预校验模块，核心风险较低。主要问题是 **API 完整性**（warnings 恒空、Upsert 遗漏）和 **EXPLAIN 信息密度不足**（行数估算二元化、多排序截断）。无内存安全或 panic 风险。

**建议修复优先级**: 🟡-1 > 🟡-2 > 🟡-3 > 🟡-4 > 🟡-5
