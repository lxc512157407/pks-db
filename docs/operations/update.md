# 更新数据（update）

`update` 操作按过滤条件查找匹配记录，并修改其字段值。支持普通赋值、原子运算（自增/自减/乘除）和多字段同时更新。更新后自动同步向量索引和全文索引。

!!! info "更新与 TTL"
    `update` 会自动跳过已过期的 TTL 记录。

---

## 一、基本更新

使用 `filters` 定位记录，用 `data` 指定新值：

```json
{
  "operation": "update",
  "table": "users",
  "filters": {"name": "张三"},
  "data": {"age": 26, "city": "深圳"}
}
```

`data` 返回更新后的完整记录，`total` 表示更新的记录数。

---

## 二、过滤条件（数学运算符）

`filters` 使用 DSQP v1.5 数学符号运算符：

```json
{
  "operation": "update",
  "table": "users",
  "filters": {"age": {">=": 18}, "status": "active"},
  "data": {"verified": true}
}
```

| 运算符 | 示例 | 说明 |
|--------|------|------|
| `>` | `{"age": {">": 25}}` | 大于 |
| `>=` | `{"age": {">=": 18}}` | 大于等于 |
| `<` | `{"age": {"<": 60}}` | 小于 |
| `<=` | `{"price": {"<=": 99.9}}` | 小于等于 |
| `!=` | `{"status": {"!=": "deleted"}}` | 不等于 |
| `$in` | `{"city": {"$in": ["北京", "上海"]}}` | 在列表中 |

---

## 三、原子操作（$add / $sub 等）

对于数值字段，支持原子运算符，在原值基础上进行加减乘除，**并发安全**：

| 运算符 | 含义 | 示例 | 效果 |
|--------|------|------|------|
| `$set` | 设置新值 | `{"price": {"$set": 99.9}}` | `price = 99.9` |
| `$add` | 加法 | `{"balance": {"$add": 100}}` | `balance += 100` |
| `$sub` | 减法 | `{"stock": {"$sub": 1}}` | `stock -= 1` |
| `$mul` | 乘法 | `{"price": {"$mul": 1.1}}` | `price *= 1.1` |
| `$div` | 除法 | `{"total": {"$div": 2}}` | `total /= 2` |
| `$inc` | 自增 1 | `{"views": {"$inc": 1}}` | `views += 1` |
| `$unset` | 删除字段 | `{"temp": {"$unset": true}}` | 移除字段 |

```json
{
  "operation": "update",
  "table": "products",
  "filters": {"id": 42},
  "data": {"views": {"$add": 1}, "stock": {"$sub": 1}}
}
```

!!! warning "原子运算仅对数值字段有效"
    `$add` / `$sub` / `$mul` / `$div` 要求目标字段为数值类型。

---

## 四、条件更新

结合过滤运算符实现精确的条件更新——只有满足条件的记录才会被修改：

```json
{
  "operation": "update",
  "table": "products",
  "filters": {
    "category": "electronics",
    "price": {">": 1000},
    "stock": {">": 0}
  },
  "data": {"price": {"$mul": 0.9}}
}
```

将 **电子类、价格大于 1000 且有库存** 的商品价格打 9 折。

---

## 五、多字段更新

一次更新可以同时修改多个字段，普通赋值和原子运算符可以混用：

```json
{
  "operation": "update",
  "table": "users",
  "filters": {"id": 1},
  "data": {
    "city": "上海",
    "age": {"$add": 1},
    "login_count": {"$inc": 1},
    "last_login": "2026-06-14"
  }
}
```

!!! info "混合模式检测"
    系统自动检测 `data` 中是否包含原子运算符，使用对应的更新路径。两种路径可以在同一次请求中混合使用。

---

## 六、响应格式

```json
{
  "status": "success",
  "operation": "update",
  "table": "users",
  "data": [{}],
  "total": 1
}
```

!!! tip "没有匹配记录？"
    如果过滤条件没有匹配任何记录，`total` 为 `0`，`data` 为空数组，`status` 仍为 `"success"`。

!!! info "自动索引同步"
    更新后，系统自动清理旧索引并重建新索引（向量索引 + 全文索引）。

---

## 相关文档

- [操作总览](overview.md)
- [查询数据（query）](select.md)
- [插入数据（insert）](insert.md)
- [删除数据（delete）](delete.md)
