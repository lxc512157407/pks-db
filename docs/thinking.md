# Thinking in PKS-DB

> 从传统数据库切换到 PKS-DB，你需要改变的不是语法，而是**思考数据的方式**。

---

## 核心思维转变

### 传统数据库：你写指令，数据库执行

```
思维: "我要 SELECT name, age FROM users WHERE age > 20 ORDER BY age DESC LIMIT 10"
问题: 你需要知道语法、字段名、排序方向、分页参数
```

### PKS-DB + AI：你描述意图，AI 生成指令

```
思维: "查一下年龄大于 20 的用户，按年龄降序，取前 10 个"
AI 自动: {"operation": "query", "table": "users", "select": ["name", "age"],
          "filters": {"age": {">": 20}}, "order_by": [{"field": "age", "dir": "desc"}], "limit": 10}
```

你不需要知道 JSON 结构——AI 帮你翻译。但理解底层 DSQP 模型能让你更好地利用 AI。

---

## 心智模型一：声明意图，不要命令引擎

DSQP 是**声明式**协议。你描述"想要什么"，不描述"怎么拿"。

```
声明式（DSQP）:
  我想查年龄 > 20 的用户                    ← 你只需要这个

命令式（如果用传统 API）:
  1. 打开数据库连接
  2. 构造 B-Tree 扫描范围
  3. 遍历索引页
  4. 过滤匹配行
  5. 投影到输出列                            ← 你不需要关心这些
```

PKS-DB 的查询路由器自动选择最优引擎路径：BM25 走全文索引、HNSW 走向量索引、RRF 走混合融合——你不需要告诉它用哪个。

---

## 心智模型二：一切皆 JSON，但 JSON 不是目标

```
你不会直接写 JSON（AI 帮你写）。
你不需要看 JSON（AI 帮你读）。
JSON 是 AI 和数据库之间的"协议语言"，不是你和数据库之间的"用户界面"。
```

就像 HTTP 是浏览器和服务器之间的协议，你不需要手动构造 HTTP 请求——PKS-DB 的 JSON 同理。

### 理解这个区别很重要

| 你的视角 | AI 的视角 |
|---------|----------|
| "帮我建个表" | `{ "operation": "admin", "table": "...", "fields": [...] }` |
| "查一下用户 Alice" | `{ "operation": "query", "table": "users", "filters": {"name": "Alice"} }` |
| "记住这个偏好" | `{ "operation": "remember", "data": {...}, "ttl": 3600 }` |
| "搜相关文档" | `{ "operation": "hybrid_search", "query_text": "...", "query_vector": [...] }` |

---

## 心智模型三：表是实体图，不是孤立表格

PKS-DB 的 Entity Graph 自动管理表之间的关系。当你定义：

```json
{
  "table_name": "users",
  "fields": [...],
  "relations": {
    "orders": { "type": "one_to_many", "foreign_key": "user_id" },
    "addresses": { "type": "one_to_many", "foreign_key": "user_id" }
  }
}
```

你可以直接跨表查询，不需要手动 JOIN：

```
"查一下北京用户的所有已完成订单"

AI 自动生成:
{"operation": "query", "table": "users",
 "select": ["name", "orders.amount", "addresses.city"],
 "filters": {"orders.status": "completed", "addresses.city": "北京"}}
```

Entity Graph 自动推断 `users → orders` 和 `users → addresses` 的 JOIN 路径。你不需要写 `INNER JOIN orders ON users.id = orders.user_id`。

---

## 心智模型四：AI 操作是一等公民

传统数据库只有 CRUD。PKS-DB 增加了 AI 原生的操作类型：

### Observe（观察）

不是轮询查询——是订阅变更事件。

```
思维: "当有新用户注册时通知我"
DSQP:  {"operation": "watch", "table": "users", "events": ["insert"]}
```

### Remember / Recall（记忆）

不是建表 + 建索引 + 写过期——是 Agent 原生记忆。

```
思维: "记住用户喜欢 Python，一天后遗忘"
DSQP:  {"operation": "remember", "data": {"content": "用户喜欢 Python"}, "ttl": 86400}
```

记忆自动建立双索引（关键词 + 语义），Recall 时用重要性衰减排序。

### Actuate（执行）

不是手动写事务步骤——是声明意图 + 自动编排。

```
思维: "转账 100 元，确保原子性"
DSQP:  {"operation": "transact", "mode": "saga", "steps": [
  {"operation": "update", "table": "accounts", "filters": {"id": "A"}, "atomic_data": {"balance": {"$sub": 100}}},
  {"operation": "update", "table": "accounts", "filters": {"id": "B"}, "atomic_data": {"balance": {"$add": 100}}}
]}
```

如果第二步失败，第一步自动补偿回滚。

---

## 心智模型五：安全问题在设计层解决，不在应用层

### SQL 的经典攻击面

```sql
-- 用户输入: ' OR '1'='1
SELECT * FROM users WHERE name = '' OR '1'='1'
-- 结果: 返回所有用户
```

PKS-DB 不存在这个问题——DSQP 是结构化 JSON，根本没有"字符串拼接"：

```json
{"filters": {"name": "' OR '1'='1"}}
// 结果: 精确匹配 name = "' OR '1'='1"，零记录
```

加密同理：`PKSDB_SM4_KEY` 环境变量设置后，所有数据自动 SM4-GCM 加密。不需要在应用层写加密逻辑。

---

## 心智模型六：缓存是引擎的一部分，不是外加层

传统栈：

```
应用 → Redis 缓存 → 缓存未命中 → SQLite/PostgreSQL
```

PKS-DB 栈：

```
应用 → PKS-DB（moka TinyLFU 内置缓存 → Bitcask 存储）
```

TinyLFU 缓存自动管理热点数据，无需手动设置 Redis。对应用层完全透明。

---

## 思维速查表

| 传统思维 | PKS-DB 思维 |
|---------|------------|
| 我要写 SQL | 我描述意图，AI 写 JSON |
| 我要建索引 | 向量/全文索引自动建立 |
| 我要防注入 | 协议层天然防注入 |
| 我要搭缓存 | TinyLFU 内置，透明 |
| 我要拼 RAG 工具链 | 一个请求完成混合检索 |
| 我要写 Agent 记忆逻辑 | remember/recall 开箱即用 |
| 我要配加密 | 一个环境变量 |
| 我要 JOIN 多张表 | Entity Graph 自动推断 |
| 我要部署数据库服务 | `open()` 即用 |

---

## 下一步

- 理解协议细节 → [DSQP 协议规范](dsqp.md)
- 对比选择 → [Why PKS-DB](why.md)
- 动手实践 → [渐进式教程](tutorial/index.md)
