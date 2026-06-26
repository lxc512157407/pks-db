# MCP 工具详解

> PKS-DB MCP Server 暴露 5 个工具。AI Agent 通过它们操作数据库。

---

## 工具一览

| 工具名 | 用途 | 对应 DSQP 操作 |
|--------|------|---------------|
| `dsqp_execute` | 执行 DSQP 操作 | query / insert / update / delete / transact / memory / watch / graph / actuate |
| `create_table` | 创建新表 | create_table |
| `list_tables` | 列出所有表及 Schema | list_tables |
| `get_stats` | 获取系统统计 | metrics |
| `admin` | 管理操作 | backup / restore |

---

## 1. dsqp_execute — 通用操作

AI Agent 最主要的工具。接收一个 DSQP JSON 对象，返回 JSON 结果。

### 参数

```json
{
  "operation": "query | insert | update | delete | transact | memory | watch | graph | actuate",
  "table": "表名",
  "select": ["字段名", ...],
  "filters": { ... },
  "page": 1,
  "page_size": 20,
  "order_by": [{"field": "字段", "dir": "asc|desc"}],
  "data": { ... },
  "aggregate": { ... },
  "group_by": ["字段"],
  "query_text": "搜索文本",
  "vector": [0.1, 0.2, ...],
  "top_k": 10
}
```

> 不同 operation 使用不同参数子集。详见 [API 参考](../reference/api.md)。

---

## 2. create_table — 建表

### 参数

```json
{
  "table_name": "表名",
  "fields": [
    {"name": "字段名", "field_type": "i64|f64|string|bool|bytes|json", "primary_key": true, "indexed": true, "zone_map": true}
  ],
  "relations": {
    "关系名": {
      "target_table": "目标表",
      "key": "外键",
      "target_key": "目标键",
      "access": "auto|explicit|private"
    }
  },
  "if_not_exists": true
}
```

### 示例

```json
{
  "table_name": "users",
  "fields": [
    {"name": "id", "field_type": "i64", "primary_key": true},
    {"name": "name", "field_type": "string"},
    {"name": "age", "field_type": "i64", "indexed": true},
    {"name": "embedding", "field_type": "vector", "dimension": 768}
  ],
  "if_not_exists": true
}
```

---

## 3. list_tables — 列出所有表

无参数。

```json
{}
```

**响应**：

```json
{
  "tables": [
    {"name": "users", "fields": [{"name": "id", "field_type": "i64", "primary_key": true}, ...]},
    {"name": "articles", "fields": [...]}
  ]
}
```

---

## 4. get_stats — 系统统计

无参数。

```json
{}
```

**响应**：

```json
{
  "total_tables": 5,
  "total_rows": 125000,
  "storage_size_bytes": 47185920,
  "cache_hit_rate": 0.87,
  "uptime_seconds": 86400
}
```

---

## 5. admin — 管理操作

```json
{
  "action": "backup | restore",
  "params": {}
}
```

### backup

```json
{"action": "backup", "params": {"path": "./backup"}}
```

### restore

```json
{"action": "restore", "params": {"path": "./backup"}}
```

---

## MCP 工具在 AI 对话中的表现

用户说一句自然语言，AI 自动选工具调参数：

| 用户说 | AI 调用 |
|--------|---------|
| "创建 users 表" | `create_table` |
| "查询年龄大于 20 的用户" | `dsqp_execute` (query) |
| "插入一条数据" | `dsqp_execute` (insert) |
| "有多少张表" | `list_tables` |
| "数据库状态" | `get_stats` |
