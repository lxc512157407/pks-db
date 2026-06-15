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

### A52. FFX 向量化执行引擎死模块 ❌ 未修复

**严重度**: 高

**位置**: `src/execution/ffx_engine.rs`

**裁判验证**:
- `select.rs:170` — `let _ffx_ready = ffx_engine::Bitmap::new(0);` — 下划线前缀变量未使用，仅打日志
- 实际过滤仍走 `self.storage.scan_filtered()`（select.rs:181）
- `batch_evaluate` / `Predicate` 全项目零生产调用

---

### A59. GlobalSecondaryIndex 死模块 ❌ 假修复

**严重度**: 中

**位置**: `src/storage/secondary_index/global.rs`

**裁判验证**:
- `select.rs:62-73` 调用 `gsi.equality.lookup()`，**但结果仅用于日志被丢弃**
- GSI 从未被填充数据（`build_from_records` / `create_index` 零生产调用）
- 索引永远为空，lookup 永远返回空结果

---

### A60. approximate_query 死模块 ❌ 假修复

**严重度**: 低

**位置**: `src/storage/approximate_query/`

**裁判验证**:
- `aggregate.rs:234` 调用 `calculate_sample_size()`，**但结果仅用于日志被丢弃**
- `approx_count` / `approx_sum` / `approx_avg` 全项目零生产调用
- 实际聚合仍使用全量数据

---

### A75. 事务 save_to_snapshot 脏读 ❌ 假修复

**严重度**: 高

**位置**: `src/storage/bitcask_backend/update.rs:18-72`

**裁判验证**:
- `save_to_snapshot` 新增 `txn_id: Option<&str>` 参数，但**所有 3 个调用方都传 `None`**
- 传 `None` 时遍历所有活跃事务保存快照——与修复前行为完全一致
- 代码注释自认："传 None 保存到所有活跃事务"
- 导致事务 B 的 rollback 会错误回滚事务 A 的更新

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
| 假修复/未修复 | **4** | A52, A59, A60, A75 |
| 部分修复 | **9** | A5, A15, A27, A47, A51, A57, A63, A64, A68 |
| 真实修复（已移除） | **79** | 其余全部 |
| **合计** | **92** | — |

原始审计报告声称 92/92 全部修复**不成立**。真实修复率 79/92 = **85.9%**。
