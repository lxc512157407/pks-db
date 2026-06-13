# 向量检索

在 DSQP v1.5 中，向量检索通过 `query` 操作的 `vector` 参数实现。系统自动路由到 HNSW 引擎执行近似最近邻（ANN）搜索，支持亚毫秒级检索。

---

## 一、基本用法

在 `query` 操作中提供 `vector` 参数即可执行向量相似度搜索：

```json
{
  "operation": "query",
  "table": "docs",
  "vector": [0.12, 0.45, 0.78],
  "top_k": 5
}
```

**响应：**

```json
{
  "status": "success",
  "operation": "query",
  "table": "docs",
  "data": [
    {"_id": 1024, "_score": 0.0312, "_metadata": {"title": "Rust 入门"}},
    {"_id": 2050, "_score": 0.0587, "_metadata": {"title": "HNSW 原理"}}
  ],
  "total": 2
}
```

!!! info "分数语义"
    `_score` 为查询向量与目标向量的**距离**，值越小越相似（余弦距离 / L2 距离）。

---

## 二、参数说明

| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|:----:|--------|------|
| `vector` | `array<f32>` | 是 | — | 查询向量，维度 64 ~ 4096 |
| `top_k` | `integer` | 否 | `10` | 返回最相似的 K 条结果 |
| `score_threshold` | `number` | 否 | — | 距离上限，仅返回 `_score ≤ threshold` 的结果 |
| `filters` | `object` | 否 | — | 元数据过滤，与向量检索组合使用 |
| `select` | `array` | 否 | — | 指定返回字段 |

!!! warning "维度上限"
    向量维度上限为 **4096**，超过会返回 `VECTOR_DIM_LIMIT` 错误。

---

## 三、带元数据过滤的向量检索

向量检索可以与 `filters` 组合，先按条件过滤再执行相似度搜索：

```json
{
  "operation": "query",
  "table": "products",
  "vector": [0.1, 0.2, 0.3],
  "filters": {"category": "electronics", "price": {"<=": 1000}},
  "top_k": 5,
  "select": ["name", "price", "category"]
}
```

!!! tip "过滤 + 向量"
    元数据过滤使用二进制匹配，无需 JSON 解析，性能开销极低。

---

## 四、分数阈值过滤

使用 `score_threshold` 只返回足够相似的结果：

```json
{
  "operation": "query",
  "table": "docs",
  "vector": [0.1, 0.2, 0.3],
  "top_k": 10,
  "score_threshold": 0.5
}
```

---

## 五、HNSW 算法说明

PKS-DB 使用 **HNSW（Hierarchical Navigable Small World）** 算法：

- **多层图结构**：上层稀疏（快速跳转），下层密集（精确搜索）
- **搜索复杂度**：近似 `O(log N)`，远优于暴力扫描的 `O(N×D)`
- **自动调参**：内置在线学习分类器，根据查询特征自动调整 `ef_search` 参数

!!! tip "RL 自动调参"
    搜索引擎内置 UCB1 多臂老虎机算法，根据查询范数、过滤条件数、数据集规模等特征自动选择最优搜索深度，无需手动调参。

---

## 六、性能基准

| 数据规模 | 维度 | 平均延迟 | recall@10 |
|----------|------|----------|-----------|
| 10K | 64 | **243µs** | 93.2% |
| 100K | 64 | **803µs** | 77.7% |

> 数据来源：`benches/benchmark_vector_results.md`

---

## 七、典型用例

### 语义搜索

```json
{
  "operation": "query",
  "table": "articles",
  "vector": [0.12, 0.45, 0.78],
  "top_k": 10,
  "select": ["title", "content"]
}
```

### 相似推荐

```json
{
  "operation": "query",
  "table": "products",
  "vector": [0.3, 0.1, 0.9],
  "filters": {"id": {"!=": 42}},
  "top_k": 5,
  "score_threshold": 0.3
}
```

!!! info "排除自身"
    推荐场景中，用 `filters` 中的 `!=` 排除当前正在查看的商品。

---

## 相关文档

- [全文检索](text-search.md) — 使用 `query_text` 参数的 BM25 搜索
- [混合检索](hybrid-search.md) — `vector` + `query_text` 的 RRF 融合检索
- [查询数据（query）](select.md) — query 操作完整参数说明
- [HNSW 检索引擎](../search/hnsw.md) — HNSW 算法深度解析
