# executor/pipeline + storage/pipeline 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：`src/executor/pipeline/` 全目录 6 文件 + `src/storage/pipeline.rs` + `src/storage/pipeline_condition.rs`，约 1,650 行

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | Pipeline 工作流编排（串行/并行/条件/重试/错误策略）；Saga 跨表事务编排（自动补偿/快照/日志） |
| 生产入口 | `execute_pipeline`（`pipeline_ops.rs:17`）/ `execute_saga`（`saga_ops.rs:95`） |
| 调用方 | `executor/dispatch.rs` — `DsqpOperation::Pipeline / Saga` |
| 数据模型 | `storage/pipeline.rs`（PipelineStep / PipelineResult / ErrorPolicy）/ `storage/pipeline_condition.rs`（WhenCondition） |
| 测试 | `pipeline_result.rs` 内嵌 #[cfg(test)]（serialize 故障注入）/ `saga_ops.rs:351-392`（L10 启动检查） |

---

## 1. 架构与调用链验证

### 1.1 Pipeline 执行路径

```
dispatch.rs (DsqpOperation::Pipeline)
  → pipeline_ops.rs:17 execute_pipeline()
      ├─ 串行 → pipeline_serial.rs:23 execute_pipeline_serial()
      │     ├─ is_step_skipped() → when 条件评估
      │     ├─ build_step_request() → DsqpRequest
      │     ├─ execute_step_with_retry()
      │     ├─ record_step_success/failure()
      │     └─ on_error (FailFast/Abort/Continue)
      │           ├─ failfast_on_step_error() → run_on_error_handlers()
      │           └─ abort_on_step_error() → rollback_completed_steps()
      │                 └─ build_rollback_filters() + reverse_operation()
      └─ 并行 → pipeline_parallel.rs:20 execute_pipeline_parallel()
            └─ std::thread::scope + handle.join()
```

### 1.2 Saga 执行路径

```
dispatch.rs (DsqpOperation::Saga)
  → saga_ops.rs:95 execute_saga()
      ├─ ensure_no_incomplete_saga() → L10 检查
      ├─ for step in steps:
      │     ├─ capture_saga_snapshot() → 写前快照（update/delete/upsert）
      │     ├─ self.execute(step_req)
      │     ├─ Ok → write_journal_entry()
      │     └─ Err → run_saga_compensations()
      │           └─ build_compensation_request() → reverse_operation_for_snapshot()
      └─ mark_saga_complete()
```

### 1.3 反证（铁律 3）

- `execute_pipeline` **唯一**生产调用点 = `dispatch.rs`（grep 全仓 1 处）。
- `execute_saga` **唯一**生产调用点 = `dispatch.rs`（grep 全仓 1 处）。
- `execute_pipeline_serial` / `execute_pipeline_parallel` **仅**被 `execute_pipeline` 调用。
- `reverse_operation` 调用点 = `pipeline_serial.rs:324`（rollback）+ `saga_ops.rs`（注释引用）。
- `build_rollback_filters` **唯一**调用点 = `pipeline_serial.rs:322`。
- `extract_snapshot_rows_for_update` **唯一**调用点 = `saga_ops.rs:296`。

**结论**：核心路径接线完整，无死代码。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| L10 启动检查 | `saga_ops.rs:13-28` | `ensure_no_incomplete_saga` 在启动时拒绝新 saga，避免并发冲突 |
| saga_id 单调递增 | `saga_ops.rs:129` | `saga_{}` + `next_txn_id()` 避免同毫秒并发 ID 碰撞 |
| journal 写入失败→补偿 | `saga_ops.rs:167-188` | WAL 写入失败立即触发补偿并返回错误 |
| 补偿逆序执行 | `saga_ops.rs:237` | `completed_names.iter().rev()` 正确逆序 |
| 多行 UPDATE 逐行补偿 | `saga_ops.rs:331-348` | `extract_snapshot_rows_for_update` 为每行生成独立 (data, filters) |
| 并行 scope 捕获 | `pipeline_parallel.rs:76` | `move ||` 闭包正确捕获 step 所有权 |
| panic 降级 | `pipeline_parallel.rs:142-167` | `h.join()` 捕获线程 panic → PipelineStepResult 错误 |
| max_attempts 下限 | `pipeline_serial.rs:194` / `pipeline_parallel.rs:103` | `.max(1)` 防御 0 值死循环 |
| condition null 区分 | `pipeline_condition.rs:56-66` | `deserialize_some_value` 区分 JSON null 和缺失字段 |
| eval_legacy 边界 | `pipeline_condition.rs:227-231` | `end + 1 < condition.len()` 防止 `condition[end+1..]` panic |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟡-1 — `reverse_operation` 和 `reverse_operation_for_snapshot` 未知操作默认分支可能导致未授权数据删除/更新

**位置**：
- `saga_ops.rs:43-51` `reverse_operation`
- `saga_ops.rs:55-61` `reverse_operation_for_snapshot`

```rust
// reverse_operation
"upsert" => DsqpOperation::Delete,
_ => DsqpOperation::Delete, // 默认逆操作：删除可能产生的数据

// reverse_operation_for_snapshot
"update" | "upsert" => DsqpOperation::Update,
_ => DsqpOperation::Update, // 默认逆操作
```

**问题**：两个函数对未知操作字符串的默认分支分别是 `Delete` 和 `Update`。若 `parse_operation` 在 `build_compensation_request` 处返回错误（未知操作），该步被跳过（返回空 Vec）；但若操作字符串在别处被误解析为合法操作（如 `"isnert"` 在 `operation.rs` 的 FromStr 中被映射），补偿路径将使用错误的逆操作。

**影响**：Pipeline Abort 时，`build_rollback_filters` 可能使用原始操作的 data 作为 Delete/Update 过滤条件，导致删除/更新错误行。例如：
```json
{"operation": "isnert", "data": {"status": "active"}, "filters": {}}
```
Abort 时执行 `Delete WHERE status = 'active'`，误删全表。

**根因**：默认分支是防御性编程（避免 match  exhaustive panic），但与 `parse_operation` 的错误处理不一致——`parse_operation` 对未知操作返回 Err，而 `reverse_operation` 静默映射为危险操作。

**修复建议**：对未知操作返回 `DsqpOperation::Select`（只读，不修改）或让两个函数返回 `Result<DsqpOperation, ()>` 以便调用方拒绝补偿。

---

### 🟡-2 — `capture_saga_snapshot` 对无 filters 的写操作跳过快照，INSERT 完全无自动补偿

**位置**：`saga_ops.rs:66-92`

```rust
fn capture_saga_snapshot(&self, step_req: &DsqpRequest, op_lower: &str) -> Option<serde_json::Value> {
    if op_lower != "update" && op_lower != "delete" && op_lower != "upsert" {
        return None;  // insert 直接跳过
    }
    if step_req.filters.is_empty() {
        return None;  // 无 filters 跳过
    }
    // ... SELECT 快照
}
```

**问题**：
1. `insert` 操作永远不捕获快照（`op_lower == "insert"` 直接返回 None）。INSERT 的补偿依赖 `reverse_operation` → Delete + 原始 data/filters。若 data 中没有唯一标识字段（如自增 ID 未返回），补偿 Delete 可能误删。
2. 无 filters 的 update/delete 跳过快照。如 `UPDATE users SET status = 'banned'`（无条件）失败后，无快照可回滚。

**影响**：
- INSERT 无 filters + 无返回 ID → 补偿 Delete 使用 `filters: {}`（空过滤）→ **全表删除**。
- 无条件 UPDATE/DELETE 失败后数据已部分变更，无法自动恢复。

**根因**：快照机制假设写操作有 filters 定位目标行。INSERT 和无条件更新/删除不符合此假设，但代码未提供替代补偿路径（如逻辑时间戳/版本号）。

**修复建议**：
- INSERT：在 `execute` 后从响应中提取生成的 ID，构建精确 filters。
- 无条件写操作：在执行前对全表备份（成本高）或要求用户提供 `compensations` 手动定义。

---

### 🟡-3 — `build_rollback_filters` 硬编码主键字段名 `"id"`

**位置**：`pipeline_serial.rs:341-359`

```rust
fn build_rollback_filters(
    done_step: &pipe::PipelineStep,
    resp_data: Option<&Vec<HashMap<String, serde_json::Value>>>,
) -> HashMap<String, serde_json::Value> {
    let mut rollback_filters = done_step.filters.clone();
    if done_step.operation.eq_ignore_ascii_case("insert") {
        if let Some(data) = resp_data {
            let keys: Vec<serde_json::Value> = data
                .iter()
                .filter_map(|row| row.get("id").cloned())  // ← 硬编码 "id"
                .collect();
            if !keys.is_empty() {
                rollback_filters.insert("id".into(), serde_json::json!({"$in": keys}));
            }
        }
    }
    rollback_filters
}
```

**问题**：仅当 `done_step.operation == "insert"` 时从响应提取 ID，且字段名硬编码为 `"id"`。若表使用 `user_id` / `uuid` / 复合主键，回滚时 `filters` 不包含主键，`reverse_operation`（Delete）退化为 `filters: done_step.filters.clone()`——若原始 INSERT 无 filters，则 Delete 无过滤条件。

**影响**：对非 `id` 主键的表，INSERT 回滚退化为无条件 Delete（若原始 INSERT 无 filters），导致全表误删。

**根因**：DSQP 协议未在 `DsqpResponse` 中声明主键字段元数据，回滚逻辑只能猜测。

**修复建议**：
- 在 `PipelineStep` 增加 `primary_key: Option<String>` 字段。
- 或在 `DsqpResponse` 增加 `returned_keys: Vec<String>` 字段，回滚时使用响应中的实际 key 值。

---

### 🟡-4 — `extract_snapshot_rows_for_update` 对无 `id` 字段的行回退到无条件更新

**位置**：`saga_ops.rs:331-348`

```rust
fn extract_snapshot_rows_for_update(snap: &serde_json::Value) -> Vec<(Value, HashMap<String, Value>)> {
    let mut results = Vec::new();
    if let Some(arr) = snap.as_array() {
        for row in arr {
            let filters = row
                .get("id")
                .map(|id| HashMap::from([("id".to_string(), id.clone())]))
                .unwrap_or_default();  // ← 无 id 时空 filters
            results.push((row.clone(), filters));
        }
    }
    // ...
}
```

**问题**：与 🟡-3 同理，`unwrap_or_default()` 对无 `id` 字段的行生成空 filters。补偿 UPDATE 使用原始 row data + 空 filters → **全表覆盖**。

**示例**：
```sql
UPDATE products SET price = 10 WHERE category = 'electronics'
-- 快照行: {"category": "electronics", "price": 20, "name": "Widget"}（无 "id"）
-- 补偿: UPDATE products SET category = 'electronics', price = 20, name = 'Widget'（无 WHERE）
```

**修复建议**：同 🟡-3，需要协议级主键声明或响应元数据。

---

### 🟡-5 — 并行 Pipeline 的 `when` 检查仅返回第一个违规步骤

**位置**：`pipeline_parallel.rs:53-68`

```rust
if let Some(step) = parallel_steps.iter().find(|step| step.when.is_some()) {
    return Ok(DsqpResponse {
        error: Some(format!(
            "并行 Pipeline 步骤 {} 包含 when 条件；并行模式不支持跨步骤条件上下文...",
            step.name
        )),
        // ...
    });
}
```

**问题**：使用 `iter().find()` 仅报告第一个含 `when` 的步骤。若用户定义了 3 个含 `when` 的并行步骤，需 3 次请求修正才能定位全部问题。

**影响**：开发体验差，但无运行时正确性问题（第一次调用已阻止执行）。

**修复建议**：收集所有含 `when` 的步骤名称，一次性返回完整错误列表。

---

### 🟡-6 — 并行 Pipeline `std::thread::scope` 隐式要求 `PipelineStep` 实现 `Send`（实际满足但未文档化）

**位置**：`pipeline_parallel.rs:76`

```rust
let handle = s.spawn(move || {
    // 捕获: step.operation, step.table, step.data, step.filters
```

**问题**：`std::thread::scope` 的 `spawn` 要求闭包实现 `Send`。当前 `PipelineStep` 的所有字段（String / HashMap / Vec）均实现 `Send`，但 `step.retry`（含 `Option<RetryPolicy>`）和 `step.when`（含 `Option<WhenCondition>`）也被隐式捕获。若未来 `WhenCondition` 引入 `Rc` / `Arc<Mutex>` 等非 `Send` 字段，并行模式将编译失败。

**影响**：当前无运行时影响，但 `WhenCondition` 的 `eval_node` / `eval_leaf` 使用纯函数，不涉及跨线程共享，保持 `Send` 是合理约束。

**修复建议**：在 `PipelineStep` 或 `execute_pipeline_parallel` 文档中明确 `Send` 约束，或对 `step` 做 `#[derive(Send)]` 静态断言。

---

### 🟢-7 — Pipeline Abort 不回滚并行成功步骤（设计合理但需文档化）

**位置**：`pipeline_parallel.rs:171-198`

```rust
if has_failure && policy != ErrorPolicy::Continue {
    // 直接返回错误，无 rollback
    let result = PipelineExecutor::failure(step_results, failed_name, failed_error, false);
    return Ok(DsqpResponse { status: "error".into(), ... });
}
```

**说明**：并行模式不执行 `rollback_completed_steps`，成功步骤的修改保留。这与串行 Abort 行为（`pipeline_serial.rs:288`）不一致。

**评价**：低优先级。并行步骤语义上独立（无依赖），保留成功步骤是合理设计。但应在文档中明确"并行 Pipeline Abort 仅标记失败，不回滚成功步骤"，避免用户假设与串行一致。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| `pipeline_result.rs` 内嵌 | 11 | serialize_pipeline_step_results 故障注入 + PipelineStatus serde roundtrip | 无 pipeline 执行路径测试 |
| `saga_ops.rs` 内嵌 | 2 | L10 启动检查（有/无未完成 saga） | 无 saga 执行/补偿路径测试 |
| `storage/pipeline_condition.rs` | 0（无 #[cfg(test)]） | — | 无 when 条件评估测试 |

**缺口说明**：
- `execute_pipeline_serial` 全链路（retry / abort / rollback / on_error）无单元测试。
- `execute_pipeline_parallel` 无单元测试。
- `capture_saga_snapshot` / `build_compensation_request` / `run_saga_compensations` 无单元测试。
- 🟡-1 ~ 🟡-4 场景无回归测试。

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 0 | 无内存安全 / 崩溃 / 即时数据丢失 |
| 🟠 P1 | 0 | 无安全绕过 |
| 🟡 P2 | 6 | 回滚语义缺陷 (4)、测试缺口 (1)、API 卫生 (1) |
| 🟢 P3 | 1 | 并行 Abort 不回滚（设计合理但需文档化） |

**整体评价**：`executor/pipeline/` + `storage/pipeline.rs` 架构清晰，串行/并行双路径实现完整，L10 防并发 saga + journal WAL + 逆序补偿等核心机制正确。主要风险集中在 Saga/Pipeline Abort 时的回滚语义：
1. 🟡-1（未知操作默认 Delete/Update）在操作字符串被误解析时可能产生灾难性回滚。
2. 🟡-2 / 🟡-3 / 🟡-4 构成一组关联缺陷：**主键字段名硬编码 + 快照缺失 + 回滚过滤缺失**，对非 `id` 主键的表，INSERT/DELETE 回滚可能退化为无条件全表操作。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/pipeline/mod.rs` | 13 | 已读 |
| `src/executor/pipeline/pipeline_ops.rs` | 68 | 已读 |
| `src/executor/pipeline/pipeline_serial.rs` | 444 | 已读 |
| `src/executor/pipeline/pipeline_parallel.rs` | 240 | 已读 |
| `src/executor/pipeline/pipeline_result.rs` | 202 | 已读 |
| `src/executor/pipeline/saga_ops.rs` | 393 | 已读 |
| `src/executor/pipeline/saga_ops_helpers.rs` | 106 | 已读 |
| `src/storage/pipeline.rs` | 163 | 已读 |
| `src/storage/pipeline_condition.rs` | 276 | 已读 |
| 合计 | ~1,905 | — |
