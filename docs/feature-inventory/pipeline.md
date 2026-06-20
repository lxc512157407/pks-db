# Plan 0 / S0.7 Pipeline 工作流功能点清单

## 原始文件基准

- 基准来源：`baseline/original/deleted/src/executor/pipeline.rs`（339 行，从 executor 迁移到 storage）
- 当前代码位置：
  - `src/storage/pipeline.rs`（数据结构 + `PipelineExecutor`，162 行）
  - `src/storage/pipeline_condition.rs`（`WhenCondition` 条件评估，230 行）
  - `src/executor/pipeline.rs`（若存在，executor 层 `execute_pipeline` / `execute_saga` 编排逻辑）
- 迁移路径：原始位于 `src/executor/pipeline.rs`，拆分为 storage 层数据结构 + executor 层编排逻辑。
- 声明：本清单基于 `baseline/original/` 原始文件盘点，非基于当前改造后代码。
- ⚠️ **测试位置违规（铁律 16）**：`src/storage/pipeline_tests.rs` 含 22 个内嵌测试（`#[cfg(test)]`），违反铁律 16"集成测试必须放 tests/"。须迁移到 `tests/storage/pipeline_tests.rs`。

## 功能点盘点

| # | 功能点 | 类型 | 原始文件位置 | 当前代码状态 | 测试覆盖 | 处置 |
|---|---|---|---|---|---|---|
| PL-01 | `DsqpExecutor::parse_operation(op)` 字符串→DsqpOperation 解析（19 种操作） | 工具/分支 | original: `pipeline.rs:15-38` | ✅ 保留（迁移至 executor） | ⚠️ 间接覆盖 | 需补直接测试 |
| PL-02 | `execute_saga(req)` 跨表事务编排（空步骤返回 ValidationError） | public API/错误路径 | original: `pipeline.rs:41-44` | ✅ 保留 | ⚠️ saga 测试间接覆盖 | 需补空步骤边界 |
| PL-03 | saga 顺序执行步骤 + `SagaStepResult` 结构化结果 | public API/行为 | original: `pipeline.rs:46-68` | ✅ 保留 | ✅ `tests/storage/saga/tests.rs` | 保留 |
| PL-04 | saga 失败触发逆序补偿（`completed_names.iter().rev()`） | 行为/补偿 | original: `pipeline.rs:78-110` | ✅ 保留 | ⚠️ 间接覆盖 | 需补多步补偿 |
| PL-05 | saga 补偿失败也记录结果（`SagaStepResult.error`） | 错误路径/补偿 | original: `pipeline.rs:100-107` | ✅ 保留 | ❌ 未确认直接测试 | 需补测试 |
| PL-06 | saga 全部成功返回 `SagaExecutor::success` + step_results | 行为 | original: `pipeline.rs:144-164` | ✅ 保留 | ✅ saga 测试覆盖 | 保留 |
| PL-07 | `execute_pipeline(req)` 工作流编排（空步骤 + 空 on_error 返回 ValidationError） | public API/错误路径 | original: `pipeline.rs:167-169` | ✅ 保留 | ❌ 未确认直接测试 | 需补测试 |
| PL-08 | pipeline `ErrorPolicy` 解析（FailFast / Continue / Abort），默认 FailFast | 行为/分支 | original: `pipeline.rs:171-175` | ✅ 保留（`src/storage/pipeline.rs:78-86`） | ⚠️ pipeline_tests 间接覆盖 | 需补三策略分别测试 |
| PL-09 | pipeline `when` 条件跳过（`PipelineExecutor::evaluate_condition`） | 行为/分支 | original: `pipeline.rs:181-194` | ✅ 保留 | ✅ `pipeline_tests.rs`（条件评估 6+ 测试） | 保留 |
| PL-10 | pipeline 步骤重试（`RetryPolicy.max_attempts`，默认 1 次） | 行为/分支 | original: `pipeline.rs:204-242` | ✅ 保留（`src/storage/pipeline.rs:62-67`） | ⚠️ 重试结构测试覆盖 | 需补重试执行路径 |
| PL-11 | pipeline 成功步骤写入 `context`（变量传递） | 行为 | original: `pipeline.rs:225-233` | ✅ 保留 | ⚠️ 条件测试间接覆盖 | 需补变量传递 |
| PL-12 | pipeline 失败 + FailFast 触发 `on_error` 处理器 | 行为/错误路径 | original: `pipeline.rs:265-280` | ✅ 保留 | ❌ 未确认直接测试 | 需补测试 |
| PL-13 | pipeline 失败 + FailFast 返回 `PipelineExecutor::failure`（PartiallyCompleted/Failed） | 行为 | original: `pipeline.rs:282-297` | ✅ 保留（`src/storage/pipeline.rs:141-161`） | ⚠️ 结构测试覆盖 | 需补行为测试 |
| PL-14 | pipeline Continue 策略：跳过失败步骤继续执行 | 行为/分支 | original: `pipeline.rs:298` | ✅ 保留 | ❌ 未确认直接测试 | 需补测试 |
| PL-15 | pipeline 全部成功返回 `PipelineExecutor::success` | 行为 | original: `pipeline.rs:301-310` | ✅ 保留（`src/storage/pipeline.rs:128-139`） | ✅ pipeline_tests 覆盖 | 保留 |
| PL-16 | `pipeline_result_to_data` 结果转 HashMap（status/total_steps/failed_step 等 7 字段） | 工具 | original: `pipeline.rs:313-338` | ✅ 保留 | ⚠️ 间接覆盖 | 需补直接测试 |
| PL-17 | `PipelineStep` 数据结构（name/operation/table/filters/data/when/retry/repeat/vector/query_text） | 数据结构 | original:（隐含） / `src/storage/pipeline.rs:30-59` | ✅ 保留 | ✅ `pipeline_tests.rs:5-15 test_pipeline_step_deserialize` | 保留 |
| PL-18 | `WhenCondition` JSON 结构化条件（`ConditionNode` and/or/not/leaf） | public API | `src/storage/pipeline_condition.rs:28-50` | ✅ 保留（新增） | ✅ `pipeline_tests.rs:30-44 test_pipeline_step_with_structured_condition` | 保留 |
| PL-19 | `WhenCondition::evaluate` 叶子操作符（equals/notEquals/greaterThan/lessThan/contains/exists/isEmpty 共 9 种） | 行为/分支 | `src/storage/pipeline_condition.rs:95-119` | ✅ 保留 | ⚠️ 部分操作符覆盖 | 需补全 9 操作符 |
| PL-20 | `WhenCondition` 特殊字段解析（status/result_count/rows_affected） | 行为 | `src/storage/pipeline_condition.rs:139-157` | ✅ 保留 | ⚠️ 部分覆盖 | 需补字段解析 |
| PL-21 | `WhenCondition` 旧格式字符串 `${step.field} == value` 向后兼容 | 向后兼容 | `src/storage/pipeline_condition.rs:176-203` | ✅ 保留 | ✅ `pipeline_tests.rs:94-98 test_eval_legacy_var_equality` | 保留 |
| PL-22 | H69 修复：旧格式 `condition[end+1..]` 越界保护 | 错误路径/边界 | `src/storage/pipeline_condition.rs:184-189` | ✅ 保留 | ⚠️ 边界覆盖需确认 | 需补边界测试 |

## 功能保全状态

- 原始功能点总数：22
- 当前明确保留：22 / 22（**100% 保留**）
- 明确丢失：0
- 新增功能：WhenCondition 结构化条件（PL-18/19/20/22，DSQP v1.5 引入）
- 测试覆盖：22 个内嵌测试位于 `src/storage/pipeline_tests.rs`（**位置违规**）

## 覆盖率门禁状态

- 原始功能点总数：22
- 当前明确保留：22
- 明确丢失：0
- 测试覆盖：22 个测试，但位置违规（铁律 16：集成测试必须放 tests/）
- 当前门禁：❌ 未通过。
  1. 测试位置违规（`src/storage/pipeline_tests.rs` 必须迁移到 `tests/storage/pipeline_tests.rs`）；
  2. 多个错误路径/分支未确认直接测试（PL-01/05/07/12/14/16）；
  3. 未提供基于原始源码的代码覆盖率报告；
  4. Plan 0 / 功能保全 / 核心模块 ≥99% 须补覆盖率报告。

## 审核者补充场景（待补测）

> 审核者基于工作流编排/事务/恢复经验补充，执行者须返补。

1. **saga 补偿幂等性**：补偿步骤被执行多次应不破坏数据（补偿操作须幂等）。
2. **saga 嵌套 saga**：一个 saga 步骤内部又触发 saga，补偿链是否正确展开。
3. **saga 补偿本身失败**：补偿步骤失败后，系统是否记录"需要人工介入"（dangling compensation）。
4. **pipeline Abort 策略**：PL-08 只列了 FailFast/Continue，Abort 行为未测试（应立即中止所有后续步骤）。
5. **pipeline 嵌套 pipeline**：步骤的 operation 是 pipeline，递归执行行为。
6. **pipeline `RepeatPolicy`（循环）**：`repeat.max` / `repeat.until` 的循环逻辑测试（当前 PL-17 只测结构反序列化，未测执行）。
7. **pipeline 重试退避**：`RetryPolicy.delay_ms` 是否真的延迟（当前只测 max_attempts）。
8. **WhenCondition 全 9 操作符**：PL-19 列出 9 种操作符，须逐一测试（equals/notEquals/greaterThan/greaterThanOrEqual/lessThan/lessThanOrEqual/contains/exists/isEmpty）。
9. **WhenCondition 类型不匹配**：数值操作符作用于字符串（`greaterThan` 比较 "abc"）应安全返回 false 而非 panic。
10. **WhenCondition NOT 嵌套**：`{"not": {"and": [...]}}` 深层嵌套的递归评估。
11. **H69 越界回归**：PL-22 的越界保护须补 `${var}` 后无任何字符（`end+1 == len`）的精确边界用例。
12. **context 变量插值**：步骤 data 中的 `${prev.field}` 变量插值（当前只测条件评估，未测数据插值）。
13. **并发 pipeline**：同一 executor 并发执行多个 pipeline，context 是否隔离。
14. **空 on_error + 空步骤**：PL-07 边界（`pipeline_steps.is_empty() && on_error.is_empty()`）的精确触发。
15. **大步骤数压力**：100+ 步骤的 pipeline 性能与内存。
