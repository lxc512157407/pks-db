# CAMAL — 自适应调优引擎

> 基于主动学习的 Bitcask 参数自动调优。分析负载特征 → 生成最优配置建议。

---

## 概述

CAMAL 通过分析工作负载（读写比、数据量、键值大小），自动推荐 Bitcask 引擎的最佳参数配置。

```
负载特征 → CamalTuner → 成本模型 → 最优参数
                ↑
         主动学习搜索
```

**调优维度**：

| 参数 | 范围 | 说明 |
|------|------|------|
| `region_size_mb` | 4-128 MB | 数据段大小 |
| `gc_threshold_regions` | 2-32 | 触发 GC 的密封段数 |
| `batch_buffer_kb` | 64KB-4MB | 写缓冲大小 |
| `flush_interval_ms` | 1-100 ms | 刷盘间隔 |

---

## 执行调优

对话：_"分析当前负载并调优 Bitcask 配置"_

```json
{
  "operation": "query",
  "table": "_system",
  "action": "camal_tune",
  "data": {
    "write_ratio": 0.7,
    "read_ratio": 0.2,
    "range_ratio": 0.1,
    "data_size": 1073741824,
    "key_size": 16,
    "value_size": 256,
    "update_frequency": 0.3,
    "write_weight": 1.0,
    "read_weight": 1.0,
    "space_weight": 0.3
  },
  "tune_rounds": 5
}
```

| 参数 | 类型 | 默认 | 说明 |
|------|------|------|------|
| `write_ratio` | f64 | 0.5 | 写操作占比 |
| `read_ratio` | f64 | 0.4 | 读操作占比 |
| `range_ratio` | f64 | 0.1 | 范围扫描占比 |
| `data_size` | u64 | 1GB | 数据集大小（字节） |
| `key_size` | u8 | 16 | 平均键长度 |
| `value_size` | u16 | 256 | 平均值长度 |
| `update_frequency` | f64 | 0.2 | 更新频率 |
| `write_weight` | f64 | 1.0 | 写放大权重 |
| `read_weight` | f64 | 1.0 | 读放大权重 |
| `space_weight` | f64 | 0.3 | 空间放大权重 |
| `tune_rounds` | u32 | 3 | 搜索轮数 |

---

## 查看调优状态

```json
{
  "operation": "query",
  "table": "_system",
  "action": "camal_status"
}
```

**响应**：

```json
{
  "best_params": {
    "region_size_mb": 32,
    "gc_threshold_regions": 8,
    "batch_buffer_kb": 512,
    "flush_interval_ms": 10
  },
  "summary": {
    "estimated_write_amp": 1.2,
    "estimated_read_amp": 1.05,
    "estimated_space_amp": 1.8
  },
  "suggestions": [
    "写密集负载建议增大 batch_buffer 到 1024KB",
    "当前 GC 阈值偏低，建议提高至 12"
  ]
}
```

---

## 成本模型

CAMAL 基于 Bitcask 物理特性建模三个成本维度：

| 成本 | 公式影响 | 说明 |
|------|---------|------|
| 写放大 | batch_buffer → region → GC | 越小越频繁 GC |
| 读放大 | region_size → compaction | 越大扫描越慢 |
| 空间放大 | gc_threshold → stale 数据 | 越高越积累死数据 |

---

## 手动 vs 自动

| 方式 | 优点 | 缺点 |
|------|------|------|
| **手动调参** | 精确控制 | 需要经验 |
| **CAMAL** | 零配置，自动优化 | 依赖负载描述准确 |

推荐：先用 CAMAL 得到基准 → 再微调。

---

## 当前状态

🟡 **Partial** — 调优器 + 主动学习搜索已实现。RL 集成（UCB1 多臂老虎机）用于 GPU 阈值选择。
