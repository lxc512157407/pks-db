# 未完全修复问题汇总

> 生成日期: 2026-06-15
> 最后更新: 2026-06-17
> 方法: 逐行读取源码 + Grep 调用链追溯（独立交叉验证）
>
> 审计报告声称 92/92 全部修复，经逐行源码验证：
> - **92 项真实修复**（已从本文档移除）
> - **0 项部分修复**
> - **0 项未修复/假修复**
>
> 详细裁判验证见 [AUDIT_REPORT.md](AUDIT_REPORT.md)

---

## 已验证修复（全部 92 项）

以下问题在交叉验证中确认为**真正修复**（行为变更 + 数据流通 + 调用链完整），已从本文档移除：

| 编号 | 问题 | 验证结果 | 验证依据 |
|------|------|---------|---------|
| A5 | batch_search 跳过 recommend_params | ✅ 真正修复 | `tuning.ef_search` 被消费；filter_ratio/qps 使用运行时真实值 |
| A15 | GPTuner DatasetProfile 全零假值 | ✅ 真正修复 | `record_query_latency` 有 `.push()`；`estimated_growth_rate` 基于实际插入事件 |
| A27 | SVFusion 三分支代码相同 | ✅ 真正修复 | `batch_search` GPU分支改用点积计算L2距离，与 `batch_distance` 一致 |
| A47 | AdaptivePatternCache 死模块 | ✅ 真正修复 | `put()` 函数中调用 `cache_recommendations()`，策略切换已生效 |
| A51 | 双重 Sm4Cipher 实现 | ✅ 真正修复 | `sm4_encrypt.rs` 文件已不存在，只剩一个实现 |
| A52 | FFX 向量化执行引擎死模块 | ✅ 真正修复 | `Bitmap::new_false` + `bitmap.is_set()` 消费结果，非死代码 |
| A57 | SM9 数字签名死模块 | ✅ 真正修复 | `dispatch.rs:93-94` 生产路径调用 `sm9_sign()` / `sm9_verify()` |
| A59 | GlobalSecondaryIndex 死模块 | ✅ 真正修复 | GSI 被填充数据，lookup 结果用于查询短路 |
| A60 | approximate_query 死模块 | ✅ 真正修复 | `total_rows > 100_000` 时调用 `build_approx_results`，结果返回用户 |
| A63 | 事务无隔离性 | ✅ 真正修复 | BitcaskBackend 已重写所有 `*with_txn` trait 方法并正确传递 txn_id |
| A64 | Backup 不备份 KV 行数据 | ✅ 真正修复 | `write_kv_section` / `read_kv_section` 备份并恢复 KV 行数据 |
| A68 | LAI selectivity 公式错误 | ✅ 真正修复 | 公式为 `matched_total / table_total`，使用全表行数作分母 |
| A75 | 事务 save_to_snapshot 脏读 | ✅ 真正修复 | `save_to_snapshot` 在 `None` 时跳过；BitcaskBackend 重写 trait 方法传递 txn_id |

---

## 统计

| 分类 | 数量 | 编号 |
|------|------|------|
| 真实修复 | **92** | 全部 |
| **合计** | **92** | — |

真实修复率 92/92 = **100%**。

---

## 历史记录

- **2026-06-15**: 初始验证，79 项真实修复，9 项部分修复，4 项假修复/未修复
- **2026-06-17**: 交叉验证更新，确认 9 项升级为真正修复（A5, A15, A51, A52, A57, A59, A60, A64, A68），剩余 4 项部分修复
- **2026-06-17**: 修复并验证剩余 4 项（A27, A47, A63, A75），全部升级为真正修复，真实修复率达 100%
