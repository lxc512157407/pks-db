# ROUND 22: 深度测试 — 发现真实 Bug

## 发现并修复的 Bug

### Bug 1: Pipeline Continue 策略 build_step_request 失败时直接返回错误（源码 bug）

**位置**: `src/executor/pipeline/pipeline_serial.rs:41`

**问题**: `execute_pipeline_serial` 中 `build_step_request(step)?` 使用 `?` 操作符。当步骤的操作类型无效（如 `"invalid_operation"`）时，`parse_operation` 返回错误，`?` 会立即将错误向上传播，整个 Pipeline 中止——即使错误策略是 `Continue`。

**修复**: 将 `?` 替换为 `match`，在 `build_step_request` 失败时：
- 记录步骤失败
- 根据错误策略决定行为：FailFast/Abort 返回错误，Continue 跳过该步骤继续执行

**影响**: Continue 策略在遇到无效操作时不再中止整个 Pipeline。

### Bug 2: ErrorPolicy 大小写敏感导致策略解析静默失败（测试发现的设计问题）

**位置**: `src/executor/pipeline/pipeline_serial.rs:141-146`

**问题**: `resolve_error_policy` 使用 `serde_json::from_value(json!("Continue"))` 解析错误策略。但 `ErrorPolicy` 枚举标注了 `#[serde(rename_all = "snake_case")]`，因此 `"Continue"`（大写 C）解析失败，静默回退到默认值 `FailFast`。

**这意味着**: 任何传入 `"Continue"` 或 `"Abort"`（大写开头）的客户端请求，实际执行的都是 `FailFast` 策略。

**测试修复**: 测试使用正确的 snake_case 格式（`"continue"`, `"abort"`, `"fail_fast"`）。

**建议**: 源码应增加对大小写不匹配的 warning 日志，或在 `resolve_error_policy` 中做大小写容错。

### Bug 3: Saga 测试间日志残留导致测试隔离失败（测试基础设施问题）

**位置**: `tests/pipeline_state_machine_tests.rs`

**问题**: 多个 Saga 测试共享同一个默认 saga journal 目录（当前工作目录），前一个测试留下的未完成 saga 日志导致后续测试失败（"发现未完成 saga 日志"）。

**修复**: `make_executor()` 为每个实例创建独立的 saga journal 目录：`{temp_dir}/pks_saga_test_{thread_id}`。

## 深度测试覆盖

### Bitcask 并发安全测试（7 个）

| 测试 | 覆盖内容 |
|------|---------|
| `test_concurrent_write_same_key_data_consistency` | 10线程×100次并发写同一key，验证最终值一致性 |
| `test_concurrent_read_write_data_integrity` | 并发读写验证数据完整性，不会返回损坏数据 |
| `test_concurrent_delete_consistency` | 并发删除后验证所有key确实不存在 |
| `test_concurrent_exists_put_consistency` | exists=true 时 get 必须返回值（检测悬空引用） |
| `test_concurrent_flush_consistency` | 并发flush不会导致数据丢失 |
| `test_concurrent_large_data_write_consistency` | 8KB大数据并发写入验证完整性（触发VLog分离） |
| `test_concurrent_boundary_conditions` | 空key/空value/特殊字符的并发安全性 |

### Pipeline 状态机测试（11 个）

| 测试 | 覆盖内容 |
|------|---------|
| `test_pipeline_step_limit_boundary` | 0步/1步/20步/21步边界 |
| `test_pipeline_error_policy_correctness` | FailFast停止/Continue继续/错误状态码 |
| `test_pipeline_retry_mechanism` | 重试0次→修正为1次/1次/10次 |
| `test_saga_state_machine_correctness` | Saga成功执行/失败后补偿 |
| `test_pipeline_conditional_routing` | when条件不满足时跳过步骤 |
| `test_pipeline_parallel_execution` | 3个并行步骤正确执行 |
| `test_pipeline_mixed_mode` | 串行+并行混合模式 |
| `test_pipeline_empty_steps_handling` | 空步骤+on_error/完全空请求 |
| `test_pipeline_operation_parsing` | 有效/无效操作解析 |
| `test_pipeline_saga_log_recovery` | Saga日志记录和恢复 |
| `test_pipeline_concurrent_safety` | 4线程×10个Pipeline并发执行 |

## 总结

| 维度 | 结果 |
|------|------|
| 深度测试数 | 18 个 |
| 发现源码 bug | 2 个（Continue策略中断 + ErrorPolicy大小写） |
| 发现测试问题 | 1 个（Saga日志残留） |
| 修复源码 | pipeline_serial.rs build_step_request 错误处理 |
| 修复测试 | 错误策略大小写 + Saga隔离 |
| 测试通过率 | 100% (18/18) |
