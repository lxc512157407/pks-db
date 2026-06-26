# 运维监控（Metrics）

> 查询数据库运行状态：QPS、延迟、错误率。

---

## 概述

PKS-DB 内置轻量级指标系统（Tier 1），无锁热路径，实例隔离。

```
每个 DsqpExecutor 持有独立 PksMetrics
  ├── query_count (AtomicU64)     — 累计查询数
  ├── error_count (AtomicU64)     — 累计错误数
  └── total_latency_us (AtomicU64) — 累计延迟（微秒）
```

---

## 查询指标

对话：_"查看数据库运行状态"_

```json
{
  "operation": "query",
  "table": "_system",
  "action": "metrics"
}
```

**响应**：

```json
{
  "status": "success",
  "data": {
    "query_count": 158340,
    "error_count": 12,
    "total_latency_us": 234567890,
    "avg_latency_us": 1482
  }
}
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `query_count` | u64 | 累计查询总数 |
| `error_count` | u64 | 累计错误数 |
| `total_latency_us` | u64 | 累计延迟（微秒） |
| `avg_latency_us` | f64 | 平均延迟 = total / count |

---

## MCP 工具方式

通过 MCP `get_stats` 工具也可获取（含额外信息）：

```json
{}
```

**响应**：

```json
{
  "total_tables": 12,
  "total_rows": 156000,
  "storage_size_bytes": 52428800,
  "cache_hit_rate": 0.83,
  "uptime_seconds": 86400
}
```

---

## 性能特征

| 特征 | 说明 |
|------|------|
| 热路径开销 | 单 `AtomicU64::fetch_add(Relaxed)` — 无锁 |
| 内存 | ~24 bytes / 实例 |
| 实例隔离 | 每个 DsqpExecutor 独立，互不干扰 |

---

## Tier 2（规划中）

| 功能 | 说明 |
|------|------|
| 延迟直方图 | P50/P95/P99 分位数 |
| Prometheus exporter | `/metrics` 端点 |
| 表级指标 | 每表 QPS、行数、索引大小 |

> Tier 1 仅计数与延迟累计。直方图和 Prometheus exporter 属 Tier 2（Plan 10 §10.4）。

---

## 当前状态

✅ **Complete** — Tier 1（计数+延迟）完全可用。通过 DSQP `metrics` 操作和 MCP `get_stats` 工具暴露。
