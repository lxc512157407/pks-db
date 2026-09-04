# Agent Memory 记忆系统

AI Agent 短期/长期记忆管理。

**源码**: `crates/pks-ai/src/agent_memory.rs`（根 `src/storage/agent_memory.rs` 仅薄 re-export）

## 设计

- **短期记忆**：会话级，TTL 自动过期
- **长期记忆**：持久化，自动 BM25 + Vector 索引
- **重要性评分**：基于访问频率和衰减因子

## 论文支撑

- MemGPT (Packer et al., ICLR 2024) — LLM 记忆管理
- Generative Agents (Park et al., UIST 2023) — 记忆检索与衰减

## DSQP 操作

- `remember` — 存储记忆
- `recall` — 检索记忆
