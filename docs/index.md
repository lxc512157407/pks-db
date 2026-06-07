# PKS-DB

**AI 原生嵌入式数据库** — Rust 实现，DSQP 协议，19 种操作

## 这是什么

PKS-DB 是一个为 AI Agent 场景设计的嵌入式数据库引擎。它不需要独立部署，直接嵌入到应用程序中，提供从简单 KV 到混合检索的完整数据管理能力。

## 为什么叫"AI 原生"

传统数据库为人类设计查询接口（SQL）。PKS-DB 为 AI Agent 设计查询接口（DSQP）：

| 维度 | 传统数据库 | PKS-DB |
|:---|:---|:---|
| 查询语言 | SQL（字符串拼接） | DSQP（结构化 JSON） |
| 注入风险 | SQL 注入 | 无（协议层验证） |
| 向量检索 | 需要插件（pgvector） | 内置 HNSW |
| 全文检索 | 需要插件（pg_trgm） | 内置 BM25 |
| Agent 记忆 | 无 | 内置 Remember/Recall |
| 事务编排 | 应用层实现 | 内置 Saga/Pipeline |
| 加密 | 需要扩展 | 内置 SM4-GCM |

## 核心设计原则

### 1. DSQP 协议优先

所有操作通过 DSQP（Data System Query Protocol）JSON 执行。AI Agent 不需要拼 SQL，直接发 JSON。

### 2. 零部署

嵌入式设计，`PksDb::open_memory()` 即用。无需安装、无需配置、无需运维。

### 3. 混合检索

BM25 文本 + HNSW 向量 + RRF 融合。一个查询同时覆盖语义和关键词匹配。

### 4. 信创合规

SM4-GCM 国密加密，符合 GM/T 0009 标准。

## 快速一览

```rust
use pks_db::PksDb;

let db = PksDb::open_memory()?;

// 插入
db.execute(r#"{"operation": "insert", "table": "users", "data": {"name": "张三", "age": 25}}"#)?;

// 查询
let result = db.execute(r#"{"operation": "select", "table": "users", "filters": {"name": "张三"}}"#)?;

// 向量检索
let result = db.execute(r#"{"operation": "vector_search", "table": "docs", "query_vector": [0.1, 0.2, ...], "top_k": 5}"#)?;

// AI Agent 记忆
db.execute(r#"{"operation": "remember", "table": "agent_mem", "data": {"content": "用户喜欢Python"}, "ttl": 3600}"#)?;
let mem = db.execute(r#"{"operation": "recall", "table": "agent_mem", "query_text": "用户喜欢什么", "top_k": 5}"#)?;
```

## 技术指标

| 指标 | 数值 |
|:---|:---|
| DSQP 操作数 | 19 |
| 存储模块 | 15+ |
| 测试用例 | 865+ |
| 查询延迟（10K 数据） | ~442µs |
| 混合检索延迟（50K 数据） | ~2.4ms |
| 加密开销 | 28 bytes/record |
| 语言 | Rust |
