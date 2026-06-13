# 混合检索

在 DSQP v1.5 中，混合检索通过 `query` 操作同时提供 `query_text` 和 `vector` 参数实现。系统自动路由到 RRF 融合引擎，同时执行 BM25 全文检索与 HNSW 向量检索，兼顾关键词精确匹配与语义相似度。

---

## 一、基本用法

同时提供 `query_text` 和 `vector` 即可触发混合检索：

```json
{
  "operation": "query",
  "table": "docs",
  "query_text": "Rust 异步编程",
  "vector": [0.12, 0.45, 0.78],
  "top_k": 10
}
```

**响应：**

```json
{
  "status": "success",
  "operation": "query",
  "table": "docs",
  "data": [
    {"_id": 1024, "_score": 0.0328},
    {"_id": 2050, "_score": 0.0291},
    {"_id": 308, "_score": 0.0164}
  ],
  "total": 3
}
```

!!! info "必填两个字段"
    `query_text` 和 `vector` **都必须提供**。若只需文本搜索省略 `vector`，只需向量搜索省略 `query_text`。

---

## 二、参数说明

| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|:----:|--------|------|
| `query_text` | `string` | 是 | — | BM25 搜索关键词 |
| `vector` | `array<f32>` | 是 | — | HNSW 查询向量 |
| `top_k` | `integer` | 否 | `10` | 最终返回的结果数 |
| `score_threshold` | `number` | 否 | — | 分数阈值过滤 |
| `filters` | `object` | 否 | — | 元数据过滤 |

---

## 三、带元数据过滤的混合检索

混合检索同样支持 `filters` 过滤：

```json
{
  "operation": "query",
  "table": "docs",
  "query_text": "tokio runtime 性能",
  "vector": [0.1, 0.2, 0.3],
  "filters": {"lang": "zh", "status": "published"},
  "top_k": 10,
  "select": ["title", "url"]
}
```

---

## 四、RRF 融合算法

**Reciprocal Rank Fusion**（倒数排名融合）将两个独立检索系统的排名合并：

$$
\text{score}(d) = \sum \frac{1}{k + \text{rank}_{\text{BM25}}(d)} + \sum \frac{1}{k + \text{rank}_{\text{HNSW}}(d)}
$$

执行流程：

```
query_text ──→ BM25 检索（top_k × 3）──→ 稀疏排名
                                               ↓
                                          RRF 融合 ──→ 取 top_k 结果
                                               ↑
vector     ──→ HNSW 检索（top_k × 3）──→ 稠密排名
```

!!! info "为何检索 3 倍 top_k"
    每路各检索 `top_k × 3` 条候选，扩大候选池后融合，确保 RRF 能发现同时被两路检索命中的高质量文档。

---

## 五、何时使用混合检索

| 场景 | 推荐方式 | 原因 |
|------|----------|------|
| 精确关键词匹配（如错误码、人名） | 仅 `query_text` | BM25 对精确词更敏感 |
| 语义相似（如"找类似文档"） | 仅 `vector` | 向量捕获语义 |
| **综合搜索（既有关键词又有语义）** | **`query_text` + `vector`** | **两者优势互补** |
| 用户查询含专业术语 + 自然语言 | **`query_text` + `vector`** | 术语走 BM25，自然语言走向量 |

!!! example "典型用例"
    用户搜索"tokio runtime 性能问题"：
    - BM25 精确匹配 "tokio"、"runtime" 关键词
    - 向量匹配 "异步运行时性能调优" 的语义
    - RRF 融合后同时覆盖关键词命中和语义相关的文档

---

## 六、性能对比

| 检索方式 | 10K 数据延迟 | 优势 | 劣势 |
|----------|-------------|------|------|
| 全文检索（`query_text`） | 303µs | 精确关键词匹配 | 无法理解语义 |
| 向量检索（`vector`） | 243µs | 语义相似搜索 | 可能遗漏精确匹配 |
| **混合检索（两者皆有）** | **442µs** | **兼顾精确与语义** | 延迟略高 |

> 混合检索延迟 ≈ BM25 + HNSW + RRF 融合开销，三者可并行执行。

---

## 七、典型用例

### RAG 知识库检索

```json
{
  "operation": "query",
  "table": "knowledge_base",
  "query_text": "如何配置数据库连接池",
  "vector": [0.15, 0.42, 0.88],
  "top_k": 5,
  "select": ["title", "content", "url"]
}
```

!!! tip "RAG 最佳实践"
    混合检索是 RAG（检索增强生成）场景的首选方案，能同时捕获关键词命中和语义相关文档，显著提升生成质量。

---

## 相关文档

- [向量检索](vector-search.md) — 使用 `vector` 参数的 HNSW 搜索
- [全文检索](text-search.md) — 使用 `query_text` 参数的 BM25 搜索
- [查询数据（query）](select.md) — query 操作完整参数说明
- [混合检索 RRF 算法](../search/hybrid.md) — RRF 融合的数学推导与变体
