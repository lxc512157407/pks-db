# 操作总览

PKS-DB 通过 **MCP（Model Context Protocol）** 对外暴露能力。AI Agent 连接后使用 `dsqp_execute` 工具，以 **DSQP v1.6（Declarative System Query Protocol）** 协议与数据库交互——只需一段 JSON 描述意图，系统自动路由到内部引擎执行，**全程不写 SQL**。

!!! info "DSQP v1.6 核心理念"
    v1.6 将 60+ 内部引擎收敛为 **9 个高层操作**。调用者只需声明"做什么"，系统自动选择最优执行引擎。

---

## 一、9 个 DSQP v1.6 操作

| 操作 | 说明 | 路由到的内部引擎 | 详细文档 |
|------|------|------------------|----------|
| `query` | 统一查询 | 条件查询、聚合统计、向量检索（HNSW）、全文检索（BM25）、混合检索（RRF） | [查询数据（query）](select.md) |
| `insert` | 写入数据 | 插入引擎、Upsert 引擎 | [插入数据（insert）](insert.md) |
| `update` | 更新数据 | 更新引擎、原子运算引擎 | [更新数据（update）](update.md) |
| `delete` | 删除数据 | 删除引擎、索引清理 | [删除数据（delete）](delete.md) |
| `transact` | 事务编排 | 交互式事务（begin/commit/rollback）、Saga 补偿引擎、Pipeline 工作流引擎 | [事务（transact）](transaction.md) |
| `memory` | AI 记忆 | Agent 记忆引擎（remember/recall/forget） | [AI 记忆（memory）](memory.md) |
| `watch` | 实时订阅 | 观察者引擎（observe/subscribe） | [实时订阅（watch）](observe.md) |
| `graph` | 图与知识图谱 | 图流索引（Graph Stream）、知识图谱推理（Atom） | [图查询（graph）](graph.md) |
| `actuate` | 触发动作 | 设备控制、外部服务调用 | [触发响应动作（actuate）](observe.md#七actuate--触发响应动作) |

---

## 二、操作路由映射

DSQP v1.6 操作如何映射到旧版操作名：

| DSQP v1.6 操作 | 替代的旧操作 | 关键参数 |
|----------------|-------------|----------|
| `query` | `select`、`aggregate`、`vectorsearch`、`textsearch`、`hybridsearch` | `filters`、`select`、`aggregate`、`vector`、`query_text` |
| `insert` | `insert`、`upsert` | `data`、`mode: "upsert"`、`ttl` |
| `update` | `update` | `filters`、`data` |
| `delete` | `delete` | `filters` |
| `transact` | `begin`、`commit`、`rollback`、`saga`、`pipeline` | `mode`、`steps`、`compensations` |
| `memory` | `remember`、`recall`、`forget` | `action`、`key`、`value`、`scope` |
| `watch` | `observe`、`subscribe` | `action`、`table`、`subscription_id` |
| `graph` | `graph_add_edge`、`graph_query_edge`、`kg_add_triple`、`kg_query` 等 | `action`、`data` |
| `actuate` | `actuate`、`call` | `data` |

---

## 三、场景决策树

| 你的场景 | 推荐操作 | 关键参数 |
|----------|----------|----------|
| 读取记录 / 列表展示 | `query` | `filters`、`select`、`page`/`page_size` |
| 统计总数 / 求和 / 平均值 | `query` + `aggregate` | `aggregate`、`group_by`、`having` |
| 语义相似搜索 | `query` + `vector` | `vector`、`top_k`、`score_threshold` |
| 关键词搜索文档 | `query` + `query_text` | `query_text`、`top_k` |
| 语义 + 关键词综合搜索 | `query` + `vector` + `query_text` | 两者同时提供 |
| 新增记录 / 批量导入 | `insert` | `data`（对象或数组） |
| 幂等写入 | `insert` + `mode: "upsert"` | `mode`、`data` |
| 修改字段值 | `update` | `filters`、`data` |
| 删除记录 | `delete` | `filters` |
| 多操作原子执行 | `transact` | `mode: "begin/commit/rollback"` |
| 跨表补偿事务 | `transact` + `mode: "saga"` | `steps`、`compensations` |
| 多步骤工作流 | `transact` + `mode: "pipeline"` | `steps`、`error_policy` |
| Agent 记忆存取 | `memory` | `action`、`key`、`value` |
| 数据变更实时通知 | `watch` | `action: "start/poll/stop"` |
| 社交网络 / 推荐关系 | `graph` + `action: "add_edge"` | `data` |
| 知识推理 / 三元组 | `graph` + `action: "kg_add"` | `data` |

---

## 四、请求结构总览

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age", "orders.amount"],
  "filters": {"age": {">": 25}, "city": "北京"},
  "query_text": "搜索文本",
  "vector": [0.1, 0.2, 0.3],
  "top_k": 10,
  "score_threshold": 0.8,
  "order_by": [{"field": "age", "dir": "desc"}],
  "page": 1,
  "page_size": 20,
  "distinct": true,
  "aggregate": {"type": "count", "field": "id"},
  "group_by": ["city"],
  "having": {"count": {">=": 5}},
  "dry_run": false,
  "explain": false
}
```

!!! warning "协议演进要点（v1.1–v1.6，详见 dsqp.md 版本历史）"
    - **过滤运算符**（v1.1）使用数学符号 `>` `>=` `<` `<=` `=` `!=`，不再使用 `$gt` `$gte` 等 `$` 前缀。
    - **字段投影**（v1.4）使用 `select` 数组点号格式，不再使用 `fields` HashMap。
    - **分页**（v1.6 收口）使用 `page` / `page_size`，不再使用 `limit` / `offset`。
    - **排序**使用 `order_by[].dir`，不再使用 `direction`。

---

## 五、响应格式

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [{}],
  "total": 156,
  "error": null,
  "error_code": null,
  "warnings": []
}
```

!!! tip "判断成功与失败"
    - `status == "success"`：读取 `data` 和 `total`。
    - `status == "error"`：读取 `error` 和 `error_code`。

---

## 六、下一步

- :material-magnify: **要查数据？** → [查询数据（query）](select.md)
- :material-plus: **要写数据？** → [插入数据（insert）](insert.md)
- :material-pencil: **要改数据？** → [更新数据（update）](update.md)
- :material-delete: **要删数据？** → [删除数据（delete）](delete.md)
- :material-chart-bar: **要统计数据？** → [聚合统计](aggregate.md)
- :material-brain: **Agent 记忆？** → [AI 记忆（memory）](memory.md)
- :material-graph: **图查询？** → [图查询（graph）](graph.md)
- :material-book-open: **要了解协议？** → [DSQP 协议规范](../dsqp.md)
