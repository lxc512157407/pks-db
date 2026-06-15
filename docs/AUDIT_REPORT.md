# 源码审计报告 — 未完全修复问题

> 创建日期: 2026-06-14
> 最后更新: 2026-06-15
> 方法: 直接源码交叉验证（裁判逐行确认）

## 修复状态总览

| 范围 | 总数 | 已确认修复 | 部分修复 | 未修复/假修复 |
|------|------|-----------|---------|--------------|
| A1-A92 全量 | 92 | **79** | **9** | **4** |

> 验证日期: 2026-06-15
> 验证方法: 6 个子代理 + 主代理逐行读取源码交叉验证
> 最终状态: 79 项真实修复已从本文档移除；以下仅保留 13 项存在问题（部分修复/未修复/假修复）

---

## 未修复 / 假修复（4 项）

### A52. FFX 向量化执行引擎完全未被生产代码使用（死模块） ❌ 未修复

**严重度**: 高

**位置**: `src/execution/ffx_engine.rs`

**裁判验证**:
- `select.rs:170` — `let _ffx_ready = ffx_engine::Bitmap::new(0);` — 变量名带下划线前缀（未使用），仅打日志 `"FFX 向量化执行引擎已就绪"`
- 实际过滤仍走 `self.storage.scan_filtered()`（select.rs:181）
- `batch_evaluate` / `Predicate` 在整个项目中零生产调用（仅出现在 ffx_engine.rs 注释中）
- `execution/mod.rs:9` — `pub use ffx_engine::{Bitmap, Predicate};` re-export 但无消费方

**结论**: 仅创建了未使用的变量占位，FFX 向量化执行从未接入查询路径。

---

### A59. GlobalSecondaryIndex 完全未被生产代码使用（死模块） ❌ 假修复

**严重度**: 中

**位置**: `src/storage/secondary_index/global.rs`

**裁判验证**:
- `select.rs:29-33` — 全局静态 `GSI` 声明
- `select.rs:62-73` — 查询时调用 `gsi.equality.lookup(field, val_str)`，**但结果仅用于日志**：
  ```rust
  let keys = gsi.equality.lookup(field, val_str);
  if !keys.is_empty() {
      tracing::debug!(hits = keys.len(), field = %field, "GSI 命中");
  }
  ```
  `keys` 变量被丢弃，不影响实际查询路径
- **GSI 从未被填充**：搜索 `build_from_records` / `create_index` 在 executor 层零调用，仅在 `secondary_index_tests.rs` 中调用
- 索引永远为空，lookup 永远返回空结果

**结论**: 假修复。函数被调用但结果被丢弃，索引从未填充数据，实际查询不受影响。

---

### A60. approximate_query 完全未被生产代码使用（死模块） ❌ 假修复

**严重度**: 低

**位置**: `src/storage/approximate_query/`

**裁判验证**:
- `aggregate.rs:234` — 调用 `calculate_sample_size(0.95, 0.95, total_rows)`，**但结果仅用于日志**：
  ```rust
  let sample_size = crate::storage::approximate_query::calculate_sample_size(0.95, 0.95, total_rows);
  tracing::debug!(total = total_rows, sample_size, "A60: 数据量超阈值，近似聚合引擎已就绪");
  ```
  `sample_size` 变量被丢弃，不用于实际采样
- `approx_count` / `approx_sum` / `approx_avg` 在生产代码中零调用（仅在 `approximate_query_tests.rs` 中使用）
- 实际聚合仍使用全量数据 `build_grouped_results(&groups, agg_spec)`（aggregate.rs:257）

**结论**: 假修复。函数被调用但结果被丢弃，实际近似聚合函数从未执行。

---

### A75. 事务 save_to_snapshot 保存到所有活跃事务（脏读 + 错误回滚） ❌ 假修复

**严重度**: 高

**位置**: `src/storage/bitcask_backend/update.rs:18-72`

**裁判验证**:
`save_to_snapshot` 新增了 `txn_id: Option<&str>` 参数，当 `Some(id)` 时只保存到指定事务。**但所有三个调用方都传 `None`**：

```rust
// update.rs:146-147
// A75: trait 方法不携带 txn_id，无 thread-local 事务上下文，传 None 保存到所有活跃事务
self.save_to_snapshot(table, key, &old_bytes, None)?;

// update.rs:202-203 (update_binary_impl)
self.save_to_snapshot(table, key, &old_bytes, None)?;

// update.rs:260-261 (update_atomic_impl)
self.save_to_snapshot(table, key, &old_bytes, None)?;
```

当传 `None` 时，代码遍历**所有活跃事务**并保存快照：
```rust
for (_, txn) in txns.iter_mut() {
    if txn.status == TransactionStatus::Active {
        txn.snapshot.insert(snapshot_key.clone(), old_bytes.to_vec());
    }
}
```

**场景**:
1. 事务 A begin
2. 事务 B begin
3. 事务 A update row X → 旧值保存到 A 和 B 的 snapshot
4. 事务 B rollback → 恢复 X 的旧值（回滚了 A 的更新！）

**结论**: 假修复。添加了参数但从未传入真实 txn_id，代码注释自认"传 None 保存到所有活跃事务"——与修复前行为完全一致。

---

## 部分修复（9 项）

### A5. batch_search 跳过 recommend_params（不一致） ⚠️ 部分修复

**严重度**: 中

**位置**: `src/storage/vector/store/search.rs:124-125`

**裁判验证**:
`search.rs:124-125` 现在确实调用了 `recommend_params`：
```rust
let _tuning = self.self_learning.recommend_params(&WorkloadProfile {
    avg_dim: ..., avg_k: k, filter_ratio: 0.5, qps: 100.0, ...
});
```

**修复了什么**: 原BUG"不调用 recommend_params"已修复（现在有调用，Lethe/FewShot 等学习副作用会发生）。

**仍未修复**:
1. 返回值赋给 `_tuning`（下划线前缀=未使用），推荐参数被丢弃。`batch_search` 仍直接调 `self.router.batch_search(queries, k)`，不应用推荐的 ef_search/nprobe。
2. `filter_ratio: 0.5` 和 `qps: 100.0` 仍是硬编码值，而非像 `search()` 那样使用 `recent_filter_ratio()` 和 `estimated_qps()`。

**结论**: 报告所述后果"批量搜索只学习不受益"仍然成立——推荐参数未被应用。

---

### A15. GPTuner DatasetProfile 传全零假值（调参失真） ⚠️ 部分修复

**严重度**: 高

**位置**: `src/storage/vector/store/search.rs:61-75`

**裁判验证**:
部分字段已改用真实值：
```rust
let filt_ratio = self.recent_filter_ratio();        // ✅ 真实值
let mem_mb = self.estimated_memory_mb() as usize;   // ✅ 真实值 (core.rs:367-369)
let avg_lat = self.avg_query_latency_us();          // ⚠️ 见下
DatasetProfile {
    avg_query_latency_us: avg_lat,       // ⚠️ 始终返回 500.0
    filter_selectivity: filt_ratio,      // ✅ 已修复
    growth_rate: 0,                      // ❌ 仍为硬编码 0
    memory_mb: mem_mb,                   // ✅ 已修复
}
```

**关键缺陷**: `avg_query_latency_us()`（core.rs:358-364）读取 `recent_latencies_us` 字段，但该字段**从未被写入**。Grep 全项目确认：`recent_latencies_us` 只在声明、初始化为空 Vec 和读取处出现，没有任何 `.push()` 调用。`post_search_feedback()` 测量了 `latency_us` 但只传给 `feedback_query()` 和 `gptuner.feedback()`，从未存入 `recent_latencies_us`。

**结论**: `avg_query_latency_us()` 始终返回默认值 500.0，GPTuner 的 `expected_latency_us` 预估和 latency_spike 检测仍基于固定值。`growth_rate` 也仍为硬编码 0。这是一个隐藏的数据管道断裂，修复看起来有效但实际无效。

---

### A27. SVFusion GPU/CPU/Disk 三分支代码完全相同（假流水线） ⚠️ 部分修复

**严重度**: 高

**位置**: `src/storage/vector/svfusion/engine.rs:62-122` (batch_distance) + `engine.rs:254-288` (batch_search)

**裁判验证**:

**batch_distance（第62-122行）— 已修复**，三个分支现在有不同实现：
```rust
Device::Gpu => {
    // GPU: 预计算 q_norm_sq，用点积公式算 L2 距离，batch=64
    let q_norm_sq: f32 = query.iter().map(|x| x * x).sum();
    let dist = (q_norm_sq + v_norm_sq - 2.0 * dot).max(0.0).sqrt();
}
Device::Cpu => {
    // CPU: 调用通用 distance() 函数（支持不同度量），batch=16
    results.push((id, distance(query, v, metric)));
}
Device::Disk => {
    // Disk: 手动逐元素 L2，模拟磁盘 I/O 模式，batch=4
    let mut dist = 0.0f32;
    for (q, vv) in query.iter().zip(v.iter()) { let d = *q - *vv; dist += d * d; }
    results.push((id, dist.sqrt()));
}
```

**batch_search（第254-288行）— 未修复**，CPU和Disk分支代码仍然完全相同：
```rust
Device::Gpu => {
    // ... distance(query, v, self.data.config.metric) ...
}
Device::Cpu | Device::Disk => {  // ← 两个分支合并，代码完全一致
    // ... distance(query, v, self.data.config.metric) ...  // 与 GPU 分支也几乎相同
}
```

**结论**: `batch_distance` 已区分三分支，但 `batch_search` 的 `Cpu | Disk` 仍合并在一起，且与 `Gpu` 分支距离计算完全相同——报告原文明确指出的第二个问题点。

---

### A47. AdaptivePatternCache 完全未被生产代码使用（死模块） ⚠️ 部分修复

**严重度**: 中

**位置**: `src/storage/adaptive_cache.rs`

**裁判验证**:
- `AdaptivePatternCache` 结构体已不存在，模块被重构为 `QueryTracker` / `CacheRecommendation`
- `QueryTracker.track()` **已被调用**：`result_cache.rs:41-43`（cache get 命中时）和 `result_cache.rs:54-56`（cache put 未命中时）
- 但 `cache_recommendations()` 函数（`result_cache.rs:98`）**从未被任何代码调用** — 策略推荐结果无人消费

**结论**: 查询模式追踪已接入，但自适应策略切换仍未生效。

---

### A51. 双重 Sm4Cipher 实现（代码重复） ⚠️ 部分修复

**严重度**: 低

**位置**:
- `src/crypto/sm4.rs:84` — `pub struct Sm4Cipher { rk: [u32; 32] }` 仍存在（纯 Rust 实现）
- `src/storage/sm4_encrypt.rs:51` — `pub struct Sm4Cipher { key: Sm4Key }` 仍存在（外部 crate 实现）

**裁判验证**:
- `sm4_encrypt.rs:16-35` — 添加了详细注释解释为何保留双实现（API 签名/字段不同，不可直接合并）
- 代码重复仍然存在，只是添加了文档说明

**结论**: 仅添加文档注释，根本问题（代码重复）未解决。

---

### A57. SM9 数字签名完全未被生产代码使用（死模块） ⚠️ 部分修复

**严重度**: 低

**位置**: `src/crypto/sm9/sign.rs`

**裁判验证**:
- `guard.rs:169-178` — 暴露 `sm9_sign()` 方法，调用 `Sm9Signature::sign()`
- `guard.rs:181-208` — 暴露 `sm9_verify()` 方法，调用 `Sm9Signature::verify()`
- **但**: 搜索 `.sm9_sign(` 和 `.sm9_verify(` 在整个项目中**零生产调用**
- SM9 密钥封装 (wrap/unwrap) 通过 `gmcrypto_provider.rs` 是被使用的

**结论**: SM9 签名接口已暴露在 CryptoGuard 上（不再是完全孤立的死代码），但签名/验签操作在生产中仍从未被调用。

---

### A63. 事务无隔离性——Begin 只注册 ID，写操作不缓冲 ⚠️ 部分修复

**严重度**: 高

**位置**: `src/executor/transaction.rs:40` + `src/storage/bitcask_backend/backend_impl.rs:165-262`

**裁判验证**:
存储后端 `begin/commit/rollback` 已实现，rollback 通过 snapshot 恢复旧值：
```rust
// backend_impl.rs:229-258
for (key, bytes) in &txn.snapshot {
    // 恢复旧值或删除插入行
    self.engine.insert(table, &key_val.to_le_bytes(), bytes)?;
}
```

**仍未解决的问题**:
1. `transaction.rs:109-114` 的警告是**虚假的**：声称"当前版本不支持自动回滚已写入的数据"，但实际 `backend_impl.rs` 的 rollback **确实**恢复了旧值
2. 执行器层的写操作（`execute_update` 等）通过 `StorageBackend` trait 调用 `update()`，该 trait 方法**不携带 `txn_id`**，导致无法将写操作关联到特定事务

**结论**: 存储层 rollback 机制已实现（单事务场景可用），但执行器层集成不完整，且警告消息与实际行为矛盾。

---

### A64. Backup/Restore 只备份向量数据，不备份 entity 定义和 KV 行数据 ⚠️ 部分修复

**严重度**: 中

**位置**: `src/executor/backup_ops.rs:79-89` (entity 备份) + `56` (KV flush)

**裁判验证**:
Entity 定义已备份到 sidecar JSON：
```rust
let entity_defs: Vec<crate::entity::EntityDef> = ...;
let entity_path = format!("{}.entities.json", path_str);
std::fs::write(&entity_path, json);
```

**未修复部分**: KV 行数据**仍不在备份文件中**。代码仅调用 `self.storage.flush()` 将 KV 数据刷盘到 Bitcask 引擎自身的数据文件，备份文件 `.pksb` 只含向量数据。跨机器恢复时 KV 数据会丢失。

**结论**: Entity 定义已修复；KV 行数据未真正包含在备份文件中（依赖同机引擎持久化）。

---

### A68. LAI selectivity 估算公式错误（`total / 1000`） ⚠️ 部分修复

**严重度**: 中

**位置**: `src/executor/dispatch_post.rs:40-45`

**裁判验证**:
```rust
// A68: total 是返回行数而非全表行数，用对数缩放替代固定除数 1000
((t.max(1) as f32).ln() / 10.0).min(1.0)
```

原 BUG 是 `匹配行数/1000`（应为 `匹配行数/总行数`）。修复将 `/1000` 替换为 `ln(t)/10.0`，这**仍然不是正确的选择性公式**（`匹配行数/总行数`）。只是一个不同的启发式估算，且当 `total` 是返回行数而非全表行数时，`ln` 缩放没有明确的统计学依据。

**结论**: 原 `/1000` 公式已移除，但替代公式仍非正确的 selectivity 计算。

---
