# DSQP v1.5 请求格式

> DSQP 协议 v1.5 · 参考文档
> 源码定义：`src/protocol/request.rs`

PKS-DB 通过 MCP（Model Context Protocol）暴露 5 个工具。本文档描述统一操作入口 `dsqp_execute` 接收的 DSQP v1.5 请求结构——仅有 **9 个高层操作**，它们会路由到 60+ 内部引擎。按操作类型分组说明全部字段。

---

## 目录

- [一、MCP 工具总览](#一mcp-工具总览)
- [二、9 个高层操作](#二9-个高层操作)
- [三、基础字段](#三基础字段)
- [四、query 操作参数](#四query-操作参数)
- [五、insert 操作参数](#五insert-操作参数)
- [六、update / delete 操作参数](#六update--delete-操作参数)
- [七、transact 操作参数](#七transact-操作参数)
- [八、memory 操作参数](#八memory-操作参数)
- [九、watch 操作参数](#九watch-操作参数)
- [十、graph 操作参数](#十graph-操作参数)
- [十一、actuate 操作参数](#十一actuate-操作参数)
- [十二、公共协议字段](#十二公共协议字段)
- [十三、完整请求示例](#十三完整请求示例)

---

## 一、MCP 工具总览

PKS-DB 通过 MCP 暴露以下 5 个工具：

| MCP 工具 | 用途 | 说明 |
|---------|------|------|
| `dsqp_execute` | 统一操作入口 | 接收 DSQP v1.5 请求，路由到 9 个高层操作之一 |
| `create_table` | 建表 | 创建表 schema |
| `list_tables` | 列表 | 列出所有表 |
| `get_stats` | 统计 | 数据库统计信息 |
| `admin` | 管理 | 备份/恢复 |

所有数据操作都通过 `dsqp_execute` 提交。请求体为一个 JSON 对象，核心字段为 `operation`，取值为以下 9 个高层操作之一。

---

## 二、9 个高层操作

| 操作 | 用途 | 覆盖的内部能力 |
|------|------|--------------|
| `query` | 查 / 搜 / 统计 | select、aggregate、vectorsearch、textsearch、hybridsearch |
| `insert` | 添加 / 插入 | insert、upsert |
| `update` | 修改 / 更新 | 条件更新、原子操作 |
| `delete` | 删除 / 移除 | 条件删除 |
| `transact` | 事务 | begin、commit、rollback、saga、pipeline、backup、restore |
| `memory` | AI 记忆 | remember、recall、forget |
| `watch` | 实时订阅 | observe、subscribe |
| `graph` | 图 / 知识图谱 | graph_*、kg_* |
| `actuate` | 控制设备 / 触发服务 | 设备控制、通知、HTTP 调用 |

> 详见 [操作清单](operations.md) 中的 v1.5 → 内部映射表。

---

## 三、基础字段

所有操作通用的核心字段：

| 字段 | 类型 | 必填 | 默认值 | 说明 | 适用操作 |
|------|------|------|--------|------|---------|
| `operation` | String | 是 | — | 高层操作名，取值为上述 9 个之一 | 全部 |
| `table` | String | 是 | `""` | 目标表名（主表） | 全部 |
| `select` | Array&lt;String&gt; | 否 | `[]` | 字段投影数组。支持点号跨表路径如 `"orders.amount"` | query |
| `filters` | Object | 否 | `{}` | 过滤条件。key=字段名（支持点号路径），value=条件值或运算符对象。详见 [过滤运算符](operators.md) | query、update、delete |
| `data` | Value | 否 | `{}` | 操作数据。对象=单条，数组=批量 | insert、update、actuate |

### MCP 调用示例

```json
{
  "tool": "dsqp_execute",
  "arguments": {
    "operation": "query",
    "table": "users",
    "select": ["name", "age"],
    "filters": {"age": {">": 25}}
  }
}
```

> 以下示例均省略外层 `tool`/`arguments`，只展示 DSQP v1.5 请求体。

---

## 四、query 操作参数

`query` 覆盖查询、搜索、聚合三类语义。根据是否携带 `query_text`/`vector`/`aggregate` 自动路由到对应内部引擎。

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `select` | Array&lt;String&gt; | 否 | 全部字段 | 字段投影。支持点号路径 `"orders.amount"` |
| `filters` | Object | 否 | `{}` | 过滤条件，运算符用数学符号（`>`、`>=`、`<`、`<=`、`=`、`!=`） |
| `query_text` | String | 否 | `null` | 全文搜索文本，触发 textsearch 引擎 |
| `vector` | Array&lt;f32&gt; | 否 | `null` | 查询向量，触发 vectorsearch 引擎 |
| `top_k` | Number | 否 | `null` | 搜索返回 Top-K 结果数 |
| `score_threshold` | Number | 否 | `null` | 相似度/相关性阈值 |
| `order_by` | Array&lt;Object&gt; | 否 | `[]` | 排序规则。元素含 `field`（String）和 `dir`（`"asc"`/`"desc"`） |
| `page` | Number | 否 | `1` | 页码，从 1 开始 |
| `page_size` | Number | 否 | `20` | 每页记录数 |
| `distinct` | Boolean | 否 | `false` | 是否去重 |
| `aggregate` | Object | 否 | `null` | 聚合规格，含 `type`、`field` |
| `group_by` | Array&lt;String&gt; | 否 | `[]` | 分组字段 |
| `having` | Object | 否 | `{}` | 聚合后过滤（使用数学符号运算符） |
| `dry_run` | Boolean | 否 | `false` | 预校验模式，只验证不执行 |
| `explain` | Boolean | 否 | `false` | 返回执行计划，不执行 |

### 4.1 普通查询

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "filters": {"age": {">=": 18}, "city": {"$in": ["北京", "上海"]}},
  "order_by": [{"field": "age", "dir": "desc"}],
  "page": 1,
  "page_size": 20
}
```

### 4.2 全文搜索

```json
{
  "operation": "query",
  "table": "docs",
  "query_text": "Rust 数据库引擎",
  "top_k": 10,
  "select": ["title", "content"]
}
```

### 4.3 向量搜索

```json
{
  "operation": "query",
  "table": "docs",
  "vector": [0.12, 0.45, 0.78, 0.33],
  "top_k": 10,
  "score_threshold": 0.85,
  "select": ["title", "content"]
}
```

### 4.4 混合搜索（同时携带 query_text 和 vector）

```json
{
  "operation": "query",
  "table": "docs",
  "query_text": "Rust 数据库引擎",
  "vector": [0.12, 0.45, 0.78, 0.33],
  "top_k": 10,
  "score_threshold": 0.8
}
```

### 4.5 聚合统计

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"},
  "group_by": ["city"],
  "having": {"sum_amount": {">=": 10000}},
  "filters": {"status": "completed"}
}
```

`aggregate.type` 可选值：`count`、`sum`、`avg`、`min`、`max`。

### 4.6 分页查询

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "page": 2,
  "page_size": 10,
  "order_by": [{"field": "age", "dir": "desc"}]
}
```

---

## 五、insert 操作参数

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `data` | Object / Array | 是 | — | 插入数据。对象=单条，数组=批量 |
| `sensitive` | Array&lt;String&gt; | 否 | `[]` | 需 SM4 加密的字段名列表 |
| `ttl` | Number | 否 | `null` | 数据存活时间（秒），到期自动删除 |
| `idempotency_key` | String | 否 | `null` | 幂等键（24 小时有效） |

### 单条插入

```json
{
  "operation": "insert",
  "table": "users",
  "data": {"name": "张三", "age": 25}
}
```

### 批量插入（含加密 + TTL + 幂等）

```json
{
  "operation": "insert",
  "table": "users",
  "data": [
    {"name": "张三", "phone": "13800138000", "age": 25},
    {"name": "李四", "phone": "13900139000", "age": 30}
  ],
  "sensitive": ["phone"],
  "ttl": 86400,
  "idempotency_key": "batch_users_20260614"
}
```

### upsert 语义

在 `data` 中包含主键时，insert 自动具备 upsert 语义（存在则更新）：

```json
{
  "operation": "insert",
  "table": "users",
  "data": {"id": 1, "name": "张三", "age": 26}
}
```

---

## 六、update / delete 操作参数

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `filters` | Object | 是 | `{}` | 过滤条件（数学符号运算符），定位目标记录 |
| `data` | Object | 否 | `{}` | 更新数据（仅 update） |

### 条件更新

```json
{
  "operation": "update",
  "table": "users",
  "filters": {"id": 1},
  "data": {"age": 26, "status": "active"}
}
```

### 批量更新

```json
{
  "operation": "update",
  "table": "users",
  "filters": {"age": {"<": 18}},
  "data": {"status": "minor"}
}
```

### 条件删除

```json
{
  "operation": "delete",
  "table": "users",
  "filters": {"status": "banned"}
}
```

---

## 七、transact 操作参数

`transact` 统一管理事务生命周期与编排（saga、pipeline、backup、restore）。

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `data` | Object | 否 | `{}` | 事务指令。`data.action` 指定子操作 |
| `steps` | Array&lt;Object&gt; | 否 | `[]` | Saga/Pipeline 步骤列表 |
| `compensations` | Object | 否 | `{}` | Saga 补偿操作映射 |
| `error_policy` | String | 否 | `"fail_fast"` | 错误策略：`fail_fast`/`continue`/`retry` |
| `confirm` | String | 否 | `null` | 敏感操作确认令牌 |
| `backup_path` | String | 否 | `null` | 备份/恢复文件路径 |

### 开始/提交/回滚事务

```json
{"operation": "transact", "table": "tx", "data": {"action": "begin"}}
{"operation": "transact", "table": "tx", "data": {"action": "commit"}}
{"operation": "transact", "table": "tx", "data": {"action": "rollback"}}
```

### Saga 补偿事务

```json
{
  "operation": "transact",
  "table": "accounts",
  "data": {"action": "saga"},
  "steps": [
    {"name": "扣款", "operation": "update", "table": "accounts", "filters": {"id": 1}, "data": {"balance": {"$sub": 100}}},
    {"name": "下单", "operation": "insert", "table": "orders", "data": {"item": "书", "amount": 100}}
  ],
  "compensations": {
    "扣款": {"name": "退款", "operation": "update", "table": "accounts", "filters": {"id": 1}, "data": {"balance": {"$add": 100}}}
  },
  "error_policy": "fail_fast"
}
```

### 备份 / 恢复

```json
{
  "operation": "transact",
  "table": "db",
  "data": {"action": "backup"},
  "backup_path": "/data/backup/db.bak",
  "confirm": "token-xxx"
}
```

---

## 八、memory 操作参数

`memory` 覆盖 AI 记忆的存入、回忆、遗忘。

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `data` | Object | 否 | `{}` | 记忆内容（remember 用） |
| `query_text` | String | 否 | `null` | 回忆查询文本（recall 用） |
| `filters` | Object | 否 | `{}` | 过滤条件（forget 用） |
| `top_k` | Number | 否 | `null` | 回忆返回数 |
| `scope` | String | 否 | `"session"` | 作用域：`session`/`agent`/`user` |
| `ttl` | Number | 否 | `null` | 存活时间（秒） |

### 存入记忆

```json
{
  "operation": "memory",
  "table": "memory",
  "data": {"action": "remember", "content": "用户偏好中文回复", "importance": 0.9},
  "scope": "user",
  "ttl": 86400
}
```

### 回忆记忆

```json
{
  "operation": "memory",
  "table": "memory",
  "data": {"action": "recall"},
  "query_text": "用户的技术偏好",
  "top_k": 5,
  "scope": "user"
}
```

### 遗忘记忆

```json
{
  "operation": "memory",
  "table": "memory",
  "data": {"action": "forget"},
  "filters": {"content": {"$contains": "临时"}},
  "scope": "session"
}
```

---

## 九、watch 操作参数

`watch` 覆盖实时订阅与变更通知。

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `data` | Object | 否 | `{}` | 订阅指令。`data.action` 指定 `observe`/`subscribe` |
| `since` | Number | 否 | `null` | 增量事件起始 ID |

### 订阅变更

```json
{
  "operation": "watch",
  "table": "orders",
  "data": {"action": "subscribe"},
  "since": 100
}
```

### 注册观察者

```json
{
  "operation": "watch",
  "table": "orders",
  "data": {"action": "observe"},
  "since": 0
}
```

---

## 十、graph 操作参数

`graph` 统一图操作与知识图谱推理。

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `data` | Object | 否 | `{}` | 图操作指令。`data.action` 指定子操作 |
| `src` | String | 否 | `null` | 源节点 |
| `dst` | String | 否 | `null` | 目标节点 |
| `node` | String | 否 | `null` | 查询节点 |
| `weight` | Number | 否 | `null` | 边权重 |
| `subject` | String | 否 | `null` | KG 三元组主语 |
| `predicate` | String | 否 | `null` | KG 谓词 |
| `object` | String | 否 | `null` | KG 宾语 |
| `predicates` | String | 否 | `null` | 谓词链（逗号分隔） |
| `max_depth` | Number | 否 | `null` | 推理最大深度 |
| `top_k` | Number | 否 | `null` | Top-K 节点数 |

### 添加图边

```json
{
  "operation": "graph",
  "table": "graph",
  "data": {"action": "add_edge"},
  "src": "张三",
  "dst": "李四",
  "weight": 1
}
```

### 查询节点度数

```json
{
  "operation": "graph",
  "table": "graph",
  "data": {"action": "query_degree"},
  "node": "张三"
}
```

### 添加 KG 三元组

```json
{
  "operation": "graph",
  "table": "kg",
  "data": {"action": "add_triple"},
  "subject": "Rust",
  "predicate": "是",
  "object": "编程语言"
}
```

### KG 路径推理

```json
{
  "operation": "graph",
  "table": "kg",
  "data": {"action": "path_query"},
  "subject": "张三",
  "predicates": "是上级,管理",
  "max_depth": 5
}
```

---

## 十一、actuate 操作参数

`actuate` 用于控制设备或触发外部服务。

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `data` | Object | 是 | `{}` | 动作指令。含 `target`、`action`、`params` |
| `confirm` | String | 否 | `null` | 敏感操作确认令牌 |

### 设备控制

```json
{
  "operation": "actuate",
  "table": "actions",
  "data": {
    "target": "device",
    "action": "turn_on",
    "params": {"device_id": "light-1"}
  }
}
```

### 发送通知

```json
{
  "operation": "actuate",
  "table": "actions",
  "data": {
    "target": "notification",
    "action": "send",
    "params": {"to": "user@example.com", "type": "email", "subject": "订单确认"}
  }
}
```

---

## 十二、公共协议字段

以下字段适用于所有操作：

| 字段 | 类型 | 必填 | 默认值 | 说明 |
|------|------|------|--------|------|
| `dry_run` | Boolean | 否 | `false` | 预校验模式，只验证请求格式合法性，不执行 |
| `explain` | Boolean | 否 | `false` | 返回执行计划（引擎选择、索引、估算行数），不执行 |
| `trace_id` | String | 否 | 自动生成 UUID | 链路追踪 ID |
| `idempotency_key` | String | 否 | `null` | 幂等键，相同 key 重复请求返回首次结果（24 小时有效） |

### dry_run 预校验

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "orders.amount"],
  "dry_run": true
}
```

### explain 执行计划

```json
{
  "operation": "query",
  "table": "users",
  "filters": {"age": {">": 20}},
  "explain": true
}
```

### 幂等写入

```json
{
  "operation": "insert",
  "table": "orders",
  "data": {"user_id": 1, "amount": 99.9},
  "idempotency_key": "order_20260614_user1_999",
  "trace_id": "trace-abc-123"
}
```

---

## 十三、完整请求示例

### 复杂查询（多表 + 过滤 + 排序 + 分页）

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age", "orders.order_id", "orders.amount"],
  "filters": {
    "age": {">": 20},
    "orders.status": "completed"
  },
  "order_by": [{"field": "age", "dir": "desc"}],
  "page": 1,
  "page_size": 20,
  "distinct": false,
  "trace_id": "trace-query-042"
}
```

### 向量搜索（带阈值 + 字段投影）

```json
{
  "operation": "query",
  "table": "articles",
  "vector": [0.12, 0.45, 0.78, 0.33, 0.91],
  "top_k": 5,
  "score_threshold": 0.8,
  "select": ["title", "content"],
  "trace_id": "trace-vec-009"
}
```

### 标准响应格式

所有操作返回统一的响应结构，详见 [响应格式](response.md)。

---

> **相关文档**
> - [响应格式](response.md) — DSQP v1.5 响应结构说明
> - [过滤运算符](operators.md) — filters 支持的全部运算符（数学符号）
> - [错误码](error-codes.md) — 标准错误码与重试策略
> - [DSQP 操作清单](operations.md) — 9 个操作与内部引擎映射
