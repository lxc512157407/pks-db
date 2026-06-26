# 条件过滤

> PKS-DB 支持 22 个过滤运算符。日常使用只需记住 5 个，其余按需查阅。
>
> 完整运算符列表见：[过滤运算符参考](../reference/operators.md)

---

## 日常 5 大运算符

这是日常 90% 场景会用到的：

| 运算符 | 含义 | 对话示例 |
|--------|------|---------|
| `>` | 大于 | "年龄大于 20" → `{"age": {">": 20}}` |
| `<` | 小于 | "价格小于 100" → `{"price": {"<": 100}}` |
| `=` | 等于（简写） | "城市是北京" → `{"city": "北京"}` |
| `!=` | 不等于 | "状态不是删除" → `{"status": {"!=": "deleted"}}` |
| `$in` | 在列表中 | "城市是北京或上海" → `{"city": {"$in": ["北京","上海"]}}` |

---

## 常用组合模式

### 模式 1：AND 组合（默认）

顶层多个条件自动 AND。不需要写 `$and`。

对话：_"查询年龄 20-30 之间、城市是北京的活跃用户"_

```json
{
  "filters": {
    "age": {">": 20, "<": 30},
    "city": "北京",
    "status": "active"
  }
}
```

### 模式 2：OR 组合

对话：_"查询状态是 active 或 pending 的用户"_

```json
{
  "filters": {
    "$or": [
      {"status": "active"},
      {"status": "pending"}
    ]
  }
}
```

### 模式 3：NOT 排除

对话：_"排除状态为 deleted 和 banned 的用户"_

```json
{
  "filters": {
    "status": {"$nin": ["deleted", "banned"]}
  }
}
```

### 模式 4：LIKE 模糊匹配

对话：_"搜索名字以 '张' 开头的用户"_

```json
{
  "filters": {"name": {"$like": "张%"}}
}
```

| 通配符 | 含义 | 示例 |
|--------|------|------|
| `%` | 任意字符 | `"张%"` → 张开头；`"%gmail%"` → 包含 gmail |
| `_` | 单个字符 | `"张_"` → 张 + 一个字符 |

> 简单子串包含用 `$contains` 性能更好：`{"content": {"$contains": "数据库"}}`

### 模式 5：BETWEEN 区间

对话：_"查询价格 100-500 之间的商品"_

```json
{
  "filters": {"price": {"$between": [100, 500]}}
}
```

等价于 `price >= 100 AND price <= 500`。

### 模式 6：IS NULL / IS NOT NULL

对话：_"查询没有填写手机号的用户"_ / _"查询填写了手机号的用户"_

```json
// 为 null
{"filters": {"phone": {"$is_null": true}}}

// 不为 null
{"filters": {"phone": {"$is_null": false}}}
```

### 模式 7：正则匹配

```json
{"filters": {"email": {"$regex": "@gmail\\.com$"}}}
```

> 正则性能低于 `$contains` 和 `$like`，仅在需要复杂模式时使用。

### 模式 8：数组操作

```json
// tags 同时包含 "rust" 和 "db"
{"filters": {"tags": {"$all": ["rust", "db"]}}}

// tags 恰好有 3 个元素
{"filters": {"tags": {"$size": 3}}}
```

---

## 高级组合

### 嵌套 AND + OR

对话：_"查询北京或上海、且年龄小于 18 或大于 65 的用户"_

```json
{
  "filters": {
    "city": {"$in": ["北京", "上海"]},
    "$or": [
      {"age": {"<": 18}},
      {"age": {">": 65}}
    ]
  }
}
```

### NOT 包裹复杂条件

对话：_"排除北京和上海的用户"_

```json
{
  "filters": {
    "$not": {"city": {"$in": ["北京", "上海"]}}
  }
}
```

### 跨表过滤

在关联表上过滤——用点号 `表名.字段名`：

```json
{
  "filters": {
    "users.city": "北京",
    "orders.amount": {">": 1000}
  }
}
```

> 需先[定义表间关系](table-relations.md)。详见 [表关联查询](table-relations.md)。

---

## 运算符速查

全部 22 个运算符详见 [过滤运算符参考](../reference/operators.md)。

| 常用度 | 运算符 |
|--------|--------|
| 必会 | `>` `<` `=` `!=` `$in` |
| 常用 | `$like` `$between` `$or` `$and` `$not` `$contains` |
| 进阶 | `$nin` `$not_like` `$regex` `$is_null` `$exists` `$nor` |
| 数组 | `$all` `$size` |
| 类型 | `$type` |

---

## 下一步

- [表关联查询](table-relations.md)
- [聚合统计](aggregation.md)
- [过滤运算符完整参考](../reference/operators.md)
