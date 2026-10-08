# Pipeline 层 测试场景清单

> 关联模块：`src/storage/pipeline.rs`（`PipelineStep` / `PipelineExecutor` / `WhenCondition` / `ErrorPolicy`）
> 关联铁律：铁律 16（测试位置违规）、铁律 17（命名违规）、铁律 23（功能保全）
> 测试文件：`tests/pipeline_tests.rs`（✅ 2026-06-19 已迁移）
> **死文件待清理**：`crates/pks-executor/src/pipeline/`（从未被 mod 引入，22 个测试从未运行——铁律 10 死代码）

## 1. 模块概述

Pipeline 层负责多步骤工作流的编排，是 Plan 5（架构正交化）S5.2.1 的目标模块。核心抽象：

- **`PipelineStep`**：单步定义（name/operation/table/filters/when/retry/repeat）
- **`WhenCondition`**：条件求值，支持 legacy 表达式（`${var} == value`）与结构化条件（AND/OR/NOT/contains/isEmpty）
- **`PipelineExecutor`**：执行器，`evaluate_condition` / `success` / `failure` 工厂方法
- **`ErrorPolicy`**：错误策略（FailFast / Continue / Abort）
- **`PipelineResult`**：执行结果（Completed / PartiallyCompleted / Failed）

## 2. 当前测试覆盖场景（32 个集成测试，已迁移至 tests/）

> **✅ 铁律 16 修复（2026-06-19）**：原 `crates/pks-executor/src/pipeline/` 是死文件（未被任何 `mod` 声明引入，22 个测试从未运行）。已迁移到 `tests/pipeline_tests.rs`。
> **✅ 铁律 17 修复（2026-06-19）**：全部迁移测试已去掉 `test_` 前缀，改为行为描述式命名。

### 2.1 Step 反序列化（6 个）

| # | 测试名 | 场景描述 |
|---|--------|----------|
| 1 | `test_pipeline_step_deserialize` | 基础 step（name/operation/table/filters）反序列化 |
| 2 | `test_pipeline_step_with_legacy_condition` | legacy `when` 表达式 → `WhenCondition::Expr` |
| 3 | `test_pipeline_step_with_structured_condition` | 结构化 `when`（and 数组）→ `WhenCondition::Cond` |
| 4 | `test_pipeline_step_with_retry` | retry 字段（max_attempts=3, delay_ms=100） |
| 5 | `test_pipeline_step_with_repeat` | repeat 字段（max=10, until="done"） |
| 6 | `test_pipeline_step_optional_fields` | 最小 step（仅 name/operation/table），可选字段为空 |

### 2.2 条件求值（10 个）

| # | 测试名 | 场景描述 |
|---|--------|----------|
| 7 | `test_eval_legacy_empty` | 空字符串 when → true |
| 8 | `test_eval_legacy_true` | "true" → true |
| 9 | `test_eval_legacy_false` | "false" → false |
| 10 | `test_eval_legacy_var_equality` | `${step1.result[0].status} == active` → true |
| 11 | `test_eval_legacy_var_not_found` | 变量不存在 → false |
| 12 | `test_eval_structured_and` | AND 两条件全真 → true |
| 13 | `test_eval_structured_or` | OR 一真一假 → true |
| 14 | `test_eval_structured_not` | NOT 假 → true |
| 15 | `test_eval_structured_contains` | contains "张" → true |
| 16 | `test_eval_structured_is_empty` | isEmpty（count=0）→ true |

### 2.3 执行结果与策略（6 个）

| # | 测试名 | 场景描述 |
|---|--------|----------|
| 17 | `test_pipeline_success_result` | 两步成功 → status=Completed, completed_steps=2 |
| 18 | `test_pipeline_failure_result` | 一步成功一步失败 → PartiallyCompleted, completed=1 |
| 19 | `test_pipeline_all_failed` | 全失败 → Failed |
| 20 | `test_error_policy_default` | 默认 = FailFast |
| 21 | `test_error_policy_abort` | "abort" 反序列化 = Abort |
| 22 | `test_pipeline_result_serialize` | result 序列化含 `"status":"completed"` |

## 3. 覆盖的分支 / 错误路径 / 边界条件

### 3.1 已覆盖

| 类型 | 场景 | 覆盖测试 |
|------|------|----------|
| 反序列化 | legacy / structured / retry / repeat / optional | #1-6 |
| 条件求值 | legacy 5 分支 + structured 5 分支 | #7-16 |
| 结果状态 | Completed / PartiallyCompleted / Failed | #17-19 |
| 错误策略 | FailFast 默认 / Abort 反序列化 | #20-21 |
| 序列化 | result → JSON | #22 |

### 3.2 错误路径（当前未覆盖）

- 非法 JSON 反序列化的错误返回（当前全用 `.unwrap()`，假设必成功）
- 条件求值中**操作符非法**（未知 operator）
- 条件求值中**类型不匹配**（对字符串用 greaterThan）
- retry 字段非法（max_attempts=0、负数）
- repeat 死循环保护（until 永不满足）

## 4. 并发 / 隔离场景

当前**无并发测试**。`PipelineExecutor` 的执行是否线程安全、step 间状态共享是否隔离，均未验证。

## 5. 回归 / Golden 行为

- **反序列化兼容性**：legacy 表达式与 structured 条件并存（#2 #3）是向后兼容 golden 行为。
- **结果状态枚举**：Completed/PartiallyCompleted/Failed 三态是 golden 语义。
- **迁移风险**：Plan 5 S5.2.1 将 Pipeline 拆为 trait + 实现，22 个测试须全部通过（铁律 23 功能保全），且迁移到 tests/ 后断言不变。

## 6. 审核者补充场景（待执行者补测试）

### 6.1 端到端执行（核心盲区）

1. **真实 execute 闭环**：当前 22 个测试全是**单元级**（反序列化 + 静态条件求值 + 结果工厂），**没有一个测试真正跑 `PipelineExecutor::execute(pipeline)` 驱动多步 DB 操作**。需补：定义 3 步 pipeline（insert → select → update），验证步骤间数据传递、前步结果作为后步输入。
2. **when 条件跳过**：when=false 的 step 应被 skip（skipped=true），后续步骤是否执行？
3. **retry 实际重试**：step 失败后 retry max_attempts=3 是否真的重试 3 次，attempts 计数正确？
4. **repeat 循环执行**：repeat until 条件满足才停，验证循环次数上限保护（防死循环）。
5. **FailFast vs Abort 实际行为**：FailFast 下首步失败是否中止后续；Abort 下的不同语义（事务回滚？）。

### 6.2 条件求值边界

6. **操作符全集**：当前只测 equals/greaterThan/contains/isEmpty，需补 lessThan/greaterThanOrEqual/notEquals/startsWith/endsWith/in 等全部 operator。
7. **类型不匹配**：字符串字段用 greaterThan、数字字段用 contains，应返回 false 还是错误？
8. **嵌套条件深度**：AND(OR(NOT(...))) 三层嵌套求值正确性。
9. **null 值比较**：字段值为 null 时 equals/contains 行为。
10. **数组索引越界**：`${step.result[99]}` 数组只有 1 元素，应 false 还是错误？
11. **表达式注入**：legacy `when` 含恶意表达式（如 `${system.exec(...)}`）是否被安全处理（无 eval 注入）。
12. **空 AND/OR**：`{"and": []}` 空数组求值（vacuous truth → true？需明确）。

### 6.3 并发与隔离

13. **并发执行同 pipeline**：两线程同时 execute 同一 pipeline 定义，step 上下文是否隔离。
14. **step 间共享状态**：前步写入的 ctx 变量对后步可见，但对其他并发 pipeline 不可见。
15. **PipelineExecutor 复用**：同一 executor 实例连续执行多个 pipeline，状态不串扰。

### 6.4 错误处理与恢复

16. **中途失败的部分结果**：3 步中第 2 步失败，第 1 步的数据是否保留（FailFast）或回滚（Abort）。
17. **retry 耗尽后**：retry 3 次仍失败，该步 status=Failed，attempts=3，error 有值。
18. **超时**：单步执行超时是否触发 retry 或直接失败。
19. **错误信息不泄漏**：失败 error 字段是否含内部路径（铁律 19 Display/Debug）。
20. **事务性 pipeline**：多步 pipeline 是否支持 all-or-nothing（Saga 集成）。

### 6.5 持久化与恢复

21. **pipeline 定义持久化**：pipeline JSON 是否可存盘并重启加载执行。
22. **执行中断恢复**：pipeline 执行到第 2 步崩溃，重启后能否从第 2 步续跑（或重跑）。
23. **step 结果持久化**：step_results 是否可查询历史（审计）。

### 6.6 性能与退化

24. **大 pipeline 性能**：100 步 pipeline 的执行延迟与内存。
25. **repeat 性能**：repeat max=10000 的循环延迟。
26. **条件求值性能**：复杂嵌套条件（100 个 AND）的求值延迟。

### 6.7 反序列化健壮性

27. **字段缺失**：缺 name/operation/table 等必填字段应返回错误。
28. **多余字段**：未知字段是否忽略（向后兼容）。
29. **operation 枚举全集**：select/insert/update/delete/query/delete 全部可反序列化。
30. **filters 类型**：filters 是 object 还是 array？边界值（空 object、嵌套 object）。
31. **retry delay_ms=0**：是否合法（无延迟重试）。

## 7. 当前门禁状态

- 测试位置：❌ 违反铁律 16（在 src/ 内嵌），Plan 5 须迁移。
- 测试命名：❌ 违反铁律 17（全用 test_ 前缀），迁移时须改名。
- `cargo test --lib pipeline`：✅ 22 个测试通过（内嵌于 lib）。
- `cargo test --all-targets`：❌ 未通过（Plan 0 未完成）。
- 覆盖率报告：❌ 未产出。
- **结论**：22 个测试覆盖了反序列化与静态条件求值，但**无端到端 execute 闭环**（最大盲区）、**retry/repeat/FailFast 实际行为未验证**、**并发/持久化/恢复全缺失**。迁移到 tests/ 时须同步补齐端到端测试，否则 Plan 5 功能保全无法证明。
