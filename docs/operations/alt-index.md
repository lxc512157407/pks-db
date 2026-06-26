# ALT-Index — 自适应学习型混合索引

> GPL 分段线性模型 + ART 自适应基数树，ICDE 2025。

---

## 概述

ALT-Index 是学习型索引与传统索引的混合方案：

```
上层：GPL（Greedy Piecewise Linear）分段线性模型
  — 用少量线段拟合 key→position 映射
  — 预测误差 ≤ max_error

下层：ART（Adaptive Radix Tree）
  — 回退索引，覆盖 GPL 预测失败的键
  — 查询失败时自动学习，进化覆盖
```

---

## 构建索引

对话：_"为 scores 表构建 ALT 索引"_

```json
{
  "operation": "query",
  "table": "scores",
  "action": "alt_index_build",
  "data": {
    "max_error": 8,
    "entries": [
      {"key": 100, "value": 0},
      {"key": 200, "value": 1},
      {"key": 300, "value": 2}
    ]
  }
}
```

| 参数 | 类型 | 默认 | 说明 |
|------|------|------|------|
| `max_error` | usize | 8 | 预测位置的最大允许误差 |
| `entries` | array | 必填 | 键值对数组，最多 100,000 条 |
| `use_art_fallback` | bool | true | 是否启用 ART 回退 |

---

## 查找

```json
{
  "operation": "query",
  "table": "scores",
  "action": "alt_index_lookup",
  "data": {
    "key": 200
  }
}
```

**查找流程**：

```
key=200 → GPL 预测位置 → 误差≤8 → ✓ 命中（learned_hits++）
key=250 → GPL 预测位置 → 误差>8 → ART 回退（art_hits++）
         └─ 同时更新 GPL，下次可命中
```

---

## 查看统计

```json
{
  "operation": "query",
  "table": "scores",
  "action": "alt_index_stats"
}
```

**响应**：

```json
{
  "num_segments": 12,
  "num_keys": 100000,
  "learned_hits": 95000,
  "art_hits": 5000,
  "learned_ratio": 0.95
}
```

| 字段 | 说明 |
|------|------|
| `num_segments` | GPL 分段数 |
| `num_keys` | 索引中的总键数 |
| `learned_hits` | 学习层命中数 |
| `art_hits` | ART 回退命中数 |
| `learned_ratio` | 学习覆盖率（越高越好） |

---

## 适用场景

| 场景 | 适合？ |
|------|--------|
| 高频点查 | ✅ GPL 预测，O(1) |
| 范围扫描 | ✅ ART 支持 |
| 写密集 | ⚠️ 更新会触发重建 |
| 随机键分布 | ⚠️ GPL 难以拟合 → 大量回退 |

---

## 当前状态

🟡 **Partial** — 构建、查找、统计均可操作。单索引规模有限（100,000 键），未达生产级。

---

## 论文基础

- ALT-Index: An Adaptive Learned Tree Index for In-Memory Databases (ICDE 2025, 华中科技大学)
