# DSQP API 参考

> **版本**：DSQP v1.5  
> **适用版本**：pks-db >= 0.8.0  
> 收录全部 DSQP 操作的类型签名、参数、返回值和示例。
> 
> **Rust API 文档**：可通过 `cargo doc --open` 在本地生成完整的 rustdoc API 文档。发布后可访问 docs.rs/pks-db。

---

## 通用请求结构

所有 DSQP 操作共享以下基础结构：

```json
{
  "operation": "<操作名>",
  "table": "<表名>",
  "dry_run": false,
  "explain": false
}
```

| 字段 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | 操作名：`query` / `insert` / `update` / `delete` / `transact` / `memory` / `watch` / `graph` / `actuate` |
| `table` | string | ✅ | 目标表名 |
| `dry_run` | boolean | | 模拟执行（`true` 时只校验不执行），默认 `false` |
| `explain` | boolean | | 返回执行计划（`true` 时返回引擎选择信息），默认 `false` |

---

## 通用响应结构

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [{...}],
  "total": 156,
  "error": null,
  "error_code": null,
  "warnings": []
}
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `status` | string | `"success"` 或 `"error"` |
| `operation` | string | 执行的操作名 |
| `table` | string | 操作的目标表 |
| `data` | array | 查询结果数组（insert/update/delete 为空数组） |
| `total` | number | 符合条件的总记录数（用于分页） |
| `error` | string\|null | 错误描述文本 |
| `error_code` | string\|null | 错误代码 |
| `warnings` | array | 警告信息列表 |

---

---

## 1. query — 统一查询

`query` 是 PKS-DB 的万能查询入口，覆盖条件查询、聚合统计、向量检索、全文检索、混合检索。

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"query"` |
| `table` | string | ✅ | 目标表名 |
| `select` | string[] | | 返回的字段列表，`["*"]` 表示全部；支持跨表 `"orders.amount"` |
| `filters` | object | | 过滤条件，见[过滤运算符](#过滤运算符参考) |
| `query_text` | string | | 全文检索文本（走 BM25） |
| `vector` | number[] | | 向量检索的查询向量（走 HNSW） |
| `top_k` | number | | 检索返回的最大条数，默认 10 |
| `score_threshold` | number | | 检索分数阈值（0.0-1.0），低于此值的被过滤 |
| `order_by` | object[] | | 排序规则：`[{"field": "age", "dir": "desc"}]`；`dir` 取 `"asc"` 或 `"desc"` |
| `page` | number | | 页码，从 1 开始 |
| `page_size` | number | | 每页条数，默认 20 |
| `distinct` | boolean | | 去重，默认 `false` |
| `aggregate` | object | | 聚合函数，见[聚合参数](#聚合参数) |
| `group_by` | string[] | | 分组字段 |
| `having` | object | | 分组过滤条件 |
| `sensitive` | string[] | | 敏感字段（查询结果中脱敏） |

### 示例

**条件查询：**

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "filters": {"age": {">": 20}, "city": "北京"},
  "order_by": [{"field": "age", "dir": "desc"}],
  "page": 1,
  "page_size": 10
}
```

**向量检索：**

```json
{
  "operation": "query",
  "table": "docs",
  "vector": [0.1, 0.2, 0.3, 0.4],
  "top_k": 5,
  "score_threshold": 0.7
}
```

**全文检索：**

```json
{
  "operation": "query",
  "table": "articles",
  "query_text": "Rust 数据库",
  "top_k": 10
}
```

**混合检索：**同时提供 `query_text` 和 `vector`，引擎自动用 RRF 融合。

```json
{
  "operation": "query",
  "table": "docs",
  "query_text": "Rust 内存安全",
  "vector": [0.1, 0.2, 0.3, 0.4],
  "top_k": 10
}
```

**聚合统计：**

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"},
  "group_by": ["status"],
  "having": {"sum": {">=": 1000}}
}
```

### 返回值

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [
    {"name": "Alice", "age": 28},
    {"name": "Bob", "age": 22}
  ],
  "total": 156
}
```

### 表关联查询（JOIN）

PKS-DB 支持声明式自动 JOIN——建表时定义一次关系，查询时引擎自动推断关联。无需手写 JOIN 语法。

#### 前置：定义表间关系

在建表时通过 `relations` 声明外键关系：

```json
// 创建 authors 表
{
  "operation": "create_table",
  "table_name": "authors",
  "fields": [
    {"name": "id", "field_type": "i64", "primary_key": true},
    {"name": "name", "field_type": "string"},
    {"name": "email", "field_type": "string"}
  ]
}

// 创建 articles 表，关联 authors
{
  "operation": "create_table",
  "table_name": "articles",
  "fields": [
    {"name": "id", "field_type": "i64", "primary_key": true},
    {"name": "author_id", "field_type": "i64", "indexed": true},
    {"name": "title", "field_type": "string"},
    {"name": "views", "field_type": "i64"},
    {"name": "status", "field_type": "string", "indexed": true}
  ],
  "relations": {
    "author": {
      "target_table": "authors",
      "key": "author_id",
      "target_key": "id",
      "access": "auto"
    }
  }
}

// 创建 comments 表，关联 articles
{
  "operation": "create_table",
  "table_name": "comments",
  "fields": [
    {"name": "id", "field_type": "i64", "primary_key": true},
    {"name": "article_id", "field_type": "i64", "indexed": true},
    {"name": "content", "field_type": "string"}
  ],
  "relations": {
    "article": {
      "target_table": "articles",
      "key": "article_id",
      "target_key": "id",
      "access": "auto"
    }
  }
}
```

| relations 字段 | 类型 | 说明 |
|---------------|------|------|
| `target_table` | string | 关联的目标表名 |
| `key` | string | 当前表的外键字段 |
| `target_key` | string | 目标表的主键字段 |
| `access` | string | `"auto"`（自动 JOIN）/ `"explicit"`（需显式声明）/ `"private"`（禁止跨表） |

#### 点号语法：跨表查字段

定义关系后，用 `表名.字段名` 引用关联表字段：

**单表关联：**

```json
{
  "operation": "query",
  "table": "articles",
  "select": ["id", "title", "authors.name", "authors.email"],
  "page": 1,
  "page_size": 10
}
```

**响应：**

```json
{
  "status": "success",
  "data": [
    {"id": 1, "title": "Rust 入门", "authors.name": "张三", "authors.email": "zhang@example.com"},
    {"id": 2, "title": "PKS-DB 实战", "authors.name": "李四", "authors.email": "li@example.com"}
  ],
  "total": 2
}
```

#### 跨表过滤

在 `filters` 中也使用点号引用关联表字段：

```json
{
  "operation": "query",
  "table": "comments",
  "select": ["id", "content", "articles.title", "articles.views"],
  "filters": {
    "articles.status": "published",
    "articles.views": {">": 1000}
  }
}
```

#### 多表 JOIN（链式关联）

一次查询可关联多张表，引擎自动查找路径并执行多跳 Hash Join：

```
comments ──(article_id→id)──→ articles ──(author_id→id)──→ authors
```

```json
{
  "operation": "query",
  "table": "comments",
  "select": [
    "content",
    "articles.title",
    "authors.name",
    "authors.email"
  ],
  "filters": {
    "articles.status": "published",
    "authors.email": {"$contains": "@gmail.com"}
  },
  "page": 1,
  "page_size": 20
}
```

引擎自动检测 `articles` 和 `authors` 两张关联表，从 `comments` 出发查找路径并执行多跳 JOIN。

#### JOIN 类型

通过 `join_type` 控制：

| 值 | 行为 |
|----|------|
| 不设置（默认） | INNER JOIN：只返回所有关联表都有匹配的行 |
| `"left"` | LEFT JOIN：保留主表所有行，无匹配的关联字段为 `null` |

```json
{
  "operation": "query",
  "table": "articles",
  "select": ["id", "title", "authors.name"],
  "join_type": "left",
  "page": 1,
  "page_size": 20
}
```

#### 显式路径（via）

当自动路径不满足需求时，用 `via` 指定显式 JOIN 路径：

```json
{
  "operation": "query",
  "table": "comments",
  "select": ["content", "articles.title"],
  "via": {"articles": "article_id == id"}
}
```

> **实现机制**：引擎内部使用 Hash Join + FFX 位图加速。最多返回 100,000 行保护 OOM。需要[建表时声明 relations](#前置定义表间关系) 才能使用自动 JOIN。

---

## 2. insert — 写入数据

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"insert"` |
| `table` | string | ✅ | 目标表名 |
| `data` | object \| array | ✅ | 插入的数据；单条用对象，多条用数组（批量） |
| `mode` | string | | `"create"`（默认，主键冲突报错） / `"upsert"`（主键冲突则覆盖） |
| `ttl` | number | | 过期时间（秒），到期自动删除 |

### 示例

**单条插入：**

```json
{
  "operation": "insert",
  "table": "users",
  "data": {"name": "Alice", "age": 28, "city": "北京"}
}
```

**批量插入：**

```json
{
  "operation": "insert",
  "table": "users",
  "data": [
    {"name": "Alice", "age": 28},
    {"name": "Bob", "age": 22},
    {"name": "Charlie", "age": 35}
  ]
}
```

**Upsert：**

```json
{
  "operation": "insert",
  "table": "users",
  "mode": "upsert",
  "data": {"id": 1, "name": "Alice Updated", "age": 29}
}
```

**带 TTL 插入：**

```json
{
  "operation": "insert",
  "table": "sessions",
  "data": {"token": "abc123", "user_id": 1},
  "ttl": 1800
}
```

### 返回值

```json
{
  "status": "success",
  "operation": "insert",
  "table": "users",
  "data": [],
  "total": 3
}
```

`total` 为实际写入的行数。

---

## 3. update — 更新数据

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"update"` |
| `table` | string | ✅ | 目标表名 |
| `filters` | object | ✅ | 过滤条件（必须指定要更新哪些行） |
| `data` | object | ✅ | 要更新的字段和值 |
| `atomic_data` | object | | 原子运算，见[原子运算](#原子运算参考) |

### 示例

**条件更新：**

```json
{
  "operation": "update",
  "table": "users",
  "filters": {"id": 1},
  "data": {"name": "Alice Updated", "age": 29}
}
```

**原子运算：**

```json
{
  "operation": "update",
  "table": "accounts",
  "filters": {"id": 1},
  "atomic_data": {"balance": {"$add": 100}}
}
```

### 返回值

```json
{
  "status": "success",
  "operation": "update",
  "table": "users",
  "data": [],
  "total": 1
}
```

`total` 为实际更新的行数。

---

## 4. delete — 删除数据

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"delete"` |
| `table` | string | ✅ | 目标表名 |
| `filters` | object | ✅ | 过滤条件 |

```json
{
  "operation": "delete",
  "table": "users",
  "filters": {"status": "inactive"}
}
```

### 返回值

```json
{
  "status": "success",
  "operation": "delete",
  "table": "users",
  "data": [],
  "total": 42
}
```

`total` 为实际删除的行数。

---

## 5. transact — 事务编排

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"transact"` |
| `mode` | string | ✅ | 事务模式，见下表 |

### 事务模式

| mode | 说明 |
|------|------|
| `"begin"` | 开始交互式事务 |
| `"commit"` | 提交当前事务 |
| `"rollback"` | 回滚当前事务 |
| `"saga"` | Saga 补偿事务（需 `steps` + `compensations`） |
| `"pipeline"` | Pipeline 工作流（需 `steps`，支持条件/重试/循环） |

### Saga 事务参数

| 参数 | 类型 | 说明 |
|------|------|------|
| `steps` | object[] | 步骤列表，每个步骤是一个 DSQP 操作（含 `name`） |
| `compensations` | object | 补偿映射：`{ "步骤名": 补偿操作 }` |

```json
{
  "operation": "transact",
  "mode": "saga",
  "steps": [
    {
      "name": "扣款",
      "operation": "update",
      "table": "accounts",
      "filters": {"id": "A"},
      "atomic_data": {"balance": {"$sub": 100}}
    },
    {
      "name": "加款",
      "operation": "update",
      "table": "accounts",
      "filters": {"id": "B"},
      "atomic_data": {"balance": {"$add": 100}}
    }
  ],
  "compensations": {
    "扣款": {
      "name": "退款",
      "operation": "update",
      "table": "accounts",
      "filters": {"id": "A"},
      "atomic_data": {"balance": {"$add": 100}}
    }
  }
}
```

### Pipeline 参数

| 参数 | 类型 | 说明 |
|------|------|------|
| `steps` | object[] | 步骤列表，支持 `when`（条件）、`retry`（重试）、`repeat`（循环） |
| `error_policy` | string | 错误策略：`"fail_fast"`（默认）、`"continue"`、`"abort"` |

```json
{
  "operation": "transact",
  "mode": "pipeline",
  "error_policy": "continue",
  "steps": [
    {"name": "查VIP", "operation": "query", "table": "vip", "filters": {"id": 1}},
    {
      "name": "发通知",
      "operation": "insert",
      "table": "notifications",
      "data": {"msg": "完成"},
      "when": {
        "and": [
          {"step": "查VIP", "field": "status", "operator": "equals", "value": "success"}
        ]
      },
      "retry": {"max_attempts": 3, "delay_ms": 100}
    }
  ]
}
```

### 返回值

```json
{
  "status": "success",
  "operation": "transact",
  "total_steps": 2,
  "completed": 2,
  "failed_step": null,
  "error": null,
  "compensated": false
}
```

---

## 6. memory — AI 记忆

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"memory"` |
| `action` | string | ✅ | `"remember"` / `"recall"` / `"forget"`（别名：`"store"`=`remember`, `"search"`=`recall`, `"delete"`=`forget`） |
| `table` | string | ✅ | 记忆表名（通常 `agent_mem`） |
| `scope` | string | | 作用域：`"session"`（默认）/ `"agent"` / `"user"` |

### remember — 记忆存储

| 参数 | 类型 | 说明 |
|------|------|------|
| `key` | string | 记忆唯一标识 |
| `value` | string | 记忆内容 |
| `importance` | number | 重要性（0.0-1.0），默认 0.5 |
| `ttl` | number | 过期时间（秒） |
| `scope` | string | 作用域：`"session"` / `"agent"` / `"user"` |

```json
{
  "operation": "memory",
  "action": "remember",
  "table": "agent_mem",
  "key": "user_pref_lang",
  "value": "用户喜欢用 Python 编程",
  "importance": 0.8,
  "ttl": 86400,
  "scope": "user"
}
```

### recall — 记忆检索

| 参数 | 类型 | 说明 |
|------|------|------|
| `query_text` | string | 语义搜索文本 |
| `top_k` | number | 返回条数，默认 5 |
| `scope` | string | 作用域过滤 |

```json
{
  "operation": "memory",
  "action": "recall",
  "table": "agent_mem",
  "query_text": "用户喜欢什么编程语言",
  "top_k": 5,
  "scope": "user"
}
```

### forget — 遗忘

```json
{
  "operation": "memory",
  "action": "forget",
  "table": "agent_mem",
  "key": "user_pref_lang"
}
```

### 返回值

```json
{
  "status": "success",
  "operation": "memory",
  "action": "recall",
  "data": [
    {"key": "user_pref_lang", "value": "用户喜欢用 Python 编程", "importance": 0.8, "score": 0.94}
  ],
  "total": 1
}
```

---

## 7. watch — 实时订阅

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"watch"` |
| `action` | string | ✅ | `"start"` / `"observe"` / `"subscribe"` / `"poll"` / `"stop"` |
| `table` | string | ✅ | 监听的表名 |
| `events` | string[] | | 事件类型：`["insert", "update", "delete"]`，默认全部 |
| `filters` | object | | 事件过滤条件 |
| `subscription_id` | number | | 订阅 ID（`poll`/`stop` 时需提供） |
| `since` | number | | 起始时间戳（毫秒） |
| `mode` | string | | `"poll"`（拉取）/ `"push"`（推送），默认 `"poll"` |

### 开始订阅（start / observe）

```json
{
  "operation": "watch",
  "action": "start",
  "table": "orders",
  "events": ["insert"],
  "filters": {"amount": {">": 1000}}
}
```

**响应：**

```json
{
  "status": "success",
  "subscription_id": 42
}
```

### 轮询事件（subscribe / poll）

```json
{
  "operation": "watch",
  "action": "poll",
  "subscription_id": "sub_abc123"
}
```

**响应：**

```json
{
  "status": "success",
  "data": [
    {"event": "insert", "row": {"id": 42, "amount": 1500}},
    {"event": "insert", "row": {"id": 43, "amount": 2200}}
  ]
}
```

### 停止订阅

```json
{
  "operation": "watch",
  "action": "stop",
  "subscription_id": "sub_abc123"
}
```

---

## 8. graph — 图与知识图谱

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"graph"` |
| `action` | string | ✅ | `"add_edge"` / `"query_edge"` / `"query_degree"` / `"top_nodes"` / `"add_triple"` / `"query_triple"` / `"path"` / `"stats"` |
| `table` | string | ✅ | 图/图谱表名 |
| `data` | object | ✅ | 具体数据，结构因 action 而异 |

### 添加边

```json
{
  "operation": "graph",
  "action": "add_edge",
  "table": "social_graph",
  "data": {"src": "user:1", "dst": "user:2", "type": "follows"}
}
```

### 添加三元组（知识图谱）

```json
{
  "operation": "graph",
  "action": "add_triple",
  "table": "knowledge_graph",
  "data": {"subject": "PKS-DB", "predicate": "written_in", "object": "Rust"}
}
```

### 查询边

```json
{
  "operation": "graph",
  "action": "query_edge",
  "table": "social_graph",
  "data": {"src": "user:1", "dst": "user:2"}
}
```

### 路径查询

```json
{
  "operation": "graph",
  "action": "path",
  "table": "social_graph",
  "data": {"src": "user:1", "dst": "user:5", "max_depth": 4}
}
```

---

## 9. actuate — 触发动作

对外部系统或设备执行操作。

### 请求参数

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"actuate"` |
| `action` | string | ✅ | 动作名称（需在白名单中） |
| `target` | string | | 动作目标：`"device"` / `"service"` / `"internal"` |
| `params` | object | | 动作参数 |
| `confirm` | string | | 敏感操作的确认令牌 |

```json
{
  "operation": "actuate",
  "action": "toggle",
  "target": "device",
  "params": {"device": "light_1", "value": true}
}
```

---

---

## 10. drop_table — 删除表

| 参数 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `operation` | string | ✅ | `"query"` |
| `table` | string | ✅ | 要删除的表名 |
| `action` | string | ✅ | `"drop_table"` |

```json
{
  "operation": "query",
  "table": "temp_data",
  "action": "drop_table"
}
```

> ⚠️ **不可撤销**：删除表同时删除所有数据和索引。

---

## 11. backup / restore — 备份与恢复

> 详见 [备份与恢复](../operations/backup-restore.md)

通过 `query` + `action` 执行，或通过 MCP `admin` 工具：

```json
// 备份
{"operation": "query", "table": "_system", "action": "backup", "backup_path": "./backup.pksb"}

// 恢复
{"operation": "query", "table": "_system", "action": "restore", "backup_path": "./backup.pksb"}
```

| 参数 | 类型 | 说明 |
|------|------|------|
| `backup_path` | string | `.pksb` 文件路径 |
| SM3 校验 | — | v3 格式自带完整性校验 |

---

## 12. metrics — 运维指标

> 详见 [运维监控](../operations/metrics.md)

```json
{
  "operation": "query",
  "table": "_system",
  "action": "metrics"
}
```

**响应**：

```json
{
  "query_count": 158340,
  "error_count": 12,
  "total_latency_us": 234567890,
  "avg_latency_us": 1482
}
```

---

## 13. DiskAnn 磁盘向量检索

> 详见 [DiskANN](../search/diskann.md)

向量数 ≥ 100 万时自动启用。无需手动指定。

```json
{
  "operation": "query",
  "table": "big_dataset",
  "vector": [0.1, 0.2, 0.3],
  "top_k": 10,
  "explain": true
}
```

| 参数 | 类型 | 默认 | 说明 |
|------|------|------|------|
| `R` | int | 64 | Vamana 图最大出度 |
| `L` | int | 150 | 候选集大小 |
| `n_subvectors` | int | dim/4 | PQ 子向量数 |

---

## 14. Auto-Embed — 自动向量嵌入

> 详见 [Auto-Embed](../operations/auto-embed.md)

```json
// 启用
{"operation": "query", "table": "articles", "action": "auto_embed_config",
 "data": {"provider": "remote", "dimension": 768, "remote_endpoint": "..."}}

// 查看状态
{"operation": "query", "table": "articles", "action": "auto_embed_status"}
```

| Provider | 说明 |
|----------|------|
| `passthrough` | 默认，透传已有向量 |
| `dummy` | 纯 Rust 哈希 embedding |
| `remote` | 远程 API（需 `remote-embed` feature） |

---

## 15. GraphRAG — 图谱增强检索

> 详见 [GraphRAG](../operations/graphrag.md)

```json
// 插入文档（构建知识图谱）
{"operation": "query", "table": "kb", "action": "graph_rag_insert",
 "data": {"text": "...", "doc_id": 1}}

// 图谱增强搜索
{"operation": "query", "table": "kb", "action": "graph_rag_search",
 "query_text": "PKS-DB 支持什么协议？", "top_k": 5}

// 社区发现
{"operation": "query", "table": "kb", "action": "graph_rag_communities"}

// 批量搜索
{"operation": "query", "table": "kb", "action": "graph_rag_batch_search",
 "data": {"queries": ["查询1", "查询2"]}}
```

---

## 16. Dedup — 向量去重

```json
// 检测重复
{"operation": "query", "table": "articles", "action": "dedup_check",
 "query_text": "要检查的文本", "dedup_threshold": 0.8}

// 查找近似重复
{"operation": "query", "table": "articles", "action": "dedup_find",
 "query_text": "查找相似", "top_k": 5, "dedup_threshold": 0.7}
```

| 参数 | 类型 | 默认 | 说明 |
|------|------|------|------|
| `dedup_threshold` | f64 | 0.8 | Jaccard 相似度阈值 |
| `num_bins` | int | 128 | OPH sketch 桶数 |
| `shingle_size` | int | 3 | 字符级 n-gram 大小 |

> 基于 OPH (One Permutation Hashing) 算法，SIGMOD 2025。

---

## 17. 物化视图

> 详见 [物化视图](../operations/views.md)

```json
// 创建投影视图
{"operation": "query", "table": "users", "action": "create_view",
 "data": {"name": "user_basics", "view_type": "projection", "fields": ["name", "age"]}}

// 创建过滤视图
{"operation": "query", "table": "articles", "action": "create_view",
 "data": {"name": "published", "view_type": "filter", "condition": {"status": "published"}}}

// 创建聚合视图
{"operation": "query", "table": "orders", "action": "create_view",
 "data": {"name": "stats", "view_type": "aggregate", "field": "amount", "function": "sum"}}

// 查询视图
{"operation": "query", "table": "user_basics", "action": "query_view"}

// 删除视图
{"operation": "query", "table": "user_basics", "action": "drop_view"}
```

---

## 18. Columnar 列存引擎

> 详见性能调优指南 §5

```json
// 创建列存表
{"operation": "query", "table": "analytics", "action": "columnar_create",
 "data": {"columns": [{"name": "ts", "type": "int64"}, {"name": "value", "type": "float64"}]}}

// 列存插入
{"operation": "query", "table": "analytics", "action": "columnar_insert",
 "data": {"rows": [{"ts": 1234567890, "value": 3.14}]}}

// 列存扫描
{"operation": "query", "table": "analytics", "action": "columnar_scan", "column": "value"}

// 列存聚合（count/sum/avg/min/max/count_distinct/count_non_null）
{"operation": "query", "table": "analytics", "action": "columnar_aggregate",
 "column": "value", "agg_type": "avg"}

// 列存过滤
{"operation": "query", "table": "analytics", "action": "columnar_filter",
 "column": "value", "filter_op": "$gt", "filter_value": 100}
```

---

## 19. call — 远程调用

```json
{
  "operation": "call",
  "service": "notification",
  "endpoint": "https://api.example.com/send",
  "data": {"method": "POST", "body": {"msg": "hello"}}
}
```

---

---

## 20. ALT-Index — 学习型混合索引

> 详见 [ALT-Index](../operations/alt-index.md)

```json
// 构建索引
{"operation": "query", "table": "scores", "action": "alt_index_build",
 "data": {"max_error": 8, "entries": [{"key": 100, "value": 0}]}}

// 查找
{"operation": "query", "table": "scores", "action": "alt_index_lookup",
 "data": {"key": 200}}

// 统计
{"operation": "query", "table": "scores", "action": "alt_index_stats"}
```

## 21. CAMAL — 自适应调优

> 详见 [CAMAL](../operations/camal.md)

```json
{"operation": "query", "table": "_system", "action": "camal_tune",
 "data": {"write_ratio": 0.7, "read_ratio": 0.2, "data_size": 1073741824},
 "tune_rounds": 3}

{"operation": "query", "table": "_system", "action": "camal_status"}
```

## 22. 向量索引维护

> 详见 [向量索引维护](../operations/vector-maintenance.md)

```json
// 压缩
{"operation": "query", "table": "items", "action": "vector_compact"}
// 合并
{"operation": "query", "table": "items", "action": "vector_merge",
 "data": {"source_tables": ["p1","p2"], "target_table": "merged"}}
// 范围搜索
{"operation": "query", "table": "items", "action": "vector_range_search",
 "vector": [0.1,0.2,0.3], "radius": 0.5, "max_results": 1000}
// 批量搜索
{"operation": "query", "table": "items", "action": "batch_vector_search",
 "data": {"vectors": [[0.1,0.2],[0.3,0.4]], "top_k": 10}}
// 统计
{"operation": "query", "table": "items", "action": "vector_stats"}
```

---

## 过滤运算符参考

DSQP v1.5 支持 **22 个过滤运算符**。通过 MCP 调用时，数学符号会被自动翻译为 `$` 前缀形式（两者等效）：

### 比较运算符

| 运算符 | 别名（MCP 自动翻译） | 含义 | 示例 |
|--------|---------------------|------|------|
| `>` | `$gt` | 大于 | `{"age": {">": 20}}` |
| `>=` | `$gte` | 大于等于 | `{"age": {">=": 18}}` |
| `<` | `$lt` | 小于 | `{"price": {"<": 100}}` |
| `<=` | `$lte` | 小于等于 | `{"price": {"<=": 50}}` |
| `=` | `$eq`（等效于直接赋值） | 等于 | `{"status": "active"}` 或 `{"status": {"=": "active"}}` |
| `!=` | `$ne` | 不等于 | `{"status": {"!=": "deleted"}}` |

### 成员与模式

| 运算符 | 别名 | 含义 | 示例 |
|--------|------|------|------|
| `in` | `$in` | 包含于 | `{"city": {"in": ["北京", "上海"]}}` |
| `$nin` | — | 不包含于 | `{"city": {"$nin": ["已删除"]}}` |
| `like` | `$like` | 模式匹配（`%` 通配） | `{"name": {"like": "%Alice%"}}` |
| `$not_like` | — | 模式不匹配 | `{"name": {"$not_like": "%test%"}}` |

### 范围与存在

| 运算符 | 含义 | 示例 |
|--------|------|------|
| `$between` | 闭区间 | `{"age": {"$between": [18, 60]}}` |
| `$is_null` | 是否为 null | `{"phone": {"$is_null": true}}` |
| `$exists` | 字段是否存在 | `{"extra": {"$exists": true}}` |

### 文本与类型

| 运算符 | 含义 | 示例 |
|--------|------|------|
| `$regex` | 正则匹配 | `{"email": {"$regex": "@gmail\\.com$"}}` |
| `$contains` | 子串包含 | `{"title": {"$contains": "Rust"}}` |
| `$type` | 类型检查 | `{"field": {"$type": "array"}}` |

### 数组

| 运算符 | 含义 | 示例 |
|--------|------|------|
| `$all` | 包含全部元素 | `{"tags": {"$all": ["rust", "db"]}}` |
| `$size` | 数组长度 | `{"tags": {"$size": 3}}` |

### 逻辑组合

| 运算符 | 含义 | 示例 |
|--------|------|------|
| `and` | 逻辑与 | `{"and": [{"age": {">": 20}}, {"city": "北京"}]}` |
| `or` | 逻辑或 | `{"or": [{"status": "active"}, {"status": "pending"}]}` |
| `not` | 逻辑非 | `{"not": {"status": "deleted"}}` |
| `$nor` | 逻辑或非 | `{"$nor": [{"status": "active"}, {"status": "pending"}]}` |

> **说明**：在 JSON 中直接使用数学符号（`>`、`>=` 等）仅通过 MCP 层支持。底层协议使用 `$gt`、`$gte` 等 `$` 前缀形式。两种形式在 MCP 调用中等效——MCP 层自动翻译。

---

## 原子运算参考

用于 `update` 的 `atomic_data` 字段，实现并发安全的字段级运算：

| 运算符 | 含义 | 示例 |
|--------|------|------|
| `$add` | 加 | `{"balance": {"$add": 100}}` |
| `$sub` | 减 | `{"balance": {"$sub": 50}}` |
| `$mul` | 乘 | `{"price": {"$mul": 1.1}}` |
| `$div` | 除 | `{"count": {"$div": 2}}` |
| `$set` | 设值 | `{"name": {"$set": "Alice"}}` |
| `$unset` | 删除字段 | `{"temp_field": {"$unset": true}}` |
| `$append` | 数组追加 | `{"tags": {"$append": "new_tag"}}` |
| `$remove` | 数组移除 | `{"tags": {"$remove": "old_tag"}}` |

---

## 聚合参数

`query` 的 `aggregate` 字段支持的聚合类型：

| type | 含义 | 示例 |
|------|------|------|
| `count` | 计数 | `{"type": "count", "field": "id"}` |
| `sum` | 求和 | `{"type": "sum", "field": "amount"}` |
| `avg` | 平均值 | `{"type": "avg", "field": "score"}` |
| `min` | 最小值 | `{"type": "min", "field": "price"}` |
| `max` | 最大值 | `{"type": "max", "field": "price"}` |

---

## 错误代码

[完整错误代码参考 →](reference/error-codes.md)

| 代码 | 含义 |
|------|------|
| `TABLE_NOT_FOUND` | 表不存在 |
| `FIELD_NOT_FOUND` | 字段不存在 |
| `DUPLICATE_KEY` | 主键冲突 |
| `VALIDATION_ERROR` | 参数校验失败 |
| `TRANSACTION_FAILED` | 事务执行失败 |
| `ENGINE_ERROR` | 引擎内部错误 |
| `PERMISSION_DENIED` | 权限不足（Sandbox） |
| `RATE_LIMITED` | 超速限制（Sandbox） |

---

## 下一步

- 查操作细节 → [操作总览](../operations/overview.md)
- 理解协议 → [DSQP 协议规范](../dsqp.md)
- 错误排查 → [错误代码参考](error-codes.md)
- 动手实践 → [渐进式教程](../tutorial/index.md)
