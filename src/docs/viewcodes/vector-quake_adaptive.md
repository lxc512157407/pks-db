# 审计报告 27 — vector 补充 (quake_adaptive + sq + turbo_quant)

> **范围**：`src/storage/vector/quake_adaptive/`（4 文件）+ `src/storage/vector/sq.rs` + `src/storage/vector/turbo_quant/`（3 文件），共 8 文件 ~700 行。
> **触发**：审计报告 19 未覆盖 quake_adaptive 子模块 + sq/turbo_quant 仅部分提及。

---

## 🔴 高危（必须修复）

**0 条** — quake_adaptive / sq / turbo_quant 无 🔴 发现。

---

## 🟠 中危（应该修复）

| # | 位置 | 问题 | 影响 | 验证 |
|---|------|------|------|------|
| 🟠-1 | `selector.rs:114-117` | `min_by` on f64 score with `partial_cmp(...).unwrap_or(Equal)` — NaN score silently falls back to Equal, selecting arbitrary candidate | 若 recall=0.0（报告 19 同款 f32→f64 提升已防）, score=Inf → NaN → Equal 静默选首个候选 | 与报告 19 NaN 防护同模式 |
| 🟠-2 | `partition.rs:140-150` | `partition_stats()` returns `avg_distance: 0.0` hardcoded — `PartitionStats.avg_distance` 字段声明但从未填充 | 外部观测者拿到假零距离,若基于此做 split 决策会误判 | 当前无生产消费者（仅测试） |
| 🟠-3 | `scheduler.rs:76-88` | `compress_multi_vector` marked `#[allow(dead_code)]`, D2 注释确认无消费方 | 若 ColPali 路径不实现,持 trained compressor state 浪费内存 | 与报告 19 🟠 compressor 同风险 |

---

## 🟡 低危（ cosmetic / design ）

| # | 位置 | 问题 | 建议 |
|---|------|------|------|
| 🟡-1 | `selector.rs:77` | uncertainty = `1.0 / count.ln().max(1.0)` — count=1 时 ln(1)=0, count=2 时 ln(2)=0.693, 曲线极陡 | 加 epsilon floor: `(count as f32 + 1.0).ln().max(0.5)` |
| 🟡-2 | `compressor.rs:59` | K-Means 训练 `filter(|p| p.len() >= dim)`  silently skips short patches | 若 short patch 占比高, centroids 有偏 |
| 🟡-3 | `predictor.rs:78-79` | EWMA `powi(dist_from_newest)` 对 alpha=0.3, window=20, 最旧权重=(0.7)^19≈0.004 — 基本无贡献 | 非 bug, 但 alpha 小时衰减更慢,建议文档化有效窗口 |

---

## ⚪ 信息

| # | 位置 | 说明 |
|---|------|------|
| ⚪-1 | `quantizer.rs:128-149` | Sylvester-Hadamard 非 2 幂维度非严格正交 (R×Rᵀ ≈ I), 注释已说明为有意 tradeoff |
| ⚪-2 | `sq.rs:128-134` | `encode` 未训练返回 Err — 与报告 19 修复一致, 防护正确 |
| ⚪-3 | `turbo_quant/quantizer.rs:44` | NaN/Inf norm `!norm.is_finite()` 防护 — 与报告 19 同款修复 |

---

## 验证门

- [x] quake_adaptive 4 文件亲自读取
- [x] sq.rs 亲自读取
- [x] turbo_quant 3 文件亲自读取
- [x] 🟠-1 selector.rs min_by NaN 与报告 19 交叉确认
- [x] 0 🔴 — 无需 cargo check

---

## 统计

| 级别 | 数量 | 本报告新增 |
|------|------|-----------|
| 🔴 | 0 | 0 |
| 🟠 | 3 | 3 |
| 🟡 | 3 | 3 |
| ⚪ | 3 | 3 |
