# Columnar 列存引擎（PAX）

> OLAP 分析引擎。按列存储，支持压缩和零拷贝。

---

## 概述

PKS-DB 的列存引擎用于分析型查询（OLAP），与 Bitcask 行存互补。

```
Bitcask（行存）：适合 OLTP，按行读写
Columnar（列存）：适合 OLAP，按列扫描 + 聚合
```

### 核心特性

| 特性 | 说明 |
|------|------|
| 按列存储 | 每列独立 Block |
| 压缩编码 | Bit-Packing、RLE、Dictionary |
| 零拷贝 | 直接访问列数据，无序列化开销 |
| Zone Map | 每 Block 维护 min/max，过滤加速 |
| 哈希连接 | `columnar_hash_join_i64` / `columnar_hash_join_string` |

---

## 创建列存表

对话：_"创建 analytics 列存表，包含时间戳、事件类型和数值"_

```json
{
  "operation": "query",
  "table": "analytics",
  "action": "columnar_create",
  "data": {
    "columns": [
      {"name": "ts", "type": "int64", "nullable": false},
      {"name": "event_type", "type": "string", "nullable": false},
      {"name": "value", "type": "float64", "nullable": true},
      {"name": "is_active", "type": "bool", "nullable": false}
    ]
  }
}
```

### 列类型

| 类型 | 说明 |
|------|------|
| `int64` | 64 位有符号整数 |
| `float64` | 64 位浮点数 |
| `bool` | 布尔值 |
| `string` | 字符串 |

---

## 插入数据

```json
{
  "operation": "query",
  "table": "analytics",
  "action": "columnar_insert",
  "data": {
    "rows": [
      {"ts": 1234567890, "event_type": "click", "value": 3.14, "is_active": true},
      {"ts": 1234567891, "event_type": "view", "value": null, "is_active": false},
      {"ts": 1234567892, "event_type": "purchase", "value": 29.99, "is_active": true}
    ]
  }
}
```

---

## 列扫描

```json
{
  "operation": "query",
  "table": "analytics",
  "action": "columnar_scan",
  "column": "value"
}
```

---

## 列存聚合

对话：_"统计每种事件类型的平均 value"_

```json
{
  "operation": "query",
  "table": "analytics",
  "action": "columnar_aggregate",
  "column": "value",
  "agg_type": "avg"
}
```

### 聚合类型

| `agg_type` | 说明 |
|------------|------|
| `count` | 行数 |
| `count_non_null` | 非空行数 |
| `sum` | 求和 |
| `avg` | 平均值 |
| `min` | 最小值 |
| `max` | 最大值 |
| `count_distinct` | 去重计数 |

---

## 列存过滤

```json
{
  "operation": "query",
  "table": "analytics",
  "action": "columnar_filter",
  "column": "value",
  "filter_op": "$gt",
  "filter_value": 10.0
}
```

### 过滤运算符

| `filter_op` | 说明 |
|-------------|------|
| `$eq` | 等于 |
| `$ne` / `$neq` | 不等于 |
| `$gt` | 大于 |
| `$gte` | 大于等于 |
| `$lt` | 小于 |
| `$lte` | 小于等于 |

---

## 行存 vs 列存

| 维度 | Bitcask（行存） | Columnar（列存） |
|------|----------------|------------------|
| 适用场景 | OLTP，点查/更新 | OLAP，扫描/聚合 |
| 写入性能 | 高 | 中 |
| 扫描性能 | 低（读全行） | 高（只读一列） |
| 压缩 | 无 | Bit-Packing/RLE/Dictionary |
| 事务 | ACID | 无 |

---

## 当前状态

🟡 **Partial** — 读、写、扫描、聚合、过滤全部可用。哈希连接算法已实现但尚未接入 Block 格式。
