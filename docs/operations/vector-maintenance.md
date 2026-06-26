# 向量索引维护

> 生产环境向量索引的运维操作：合并、压缩、统计、范围搜索、批量搜索。

---

## 概述

大规模向量索引在生产中需要定期维护以保持性能。PKS-DB 提供以下运维操作：

| 操作 | 说明 | 何时使用 |
|------|------|---------|
| `vector_compact` | 压缩索引，回收死空间 | 大量删除后 |
| `vector_merge` | 合并小索引为大索引 | 多个小表写入后 |
| `vector_range_search` | 向量范围搜索 | 按距离阈值过滤 |
| `batch_vector_search` | 批量向量搜索 | 大批量离线处理 |
| `vector_stats` | 查看索引统计 | 日常监控 |

---

## vector_compact — 压缩索引

大量删除后，索引中遗留空洞。compact 回收空间。

```json
{
  "operation": "query",
  "table": "items",
  "action": "vector_compact"
}
```

> 压缩过程中会短暂锁定索引。建议在低峰期执行。

---

## vector_merge — 合并索引

多个小索引分散于内存，合并为一个可提高查询效率。

```json
{
  "operation": "query",
  "table": "items",
  "action": "vector_merge",
  "data": {
    "source_tables": ["items_part1", "items_part2", "items_part3"],
    "target_table": "items_merged"
  }
}
```

---

## vector_range_search — 范围搜索

按距离阈值过滤，而非 Top-K。

```json
{
  "operation": "query",
  "table": "items",
  "action": "vector_range_search",
  "vector": [0.1, 0.2, 0.3],
  "radius": 0.5,
  "max_results": 1000
}
```

| 参数 | 类型 | 说明 |
|------|------|------|
| `vector` | f32[] | 查询向量 |
| `radius` | f64 | 距离阈值 |
| `max_results` | int | 最大返回数 |

> 适合"找所有相似度 > 0.8 的结果"而非"找最相似的 10 个"。

---

## batch_vector_search — 批量搜索

一次请求发送多个向量查询。

```json
{
  "operation": "query",
  "table": "items",
  "action": "batch_vector_search",
  "data": {
    "vectors": [
      [0.1, 0.2, 0.3],
      [0.4, 0.5, 0.6],
      [0.7, 0.8, 0.9]
    ],
    "top_k": 10
  }
}
```

---

## vector_stats — 查看统计

```json
{
  "operation": "query",
  "table": "items",
  "action": "vector_stats"
}
```

**响应**：

```json
{
  "vector_count": 150000,
  "dimension": 128,
  "index_type": "hnsw",
  "memory_bytes": 76800000,
  "disk_bytes": 0,
  "fragmentation_pct": 12.5
}
```

| 字段 | 说明 |
|------|------|
| `index_type` | 当前索引类型（hnsw/ivf-pq/diskann/flat） |
| `fragmentation_pct` | 碎片率，> 30% 建议 compact |

---

## 运维建议

```
日常：
  vector_stats       — 每周查看碎片率

低峰期：
  vector_compact     — 碎片率 > 30%
  vector_merge       — 小索引 > 5 个

批量处理：
  batch_vector_search — 一次性查询 100+ 向量
  vector_range_search — 距离阈值过滤
```

---

## 当前状态

🟡 **Partial** — compact、range_search、batch_search、merge、stats 均已实现。建议在生产环境充分测试后再使用。
