# 语义搜索引擎案例

本案例演示如何使用 PKS-DB 构建一个文档语义搜索引擎，支持纯文本检索、纯向量检索以及混合检索（BM25 + HNSW + RRF 融合），并对比三种方式的检索质量。

在 DSQP v1.5 中，三种检索方式都使用 `query` 操作，通过不同的参数组合来区分检索模式。

!!! info "混合检索是什么"
    混合检索同时执行 BM25 全文匹配（关键词命中）和 HNSW 向量搜索（语义相似），再通过 **RRF（Reciprocal Rank Fusion）** 融合两路排名，兼顾精确匹配与语义泛化能力。

---

## 1. 架构总览

```
           用户查询："Rust 异步运行时原理"
                    │
         ┌──────────┴──────────┐
         ▼                     ▼
   BM25 全文检索           HNSW 向量搜索
   (关键词匹配)            (语义相似度)
   "Rust""异步"命中         向量近邻召回
         │                     │
         └──────────┬──────────┘
                    ▼
             RRF 融合排序
          score = Σ 1/(k + rank)
                    │
                    ▼
            返回 Top-K 文档
```

---

## 2. Schema 设计

文档表 `documents` 包含标题、内容和向量字段：

=== "Python"

    ```python
    from pksdb import PksDb

    db = PksDb()

    db.create_table({
        "table_name": "documents",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "title", "field_type": "string"},
            {"name": "content", "field_type": "string"},
            {"name": "embedding", "field_type": "vector", "dimension": 128},
            {"name": "category", "field_type": "string", "indexed": True},
            {"name": "views", "field_type": "i64"},
        ],
        "relations": {}
    })
    ```

=== "Rust"

    ```rust
    use pks_db::{PksDb, entity::{EntityDef, FieldDef, FieldType}};

    let db = PksDb::open_memory()?;

    db.create_table(EntityDef {
        table_name: "documents".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "title".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "content".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "embedding".into(), field_type: FieldType::Vector(128), ..Default::default() },
            FieldDef { name: "category".into(), field_type: FieldType::String, indexed: true, ..Default::default() },
            FieldDef { name: "views".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    })?;
    ```

!!! tip "字段设计说明"
    - `embedding`：存储文档的语义向量。`query` 操作传入 `vector` 参数时会自动使用此字段的 HNSW 索引。
    - `category` 标记 `indexed: true`，为高选择性字段构建 Roaring Bitmap 索引，加速分类过滤。
    - `content` 字段会被 BM25 倒排索引自动索引，支持全文检索。

---

## 3. 自动向量化配置（Auto-Embedding）

PKS-DB 支持在插入文档时自动生成向量，无需手动计算 embedding：

```python
# 配置自动嵌入：对 title + content 字段生成 128 维向量
db.execute({
    "operation": "auto_embed_config",
    "table": "documents",
    "data": {
        "enabled": True,
        "provider_type": "dummy",
        "dimension": 128,
        "target_fields": ["title", "content"]
    }
})
```

!!! info "Provider 类型"
    - `passthrough`：不自动生成向量，需要插入时手动提供。
    - `dummy`：使用 FNV-1a 哈希生成确定性向量，适合测试和原型。
    - `remote`：调用外部 Embedding API（如 OpenAI、本地模型），需配置 `remote_endpoint`。

---

## 4. 插入文档

### 4.1 手动提供向量

```python
documents = [
    {
        "id": 1,
        "title": "Rust 异步编程指南",
        "content": "本文介绍 Rust 中 async/await 的底层运行时机制，包括 tokio 调度器原理。",
        "embedding": [0.12, 0.45, 0.78],  # 简化示例，实际为 128 维
        "category": "编程",
        "views": 1500
    },
    {
        "id": 2,
        "title": "数据库索引优化",
        "content": "深入解析 B+ 树与 LSM 树的写入放大问题，以及 Zone Map 的剪枝策略。",
        "embedding": [0.33, 0.11, 0.67],
        "category": "数据库",
        "views": 2300
    },
    {
        "id": 3,
        "title": "Tokio 运行时源码分析",
        "content": "从 reactor 到 executor，剖析 Rust 异步生态核心库 tokio 的调度模型。",
        "embedding": [0.15, 0.42, 0.80],
        "category": "编程",
        "views": 980
    }
]

db.execute({
    "operation": "insert",
    "table": "documents",
    "data": documents
})
```

### 4.2 使用 Auto-Embedding 自动生成

配置好 Auto-Embedding 后，插入时无需提供 `embedding` 字段：

```python
db.execute({
    "operation": "insert",
    "table": "documents",
    "data": {
        "id": 4,
        "title": "向量数据库入门",
        "content": "HNSW 算法原理与工程实践，如何实现毫秒级语义搜索。",
        "category": "数据库",
        "views": 3100
    }
})
# PKS-DB 自动根据 title + content 生成 embedding
```

---

## 5. 三种检索方式对比

在 DSQP v1.5 中，三种检索方式统一使用 `query` 操作，通过参数组合区分：

### 5.1 纯文本检索（BM25）

仅传入 `query_text`，触发 BM25 全文检索：

```python
result = db.execute({
    "operation": "query",
    "table": "documents",
    "query_text": "Rust 异步运行时",
    "top_k": 5
})
```

### 5.2 纯向量检索（HNSW）

仅传入 `vector`，触发 HNSW 向量搜索：

```python
result = db.execute({
    "operation": "query",
    "table": "documents",
    "vector": [0.13, 0.44, 0.79],  # 查询向量
    "top_k": 5
})
```

### 5.3 混合检索（BM25 + HNSW + RRF）

同时传入 `query_text` 和 `vector`，触发混合检索并自动执行 RRF 融合：

```python
result = db.execute({
    "operation": "query",
    "table": "documents",
    "query_text": "Rust 异步运行时",
    "vector": [0.13, 0.44, 0.79],
    "top_k": 5,
    "rrf_k": 60
})
```

!!! tip "DSQP v1.5 统一 query 操作"
    在 DSQP v1.5 中，不再使用 `textsearch`、`vectorsearch`、`hybridsearch` 等独立操作。
    所有检索统一使用 `query` 操作，引擎根据传入的参数自动选择检索模式：
    
    | 参数组合 | 检索模式 |
    |:---|:---|
    | 仅 `query_text` | BM25 全文检索 |
    | 仅 `vector` | HNSW 向量搜索 |
    | `query_text` + `vector` | 混合检索（BM25 + HNSW + RRF） |

!!! tip "RRF 参数 rrf_k"
    `rrf_k` 是 RRF 融合公式的平滑常数，默认值 60。公式为 `score(d) = Σ 1/(k + rank_i(d))`。
    较小的 `rrf_k` 让头部排名权重更高，较大的值让排名差异更平滑。

---

## 6. 检索质量对比

针对查询 **"Rust 异步运行时原理"**，三种方式的检索结果对比：

| 排名 | 纯文本（BM25） | 纯向量（HNSW） | 混合（BM25+HNSW+RRF） |
|:---|:---|:---|:---|
| 1 | Rust 异步编程指南 ✅ | Tokio 运行时源码分析 ✅ | Rust 异步编程指南 ✅ |
| 2 | Tokio 运行时源码分析 ✅ | Rust 异步编程指南 ✅ | Tokio 运行时源码分析 ✅ |
| 3 | 数据库索引优化 ❌ | 向量数据库入门 ❌ | 向量数据库入门 ❌ |

**分析**：

| 检索方式 | 优势 | 劣势 |
|:---|:---|:---|
| 纯 BM25 | 精确关键词命中（"Rust""异步"） | 漏掉用词不同但语义相同的文档 |
| 纯 HNSW | 语义泛化（"运行时" ≈ "调度器"） | 可能偏离用户精确意图 |
| 混合检索 | 兼顾精确匹配与语义泛化 | 计算成本略高（两路检索） |

!!! info "为什么混合检索最优"
    - BM25 漏掉了"Tokio 运行时源码分析"（没有"异步"关键词，但语义高度相关）。
    - HNSW 漏掉了"Rust 异步编程指南"（向量距离可能略远，但关键词完全匹配）。
    - RRF 融合后，两篇相关文档都排在前两位。

---

## 7. 完整 Python 实现

```python
from pksdb import PksDb

class SemanticSearchEngine:
    """基于 PKS-DB 的文档语义搜索引擎"""

    def __init__(self, vector_dim: int = 128):
        self.db = PksDb()
        self.vector_dim = vector_dim
        self._init_schema()
        self._config_auto_embed()

    def _init_schema(self):
        self.db.create_table({
            "table_name": "documents",
            "fields": [
                {"name": "id", "field_type": "i64", "primary_key": True},
                {"name": "title", "field_type": "string"},
                {"name": "content", "field_type": "string"},
                {"name": "embedding", "field_type": "vector", "dimension": self.vector_dim},
                {"name": "category", "field_type": "string", "indexed": True},
                {"name": "views", "field_type": "i64"},
            ],
            "relations": {}
        })

    def _config_auto_embed(self):
        self.db.execute({
            "operation": "auto_embed_config",
            "table": "documents",
            "data": {
                "enabled": True,
                "provider_type": "dummy",
                "dimension": self.vector_dim,
                "target_fields": ["title", "content"]
            }
        })

    def add_document(self, doc_id: int, title: str, content: str, category: str = ""):
        self.db.execute({
            "operation": "insert",
            "table": "documents",
            "data": {
                "id": doc_id,
                "title": title,
                "content": content,
                "category": category,
                "views": 0
            }
        })

    def search(self, query: str, top_k: int = 5, mode: str = "hybrid"):
        """执行搜索

        Args:
            query: 搜索文本
            top_k: 返回数量
            mode: "text" / "vector" / "hybrid"
        """
        params = {"operation": "query", "table": "documents", "top_k": top_k}

        if mode == "text":
            # 仅 query_text → BM25 检索
            params["query_text"] = query
        elif mode == "vector":
            # 仅 vector → HNSW 向量搜索
            params["vector"] = self._text_to_vector(query)
        else:
            # query_text + vector → 混合检索（RRF 融合）
            params["query_text"] = query
            params["vector"] = self._text_to_vector(query)
            params["rrf_k"] = 60

        return self.db.execute(params)

    def _text_to_vector(self, text: str):
        """简化示例：将文本转为向量（实际应调用 Embedding 模型）"""
        return [float(len(text) % 100) / 100.0] * self.vector_dim

    def search_with_filter(self, query: str, category: str, top_k: int = 5):
        """带分类过滤的混合检索"""
        return self.db.execute({
            "operation": "query",
            "table": "documents",
            "query_text": query,
            "vector": self._text_to_vector(query),
            "filters": {"category": category},
            "top_k": top_k
        })


# --- 运行示例 ---
engine = SemanticSearchEngine(vector_dim=128)

engine.add_document(1, "Rust 异步编程指南", "async/await 底层运行时机制，tokio 调度器原理", "编程")
engine.add_document(2, "数据库索引优化", "B+ 树与 LSM 树写入放大，Zone Map 剪枝", "数据库")
engine.add_document(3, "Tokio 运行时源码分析", "reactor 到 executor，Rust 异步生态核心库", "编程")

print("=== 混合检索 ===")
for doc in engine.search("Rust 异步运行时", top_k=3).get("data", []):
    print(f"  {doc['title']}")

print("=== 带分类过滤 ===")
for doc in engine.search_with_filter("调度器", "编程", top_k=3).get("data", []):
    print(f"  [{doc['category']}] {doc['title']}")
```

---

## 8. 性能参考

基于 10,000 篇文档的检索延迟（PKS-DB v0.9.2）：

| 检索方式 | 延迟 | 吞吐 | 说明 |
|:---|:---|:---|:---|
| 纯 BM25（`query` + `query_text`） | ~303µs | ~3,300 QPS | 倒排索引 + 自适应中文分词 |
| 纯 HNSW（`query` + `vector`） | ~243µs | ~4,100 QPS | 近似最近邻图搜索 |
| 混合检索（`query` + `query_text` + `vector`） | ~500µs | ~2,000 QPS | 两路并行 + RRF 融合 |

!!! tip "性能与质量的权衡"
    混合检索延迟约为单路的 2 倍（需要执行两路检索），但检索质量（召回率 + 精确率）显著优于单一方式。
    对于实时性要求极高的场景，可先用 HNSW 快速召回，再对 Top-N 结果做 BM25 重排序。

---

## 下一步

- [AI Agent 记忆系统案例](ai-agent.md) — 记忆系统中的 recall 操作即混合检索
- [性能调优](../guides/performance.md) — HNSW 参数调优（M、ef_construction、ef_search）
- [Schema 定义](../guides/schema.md) — Vector 字段类型详解
