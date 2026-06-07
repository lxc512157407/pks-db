# DSQP 协议

**Data System Query Protocol** — AI Agent 的结构化查询语言

## 设计动机

DSQP 将查询定义从 SQL 字符串提升为 JSON 结构。好处：

1. **AI Agent 可直接构造** — 不需要 prompt 模板拼接 SQL
2. **协议层验证** — 内核在执行前验证操作合法性
3. **无注入风险** — 不存在 SQL 注入问题
4. **统一接口** — 19 种操作，一套请求/响应格式

## 请求格式

```json
{
  "operation": "select",
  "table": "users",
  "filters": {"age": {"$gt": 18}},
  "fields": ["name", "age"],
  "order_by": [{"field": "age", "direction": "desc"}],
  "pagination": {"limit": 10, "offset": 0},
  "ttl": null,
  "top_k": null,
  "query_text": null,
  "query_vector": null
}
```

## 响应格式

```json
{
  "status": "ok",
  "operation": "select",
  "table": "users",
  "data": [{"name": "张三", "age": 25}],
  "count": 1
}
```

## 19 种操作

### 查询操作

#### Select — 条件查询

```json
{"operation": "select", "table": "users", "filters": {"name": "张三"}}
```

支持的过滤操作符：`$eq`, `$ne`, `$gt`, `$gte`, `$lt`, `$lte`, `$in`, `$nin`, `$contains`, `$or`, `$and`, `$not`

#### Aggregate — 聚合统计

```json
{"operation": "aggregate", "table": "orders", "aggregation": {"function": "sum", "field": "amount"}}
```

支持函数：`count`, `sum`, `avg`, `min`, `max`, `group_by`

#### VectorSearch — 向量检索

```json
{"operation": "vector_search", "table": "docs", "query_vector": [0.1, 0.2, 0.3], "top_k": 5}
```

底层：HNSW 算法，O(log N) 检索复杂度。

#### TextSearch — 全文检索

```json
{"operation": "text_search", "table": "articles", "query_text": "Rust 数据库", "top_k": 10}
```

底层：BM25 评分 + 自适应中文分词。

#### HybridSearch — 混合检索

```json
{"operation": "hybrid_search", "table": "docs", "query_text": "Rust", "query_vector": [0.1, 0.2], "top_k": 10}
```

底层：BM25 + HNSW → RRF (Reciprocal Rank Fusion) 融合。

### 写入操作

#### Insert — 插入（支持批量）

```json
// 单条
{"operation": "insert", "table": "users", "data": {"name": "张三"}}

// 批量
{"operation": "insert", "table": "users", "data": [{"name": "张三"}, {"name": "李四"}]}
```

#### Upsert — 存在则更新，不存在则插入

```json
{"operation": "upsert", "table": "users", "filters": {"name": "张三"}, "data": {"age": 26}}
```

#### Update — 条件更新

```json
{"operation": "update", "table": "users", "filters": {"name": "张三"}, "data": {"age": 26}}
```

#### Delete — 条件删除

```json
{"operation": "delete", "table": "users", "filters": {"name": "张三"}}
```

### 事务操作

#### Begin / Commit / Rollback

```json
{"operation": "begin"}
// → {"tx_id": 1}

{"operation": "insert", "table": "orders", "data": {"item": "book"}, "tx_id": 1}

{"operation": "commit", "tx_id": 1}
// 或
{"operation": "rollback", "tx_id": 1}
```

#### BatchTransaction — 批量事务

```json
{
  "operation": "batch_transaction",
  "operations": [
    {"operation": "update", "table": "accounts", "filters": {"id": 1}, "data": {"balance": {"$sub": 100}}},
    {"operation": "insert", "table": "orders", "data": {"item": "book", "amount": 100}}
  ]
}
```

全部成功才提交，任一失败则全部回滚。

#### Saga — 跨表事务编排（逐步补偿）

```json
{
  "operation": "saga",
  "steps": [
    {"name": "deduct", "operation": "update", "table": "accounts", "filters": {"id": 1}, "data": {"balance": {"$sub": 100}}},
    {"name": "create_order", "operation": "insert", "table": "orders", "data": {"amount": 100}}
  ],
  "compensations": {
    "deduct": {"name": "refund", "operation": "update", "table": "accounts", "filters": {"id": 1}, "data": {"balance": {"$add": 100}}}
  }
}
```

失败时逆序执行 compensations。

### 工作流操作

#### Pipeline — 多步骤工作流

```json
{
  "operation": "pipeline",
  "pipeline_steps": [
    {"name": "get_user", "operation": "select", "table": "users", "filters": {"id": 1}},
    {"name": "check_vip", "operation": "select", "table": "vip", "when": "${get_user.result[0].level} == premium"},
    {"name": "create_order", "operation": "insert", "table": "orders", "data": {"item": "book"}, "retry": {"max_attempts": 3}}
  ],
  "error_policy": "fail_fast"
}
```

支持：条件路由（when）、变量引用（${step.result}）、重试（retry）、错误策略（fail_fast/continue）。

#### Call — 调用子操作

```json
{"operation": "call", "table": "users", "call_operation": "select", "filters": {"id": 1}}
```

### 实时操作

#### Observe — 注册观察者

```json
{"operation": "observe", "table": "messages"}
// → {"subscription_id": 42, "table": "messages"}
```

#### Subscribe — 增量拉取事件

```json
{"operation": "subscribe", "table": "messages", "since": 42, "pagination": {"limit": 50}}
```

#### Actuate — 执行动作

```json
{"operation": "actuate", "table": "devices", "data": {"action": "turn_on", "device_id": "light-1"}}
```

### 记忆操作

#### Remember — AI Agent 记忆存储

```json
// 短期记忆（TTL 过期）
{"operation": "remember", "table": "mem", "data": {"content": "用户喜欢Python"}, "ttl": 3600}

// 长期记忆（BM25 索引）
{"operation": "remember", "table": "mem", "data": {"content": "用户是工程师", "importance": 0.8}}
```

#### Recall — AI Agent 记忆检索

```json
{"operation": "recall", "table": "mem", "query_text": "用户喜欢什么", "top_k": 5}
```

按重要性排序返回结果。

## TTL 自动过期

任何写入操作都可带 `ttl` 参数（秒）：

```json
{"operation": "insert", "table": "sessions", "data": {"user": "agent-1"}, "ttl": 1800}
```

数据将在 1800 秒后自动过期，查询时自动跳过。
