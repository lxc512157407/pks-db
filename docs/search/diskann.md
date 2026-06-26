# DiskANN — 磁盘向量检索

> 十亿级向量搜索。向量存SSD，内存只放索引。

---

## 概述

DiskANN 是 PKS-DB 的大规模向量检索方案。当向量数超过 **100 万** 时自动启用。

```
HNSW（<100万）        DiskANN（>=100万）
  全在内存              向量存磁盘
  RAM 开销大            内存只放 Vamana 图 + PQ
  100 万上限             可扩展到十亿级
```

---

## 核心组件

| 组件 | 功能 |
|------|------|
| **Vamana 图** | 磁盘感知的导航图，控制出度（R=64），长程边连接远程邻居 |
| **PQ（乘积量化）** | 压缩向量（128维→32子向量），减少磁盘读取 |
| **自适应选择** | 向量数≥100万自动从 HNSW 切换到 DiskANN |

---

## 配置

```json
{
  "VamanaConfig": {
    "dim": 128,
    "R": 64,
    "L": 150,
    "alpha": 1.2,
    "distance_metric": "L2"
  },
  "PqConfig": {
    "dim": 128,
    "n_subvectors": 32
  }
}
```

| 参数 | 默认 | 说明 |
|------|------|------|
| `R` | 64 | 最大出度（影响图密度） |
| `L` | 150 | 候选集大小（越大越精确，越慢） |
| `alpha` | 1.2 | 图构建参数 |
| `distance_metric` | L2 | 距离算法：L2 / Cosine / InnerProduct / Manhattan / Hamming |
| `n_subvectors` | dim/4 | PQ 子向量数（clamp 到 1-64） |

---

## 使用

无需手动选择——引擎在向量数 ≥ 100 万时自动启用。

```json
{
  "operation": "query",
  "table": "big_dataset",
  "vector": [0.1, 0.2, 0.3],
  "top_k": 10
}
```

可通过 `explain: true` 查看引擎选择：

```json
{
  "operation": "query",
  "table": "big_dataset",
  "vector": [0.1, 0.2, 0.3],
  "top_k": 10,
  "explain": true
}
```

**响应**：

```json
{
  "engine": "diskann",
  "reason": "vector_count=2500000 >= threshold=1000000"
}
```

---

## 与其他向量检索对比

| 方案 | 规模 | 内存 | 精度 |
|------|------|------|------|
| HNSW | < 100万 | 高 | 高 |
| IVF-PQ | ≥ 100万 | 中 | 中 |
| **DiskANN** | ≥ 100万 | 低 | 中高 |
| GPU-Accel | 任意 | 低（显存） | 高 |

---

## 性能特征

- **内存**：Vamana 图 + PQ 码本 ≈ 原向量大小的 5-10%
- **延迟**：SSD 上 ~1-5ms/查询（取决于 PQ 压缩率）
- **精度**：召回率 90-95%（可通过调大 L 提升）

---

## 当前状态

🟡 **Partial** — Vamana 图和 PQ 索引可用，但尚未达到生产级十亿规模。适用于百万到千万级向量场景。

---

## 论文基础

- DiskANN: Fast Accurate Billion-point Nearest Neighbor Search on a Single Node (NeurIPS 2019)
- FreshDiskANN: A Fast and Accurate Graph-Based ANN Index for Streaming Similarity Search (2021)
