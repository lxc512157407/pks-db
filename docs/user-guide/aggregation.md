# 聚合统计

> 统计、分组、汇总——5 分钟掌握 PKS-DB 的聚合能力。

---

## 快速一览

| 聚合函数 | 含义 | 对话示例 |
|---------|------|----------|
| `count` | 计数 | "统计 users 表有多少条记录" |
| `count_distinct` | 去重计数 | "统计有多少个不同城市" |
| `sum` | 求和 | "统计所有订单的总金额" |
| `avg` | 平均值 | "计算用户的平均年龄" |
| `max` | 最大值 | "找出最高订单金额" |
| `min` | 最小值 | "找出最低评分" |

---

## 基础聚合

### 计数

对话：_"统计 users 表有多少条记录"_

```json
{
  "operation": "query",
  "table": "users",
  "aggregate": {"type": "count", "field": "id"}
}
```

**响应**：

```json
{"data": [{"count": 1560}], "total": 1}
```

### 求和

对话：_"统计所有订单的总金额"_

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"}
}
```

### 平均值

对话：_"计算用户的平均年龄"_

```json
{
  "operation": "query",
  "table": "users",
  "aggregate": {"type": "avg", "field": "age"}
}
```

### 最值

```json
// 最大值
{"aggregate": {"type": "max", "field": "price"}}

// 最小值
{"aggregate": {"type": "min", "field": "score"}}
```

### 去重计数

对话：_"统计有多少个不同的城市"_

```json
{
  "operation": "query",
  "table": "users",
  "aggregate": {"type": "count_distinct", "field": "city"}
}
```

---

## 分组聚合（GROUP BY）

### 按状态分组统计

对话：_"按订单状态分组，统计每组的数量和总金额"_

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": [
    {"type": "count", "field": "id"},
    {"type": "sum", "field": "amount"}
  ],
  "group_by": ["status"]
}
```

**响应**：

```json
{
  "data": [
    {"status": "completed", "count": 890, "sum": 456000},
    {"status": "pending", "count": 320, "sum": 128000},
    {"status": "cancelled", "count": 45, "sum": 12000}
  ],
  "total": 3
}
```

### 多维分组

对话：_"按城市和状态分组统计用户数"_

```json
{
  "operation": "query",
  "table": "users",
  "aggregate": {"type": "count", "field": "id"},
  "group_by": ["city", "status"]
}
```

---

## 分组过滤（HAVING）

### 只显示符合条件的组

对话：_"按类别分组，只显示总金额超过 1000 的组"_

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"},
  "group_by": ["category"],
  "having": {"sum": {">=": 1000}}
}
```

### 多条件 HAVING

```json
{
  "having": {
    "count": {">": 10},
    "avg": {">=": 4.0}
  }
}
```

---

## 聚合 + 过滤组合

### 先过滤再统计

对话：_"统计北京地区已完成订单的总金额"_

```json
{
  "operation": "query",
  "table": "orders",
  "filters": {
    "city": "北京",
    "status": "completed"
  },
  "aggregate": {"type": "sum", "field": "amount"}
}
```

### 先分组再过滤再排序

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": {"type": "sum", "field": "amount"},
  "group_by": ["category"],
  "having": {"sum": {">": 5000}},
  "order_by": [{"field": "sum", "dir": "desc"}]
}
```

---

## 聚合 + 跨表

对关联字段分组：

```json
{
  "operation": "query",
  "table": "orders",
  "aggregate": [
    {"type": "count", "field": "id"},
    {"type": "sum", "field": "amount"}
  ],
  "group_by": ["users.city"],
  "filters": {"users.status": "active"}
}
```

> 跨表 JOIN 是自动的，按 users.city 分组 → 引擎自动 JOIN users 表

---

## 性能提示

- 大数据集（>10 万行）的聚合会自动使用**近似聚合**（HyperLogLog + 采样），误差 < 2%
- `count(*)` 走 O(1) 快速路径（直接从元数据读取）
- 分组字段加上 `indexed: true` 可加速

---

## 下一步

- [基本 CRUD](basic-crud.md)
- [条件过滤](filtering.md)
- [表关联查询](table-relations.md)
