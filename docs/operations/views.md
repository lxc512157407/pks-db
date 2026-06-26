# 物化视图

> 预计算查询结果，加速复杂聚合。基于 Observer 事件系统增量更新。

---

## 概述

物化视图将复杂查询的结果预先计算并存储。查询视图时直接读取预计算结果——无需重新扫描原始表。

```
普通查询：每次全量扫描 → 计算 → 返回（慢）
物化视图：一次计算 → 存起来 → 增量更新 → 秒级查询（快）
```

---

## 视图类型

| 类型 | 说明 | 示例 |
|------|------|------|
| `projection` | 列投影 | 只保留 id, name, score |
| `filter` | 行过滤 | 只保留 score > 60 |
| `aggregate` | 聚合视图 | 按分类统计 count/sum/avg |

---

## 创建视图

### 投影视图

对话：_"创建 users 表的投影视图，只保留 name 和 age"_

```json
{
  "operation": "query",
  "table": "users",
  "action": "create_view",
  "data": {
    "name": "user_basics",
    "view_type": "projection",
    "fields": ["name", "age"]
  }
}
```

### 过滤视图

对话：_"创建 articles 表的视图，只包含已发布的文章"_

```json
{
  "operation": "query",
  "table": "articles",
  "action": "create_view",
  "data": {
    "name": "published_articles",
    "view_type": "filter",
    "condition": {"status": "published"}
  }
}
```

### 聚合视图

对话：_"创建 orders 表的聚合视图，按状态统计数量和金额"_

```json
{
  "operation": "query",
  "table": "orders",
  "action": "create_view",
  "data": {
    "name": "order_stats",
    "view_type": "aggregate",
    "field": "amount",
    "function": "sum",
    "group_by": "status"
  }
}
```

---

## 查询视图

```json
{
  "operation": "query",
  "table": "user_basics",
  "action": "query_view"
}
```

---

## 视图自动更新

物化视图基于 **Observer 事件系统**增量更新——不是全量重算。

```
源表 insert → Observer 事件 → 视图更新
源表 update → Observer 事件 → 视图刷新
源表 delete → Observer 事件 → 视图移除
```

---

## 删除视图

```json
{
  "operation": "query",
  "table": "user_basics",
  "action": "drop_view"
}
```

---

## Z-set 代数（DBSP）

PKS-DB 视图底层基于 **Z-set 代数**（DBSP 差分计算）：

- 每个元素带权重（`i64`，可为负）
- `add`：并集，权重相加
- `neg`：取反
- `apply_change`：单条增量更新
- `apply_batch`：批量增量更新

这使得视图更新是 O(changes) 而不是 O(all_rows)。

---

## 限制

| 项目 | 状态 |
|------|------|
| 视图持久化 | ❌ 暂不支持，重启后需重建 |
| 多实例隔离 | ⚠️ 当前使用全局静态变量 |
| 复杂 JOIN 视图 | ❌ 暂不支持 |

---

## 当前状态

🟡 **Partial** — 投影和过滤视图可用。聚合视图基于 Observer 事件增量维护。Z-set 核心代数已实现但算子尚未接入查询层。
