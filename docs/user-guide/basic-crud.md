# 基本 CRUD

> 增删改查是数据库最核心的操作。本章 10 分钟带你掌握 PKS-DB 的全部 CRUD。
>
> **前提**：已安装 PKS-DB 并配置好 MCP（参见[安装指南](../get-started/install.md)）。

---

## 1. 创建表

PKS-DB 采用**声明式 Schema**——建表时一次性定义好字段类型、主键、索引。

### 最简单建表

对话：_"创建一个 users 表，有 id（主键）、name（字符串）、age（整数）"_

AI 会自动生成：

```json
{
  "operation": "create_table",
  "table_name": "users",
  "fields": [
    {"name": "id", "field_type": "i64", "primary_key": true},
    {"name": "name", "field_type": "string"},
    {"name": "age", "field_type": "i64"}
  ]
}
```

### 完整建表（含索引、约束）

对话：_"创建一个 articles 表，有 id、title、content、status（加索引）、views（整数）、created_at（加 zone_map 加速范围查询）"_

```json
{
  "operation": "create_table",
  "table_name": "articles",
  "fields": [
    {"name": "id", "field_type": "i64", "primary_key": true},
    {"name": "title", "field_type": "string"},
    {"name": "content", "field_type": "string"},
    {"name": "status", "field_type": "string", "indexed": true},
    {"name": "views", "field_type": "i64"},
    {"name": "created_at", "field_type": "i64", "zone_map": true}
  ]
}
```

### 字段类型速查

| 类型名 | 存储 | 典型用途 |
|--------|------|----------|
| `i64` | 64 位整数 | ID、计数、时间戳 |
| `f64` | 64 位浮点 | 价格、评分 |
| `string` | UTF-8 字符串 | 名称、描述 |
| `bool` | 布尔 | 开关、状态标记 |
| `bytes` | 字节数组 | 图片、序列化数据 |
| `json` | 嵌套 JSON | 灵活结构 |

> 向量字段需单独指定 `field_type: "vector"` + `dimension: 768`

---

## 2. 插入数据

### 单条插入

对话：_"往 users 表插入一条：name=张三, age=28, city=北京"_

```json
{
  "operation": "insert",
  "table": "users",
  "data": {"name": "张三", "age": 28, "city": "北京"}
}
```

### 批量插入

对话：_"往 users 表批量插入 3 条数据"_

```json
{
  "operation": "insert",
  "table": "users",
  "data": [
    {"name": "张三", "age": 28},
    {"name": "李四", "age": 22},
    {"name": "王五", "age": 35}
  ]
}
```

**响应**：

```json
{"status": "success", "total": 3}
```

### Upsert（存在则更新）

对话：_"插入用户 id=1，name=张三更新版，age=29，如果 id 已存在就覆盖"_

```json
{
  "operation": "insert",
  "table": "users",
  "mode": "upsert",
  "data": {"id": 1, "name": "张三更新版", "age": 29}
}
```

### 带过期时间

对话：_"插入一条会话 token，30 分钟后自动过期"_

```json
{
  "operation": "insert",
  "table": "sessions",
  "data": {"token": "abc123", "user_id": 1},
  "ttl": 1800
}
```

---

## 3. 查询数据

### 基本查询

对话：_"查询 users 表的所有数据，返回 name 和 age，按年龄降序，前 10 条"_

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "order_by": [{"field": "age", "dir": "desc"}],
  "page": 1,
  "page_size": 10
}
```

**响应**：

```json
{
  "status": "success",
  "data": [
    {"name": "王五", "age": 35},
    {"name": "张三", "age": 28},
    {"name": "李四", "age": 22}
  ],
  "total": 3
}
```

### 条件查询

对话：_"查询年龄大于 20 且城市是北京的活跃用户"_

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age", "city"],
  "filters": {
    "age": {">": 20},
    "city": "北京",
    "status": "active"
  }
}
```

> 更多过滤条件写法见 [条件过滤](filtering.md)

### 分页查询

`page` 从 1 开始，`page_size` 默认 20。

```json
{
  "operation": "query",
  "table": "users",
  "page": 2,
  "page_size": 10
}
```

### 全文检索

对话：_"搜索文章内容中包含 'Rust 数据库' 的文章"_

```json
{
  "operation": "query",
  "table": "articles",
  "query_text": "Rust 数据库",
  "top_k": 10
}
```

> 详见 [全文检索](../../search/bm25.md)

### 向量检索

对话：_"根据这段文本的语义，查找最相似的 5 篇文档"_

```json
{
  "operation": "query",
  "table": "docs",
  "vector": [0.1, 0.2, 0.3, 0.4],
  "top_k": 5,
  "score_threshold": 0.7
}
```

> 同时给 `query_text` 和 `vector` 自动走混合检索（RRF 融合）

---

## 4. 更新数据

### 条件更新

对话：_"把 id=1 的用户名改为 '张三更新版'"_

```json
{
  "operation": "update",
  "table": "users",
  "filters": {"id": 1},
  "data": {"name": "张三更新版"}
}
```

**响应**：

```json
{"status": "success", "total": 1}
```

### 原子运算（并发安全）

对话：_"给 id=1 的账户余额加 100"_

```json
{
  "operation": "update",
  "table": "accounts",
  "filters": {"id": 1},
  "atomic_data": {"balance": {"$add": 100}}
}
```

| 原子运算符 | 含义 | 示例 |
|-----------|------|------|
| `$set` | 设值 | `{"name": {"$set": "Alice"}}` |
| `$unset` | 删除字段 | `{"temp": {"$unset": true}}` |
| `$add` | 加法 | `{"count": {"$add": 5}}` |
| `$sub` | 减法 | `{"count": {"$sub": 3}}` |
| `$mul` | 乘法 | `{"price": {"$mul": 1.1}}` |
| `$div` | 除法 | `{"total": {"$div": 2}}` |
| `$inc` | 自增 1 | `{"views": {"$inc": true}}` |
| `$dec` | 自减 1 | `{"stock": {"$dec": true}}` |

> 原子运算是**并发安全**的——多个请求同时 `$add 100`，不会出现丢失更新。

---

## 5. 删除数据

对话：_"删除 users 表中 status=inactive 的记录"_

```json
{
  "operation": "delete",
  "table": "users",
  "filters": {"status": "inactive"}
}
```

**响应**：

```json
{"status": "success", "total": 42}
```

> `total` 是实际删除的行数。

### 安全提示

- **不带 filters 不会删除全表**——必须指定过滤条件
- 删除操作不可撤销，谨慎使用
- 敏感数据可标记 `sensitive: true`，查询时自动脱敏

---

## 6. 查看所有表

对话：_"当前有哪些表？"_

```json
{
  "operation": "list_tables"
}
```

---

## 下一步

- [条件过滤详解](filtering.md) — LIKE、IN、BETWEEN、正则等
- [表关联查询](table-relations.md) — 多表 JOIN
- [聚合统计](aggregation.md) — count / sum / avg / 分组
