# 表关联查询

> PKS-DB 的 JOIN 是**声明式**的——建表时定义一次关系，查询时自动关联。不需要手写 JOIN 语法。

---

## 核心思路

```
SQL 的做法（每个查询都要写）:
  SELECT * FROM articles
  JOIN authors ON articles.author_id = authors.id
  JOIN comments ON comments.article_id = articles.id

PKS-DB 的做法（定义一次，自动使用）:
  ① 建表时声明 relations（一次性）
  ② 查询时用 表名.字段名 引用
  ③ 引擎自动推断 → Hash Join
```

---

## 1. 定义关系

### 博客系统示例

三张表：`authors` → `articles` → `comments`

```json
// ① 作者表
{"operation": "create_table", "table_name": "authors",
 "fields": [
   {"name": "id", "field_type": "i64", "primary_key": true},
   {"name": "name", "field_type": "string"},
   {"name": "email", "field_type": "string"}
 ]}

// ② 文章表（关联作者）
{"operation": "create_table", "table_name": "articles",
 "fields": [
   {"name": "id", "field_type": "i64", "primary_key": true},
   {"name": "author_id", "field_type": "i64", "indexed": true},
   {"name": "title", "field_type": "string"},
   {"name": "status", "field_type": "string", "indexed": true},
   {"name": "views", "field_type": "i64"}
 ],
 "relations": {
   "author": {
     "target_table": "authors",   // 目标表
     "key": "author_id",           // 本表外键
     "target_key": "id",           // 目标表关联键
     "access": "auto"              // 自动 JOIN
   }
 }}

// ③ 评论表（关联文章）
{"operation": "create_table", "table_name": "comments",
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
 }}
```

### 关系参数

| 字段 | 说明 |
|------|------|
| `target_table` | 关联的目标表名 |
| `key` | 当前表的外键字段名 |
| `target_key` | 目标表的关联键字段名（通常是主键） |
| `access` | `"auto"`（自动）/ `"explicit"`（需显式声明）/ `"private"`（禁止跨表） |

---

## 2. 单表关联

定义关系后，用 `表名.字段名` 引用关联表。

对话：_"查询文章列表，同时显示作者名和邮箱"_

```json
{
  "operation": "query",
  "table": "articles",
  "select": ["id", "title", "authors.name", "authors.email"],
  "page": 1,
  "page_size": 10
}
```

**响应**：

```json
{
  "data": [
    {"id": 1, "title": "Rust 入门", "authors.name": "张三", "authors.email": "z@ex.com"},
    {"id": 2, "title": "PKS-DB 实战", "authors.name": "李四", "authors.email": "l@ex.com"}
  ],
  "total": 2
}
```

---

## 3. 跨表过滤

在 `filters` 中同样用点号：

对话：_"查询北京作者写的、浏览量大于 1000 的已发布文章"_

```json
{
  "operation": "query",
  "table": "articles",
  "select": ["title", "views", "authors.name"],
  "filters": {
    "authors.city": "北京",
    "views": {">": 1000},
    "status": "published"
  }
}
```

---

## 4. 链式多表 JOIN

引擎自动查找路径，支持多跳关联：

```
comments ──→ articles ──→ authors
```

对话：_"查询评论，同时显示文章标题和作者名，只看 Gmail 作者"_

```json
{
  "operation": "query",
  "table": "comments",
  "select": ["content", "articles.title", "authors.name"],
  "filters": {
    "authors.email": {"$contains": "@gmail.com"}
  },
  "page": 1,
  "page_size": 20
}
```

引擎自动检测需要 `articles` 和 `authors` 两张关联表，计算路径并执行多跳 Hash Join。

---

## 5. JOIN 类型

| `join_type` | 行为 |
|-------------|------|
| 不设置（默认） | INNER JOIN：只返回有关联的行 |
| `"left"` | LEFT JOIN：保留主表所有行，无关联字段为 null |

**LEFT JOIN 场景**：文章没有作者也不应该丢。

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

---

## 6. 显式路径

当一条边有多个键时，用 `via` 指定：

```json
{
  "operation": "query",
  "table": "comments",
  "select": ["content", "articles.title"],
  "via": {"articles": "article_id == id"}
}
```

通常不需要——引擎自动找最短路径。

---

## 实现说明

- 引擎使用 **Hash Join** + FFX 位图批量过滤
- 最多返回 **100,000 行**（防 OOM）
- 关系定义在 `RelationGraph` 中存为有向图，BFS 自动寻路
- 支持复杂条件 JOIN（$or / $and / $not 在 JOIN 结果上二次过滤）

---

## 下一步

- [聚合统计](aggregation.md)
- [基本 CRUD](basic-crud.md)
- [Schema 设计详解](../guides/schema.md)
