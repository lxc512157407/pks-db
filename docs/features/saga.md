# Saga 事务编排

跨表事务编排器，支持逐步补偿和逆序回滚。

**源码**: `crates/pks-storage/src/saga/`（目录：`executor.rs` 编排 + `types.rs` 日志类型）

## 工作流程

1. 顺序执行 steps 中的每个步骤
2. 任一步骤失败时，逆序查找 compensations
3. 执行对应的补偿操作
4. 返回完整执行报告

## 论文

Garcia-Molina, H. & Salem, K. (1987) — Saga 模式原始论文
