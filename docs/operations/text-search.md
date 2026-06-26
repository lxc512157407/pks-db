# 全文检索

在 DSQP v1.5 中，全文检索通过 `query` 操作的 `query_text` 参数实现。系统自动路由到 BM25 引擎执行全文相关性搜索，内置自适应中文分词。

---

## 一、基本用法

在 `query` 操作中提供 `query_text` 参数即可执行全文检索：

```json
{
  "operation": "query",
  "table": "articles",
  "query_text": "Rust 数据库性能优化",
  "top_k": 10
}
```

**响应：**

```json
{
  "status": "success",
  "operation": "query",
  "table": "articles",
  "data": [
    {"_id": 42, "_score": 8.312},
    {"_id": 108, "_score": 6.745},
    {"_id": 256, "_score": 5.120}
  ],
  "total": 3
}
```

!!! info "分数语义"
    `_score` 为 **BM25 得分**，值越大越相关。与向量搜索的"越小越相似"相反。

---

## 二、参数说明

| 参数 | 类型 | 必填 | 默认值 | 说明 |
|------|------|:----:|--------|------|
| `query_text` | `string` | 是 | — | 搜索关键词 |
| `top_k` | `integer` | 否 | `10` | 返回最相关的 K 条结果 |
| `filters` | `object` | 否 | — | 元数据过滤 |
| `select` | `array` | 否 | — | 指定返回字段 |

!!! warning "索引前提"
    表必须已建立 BM25 倒排索引（插入数据时自动构建）。若表无文本索引，返回空结果。

---

## 三、带元数据过滤的全文检索

全文检索可以与 `filters` 组合，缩小搜索范围：

```json
{
  "operation": "query",
  "table": "articles",
  "query_text": "Rust 异步编程",
  "filters": {"category": "tech", "status": "published"},
  "top_k": 10,
  "select": ["title", "summary"]
}
```

---

## 四、自适应中文分词

PKS-DB 内置自适应中文分词器，无需外部依赖：

- **混合分词**：中文按字/词混合切分，英文按空格和标点切分
- **新词发现**：基于共现统计自动识别领域新词
- **Aho-Corasick 加速**：词典匹配使用 AC 自动机，复杂度 `O(n)`

```
输入："Rust 数据库性能优化"

分词结果：["Rust", "数据", "数据库", "性能", "优化"]

→ 每个词项查询倒排索引，累加 BM25 得分
```

!!! tip "分词调优"
    分词器支持自适应学习，高频共现词对会自动合并为复合词。详见 [自适应中文分词](../search/tokenizer.md)。

---

## 五、BM25 评分公式

$$
\text{BM25}(D, Q) = \sum_{i=1}^{n} \text{IDF}(q_i) \cdot \frac{f(q_i, D) \cdot (k_1 + 1)}{f(q_i, D) + k_1 \cdot (1 - b + b \cdot \frac{|D|}{\text{avgdl}})}
$$

| 符号 | 含义 |
|------|------|
| `IDF(q_i)` | 词项 `q_i` 的逆文档频率 |
| `f(q_i, D)` | 词项在文档 D 中的词频 |
| `\|D\|` | 文档长度（词数） |
| `avgdl` | 平均文档长度 |
| `k₁` | 词频饱和参数（默认 1.2） |
| `b` | 长度归一化参数（默认 0.75） |

---

## 六、性能基准

| 数据规模 | 平均延迟 |
|----------|----------|
| 10K 文档 | **303µs/query** |

> 数据来源：`docs/benchmark_results.md`

---

## 七、典型用例

### 文档搜索

```json
{
  "operation": "query",
  "table": "docs",
  "query_text": "安装部署指南",
  "top_k": 5,
  "select": ["title", "url"]
}
```

### 日志搜索

```json
{
  "operation": "query",
  "table": "logs",
  "query_text": "connection timeout",
  "filters": {"level": "error"},
  "top_k": 20
}
```

---

## 相关文档

- [向量检索](vector-search.md) — 使用 `vector` 参数的 HNSW 搜索
- [混合检索](hybrid-search.md) — `vector` + `query_text` 的 RRF 融合检索
- [查询数据（query）](select.md) — query 操作完整参数说明
- [BM25 检索引擎](../search/bm25.md) — BM25 算法与倒排索引实现
- [自适应中文分词](../search/tokenizer.md) — 分词器设计与新词发现
