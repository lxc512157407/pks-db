# 快速开始

## 安装

```bash
# 从源码构建
git clone https://gitee.com/lxc.com/pks-db.git
cd pks-db
cargo build --release
```

## 30 秒理解

PKS-DB 只做三件事：

1. **存储数据**（Bitcask KV + B-Tree 索引）
2. **检索数据**（BM25 + HNSW + RRF 混合）
3. **管理数据**（TTL + Saga + Pipeline + CRDT）

## 基本 CRUD

### 插入

```json
{"operation": "insert", "table": "users", "data": {"name": "张三", "age": 25}}
```

### 批量插入

```json
{"operation": "insert", "table": "users", "data": [{"name": "张三"}, {"name": "李四"}]}
```

### 查询

```json
{"operation": "select", "table": "users", "filters": {"name": "张三"}}
```

### 更新

```json
{"operation": "update", "table": "users", "filters": {"name": "张三"}, "data": {"age": 26}}
```

### 删除

```json
{"operation": "delete", "table": "users", "filters": {"name": "张三"}}
```

### Upsert（存在则更新，不存在则插入）

```json
{"operation": "upsert", "table": "users", "filters": {"name": "张三"}, "data": {"age": 26}}
```

## 全文检索

```json
{"operation": "text_search", "table": "articles", "query_text": "Rust 数据库", "top_k": 10}
```

## 向量检索

```json
{"operation": "vector_search", "table": "docs", "query_vector": [0.1, 0.2, 0.3], "top_k": 5}
```

## 混合检索（BM25 + HNSW + RRF）

```json
{"operation": "hybrid_search", "table": "docs", "query_text": "Rust", "query_vector": [0.1, 0.2, 0.3], "top_k": 10}
```

## AI Agent 记忆

```json
// 记住（短期，1小时过期）
{"operation": "remember", "table": "mem", "data": {"content": "用户喜欢Python"}, "ttl": 3600}

// 回忆
{"operation": "recall", "table": "mem", "query_text": "用户喜欢什么", "top_k": 5}
```

## 事务

```json
// 开始事务
{"operation": "begin"}

// 执行操作（在事务中）
{"operation": "insert", "table": "orders", "data": {"item": "book"}, "tx_id": 1}

// 提交
{"operation": "commit", "tx_id": 1}

// 回滚
{"operation": "rollback", "tx_id": 1}
```

## 带自动过期（TTL）

```json
{"operation": "insert", "table": "sessions", "data": {"user": "agent-1"}, "ttl": 1800}
```
