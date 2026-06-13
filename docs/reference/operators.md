# 过滤运算符（Filter Operators）

> DSQP 协议 v1.5 · 参考文档
> 源码定义：`src/protocol/filter.rs`

本文档列出 DSQP v1.5 `filters` 字段支持的全部运算符。v1.5 统一使用**数学符号**作为比较运算符（`>`、`>=`、`<`、`<=`、`=`、`!=`），不再使用 `$gt`/`$gte`/`$lt`/`$lte`/`$eq`/`$ne` 形式。

---

## 目录

- [一、运算符总览](#一运算符总览)
- [二、比较运算符（数学符号）](#二比较运算符数学符号)
- [三、集合运算符](#三集合运算符)
- [四、文本运算符](#四文本运算符)
- [五、范围运算符](#五范围运算符)
- [六、逻辑组合运算符](#六逻辑组合运算符)
- [七、复合过滤示例](#七复合过滤示例)
- [八、点号跨表过滤](#八点号跨表过滤)
- [九、与 SQL 对照表](#九与-sql-对照表)

---

## 一、运算符总览

| 类别 | 运算符 | 说明 |
|------|--------|------|
| 比较 | `>` `>=` `<` `<=` `=` `!=` | 大于 / 大于等于 / 小于 / 小于等于 / 等于 / 不等于 |
| 集合 | `$in` | 在列表中 |
| 文本 | `$like` `$regex` `$contains` | LIKE 模式 / 正则 / 子串包含 |
| 范围 | `$between` | 闭区间 `[min, max]` |
| 逻辑 | `$or` `$and` `$not` | 或 / 与 / 非 |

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

> **注意**：v1.5 不再支持 `$gt`、`$gte`、`$lt`、`$lte`、`$eq`、`$ne`。请使用 `>`、`>=`、`<`、`<=`、`=`、`!=`。

---

## 三、集合运算符

| 运算符 | 语法 | 支持类型 | 说明 |
|--------|------|---------|------|
| `$in` | `{"field": {"$in": [v1, v2, ...]}}` | 全部 | 字段值在指定列表中（OR 语义） |

### 示例

```json
// 在列表中
{"filters": {"city": {"$in": ["北京", "上海", "深圳"]}}}
// SQL: WHERE city IN ('北京', '上海', '深圳')

// 数字列表
{"filters": {"id": {"$in": [1, 2, 3, 5, 8]}}}
```

> 若需"不在列表中"的语义，使用 `$not` 包裹 `$in`：`{"$not": {"status": {"$in": ["deleted", "banned"]}}}`。

---

## 四、文本运算符

| 运算符 | 语法 | 支持类型 | 说明 |
|--------|------|---------|------|
| `$like` | `{"field": {"$like": "pattern"}}` | String | SQL LIKE 模式匹配。`%` 匹配任意字符序列，`_` 匹配单个字符 |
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

## 六、逻辑组合运算符

逻辑运算符用于组合多个条件，实现 AND/OR/NOT 逻辑。

| 运算符 | 语法 | 说明 |
|--------|------|------|
| `$and` | `{"$and": [{条件1}, {条件2}, ...]}` | 所有条件都满足（AND） |
| `$or` | `{"$or": [{条件1}, {条件2}, ...]}` | 任一条件满足（OR） |
| `$not` | `{"$not": {条件}}` | 条件取反（NOT） |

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

## 七、复合过滤示例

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

## 八、点号跨表过滤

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

## 九、与 SQL 对照表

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
| `{"field": {"$regex": "p"}}` | `field ~ 'p'`（PostgreSQL） | 正则匹配 |
| `{"field": {"$contains": "s"}}` | `field LIKE '%s%'` | 子串包含 |
| `{"field": {"$between": [a,b]}}` | `field BETWEEN a AND b` | 区间 |
| 多个键值对（顶层） | `cond1 AND cond2 AND ...` | 隐式 AND |
| `{"$and": [...]}` | `cond1 AND cond2` | 显式 AND |
| `{"$or": [...]}` | `cond1 OR cond2` | OR |
| `{"$not": {...}}` | `NOT cond` | NOT |

### v1.4 → v1.5 迁移对照

| v1.4（旧） | v1.5（新） | 说明 |
|-----------|-----------|------|
| `{"field": {"$gt": n}}` | `{"field": {">": n}}` | 大于 |
| `{"field": {"$gte": n}}` | `{"field": {">=": n}}` | 大于等于 |
| `{"field": {"$lt": n}}` | `{"field": {"<": n}}` | 小于 |
| `{"field": {"$lte": n}}` | `{"field": {"<=": n}}` | 小于等于 |
| `{"field": {"$eq": v}}` | `{"field": {"=": v}}` 或 `{"field": v}` | 等于 |
| `{"field": {"$ne": v}}` | `{"field": {"!=": v}}` | 不等于 |
| `{"field": {"$nin": [...]}}` | `{"$not": {"field": {"$in": [...]}}}` | 不在列表中 |

---

> **相关文档**
> - [请求格式](request.md) — DSQP v1.5 请求结构说明
> - [响应格式](response.md) — DSQP v1.5 响应结构说明
> - [错误码](error-codes.md) — 标准错误码与重试策略
> - [DSQP 操作清单](operations.md) — 9 个操作与内部引擎映射
