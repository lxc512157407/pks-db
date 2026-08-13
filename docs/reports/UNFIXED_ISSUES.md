# 未完全修复问题汇总

> 生成日期: 2026-06-15
> 最后更新: 2026-06-15
> 方法: 6 个子代理 + 主代理逐行读取源码交叉验证（独立仲裁）
>
> 审计报告声称 92/92 全部修复，经逐行源码验证：
> - **79 项真实修复**（已从本文档移除）
> - **9 项部分修复**
> - **4 项未修复/假修复**
>
> 详细裁判验证见 [AUDIT_REPORT.md](AUDIT_REPORT.md)

---

## 假修复 / 未修复（4 项）

### A52. FFX 向量化执行引擎死模块 ✅ 已修复

**严重度**: 高

**位置**: `src/execution/ffx_engine.rs`

**修复内容**:
- 新增 `batch_evaluate` 函数，实现向量化过滤逻辑
- 新增 `Bitmap::materialize_rows` 方法，用于从位图构建结果集
- `select.rs` 中调用 `ffx_engine::batch_evaluate` 和 `bitmap.materialize_rows` 替代手动过滤
- `batch_evaluate` 已在生产路径中被调用（select.rs:274）

**修复日期**: 2026-06-18

---

### A59. GlobalSecondaryIndex 死模块 ✅ 已修复

**严重度**: 中

**位置**: `src/storage/secondary_index/global.rs`

**修复状态**:
- GSI 在 insert/update 操作中通过 `update_global_secondary_index` 函数填充数据
- `ensure_global_secondary_index` 函数在查询时自动构建索引
- GSI 查询结果在 select.rs:164-166 被消费，用于短路优化
- 验证：`update_global_secondary_index` 在 insert.rs:65, insert.rs:130, update.rs:94 被调用

**修复日期**: 2026-06-18（代码已存在，文档更新）

---

### A60. approximate_query — ✅ 已接线（非假修复，审计结论已更正）

**严重度**: 低

**位置**: `src/storage/approximate_query/` + `src/executor/aggregate/`

**2026-08-13 更正**：原始审计（2026-06-15）标记为"假修复"，但经逐行源码验证，**approximate_query 已接线到生产聚合路径**：

接线链路（`#[cfg(feature = "approx-query")]` 门控，该 feature 是 default）：
1. `src/executor/aggregate/mod.rs:53-56` — 当 `rows.len() > 100_000 && group_by.is_empty() && having.is_empty()` 时走近似路径
2. `src/executor/aggregate/aggregate_helpers.rs:202-234` `build_approx_results()` 真实调用 `approx_count` / `approx_count_distinct` / `approx_sum` / `approx_avg`

**真实缺陷（低优先级）**：`ApproxParams::default()` 硬编码——精度(0.95)/置信度(0.95)/采样策略(Uniform)无运行时配置入口。触发阈值 100K 也硬编码。功能可用但不可调。

---

### A75. 事务 save_to_snapshot 脏读 ✅ 已修复

**严重度**: 高 → 已修复

**位置**: `src/storage/bitcask_backend/update_helpers.rs:21-84`（`save_to_snapshot` + `save_insert_to_snapshot`）

**修复内容**:
- 原缺陷：`txn_id=None`（autocommit 路径）→ 遍历所有活跃事务保存快照，导致无关事务 rollback 时误回滚 autocommit 写入（脏回滚）
- 修复方案：`txn_id=None` → 直接返回 Ok(())，不写入任何事务快照。只有显式 `Some(txn_id)` 的写入才记入对应事务的 undo 快照
- 回归测试：`a75_autocommit_does_not_pollute_active_txn_snapshot` + `a75_autocommit_insert_does_not_pollute_active_txn_snapshot`（crash_recovery_tests.rs）
- 全部 8 个 crash_recovery 测试通过

---

## 部分修复（9 项）

### A5. batch_search 跳过 recommend_params ⚠️ 部分修复

**严重度**: 中

**位置**: `src/storage/vector/store/search.rs:124-125`

**修复了什么**: 已调用 `recommend_params`（学习副作用生效）

**仍未修复**:
1. 返回值赋给 `_tuning` 被丢弃，推荐参数未应用
2. `filter_ratio: 0.5` 和 `qps: 100.0` 仍是硬编码值

---

### A15. GPTuner DatasetProfile 全零假值 ⚠️ 部分修复

**严重度**: 高

**位置**: `src/storage/vector/store/search.rs:61-75`

**修复了什么**: `filter_selectivity` 和 `memory_mb` 已用真实值

**仍未修复**:
- `recent_latencies_us` 字段从未被写入（缺少 `.push()` 调用），`avg_query_latency_us()` 永远返回默认 500.0
- `growth_rate` 仍为硬编码 0

---

### A27. SVFusion 三分支代码相同 ⚠️ 部分修复

**严重度**: 高

**位置**: `src/storage/vector/svfusion/engine.rs`

**修复了什么**: `batch_distance`（62-122行）三分支已区分（GPU点积/CPU distance/Disk手动L2）

**仍未修复**: `batch_search`（254-288行）的 `Cpu | Disk` 仍合并，与 GPU 分支距离计算完全相同

---

### A47. AdaptivePatternCache 死模块 ⚠️ 部分修复

**严重度**: 中

**位置**: `src/storage/adaptive_cache.rs`

**修复了什么**: `QueryTracker.track()` 已接入 result_cache

**仍未修复**: `cache_recommendations()` 从未被调用，策略切换未生效

---

### A51. 双重 Sm4Cipher 实现 ⚠️ 部分修复

**严重度**: 低

**位置**: `src/crypto/sm4.rs:84`, `src/storage/sm4_encrypt.rs:51`

**修复了什么**: 添加文档注释解释原因

**仍未修复**: 两个 `Sm4Cipher` struct 仍并存，代码重复未解决

---

### A57. SM9 数字签名死模块 ⚠️ 部分修复

**严重度**: 低

**位置**: `src/crypto/sm9/sign.rs`

**修复了什么**: CryptoGuard 暴露了 `sm9_sign()` / `sm9_verify()` 接口

**仍未修复**: 这两个方法在生产代码中零调用（SM9 密钥封装通过 gmcrypto_provider 是被使用的）

---

### A63. 事务无隔离性 ⚠️ 部分修复

**严重度**: 高

**位置**: `src/executor/transaction.rs:40`, `src/storage/bitcask_backend/backend_impl.rs:165-262`

**修复了什么**: 存储层 rollback 通过 snapshot 恢复旧值已实现

**仍未修复**:
1. `StorageBackend` trait 不携带 `txn_id`，无法关联写操作到特定事务
2. `transaction.rs:109` 警告消息与实际行为矛盾

---

### A64. Backup 不备份 KV 行数据 ⚠️ 部分修复

**严重度**: 中

**位置**: `src/executor/backup_ops.rs`

**修复了什么**: Entity 定义已备份到 `.entities.json` sidecar

**仍未修复**: KV 行数据不在备份文件中，跨机器恢复会丢失

---

### A68. LAI selectivity 公式错误 ⚠️ 部分修复

**严重度**: 中

**位置**: `src/executor/dispatch_post.rs:40-45`

**修复了什么**: `/1000` 替换为 `ln(t)/10.0`

**仍未修复**: 仍非正确的 `匹配行数/总行数` 公式，`total` 是返回行数非全表行数

---

## 统计

| 分类 | 数量 | 编号 |
|------|------|------|
| 假修复/未修复 | **0** | — |
| 已修复（2026-08-13 修复） | **1** | A75 |
| 已更正（原标假修复，2026-08-13 验证已接线） | **1** | A60 |
| 部分修复 | **9** | A5, A15, A27, A47, A51, A57, A63, A64, A68 |
| 真实修复（已移除） | **81** | 其余全部（含 A52, A59） |
| **合计** | **92** | — |

假修复/未修复已清零。真实修复率 83/92 = **90.2%**（剩余 9 项为部分修复，功能可用但有已知限制）。

**最后更新**: 2026-08-13（A60 更正：已接线到 aggregate 路径）
