# 快速开始

## PKS-DB 是什么

一个为 AI Agent 设计的嵌入式数据库。通过 MCP 协议暴露全部能力，AI Agent 用 9 个 DSQP 操作就能完成从简单 KV 到混合检索的所有工作。

## 30 秒理解

PKS-DB 通过 DSQP v1.5 协议暴露 **9 个操作**，AI Agent 用这 9 个操作就能驱动 60+ 个底层引擎：

| 操作 | 什么时候用 | 示例 |
|:---|:---|:---|
| `query` | 查 / 搜 / 统计 | "查年龄大于 20 的用户" |
| `insert` | 添加 / 插入 | "创建一个新用户" |
| `update` | 修改 / 更新 | "把用户状态改为活跃" |
| `delete` | 删除 / 移除 | "删除过期日志" |
| `transact` | 事务 / 批量 | "转账：A 扣钱 + B 加钱" |
| `memory` | AI 记住信息 | "记住用户偏好是中文" |
| `watch` | 监听变化 | "订单状态变了通知我" |
| `graph` | 关系 / 图谱 | "查用户的朋友圈" |
| `actuate` | 控制设备 / 触发服务 | "开灯 / 发邮件 / 调 API" |

!!! info "AI Agent 怎么用"
    AI Agent（如 Claude）通过 MCP 连接 PKS-DB 后，会自动根据你的自然语言意图构造对应的 DSQP JSON。你不需要手写这些 JSON——但了解它们有助于调试和优化。

## 第 1 步：理解 query

`query` 是最常用的操作，覆盖所有"读取数据"场景——从简单查找到向量检索：

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "filters": {"age": {">": 20}, "city": "北京"},
  "page_size": 10
}
```

**字段说明**：

| 字段 | 作用 | 必填 |
|:---|:---|:---|
| `operation` | 固定 `"query"` | 是 |
| `table` | 查询的表名 | 是 |
| `select` | 返回哪些字段（最小暴露原则） | 否（默认全部） |
| `filters` | 过滤条件（数学运算符） | 否 |
| `order_by` | 排序 `[{"field": "age", "dir": "desc"}]` | 否 |
| `page` | 页码（从 1 开始） | 否 |
| `page_size` | 每页条数，默认 20 | 否 |
| `query_text` | 全文检索文本（触发 BM25） | 否 |
| `vector` | 查询向量（触发 HNSW） | 否 |
| `top_k` | 向量 / 全文搜索返回数 | 否 |

## 第 2 步：理解运算符

DSQP 用**数学符号**作为比较运算符，简单直观：

| 运算符 | 含义 | 示例 |
|:---|:---|:---|
| `=` | 等于（可省略） | `{"age": {"=": 25}}` 或 `{"age": 25}` |
| `!=` | 不等于 | `{"age": {"!=": 25}}` |
| `>` | 大于 | `{"age": {">": 20}}` |
| `>=` | 大于等于 | `{"age": {">=": 20}}` |
| `<` | 小于 | `{"age": {"<": 30}}` |
| `<=` | 小于等于 | `{"age": {"<=": 30}}` |
| `$in` | 在列表中 | `{"city": {"$in": ["北京", "上海"]}}` |
| `$contains` | 包含子串 | `{"name": {"$contains": "张"}}` |
| `$like` | 模糊匹配 | `{"name": {"$like": "张%"}}` |

**逻辑组合**：

```json
// AND（默认，多个条件并列）
{"filters": {"age": {">": 20}, "city": "北京"}}

// OR
{"filters": {"$or": [{"age": {">": 30}}, {"city": "北京"}]}}
```

## 第 3 步：理解点号路径

跨表查询不需要写 JOIN，用**点号**指定关联表字段：

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "orders.amount"],
  "filters": {"orders.status": "completed"}
}
```

- `name` → 主表（users）的字段
- `orders.amount` → 关联表（orders）的字段
- 数据库自动推断关联关系

!!! tip "零报错策略"
    如果多个表有同名字段，数据库**不报错**，全部返回并用点号区分。

## 第 4 步：写入数据

```json
// 插入（单条）
{"operation": "insert", "table": "users", "data": {"name": "张三", "age": 25}}

// 批量插入
{"operation": "insert", "table": "users", "data": [{"name": "张三"}, {"name": "李四"}]}

// upsert（存在则更新，不存在则插入）
{"operation": "insert", "table": "users", "data": {"id": 1, "name": "张三", "age": 26}, "mode": "upsert"}

// 带 TTL 自动过期（秒）
{"operation": "insert", "table": "sessions", "data": {"user": "agent-1"}, "ttl": 1800}
```

```json
// 更新
{"operation": "update", "table": "users", "data": {"status": "active"}, "filters": {"id": 1}}

// 删除
{"operation": "delete", "table": "users", "filters": {"id": 1}}
```

## 第 5 步：全文检索 + 向量检索

`query` 操作内置三种检索引擎，通过参数自动切换：

```json
// 全文检索（BM25 + 中文分词）
{"operation": "query", "table": "articles", "query_text": "Rust 数据库", "top_k": 10}

// 向量检索（HNSW）
{"operation": "query", "table": "docs", "vector": [0.1, 0.2, 0.3], "top_k": 5}

// 混合检索（BM25 + HNSW + RRF 自动融合）
{"operation": "query", "table": "docs", "query_text": "Rust", "vector": [0.1, 0.2, 0.3], "top_k": 10}
```

!!! info "智能路由"
    传了 `query_text` → BM25 全文检索
    传了 `vector` → HNSW 向量检索
    两个都传 → RRF 混合检索
    都没传 → 普通条件查询

## 第 6 步：AI 记忆

```json
// 记住（短期，1 小时过期）
{"operation": "memory", "action": "remember", "key": "language", "value": "中文", "scope": "session"}

// 回忆
{"operation": "memory", "action": "recall", "query_text": "语言偏好"}

// 遗忘
{"operation": "memory", "action": "forget", "key": "language"}
```

`scope` 控制记忆生命周期：

| scope | 含义 | 典型场景 |
|:---|:---|:---|
| `session` | 当前会话 | 对话上下文 |
| `agent` | Agent 级别 | Agent 配置 |
| `user` | 用户级别 | 用户长期偏好 |

## 第 7 步：事务

```json
// saga 模式：多步操作 + 自动补偿
{
  "operation": "transact",
  "mode": "saga",
  "steps": [
    {"name": "create_order", "operation": "insert", "table": "orders", "data": {"item": "book", "qty": 1}},
    {"name": "deduct_inventory", "operation": "update", "table": "inventory", "data": {"qty": -1}, "filters": {"item": "book"}}
  ],
  "compensations": {
    "deduct_inventory": {"name": "restore_inventory", "operation": "update", "table": "inventory", "data": {"qty": 1}, "filters": {"item": "book"}}
  }
}
```

## 智能错误响应

当 AI 构造的请求有误，PKS-DB 返回**修正建议**而非简单报错：

```json
// AI 发送：
{"operation": "query", "table": "users", "select": ["name", "amount"]}

// 数据库响应：
{
  "status": "error",
  "error": "字段 'amount' 不在表 'users' 中",
  "error_code": "FIELD_NOT_FOUND",
  "retryable": false,
  "suggestion": {
    "message": "'amount' 存在于关联表 'orders'，请使用点号指定：'orders.amount'",
    "corrected_query": {
      "operation": "query",
      "table": "users",
      "select": ["name", "orders.amount"]
    }
  }
}
```

AI 看到建议直接修正，不用自己猜。

## 下一步

| 你想了解… | 推荐阅读 |
|:---|:---|
| 9 个操作的完整参数 | [操作总览](operations/overview.md) |
| 运算符完整参考 | [过滤运算符](reference/operators.md) |
| 向量检索原理 | [HNSW 向量检索](search/hnsw.md) |
| 全文检索原理 | [BM25 全文检索](search/bm25.md) |
| 混合检索 RRF 算法 | [混合检索](search/hybrid.md) |
| AI Agent 记忆系统 | [Agent Memory](features/agent-memory.md) |
| Saga 事务编排 | [Saga 补偿事务](features/saga.md) |
| MCP 工具完整列表 | [MCP 工具参考](reference/mcp-tools.md) |
