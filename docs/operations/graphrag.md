# GraphRAG — 图谱增强检索

> 从文本自动构建知识图谱，基于图谱结构增强搜索和问答。

---

## 概述

GraphRAG 将检索增强生成（RAG）从"向量匹配"升级为"图谱推理"。

```
传统 RAG：查询 → 向量 → Top-K 文档 → LLM 回答
GraphRAG：查询 → 向量 + 知识图谱 → 多跳推理 → LLM 回答
```

### 核心能力

| 能力 | 说明 |
|------|------|
| 实体抽取 | 从文本自动识别命名实体和关系 |
| 知识图谱构建 | 抽取的实体和关系存入 KG |
| 语义涟漪 | 从命中实体出发 BFS 扩散，捕捉间接关联 |
| RRF 融合 | 向量相似度 + 图谱关联度融合排序 |
| 图感知重排序 | 基于本体约束和图结构重新排序 |

---

## 插入文档（构建知识图谱）

对话：_"将这篇文档加入知识图谱"_

```json
{
  "operation": "query",
  "table": "knowledge_base",
  "action": "graph_rag_insert",
  "data": {
    "text": "PKS-DB 是一个 AI 原生嵌入式数据库，由 PointEnd 开发。它使用 Rust 编写，支持 DSQP 协议。",
    "doc_id": 1
  }
}
```

**流程**：

```
文本 → 实体抽取 → 三元组(AI原生数据库, 是, PKS-DB)
                → 三元组(PKS-DB, 开发者, PointEnd)
                → 三元组(PKS-DB, 使用语言, Rust)
                → 存入知识图谱 + 实体向量索引
```

**响应**：

```json
{"status": "success", "triples_extracted": 3}
```

---

## 搜索（图谱增强检索）

对话：_"PKS-DB 支持什么协议？"_

```json
{
  "operation": "query",
  "table": "knowledge_base",
  "action": "graph_rag_search",
  "query_text": "PKS-DB 支持什么协议？",
  "top_k": 5
}
```

**搜索管道**：

```
① 查询 "PKS-DB 支持什么协议？"
    ↓
② 实体抽取 → 实体: PKS-DB
    ↓
③ 语义涟漪（BFS 扩散）
   ┌─ PKS-DB ──(使用语言)──→ Rust
   │         ──(支持协议)──→ DSQP
   │         ──(开发者)───→ PointEnd
   └─ 涟漪评分：DSQP(距离1) > Rust(距离1) > PointEnd(距离1)
    ↓
④ 向量搜索 → 相似文档列表
    ↓
⑤ RRF 融合排序（向量分 × 0.6 + 图谱分 × 0.4）
    ↓
⑥ 图感知重排序 → 最终结果
```

**响应**：

```json
{
  "status": "success",
  "data": [
    {
      "doc_id": 1,
      "score": 0.92,
      "score_breakdown": {
        "rrf_score": 0.85,
        "graph_boost": 0.15,
        "ripple_boost": 0.10
      },
      "entities": ["PKS-DB", "DSQP", "Rust"],
      "communities": ["数据库技术"]
    }
  ]
}
```

---

## 社区发现

GraphRAG 内置社区发现（简化 Louvain 算法），自动将相关实体和文档聚类：

```json
{
  "operation": "query",
  "table": "knowledge_base",
  "action": "graph_rag_communities"
}
```

---

## 批量搜索

```json
{
  "operation": "query",
  "table": "knowledge_base",
  "action": "graph_rag_batch_search",
  "data": {
    "queries": [
      "PKS-DB 的事务机制",
      "DSQP 协议特点",
      "PKS-DB vs SQLite"
    ]
  }
}
```

---

## 配置参数

| 参数 | 默认值 | 说明 |
|------|--------|------|
| 实体抽取维度 | 128 | 实体向量的维度 |
| 涟漪扩散深度 | 2 | BFS 最大跳数 |
| RRF 融合 k | 60 | RRF 排序参数 |

---

## 性能特征

- 实体抽取：纯 Rust 实现，无外部依赖
- 图谱存储：内存 + 持久化（随 backup 备份）
- 适用规模：万级文档 + 十万级实体

---

## 当前状态

🟡 **Partial** — 核心搜索管道（涟漪 + 向量 + RRF + 重排序）已实现。GNN 增强和可微检索为可选模块。

---

## 论文基础

- From Local to Global: A Graph RAG Approach to Query-Focused Summarization (2024)
- GNN-RAG: Graph Neural Retrieval for Large Language Model Reasoning (2024)
- HippoRAG: Neurobiologically Inspired Long-Term Memory for LLMs (NeurIPS 2024)
