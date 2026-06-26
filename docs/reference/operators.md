# 过滤运算符（Filter Operators）

> DSQP 协议 v1.5 · 参考文档
> 源码定义：`src/protocol/filter.rs`

本文档列出 DSQP 协议 `filters` 字段支持的全部 **22 个过滤运算符**。

DSQP 底层协议使用 `$gt`、`$gte` 等 `$` 前缀形式。通过 MCP 调用时，数学符号（`>`、`>=` 等）会被 MCP 层自动翻译为 `$` 前缀，两种形式等效。本文档以 MCP 接口推荐使用的符号形式为主。

---

## 目录

- [一、运算符总览](#一运算符总览)
- [二、比较运算符（数学符号）](#二比较运算符数学符号)
- [三、集合运算符](#三集合运算符)
- [四、文本运算符](#四文本运算符)
- [五、范围运算符](#五范围运算符)
- [六、存在与类型运算符](#六存在与类型运算符)
- [七、数组运算符](#七数组运算符)
- [八、逻辑组合运算符](#八逻辑组合运算符)
- [九、复合过滤示例](#九复合过滤示例)
- [十、点号跨表过滤](#十点号跨表过滤)
- [十一、与 SQL 对照表](#十一与-sql-对照表)

---

## 一、运算符总览

| 类别 | 运算符 | 说明 |
|------|--------|------|
| 比较 | `>` `>=` `<` `<=` `=` `!=` | 大于 / 大于等于 / 小于 / 小于等于 / 等于 / 不等于 |
| 成员 | `$in` `$nin` | 在列表中 / 不在列表中 |
| 文本 | `$like` `$not_like` `$regex` `$contains` | LIKE / NOT LIKE / 正则 / 子串包含 |
| 范围 | `$between` | 闭区间 `[min, max]` |
| 存在 | `$exists` `$is_null` | 字段存在 / 是否为 null |
| 类型 | `$type` | 类型检查 |
| 数组 | `$all` `$size` | 包含所有 / 数组长度 |
| 逻辑 | `$and` `$or` `$not` `$nor` | 与 / 或 / 非 / 或非 |

> 共计 **22 个运算符**。数学符号（`>`等）与 `$` 前缀（`$gt`等）在 MCP 调用中等效。

> **简写规则**：当 filter 值不是对象时，自动视为 `=`。
> `{"age": 25}` 等同于 `{"age": {"=": 25}}`。

---

## 二、比较运算符（数学符号）

DSQP v1.5 使用直观的数学符号代替旧的 `$gt`/`$gte` 等前缀形式。

| 运算符 | 语法 | 支持类型 | 说明 |
|--------|------|---------|------|
| `>` | `{"field": {">": number}}` | 数值 | 大于 |
| `>=` | `{"field": {">=": number}}` | 数值 | 大于或等于 |
| `<` | `{"field": {"<": number}}` | 数值 | 小于 |
| `<=` | `{"field": {"<=": number}}` | 数值 | 小于或等于 |
| `=` | `{"field": {"=": value}}` | 全部 | 等于（可省略，直接写值） |
| `!=` | `{"field": {"!=": value}}` | 全部 | 不等于 |

### 示例

```json
// 等于（简写，推荐）
{"filters": {"status": "active"}}
// 等同于 {"filters": {"status": {"=": "active"}}}

// 等于（显式）
{"filters": {"status": {"=": "active"}}}

// 不等于
{"filters": {"status": {"!=": "banned"}}}

// 大于
{"filters": {"age": {">": 20}}}

// 大于等于
{"filters": {"price": {">=": 100.5}}}

// 小于
{"filters": {"stock": {"<": 10}}}

// 小于等于
{"filters": {"score": {"<=": 60}}}
```

> **注意**：MCP 层会自动将数学符号（`>`、`>=`等）翻译为底层 `$` 前缀形式（`$gt`、`$gte`等）。在 MCP 对话中直接使用数学符号即可，两者等效。

---

## 三、集合运算符

| 运算符 | 语法 | 支持类型 | 说明 |
|--------|------|---------|------|
| `$in` | `{"field": {"$in": [v1, v2, ...]}}` | 全部 | 字段值在指定列表中（OR 语义） |
| `$nin` | `{"field": {"$nin": [v1, v2, ...]}}` | 全部 | 字段值不在指定列表中 |

### 示例

```json
// 在列表中
{"filters": {"city": {"$in": ["北京", "上海", "深圳"]}}}
// SQL: WHERE city IN ('北京', '上海', '深圳')

// 数字列表
{"filters": {"id": {"$in": [1, 2, 3, 5, 8]}}}

// 不在列表中
{"filters": {"status": {"$nin": ["banned", "deleted"]}}}
// SQL: WHERE status NOT IN ('banned', 'deleted')
```

---

## 四、文本运算符

| 运算符 | 语法 | 支持类型 | 说明 |
|--------|------|---------|------|
| `$like` | `{"field": {"$like": "pattern"}}` | String | SQL LIKE 模式匹配。`%` 匹配任意字符序列，`_` 匹配单个字符 |
| `$not_like` | `{"field": {"$not_like": "pattern"}}` | String | NOT LIKE 模式匹配 |
| `$regex` | `{"field": {"$regex": "pattern"}}` | String | 正则表达式匹配 |
| `$contains` | `{"field": {"$contains": "substring"}}` | String | 纯子串包含匹配（不转正则，性能优于 `$regex`） |

### 示例

```json
// LIKE 模式匹配
{"filters": {"name": {"$like": "张%"}}}
// 匹配：张三、张四、张某某
// SQL: WHERE name LIKE '张%'

{"filters": {"email": {"$like": "%@gmail.com"}}}
// SQL: WHERE email LIKE '%@gmail.com'

{"filters": {"code": {"$like": "CN_00%"}}}
// 匹配：CN_001、CN_002（_ 匹配单个字符）

// 正则匹配
{"filters": {"email": {"$regex": "^[a-z]+@example\\.com$"}}}

// 子串包含（推荐用于简单包含查询，性能更好）
{"filters": {"content": {"$contains": "数据库"}}}
// 匹配：任何包含"数据库"的文本
```

> **`$contains` vs `$like` vs `$regex`**：
> - `$contains`：纯子串匹配，不支持通配符，性能最优
> - `$like`：SQL 风格通配符（`%` 和 `_`）
> - `$regex`：完整正则表达式，最灵活但性能最低

---

## 五、范围运算符

| 运算符 | 语法 | 支持类型 | 说明 |
|--------|------|---------|------|
| `$between` | `{"field": {"$between": [min, max]}}` | 数值 | 字段值在 [min, max] 闭区间内 |

### 示例

```json
// 区间查询
{"filters": {"age": {"$between": [18, 65]}}}
// SQL: WHERE age BETWEEN 18 AND 65

// 价格区间
{"filters": {"price": {"$between": [100, 500]}}}
```

> `$between` 等价于 `>=` + `<=` 的组合：
> `{"age": {"$between": [18, 65]}}` ≡ `{"age": {">=": 18, "<=": 65}}`（需用 `$and` 组合）

---

## 六、存在与类型运算符

| 运算符 | 语法 | 支持类型 | 说明 |
|--------|------|---------|------|
| `$is_null` | `{"field": {"$is_null": true/false}}` | 全部 | 字段值是否为 null |
| `$exists` | `{"field": {"$exists": true/false}}` | 全部 | 字段是否存在（true=存在，false=字段缺失） |
| `$type` | `{"field": {"$type": type_name}}` | 全部 | 字段类型检查 |

### 示例

```json
// 查找 phone 不为 null 的记录
{"filters": {"phone": {"$is_null": false}}}
// SQL: WHERE phone IS NOT NULL

// 查找 phone 为 null 的记录
{"filters": {"phone": {"$is_null": true}}}
// SQL: WHERE phone IS NULL

// 查找有 extra 字段的记录
{"filters": {"extra": {"$exists": true}}}

// 查找没有 extra 字段的记录
{"filters": {"extra": {"$exists": false}}}

// 类型检查
{"filters": {"tags": {"$type": "array"}}}
// type_name: "null" | "bool" | "number" | "string" | "array" | "object"

// 组合使用：存在且不为 null
{
  "filters": {
    "email": {"$exists": true},
    "email": {"$is_null": false}
  }
}
```

---
## 七、数组运算符

| 运算符 | 语法 | 支持类型 | 说明 |
|--------|------|---------|------|
| `$all` | `{"field": {"$all": [v1, v2, ...]}}` | Array | 数组包含所有指定元素 |
| `$size` | `{"field": {"$size": n}}` | Array | 数组长度等于 n |

### 示例

```json
// 查找 tags 同时包含 "rust" 和 "db" 的记录
{"filters": {"tags": {"$all": ["rust", "db"]}}}

// 查找 tags 恰好有 3 个元素的记录
{"filters": {"tags": {"$size": 3}}}
```

---
## 八、逻辑组合运算符

逻辑运算符用于组合多个条件，实现 AND/OR/NOT 逻辑。

| 运算符 | 语法 | 说明 |
|--------|------|------|
| `$and` | `{"$and": [{条件1}, {条件2}, ...]}` | 所有条件都满足（AND） |
| `$or` | `{"$or": [{条件1}, {条件2}, ...]}` | 任一条件满足（OR） |
| `$not` | `{"$not": {条件}}` | 条件取反（NOT） |
| `$nor` | `{"$nor": [{条件1}, {条件2}, ...]}` | 所有条件都不满足（NOR） |

> **顶层默认 AND**：filters 对象中的多个键值对默认为 AND 关系，无需显式写 `$and`。

### 示例

```json
// 默认 AND（无需 $and）
{
  "filters": {
    "age": {">": 20},
    "city": "北京",
    "status": "active"
  }
}
// SQL: WHERE age > 20 AND city = '北京' AND status = 'active'

// OR
{
  "filters": {
    "$or": [
      {"age": {">": 30}},
      {"city": "北京"}
    ]
  }
}
// SQL: WHERE age > 30 OR city = '北京'

// NOT
{
  "filters": {
    "$not": {"city": "北京"}
  }
}
// SQL: WHERE NOT city = '北京'

// NOT IN（用 $not 包裹 $in）
{
  "filters": {
    "$not": {"status": {"$in": ["banned", "deleted"]}}
  }
}
// SQL: WHERE status NOT IN ('banned', 'deleted')
```

---

## 九、复合过滤示例

### 多条件 AND + OR 嵌套

```json
{
  "filters": {
    "status": "active",
    "$or": [
      {"age": {"<": 18}},
      {"age": {">": 65}}
    ],
    "city": {"$in": ["北京", "上海"]}
  }
}
// SQL: WHERE status = 'active'
//      AND (age < 18 OR age > 65)
//      AND city IN ('北京', '上海')
```

### 文本搜索 + 数值范围组合

```json
{
  "filters": {
    "name": {"$contains": "张"},
    "age": {"$between": [20, 40]},
    "email": {"!=": null},
    "$not": {"status": {"$in": ["banned", "deleted"]}}
  }
}
// SQL: WHERE name LIKE '%张%'
//      AND age BETWEEN 20 AND 40
//      AND email IS NOT NULL
//      AND status NOT IN ('banned', 'deleted')
```

### 多字段范围 + 显式 AND

```json
{
  "filters": {
    "$and": [
      {"price": {">=": 100}},
      {"price": {"<=": 500}},
      {"stock": {">": 0}}
    ]
  }
}
// SQL: WHERE price >= 100 AND price <= 500 AND stock > 0
```

---

## 十、点号跨表过滤

filters 的 key 支持点号路径，用于跨表（关联表）过滤和嵌套 JSON 对象字段过滤。

### 多表关联过滤

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age", "orders.amount"],
  "filters": {
    "age": {">=": 18},
    "orders.status": "completed",
    "orders.amount": {">": 1000},
    "addresses.is_default": true
  }
}
// 跨表过滤：点号前缀指定关联表字段
// SQL: WHERE users.age >= 18
//      AND orders.status = 'completed'
//      AND orders.amount > 1000
//      AND addresses.is_default = true
```

### 嵌套对象字段过滤

```json
{
  "operation": "query",
  "table": "users",
  "filters": {
    "address.city": "北京",
    "address.zipcode": {"$like": "100%"}
  }
}
// 嵌套 JSON 对象内部字段过滤
// users 表中 address 字段为 JSON：{"city": "北京", "zipcode": "100000"}
```

---

## 十一、与 SQL 对照表

| DSQP v1.5 运算符 | SQL 等价 | 说明 |
|-------------|---------|------|
| `{"field": value}` | `field = value` | 等于（简写） |
| `{"field": {"=": value}}` | `field = value` | 等于（显式） |
| `{"field": {"!=": value}}` | `field != value` / `field <> value` | 不等于 |
| `{"field": {">": n}}` | `field > n` | 大于 |
| `{"field": {">=": n}}` | `field >= n` | 大于等于 |
| `{"field": {"<": n}}` | `field < n` | 小于 |
| `{"field": {"<=": n}}` | `field <= n` | 小于等于 |
| `{"field": {"$in": [...]}}` | `field IN (...)` | 在列表中 |
| `{"$not": {"field": {"$in": [...]}}}` | `field NOT IN (...)` | 不在列表中 |
| `{"field": {"$like": "p%"}}` | `field LIKE 'p%'` | 模式匹配 |
| `{"field": {"$not_like": "p%"}}` | `field NOT LIKE 'p%'` | 模式不匹配 |
| `{"field": {"$regex": "p"}}` | `field ~ 'p'`（PostgreSQL） | 正则匹配 |
| `{"field": {"$contains": "s"}}` | `field LIKE '%s%'` | 子串包含 |
| `{"field": {"$between": [a,b]}}` | `field BETWEEN a AND b` | 闭区间 |
| `{"field": {"$is_null": true}}` | `field IS NULL` | 为 null |
| `{"field": {"$is_null": false}}` | `field IS NOT NULL` | 不为 null |
| `{"field": {"$exists": true}}` | `field IS NOT NULL`（近似） | 字段存在 |
| `{"field": {"$type": "array"}}` | `jsonb_typeof(field) = 'array'` | 类型检查 |
| `{"field": {"$all": [a,b]}}` | `a = ANY(field) AND b = ANY(field)` | 数组包含所有 |
| `{"field": {"$size": 3}}` | `jsonb_array_length(field) = 3` | 数组长度 |
| 多个键值对（顶层） | `cond1 AND cond2 AND ...` | 隐式 AND |
| `{"$and": [...]}` | `cond1 AND cond2` | 显式 AND |
| `{"$or": [...]}` | `cond1 OR cond2` | OR |
| `{"$not": {...}}` | `NOT cond` | NOT |
| `{"$nor": [{...}, {...}]}` | `NOT (cond1 OR cond2)` | NOR |

> **MCP 翻译表**：MCP 层自动将数学符号翻译为 `$` 前缀。`>`→`$gt`、`>=`→`$gte`、`<`→`$lt`、`<=`→`$lte`、`=`→`$eq`、`!=`→`$ne`、`in`→`$in`、`like`→`$like`、`and`→`$and`、`or`→`$or`、`not`→`$not`。对话中直接使用数学符号即可。`$` 前缀形式也可使用。

---

> **相关文档**
> - [请求格式](request.md) — DSQP v1.5 请求结构说明
> - [响应格式](response.md) — DSQP v1.5 响应结构说明
> - [错误码](error-codes.md) — 标准错误码与重试策略
> - [DSQP 操作清单](operations.md) — 9 个操作与内部引擎映射
