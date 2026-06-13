# 查询数据（query）

`query` 是 DSQP v1.5 的统一查询操作，取代旧版的 `select`、`aggregate`、`vectorsearch`、`textsearch`、`hybridsearch`。支持条件过滤、字段投影、分页、排序、去重和跨表关联查询。

!!! tip "主键点查短路优化"
    当过滤条件命中主键时，PKS-DB 走 **O(1) 快速路径**，直接通过哈希索引定位记录。

---

## 一、基本查询

```json
{"operation": "query", "table": "users"}
```

**响应：**

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [
    {"id": 1, "name": "张三", "age": 25, "city": "北京"},
    {"id": 2, "name": "李四", "age": 30, "city": "上海"}
  ],
  "total": 2
}
```

---

## 二、过滤条件（数学运算符）

`filters` 直接以字段名为 key，使用 **数学符号**（非 `$` 前缀）表达比较条件：

| 运算符 | 含义 | 示例 | SQL 等价 |
|--------|------|------|----------|
| `=` | 等于（默认） | `{"status": {"=": "active"}}` | `status = 'active'` |
| `!=` | 不等于 | `{"status": {"!=": "deleted"}}` | `status != 'deleted'` |
| `>` | 大于 | `{"age": {">": 25}}` | `age > 25` |
| `>=` | 大于等于 | `{"age": {">=": 18}}` | `age >= 18` |
| `<` | 小于 | `{"age": {"<": 60}}` | `age < 60` |
| `<=` | 小于等于 | `{"price": {"<=": 99.9}}` | `price <= 99.9` |
| `$in` | 在列表中 | `{"city": {"$in": ["北京", "上海"]}}` | `city IN (...)` |
| `$like` | 模糊匹配 | `{"name": {"$like": "张%"}}` | `name LIKE '张%'` |
| `$regex` | 正则匹配 | `{"name": {"$regex": "^张"}}` | `name ~ '^张'` |
| `$contains` | 包含 | `{"tags": {"$contains": "rust"}}` | 数组/字符串包含 |
| `$between` | 区间 | `{"age": {"$between": [18, 60]}}` | `BETWEEN` |

!!! tip "等值简写"
    `{"city": "北京"}` 等价于 `{"city": {"=": "北京"}}`。

### 组合示例

```json
{
  "operation": "query",
  "table": "users",
  "filters": {
    "age": {">=": 18, "<=": 60},
    "status": {"!=": "deleted"},
    "city": {"$in": ["北京", "上海", "深圳"]},
    "name": {"$like": "张%"}
  }
}
```

### OR 逻辑

```json
{
  "operation": "query",
  "table": "users",
  "filters": {"$or": [{"age": {">": 60}}, {"age": {"<": 18}}]}
}
```

---

## 三、字段投影（select）

使用 `select` 数组只返回需要的字段：

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"]
}
```

!!! tip "投影下推优化"
    当查询 **无过滤条件 + 有投影** 时，PKS-DB 将投影下推到存储层，大幅减少 IO 开销。

---

## 四、分页与排序

```json
{
  "operation": "query",
  "table": "users",
  "filters": {"status": "active"},
  "select": ["name", "age"],
  "order_by": [{"field": "age", "dir": "desc"}],
  "page": 2,
  "page_size": 10,
  "distinct": true
}
```

| 参数 | 类型 | 说明 |
|------|------|------|
| `page` | `integer` | 页码，从 1 开始 |
| `page_size` | `integer` | 每页最大记录数 |
| `order_by[].field` | `string` | 排序字段名 |
| `order_by[].dir` | `string` | `asc` / `desc`，默认 `asc` |
| `distinct` | `boolean` | 结果去重 |

---

## 五、跨表查询（点号路径）

在 `select` 数组中使用 **点号路径**（`表名.字段名`）引用关联表字段，系统自动识别为跨表 JOIN：

```json
{
  "operation": "query",
  "table": "users",
  "filters": {"status": "active", "orders.amount": {">": 100}},
  "select": ["name", "city", "orders.amount", "orders.created_at"]
}
```

!!! info "自动 JOIN 检测"
    系统扫描 `select` 和 `filters` 中的点号路径，自动将关联表纳入 JOIN。关联关系在 Schema 的 `relations` 中定义。

---

## 六、Dry Run 与 Explain

```json
// 仅校验，不执行
{"operation": "query", "table": "users", "filters": {"age": {">": 25}}, "dry_run": true}

// 返回执行计划，不返回数据
{"operation": "query", "table": "users", "filters": {"age": {">": 25}}, "explain": true}
```

!!! tip "性能调优"
    先用 `explain` 查看是否命中索引，再用 `dry_run` 确认请求格式正确。

---

## 相关文档

- [操作总览](overview.md)
- [插入数据（insert）](insert.md)
- [更新数据（update）](update.md)
- [聚合统计](aggregate.md)
- [向量检索](vector-search.md)
- [DSQP 协议规范](../dsqp.md)
