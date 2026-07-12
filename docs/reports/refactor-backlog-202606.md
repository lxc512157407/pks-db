# PKS-DB 重构清单（2026-06）

> **归档日期**：2026-06-26  
> **来源**：根目录 100.md  
> **状态**：待重构

---

## P2：Clippy `too_many_arguments` 封装

### 1. `src/storage/vector/transql/inference.rs:251` — FeedbackParams

**现状**：`run_feedback_loop()` 有 9 个参数，clippy 报 `too_many_arguments`

**重构方案**：封装为 config struct

```rust
pub struct FeedbackParams {
    pub max_iterations: usize,
    pub learning_rate: f32,
    pub convergence_threshold: f32,
    pub initial_k: usize,
    pub initial_ef_search: usize,
    pub min_k: usize,
    pub max_k: usize,
    pub min_ef: usize,
    pub max_ef: usize,
}
```

### 2. `src/storage/wal/group_commit_batch.rs:15` — GroupCommitConfig

**现状**：`GroupCommitBatch::new()` 有 7 个参数，clippy 报 `too_many_arguments`

**重构方案**：封装为 config struct

```rust
pub struct GroupCommitConfig {
    pub max_batch_size: usize,
    pub max_wait_us: u64,
    pub adaptive: bool,
    pub min_batch_size: usize,
    pub max_batch_size_limit: usize,
    pub latency_target_us: u64,
    pub load_shedding_threshold: f64,
}
```

## 状态

| 项 | 状态 | 备注 |
|---|------|------|
| FeedbackParams 封装 | 待重构 | 需同步更新调用方 |
| GroupCommitConfig 封装 | 待重构 | 需同步更新调用方和测试 |
