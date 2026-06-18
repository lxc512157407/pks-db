# DSQP v1.5 操作清单（Operations）

> DSQP 协议 v1.5 · 参考文档
> 源码定义：`src/protocol/operation.rs` → `DsqpOperation`

本文档是 DSQP v1.5 的 **9 个高层操作**的权威参考。v1.5 将原本 60+ 个细粒度操作收敛为 9 个高层操作，通过 MCP `dsqp_execute` 工具统一入口提交，内部自动路由到对应引擎。

> **PR1 更新**：`DsqpOperation` 现已实现 `FromStr` trait，字符串解析和 `Display` 输出统一在 `operation.rs` 单一文件维护。`saga_ops::parse_operation` 委托 `DsqpOperation::from_str`，新增操作无需修改两处。

---

## 目录

- [一、v1.5 → 内部映射总览](#一v15--内部映射总览)
- [二、query — 查 / 搜 / 统计](#二query--查--搜--统计)
- [三、insert — 添加 / 插入](#三insert--添加--插入)
- [四、update — 修改 / 更新](#四update--修改--更新)
- [五、delete — 删除 / 移除](#五delete--删除--移除)
- [六、transact — 事务](#六transact--事务)
- [七、memory — AI 记忆](#七memory--ai-记忆)
- [八、watch — 实时订阅](#八watch--实时订阅)
- [九、graph — 图 / 知识图谱](#九graph--图--知识图谱)
- [十、actuate — 控制设备 / 触发服务](#十actuate--控制设备--触发服务)
- [十一、完整操作速查表](#十一完整操作速查表)

---

## 一、v1.5 → 内部映射总览

| v1.5 高层操作 | 用途 | 路由的内部引擎 / 子操作 |
|--------------|------|----------------------|
| `query` | 查 / 搜 / 统计 | select、aggregate（count/sum/avg/min/max）、vectorsearch（HNSW/DiskANN）、textsearch（BM25）、hybridsearch（RRF）、columnar_scan、columnar_aggregate、columnar_filter、dedup_check、dedup_find |
| `insert` | 添加 / 插入 | insert、upsert、columnar_insert、graph_rag_insert、auto_embed |
| `update` | 修改 / 更新 | 条件更新、原子操作（$set/$add/$sub/$mul/$div/$inc/$dec） |
| `delete` | 删除 / 移除 | 条件删除 |
| `transact` | 事务 | begin、commit、rollback、saga、pipeline、call、backup、restore |
| `memory` | AI 记忆 | remember、recall、forget |
| `watch` | 实时订阅 | observe、subscribe |
| `graph` | 图 / 知识图谱 | graph_add_edge、graph_query_edge、graph_query_degree、graph_top_nodes、kg_add_triple、kg_query、kg_path_query、kg_transitive_closure、kg_forward_reason、kg_stats、graph_rag_search、graph_rag_communities |
| `actuate` | 控制设备 / 触发服务 | 设备控制、通知发送、HTTP 调用 |

> **设计理念**：AI 只需记忆 9 个操作名，由数据库自动判断子操作并路由到最优引擎。

---

## 二、query — 查 / 搜 / 统计

`query` 是最丰富的操作，覆盖所有读取场景。根据请求中携带的参数自动路由：

| 触发条件 | 路由引擎 | 说明 |
|---------|---------|------|
| 仅 `filters` / `select` | select（Bitcask 行存） | 普通点查 / 范围查 |
| 携带 `query_text` | textsearch（BM25 倒排索引） | 全文检索 |
| 携带 `vector` | vectorsearch（HNSW） | 向量相似度搜索 |
| 同时携带 `query_text` + `vector` | hybridsearch（RRF 融合） | 混合搜索 |
| 携带 `aggregate` | aggregate 引擎 | 聚合统计 |
| 大数据集列存查询 | columnar_scan / columnar_aggregate | OLAP 分析 |

### 全部参数

| 参数 | 类型 | 说明 |
|------|------|------|
| `select` | Array&lt;String&gt; | 字段投影，支持点号路径 |
| `filters` | Object | 过滤条件（数学符号运算符） |
| `query_text` | String | 全文搜索文本 |
| `vector` | Array&lt;f32&gt; | 查询向量 |
| `top_k` | Number | Top-K 结果数 |
| `score_threshold` | Number | 相似度阈值 |
| `order_by` | Array&lt;Object&gt; | 排序（`field` + `dir`） |
| `page` | Number | 页码（从 1 开始） |
| `page_size` | Number | 每页大小 |
| `distinct` | Boolean | 是否去重 |
| `aggregate` | Object | 聚合规格（`type` + `field`） |
| `group_by` | Array&lt;String&gt; | 分组字段 |
| `having` | Object | 聚合后过滤 |
| `dry_run` | Boolean | 预校验 |
| `explain` | Boolean | 执行计划 |

### 示例

**普通查询**：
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

**全文搜索**：
```json
{
  "operation": "query",
  "table": "docs",
  "query_text": "Rust 数据库引擎",
  "top_k": 10
}
```

**向量搜索**：
```json
{
  "operation": "query",
  "table": "docs",
  "vector": [0.1, 0.2, 0.3],
  "top_k": 10,
  "score_threshold": 0.85
}
```

**混合搜索**：
```json
{
  "operation": "query",
  "table": "docs",
  "query_text": "Rust 数据库",
  "vector": [0.1, 0.2, 0.3],
  "top_k": 10
}
```

**聚合统计**：
```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"},
  "group_by": ["city", "status"],
  "having": {"sum_amount": {">=": 10000}},
  "filters": {"status": "completed"}
}
```

`aggregate.type` 可选值：`count`、`sum`、`avg`、`min`、`max`。

---

## 三、insert — 添加 / 插入

`insert` 覆盖数据写入，含单条、批量、upsert 语义。

| 参数 | 类型 | 说明 |
|------|------|------|
| `data` | Object / Array | 插入数据。对象=单条，数组=批量 |
| `sensitive` | Array&lt;String&gt; | SM4 加密字段列表 |
| `ttl` | Number | 存活时间（秒） |
| `idempotency_key` | String | 幂等键 |

### 示例

**单条插入**：
```json
{
  "operation": "insert",
  "table": "users",
  "data": {"name": "张三", "age": 25}
}
```

**批量插入 + 加密 + TTL**：
```json
{
  "operation": "insert",
  "table": "users",
  "data": [
    {"name": "张三", "phone": "13800138000"},
    {"name": "李四", "phone": "13900139000"}
  ],
  "sensitive": ["phone"],
  "ttl": 86400
}
```

**upsert（data 含主键时自动生效）**：
```json
{
  "operation": "insert",
  "table": "users",
  "data": {"id": 1, "name": "张三", "age": 26}
}
```

---

## 四、update — 修改 / 更新

`update` 根据过滤条件更新已有数据，支持原子操作。

| 参数 | 类型 | 说明 |
|------|------|------|
| `filters` | Object | 过滤条件（数学符号运算符） |
| `data` | Object | 更新数据，支持原子操作符 |

### 原子操作符

| 操作符 | 说明 |
|--------|------|
| `$set` | 设置字段值 |
| `$unset` | 删除字段 |
| `$add` | 加法 |
| `$sub` | 减法 |
| `$mul` | 乘法 |
| `$div` | 除法 |
| `$inc` | 自增 1 |
| `$dec` | 自减 1 |

### 示例

**条件更新**：
```json
{
  "operation": "update",
  "table": "users",
  "filters": {"id": 1},
  "data": {"age": 26, "status": "active"}
}
```

**原子操作（余额扣减）**：
```json
{
  "operation": "update",
  "table": "accounts",
  "filters": {"id": 1},
  "data": {"balance": {"$sub": 100}, "updated_at": {"$set": "2026-06-14T10:00:00Z"}}
}
```

**批量更新**：
```json
{
  "operation": "update",
  "table": "users",
  "filters": {"age": {"<": 18}},
  "data": {"status": "minor"}
}
```

---

## 五、delete — 删除 / 移除

`delete` 根据过滤条件删除数据。

| 参数 | 类型 | 说明 |
|------|------|------|
| `filters` | Object | 过滤条件（数学符号运算符） |

### 示例

```json
{
  "operation": "delete",
  "table": "users",
  "filters": {"status": "banned"}
}
```

```json
{
  "operation": "delete",
  "table": "logs",
  "filters": {"created_at": {"<": "2025-01-01"}}
}
```

---

## 六、transact — 事务

`transact` 统一管理事务生命周期与编排。通过 `data.action` 指定子操作。

### 子操作（data.action）

| action | 说明 | 关键参数 |
|--------|------|---------|
| `begin` | 开始交互式事务 | — |
| `commit` | 提交事务 | — |
| `rollback` | 回滚事务 | — |
| `saga` | Saga 补偿事务 | `steps`、`compensations`、`error_policy` |
| `pipeline` | Pipeline 条件编排 | `steps`、`error_policy` |
| `backup` | 备份数据库 | `backup_path`、`confirm` |
| `restore` | 恢复数据库 | `backup_path`、`confirm` |

### 示例

**交互式事务**：
```json
{"operation": "transact", "table": "tx", "data": {"action": "begin"}}
// 响应返回 transaction_id

// 在事务中执行操作（携带 transaction_id）
{"operation": "update", "table": "accounts", "filters": {"id": 1}, "data": {"balance": {"$sub": 100}}}

// 提交或回滚
{"operation": "transact", "table": "tx", "data": {"action": "commit"}}
{"operation": "transact", "table": "tx", "data": {"action": "rollback"}}
```

**Saga 补偿事务**：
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

**备份 / 恢复**（需二次确认）：
```json
{
  "operation": "transact",
  "table": "db",
  "data": {"action": "backup"},
  "backup_path": "/data/backup/db.bak",
  "confirm": "token-xxx"
}
```

> **安全提示**：backup 和 restore 属于敏感操作，首次请求会返回 `CONFIRM_REQUIRED`，需携带响应中的 confirm 令牌重新发送。

---

## 七、memory — AI 记忆

`memory` 覆盖 AI 记忆的存入、回忆、遗忘。通过 `data.action` 指定子操作。

### 子操作（data.action）

| action | 说明 | 关键参数 |
|--------|------|---------|
| `remember` | 存入记忆 | `data`（内容）、`scope`、`ttl` |
| `recall` | 回忆 / 搜索记忆 | `query_text`、`top_k`、`scope` |
| `forget` | 遗忘 / 删除记忆 | `filters`、`scope` |

### 作用域（scope）

| scope | 说明 |
|-------|------|
| `session` | 会话级（默认） |
| `agent` | Agent 全局 |
| `user` | 用户级（跨 Agent） |

### 示例

**存入记忆**：
```json
{
  "operation": "memory",
  "table": "memory",
  "data": {"action": "remember", "content": "用户是一名全栈工程师，偏好 Rust", "importance": 0.9},
  "scope": "user",
  "ttl": 86400
}
```

**回忆记忆**：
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

**遗忘记忆**：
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

## 八、watch — 实时订阅

`watch` 覆盖实时数据变更订阅。通过 `data.action` 指定子操作。

### 子操作（data.action）

| action | 说明 | 关键参数 |
|--------|------|---------|
| `observe` | 注册数据变更观察者 | `since` |
| `subscribe` | 订阅变更事件流（增量推送） | `since` |

### 示例

**订阅变更**：
```json
{
  "operation": "watch",
  "table": "orders",
  "data": {"action": "subscribe"},
  "since": 100
}
```

**注册观察者**：
```json
{
  "operation": "watch",
  "table": "orders",
  "data": {"action": "observe"},
  "since": 0
}
```

---

## 九、graph — 图 / 知识图谱

`graph` 统一图操作与知识图谱推理。通过 `data.action` 指定子操作。

### 子操作（data.action）

| action | 说明 | 关键参数 |
|--------|------|---------|
| `add_edge` | 添加图流边 | `src`、`dst`、`weight` |
| `query_edge` | 查询节点间边 | `src`、`dst` |
| `query_degree` | 查询节点度数 | `node` |
| `top_nodes` | 获取 Top-K 节点 | `top_k` |
| `add_triple` | 添加 KG 三元组 | `subject`、`predicate`、`object` |
| `kg_query` | 查询知识图谱 | `subject`、`predicate` |
| `path_query` | 路径推理 | `subject`、`predicates` |
| `transitive_closure` | 传递闭包推理 | `subject`、`predicates`、`max_depth` |
| `forward_reason` | 前向链推理 | `subject`、`max_depth` |
| `kg_stats` | 知识图谱统计 | — |
| `graph_rag_search` | GraphRAG 搜索 | `query_text`、`top_k` |
| `graph_rag_communities` | 查询社区检测 | — |

### 示例

**添加图边**：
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

**查询节点度数**：
```json
{
  "operation": "graph",
  "table": "graph",
  "data": {"action": "query_degree"},
  "node": "张三"
}
```

**添加 KG 三元组**：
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

**路径推理**：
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

**GraphRAG 搜索**：
```json
{
  "operation": "graph",
  "table": "docs",
  "data": {"action": "graph_rag_search"},
  "query_text": "Rust 的特点",
  "top_k": 5
}
```

---

## 十、actuate — 控制设备 / 触发服务

`actuate` 用于控制外部设备或触发外部服务。

| 参数 | 类型 | 说明 |
|------|------|------|
| `data` | Object | 动作指令。含 `target`、`action`、`params` |
| `confirm` | String | 敏感操作确认令牌 |

### data 结构

| 字段 | 说明 |
|------|------|
| `target` | 动作目标类型：`device`、`notification`、`http_request`、`service` |
| `action` | 具体动作（如 `turn_on`、`send`、`call`） |
| `params` | 动作参数（键值对） |

### 示例

**设备控制**：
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

**发送通知**：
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

> **安全提示**：actuate 操作需在白名单中注册。设备控制等敏感操作首次请求会返回 `CONFIRM_REQUIRED`。

---

## 十一、完整操作速查表

### v1.5 高层操作速查

| # | 操作 | 用途 | 关键参数 |
|---|------|------|---------|
| 1 | `query` | 查 / 搜 / 统计 | `select`、`filters`、`query_text`、`vector`、`aggregate`、`page`、`page_size` |
| 2 | `insert` | 添加 / 插入 | `data`、`sensitive`、`ttl`、`idempotency_key` |
| 3 | `update` | 修改 / 更新 | `filters`、`data`（含原子操作） |
| 4 | `delete` | 删除 / 移除 | `filters` |
| 5 | `transact` | 事务 | `data.action`、`steps`、`compensations`、`backup_path`、`confirm` |
| 6 | `memory` | AI 记忆 | `data.action`、`query_text`、`scope`、`ttl` |
| 7 | `watch` | 实时订阅 | `data.action`、`since` |
| 8 | `graph` | 图 / 知识图谱 | `data.action`、`src`、`dst`、`subject`、`predicate`、`max_depth` |
| 9 | `actuate` | 控制设备 / 触发服务 | `data`（target/action/params）、`confirm` |

### v1.4 旧操作 → v1.5 映射

| v1.4 旧操作 | v1.5 高层操作 | 路由方式 |
|------------|--------------|---------|
| `select` | `query` | 默认（仅 filters/select） |
| `aggregate` | `query` | 携带 `aggregate` 参数 |
| `vectorsearch` | `query` | 携带 `vector` 参数 |
| `textsearch` | `query` | 携带 `query_text` 参数 |
| `hybridsearch` | `query` | 同时携带 `query_text` + `vector` |
| `insert` | `insert` | 直接映射 |
| `upsert` | `insert` | data 含主键时自动 upsert |
| `update` | `update` | 直接映射 |
| `delete` | `delete` | 直接映射 |
| `saga` | `transact` | `data.action = "saga"` |
| `pipeline` | `transact` | `data.action = "pipeline"` |
| `begin` / `commit` / `rollback` | `transact` | `data.action = "begin/commit/rollback"` |
| `backup` / `restore` | `transact` | `data.action = "backup/restore"` |
| `remember` | `memory` | `data.action = "remember"` |
| `recall` | `memory` | `data.action = "recall"` |
| `forget` | `memory` | `data.action = "forget"` |
| `observe` | `watch` | `data.action = "observe"` |
| `subscribe` | `watch` | `data.action = "subscribe"` |
| `graph_add_edge` | `graph` | `data.action = "add_edge"` |
| `graph_query_edge` | `graph` | `data.action = "query_edge"` |
| `graph_query_degree` | `graph` | `data.action = "query_degree"` |
| `graph_top_nodes` | `graph` | `data.action = "top_nodes"` |
| `kg_add_triple` | `graph` | `data.action = "add_triple"` |
| `kg_query` | `graph` | `data.action = "kg_query"` |
| `kg_path_query` | `graph` | `data.action = "path_query"` |
| `kg_transitive_closure` | `graph` | `data.action = "transitive_closure"` |
| `kg_forward_reason` | `graph` | `data.action = "forward_reason"` |
| `kg_stats` | `graph` | `data.action = "kg_stats"` |
| `graph_rag_search` | `graph` | `data.action = "graph_rag_search"` |
| `graph_rag_communities` | `graph` | `data.action = "graph_rag_communities"` |
| `actuate` | `actuate` | 直接映射 |
| `columnar_scan` | `query` | 自动路由（列存表） |
| `columnar_aggregate` | `query` | 携带 `aggregate`（列存表） |
| `columnar_filter` | `query` | 携带 `filters`（列存表） |
| `dedup_check` / `dedup_find` | `query` | 特殊参数路由 |

---

> **相关文档**
> - [请求格式](request.md) — DSQP v1.5 请求结构说明
> - [响应格式](response.md) — DSQP v1.5 响应结构说明
> - [过滤运算符](operators.md) — filters 支持的全部运算符（数学符号）
> - [错误码](error-codes.md) — 标准错误码与重试策略
