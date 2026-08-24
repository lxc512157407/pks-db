//! PKS-DB AI 原生域 crate（Plan34 S3 尾批）
//!
//! AI Agent 记忆管理的存储层类型（agent_memory：MemoryEntry/MemoryType/
//! RememberResult 等，纯 serde 数据件）。
//!
//! executor 方法面（src/executor/agent_memory.rs 的 DsqpExecutor 操作实现）
//! 依赖 DsqpExecutor，S4 pks-executor crate 化时归位——本 crate 先承载
//! 存储层真身，root `src/storage/agent_memory.rs` 原位 re-export 保持
//! `crate::storage::agent_memory` 路径零改动。

pub mod agent_memory;
