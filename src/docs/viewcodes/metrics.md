# metrics 模块审核报告  2026-08-06  审核者: human  基线 commit: master

## 0. 范围与基线
- **审了**：`src/metrics.rs`（103 行）— 实例级查询指标统计（计数+延迟）
- **没审**：`monitoring/` 子系统（报告 13 已覆盖）
- **基线**：master @ 2a0f4de6
- **核验方式**：逐行精读 + grep `PksMetrics` / `record_query` / `snapshot` 确认调用点

## 1. 保留勿动

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| Relaxed ordering | `metrics.rs:65,67,71,80-82` | 仅计数/延迟累计，不参与内存序协议；Relaxed 是正确选择 |
| checked_div | `metrics.rs:33-35` | 防除零，正确 |
| 非原子快照 | `metrics.rs:78-83` | 文档已声明"轻微漂移可接受"，监控场景正确 |

## 2. 必须修（🔴）

**无。**

## 3. 应该修（🟠）

### 🟠-1 — total_latency_us fetch_add 无溢出保护

**位置**：`metrics.rs:70-71`

```rust
self.total_latency_us
    .fetch_add(latency_us, Ordering::Relaxed);
```

**缺陷**：`u64` fetch_add 在 release 模式静默回绕（wrapping_add）。~58 万亿年（u64::MAX / 1e6 / 3600 / 24 / 365）才溢出一次，理论不可能，但安全关键系统应显式处理。

| 反证 | 结论 |
|------|------|
| 58 万亿年才溢出 | 计算正确，当前不可达。但 report 13 已指出同模块 histogram 有同类问题 |

**修复方向**：加 `checked_add` + `if let Some(v) = ... { store(v); } else { warn!() }`。

### 🟠-2 — PksMetrics 无 Clone 但 DsqpExecutor 可能需要多实例共享

**位置**：`metrics.rs:42` 注释 `不实现 Clone`

```rust
/// 不实现 Clone：计数器语义上唯一，克隆会导致双份计数。
```

**缺陷**：若未来 `DsqpExecutor` 拆分为子执行器，共享指标需 `Arc<PksMetrics>`。当前 `execute()` 单入口独占 `&self PksMetrics`，无问题。

| 反证 | 结论 |
|------|------|
| 当前无多线程共享需求 | grep `PksMetrics::new()` → 仅 `executor.rs` 构造一次，正确 |

**当前 🟡 即可，不必须修。**

## 4. 可以修（🟡）/ 暂不动（⚪）

| ID | 位置 | 说明 |
|----|------|------|
| 🟡-1 | `metrics.rs:64` | `record_query(&self, success, latency_us)` 签名不记录 query_type — 与 `monitoring::metrics::record_query(query_type, ...)` 签名不同，两套 metrics 并存 |
| 🟡-2 | `metrics.rs:17` | `MetricsSnapshot` 三个字段分别 load，非原子一致 — 已文档声明，但 consumers 应知悉 |

## 5. 系统性观察

- 项目存在**两套 metrics**：顶层 `crate::metrics::PksMetrics`（实例级，仅计数+延迟）和 `monitoring::metrics`（系统级，含 query_type 直方图 + Prometheus exporter）。两者独立演化，接口不统一。
- `record_query` 调用点仅在 `executor/dispatch.rs` 和 `dispatch_post.rs`（报告 02 已确认），数据源单一。

## 6. 优先级矩阵

| # | 严重度 | 问题 | 工作量 | ROI |
|---|--------|------|--------|-----|
| 🟠-1 | 🟠 | total_latency_us 回绕 | 3 行 | 低（58万亿年） |
| 🟡-1 | 🟡 | 两套 metrics 接口不统一 | 需产品决策 | 低 |

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | `metrics.rs:70-71` | u64::MAX / 1e6us/s / 3600 / 24 / 365 ≈ 5.8e7 年 | 推翻失败 → 保留（理论风险） |
| 🟡-1 | `metrics.rs:64` | grep `record_query` 在 monitoring/ → `metrics.rs:70-76` 签名不同 | 推翻失败 → 保留 |
