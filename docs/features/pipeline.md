# Pipeline 工作流

多步骤工作流引擎，支持条件路由、重试和错误处理。

**源码**: `src/storage/pipeline.rs`

## 特性

- 条件路由（`when` 表达式）
- 变量引用（`${step.result[0].field}` 语法）
- 重试策略（`retry.max_attempts`）
- 错误策略（fail_fast / continue）
- on_error 处理器
