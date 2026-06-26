# 删除数据（delete）

`delete` 操作按过滤条件查找匹配记录并删除，同时自动清理关联的向量索引和全文索引。

!!! warning "不可逆操作"
    删除操作 **无法撤销**。在生产环境中执行删除前，建议先用 `query` 确认将删除的记录范围，或使用 `dry_run` 校验过滤条件。

---

## 一、基本删除

使用 `filters` 定位要删除的记录：

```json
{
  "operation": "delete",
  "table": "users",
  "filters": {"name": "张三"}
}
```

**响应：**

```json
{
  "status": "success",
  "operation": "delete",
  "table": "users",
  "data": [],
  "total": 1
}
```

`total` 表示删除的记录数。`data` 始终为空数组（删除不返回记录内容）。

---

## 二、按条件批量删除

结合数学运算符删除满足条件的一批记录：

```json
{
  "operation": "delete",
  "table": "logs",
  "filters": {
    "level": "debug",
    "created_at": {"<": 1718294400}
  }
}
```

上面的操作清理 2024 年 6 月 14 日之前的 debug 日志。

### 运算符参考

| 运算符 | 示例 | 说明 |
|--------|------|------|
| `>` | `{"created_at": {">": 1718294400}}` | 大于 |
| `<` | `{"created_at": {"<": 1718294400}}` | 小于 |
| `>=` | `{"score": {">=": 60}}` | 大于等于 |
| `<=` | `{"score": {"<=": 59}}` | 小于等于 |
| `!=` | `{"status": {"!=": "archived"}}` | 不等于 |
| `$in` | `{"id": {"$in": [1, 2, 3]}}` | 在列表中 |

!!! tip "先查后删"
    对于批量删除，建议先用相同的 `filters` 执行 `query` 确认范围：

    ```json
    // 第一步：确认范围
    {
      "operation": "query",
      "table": "logs",
      "filters": {"level": "debug", "created_at": {"<": 1718294400}},
      "select": ["id"],
      "page": 1,
      "page_size": 5
    }

    // 第二步：确认无误后执行删除
    {
      "operation": "delete",
      "table": "logs",
      "filters": {"level": "debug", "created_at": {"<": 1718294400}}
    }
    ```

---

## 三、删除全部记录

当 `filters` 为空（不提供或为空对象）时，删除表中的 **所有记录**：

```json
{"operation": "delete", "table": "temp_data"}
```

!!! danger "高危操作"
    空 `filters` 会删除表中 **全部记录**，且无法撤销。仅在确认清空整张表时使用。

    生产环境中，建议通过以下方式降低误删风险：

    - 使用 `dry_run: true` 先校验请求
    - 在应用层增加二次确认机制
    - 执行前做好备份

!!! info "安全机制"
    系统内置防护：如果你 **提供了 `filters` 但解析不出有效条件**（例如 key 拼写错误），系统会拒绝执行并返回错误，防止因格式错误导致误删全表。

    ```json
    {
      "status": "error",
      "error": "filters provided but no matching conditions parsed"
    }
    ```

---

## 四、TTL 过期记录

`delete` 操作自动跳过已过期的 TTL 记录（它们在查询层面已不可见）。删除操作只处理 **未过期** 的记录。

---

## 五、Dry Run 校验

设置 `dry_run: true` 只校验过滤条件格式，**不实际执行删除**：

```json
{
  "operation": "delete",
  "table": "logs",
  "filters": {"level": "debug", "created_at": {"<": 1718294400}},
  "dry_run": true
}
```

---

## 六、响应格式

```json
{
  "status": "success",
  "operation": "delete",
  "table": "users",
  "data": [],
  "total": 3
}
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `status` | `string` | `"success"` 或 `"error"` |
| `operation` | `string` | 回显 `"delete"` |
| `table` | `string` | 回显目标表名 |
| `data` | `array` | 始终为空（删除不返回记录） |
| `total` | `integer` | 成功删除的记录数 |

!!! info "自动索引清理"
    删除记录后，系统自动清理该记录对应的向量索引和全文索引，避免产生悬空索引。

---

## 相关文档

- [操作总览](overview.md)
- [查询数据（query）](select.md)
- [插入数据（insert）](insert.md)
- [更新数据（update）](update.md)
