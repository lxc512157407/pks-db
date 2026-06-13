# 聚合统计

在 DSQP v1.5 中，聚合统计不再是独立操作，而是通过 `query` 操作的 `aggregate`、`group_by`、`having` 参数实现。

!!! tip "COUNT 快速路径"
    当查询为无过滤、无分组的简单 `COUNT` 时，PKS-DB 走 **O(1) 原子计数器** 快速路径。

---

## 一、聚合函数

通过 `aggregate` 参数指定聚合类型和目标字段：

| `type` | 说明 | 示例 | SQL 等价 |
|--------|------|------|----------|
| `count` | 计数 | `{"type": "count", "field": "id"}` | `COUNT(id)` |
| `sum` | 求和 | `{"type": "sum", "field": "amount"}` | `SUM(amount)` |
| `avg` | 平均值 | `{"type": "avg", "field": "price"}` | `AVG(price)` |
| `max` | 最大值 | `{"type": "max", "field": "score"}` | `MAX(score)` |
| `min` | 最小值 | `{"type": "min", "field": "age"}` | `MIN(age)` |

---

## 二、COUNT 统计

```json
{
  "operation": "query",
  "table": "users",
  "filters": {"status": "active"},
  "aggregate": {"type": "count", "field": "id"}
}
```

**响应：**

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [{"count": 156}],
  "total": 1
}
```

---

## 三、SUM / AVG / MAX / MIN

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"}
}
```

**响应：**

```json
{
  "status": "success",
  "data": [{"sum": 125680.5}],
  "total": 1
}
```

---

## 四、GROUP BY 分组

使用 `group_by` 数组按字段分组：

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"},
  "group_by": ["city"]
}
```

**响应：**

```json
{
  "status": "success",
  "data": [
    {"city": "北京", "sum": 45600.0},
    {"city": "上海", "sum": 38900.0},
    {"city": "深圳", "sum": 41180.5}
  ],
  "total": 3
}
```

!!! tip "多字段分组"
    `group_by` 支持多个字段：`["city", "category"]`，等价于 SQL 的 `GROUP BY city, category`。

---

## 五、HAVING 过滤

使用 `having` 对 **聚合后的结果** 进行过滤，使用数学符号运算符：

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"},
  "group_by": ["user_id"],
  "having": {"sum": {">=": 10000}}
}
```

只返回 **总消费额 ≥ 10000** 的用户。

---

## 六、WHERE 与 HAVING 的区别

`filters`（WHERE）在聚合 **前** 过滤原始记录，`having` 在聚合 **后** 过滤分组结果：

```json
{
  "operation": "query",
  "table": "orders",
  "filters": {"status": "paid"},
  "aggregate": {"type": "sum", "field": "amount"},
  "group_by": ["user_id"],
  "having": {"sum": {">=": 10000}}
}
```

执行流程：先筛选已支付订单 → 按用户分组求和 → 只保留总额 ≥ 10000 的用户。

!!! info "filters vs having"
    - `filters`：作用于原始记录（聚合前）
    - `having`：作用于聚合结果（聚合后）

---

## 七、参数与空值处理

| 参数 | 类型 | 必填 | 说明 |
|------|------|:----:|------|
| `aggregate.type` | `string` | 是 | `count` / `sum` / `avg` / `max` / `min` |
| `aggregate.field` | `string` | 否 | 目标字段名 |
| `group_by` | `array` | 否 | 分组字段列表 |
| `having` | `object` | 否 | 聚合结果后过滤（数学运算符） |

| 聚合类型 | 无匹配数据时的返回值 |
|----------|---------------------|
| `count` | `0` |
| `sum` | `0` |
| `avg` | `0.0` |
| `max` / `min` | `null` |

---

## 相关文档

- [操作总览](overview.md)
- [查询数据（query）](select.md)
- [过滤运算符参考](select.md#二、过滤条件数学运算符)
