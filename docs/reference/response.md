# DSQP v1.5 响应格式

> DSQP 协议 v1.5 · 参考文档
> 源码定义：`src/protocol/response.rs`

所有 DSQP v1.5 操作（通过 MCP `dsqp_execute` 提交）返回统一的响应结构。本文档列出全部响应字段、各类场景的响应示例，以及警告（Warning）和建议（Suggestion）机制。

---

## 目录

- [一、响应字段总览](#一响应字段总览)
- [二、成功响应](#二成功响应)
- [三、错误响应](#三错误响应)
- [四、分页响应](#四分页响应)
- [五、explain 执行计划响应](#五explain-执行计划响应)
- [六、dry_run 预校验响应](#六dry_run-预校验响应)
- [七、警告（Warnings）](#七警告warnings)
- [八、智能建议（Suggestion）](#八智能建议suggestion)
- [九、各操作响应速查](#九各操作响应速查)

---

## 一、响应字段总览

| 字段 | 类型 | 是否可选 | 默认值 | 说明 |
|------|------|---------|--------|------|
| `status` | String | 否 | `"success"` | 响应状态：`"success"` 或 `"error"` |
| `operation` | String | 否 | `""` | 本次响应对应的高层操作名（`query`/`insert`/`update` 等） |
| `table` | String | 否 | `""` | 本次响应对应的表名 |
| `data` | Array&lt;Object&gt; | 否 | `[]` | 结果数据行数组。每行为字段名到值的映射 |
| `total` | Number | 是 | `null` | 符合条件的总记录数（不受分页影响），用于计算总页数 |
| `page` | Number | 是 | `null` | 当前页码（从 1 开始），仅分页查询时返回 |
| `page_size` | Number | 是 | `null` | 每页记录数，仅分页查询时返回 |
| `has_more` | Boolean | 是 | `null` | 是否还有更多数据（判断是否到达末页） |
| `error` | String | 是 | `null` | 人类可读的错误描述（status 为 error 时存在） |
| `error_code` | String | 是 | `null` | 标准化错误码，详见 [错误码](error-codes.md) |
| `retryable` | Boolean | 是 | `null` | 是否可重试。`true`=可不修改请求直接重试 |
| `suggestion` | Object | 是 | `null` | 智能修正建议（含修正后的完整请求） |
| `warnings` | Array&lt;Object&gt; | 否 | `[]` | 非阻塞警告列表（不影响 status 为 success） |
| `explain` | Object | 是 | `null` | 执行计划详情（explain=true 时返回） |
| `valid` | Boolean | 是 | `null` | 校验结果（dry_run=true 时返回） |
| `trace_id` | String | 是 | `null` | 链路追踪 ID，与请求中的 trace_id 一致 |

---

## 二、成功响应

### 基本查询成功

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [
    {"name": "张三", "age": 25},
    {"name": "李四", "age": 30}
  ],
  "total": 2,
  "trace_id": "trace-abc-123"
}
```

### 写入成功

```json
{
  "status": "success",
  "operation": "insert",
  "table": "users",
  "data": [
    {"name": "张三", "age": 25, "id": 101}
  ],
  "total": 1,
  "trace_id": "trace-insert-042"
}
```

### 删除成功

```json
{
  "status": "success",
  "operation": "delete",
  "table": "users",
  "data": [],
  "total": 3,
  "trace_id": "trace-del-007"
}
```

> `total` 在删除/更新操作中表示受影响的行数。

### 聚合成功

```json
{
  "status": "success",
  "operation": "query",
  "table": "orders",
  "data": [
    {"city": "北京", "sum_amount": 58000},
    {"city": "上海", "sum_amount": 42000}
  ],
  "total": 2,
  "trace_id": "trace-agg-001"
}
```

---

## 三、错误响应

### 基本错误响应

```json
{
  "status": "error",
  "operation": "query",
  "table": "nonexistent_table",
  "data": [],
  "total": null,
  "error": "表 'nonexistent_table' 不存在",
  "error_code": "TABLE_NOT_FOUND",
  "retryable": false,
  "trace_id": "trace-err-001"
}
```

### 带修正建议的错误响应

```json
{
  "status": "error",
  "operation": "query",
  "table": "users",
  "data": [],
  "error": "字段 'amount' 不在表 'users' 中",
  "error_code": "FIELD_NOT_FOUND",
  "retryable": false,
  "suggestion": {
    "message": "'amount' 存在于关联表 'orders'，请使用点号指定",
    "corrected_query": {
      "operation": "query",
      "table": "users",
      "select": ["name", "orders.amount"]
    }
  },
  "trace_id": "trace-err-002"
}
```

### 可重试错误响应

```json
{
  "status": "error",
  "operation": "query",
  "table": "users",
  "data": [],
  "error": "查询执行超时（30秒）",
  "error_code": "TIMEOUT",
  "retryable": true,
  "trace_id": "trace-err-003"
}
```

> `retryable: true` 表示 AI 可以不修改请求直接重试。详见 [错误码](error-codes.md)。

---

## 四、分页响应

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [
    {"name": "张三", "age": 25},
    {"name": "李四", "age": 30}
  ],
  "total": 156,
  "page": 2,
  "page_size": 10,
  "has_more": true,
  "trace_id": "trace-page-002"
}
```

| 字段 | 说明 |
|------|------|
| `total` | 符合条件的总记录数（156 条），不受分页影响 |
| `page` | 当前页码（第 2 页） |
| `page_size` | 每页大小（10 条） |
| `has_more` | `true` 表示还有下一页；`false` 表示已到末页 |

---

## 五、explain 执行计划响应

当请求中 `explain: true` 时，响应不执行实际查询，而是返回执行计划：

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [],
  "explain": {
    "engine": "bitcask_full_scan",
    "index_used": null,
    "estimated_rows": 5000000,
    "estimated_time_ms": 2000,
    "warning": "全表扫描，建议在 name 字段添加全文索引",
    "suggestion": {
      "index_type": "text",
      "field": "name"
    }
  },
  "trace_id": "trace-explain-001"
}
```

### explain 字段说明

| 子字段 | 类型 | 说明 |
|--------|------|------|
| `engine` | String | 选择的执行引擎（如 `bitcask_point_lookup`、`hnsw_search`、`pax_columnar_scan`） |
| `index_used` | String/null | 使用的索引名称，`null` 表示未命中索引 |
| `estimated_rows` | Number | 估算扫描行数 |
| `estimated_time_ms` | Number | 估算执行耗时（毫秒） |
| `warning` | String/null | 性能警告信息 |
| `suggestion` | Object/null | 优化建议（如推荐添加索引） |

---

## 六、dry_run 预校验响应

当请求中 `dry_run: true` 时，只验证请求格式，不执行操作：

### 校验通过

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [],
  "valid": true,
  "warnings": [],
  "trace_id": "trace-dry-001"
}
```

### 校验失败

```json
{
  "status": "error",
  "operation": "query",
  "table": "users",
  "data": [],
  "valid": false,
  "error": "Validation failed",
  "error_code": "INVALID_REQUEST",
  "retryable": false,
  "warnings": [
    {
      "code": "FIELD_NOT_FOUND",
      "message": "'amount' 不在表 'users' 中，存在于 'orders'",
      "fields": ["orders.amount"]
    }
  ],
  "trace_id": "trace-dry-002"
}
```

---

## 七、警告（Warnings）

警告是**非阻塞**的提示信息——即使有警告，`status` 仍为 `"success"`，数据正常返回。警告用于告知 AI 数据可能存在的不精确性或性能问题。

### 警告结构

| 字段 | 类型 | 是否可选 | 说明 |
|------|------|---------|------|
| `code` | String | 否 | 警告码（见下表） |
| `message` | String | 否 | 人类可读的警告描述 |
| `fields` | Array&lt;String&gt; | 是 | 涉及的字段列表（如歧义字段名） |

### 标准警告码

| 警告码 | 触发场景 | 说明 |
|--------|---------|------|
| `AMBIGUOUS_FIELD` | 字段名在多个表中存在 | 数据库已全部返回并用点号区分，但提醒 AI 注意 |
| `RESULT_TRUNCATED` | 结果超过上限（默认 10000 行） | 返回数据被截断，建议增加过滤条件或分页 |
| `TYPE_APPROXIMATE` | 类型自动转换发生 | 如字符串 `"20"` 被转为整数 `20`，提醒 AI 注意类型 |
| `PERFORMANCE_HINT` | 检测到潜在性能问题 | 如全表扫描，建议添加索引 |

### 带警告的成功响应

```json
{
  "status": "success",
  "operation": "query",
  "table": "users",
  "data": [
    {"users.name": "张三", "teachers.name": "张老师"},
    {"users.name": "张四", "teachers.name": "张教授"}
  ],
  "total": 2,
  "warnings": [
    {
      "code": "AMBIGUOUS_FIELD",
      "message": "字段 'name' 在多个表中存在，已全部返回",
      "fields": ["users.name", "teachers.name"]
    }
  ],
  "trace_id": "trace-warn-001"
}
```

### 结果截断警告

```json
{
  "status": "success",
  "operation": "query",
  "table": "logs",
  "data": [],
  "total": 50000,
  "warnings": [
    {
      "code": "RESULT_TRUNCATED",
      "message": "结果超过上限被截断，仅返回 10000 条"
    }
  ],
  "trace_id": "trace-warn-002"
}
```

---

## 八、智能建议（Suggestion）

当 AI 发送的请求有误时，响应中的 `suggestion` 字段提供修正建议，AI 可直接使用 `corrected_query` 重新发送。

### 建议结构

| 字段 | 类型 | 是否可选 | 说明 |
|------|------|---------|------|
| `message` | String | 否 | 修正建议文本（人类可读） |
| `corrected_query` | Object | 是 | 修正后的完整请求 JSON，AI 可直接重发 |

### 字段不存在时的建议

```json
{
  "status": "error",
  "error": "字段 'amount' 不在表 'users' 中",
  "error_code": "FIELD_NOT_FOUND",
  "retryable": false,
  "suggestion": {
    "message": "'amount' 存在于关联表 'orders'，请使用点号指定",
    "corrected_query": {
      "operation": "query",
      "table": "users",
      "select": ["name", "orders.amount"]
    }
  }
}
```

### 操作不支持时的建议

```json
{
  "status": "error",
  "error": "表 'users' 不支持向量搜索（未配置向量字段）",
  "error_code": "OPERATION_NOT_SUPPORTED",
  "retryable": false,
  "suggestion": {
    "message": "请先配置自动向量化，或使用 query + query_text 进行全文检索",
    "corrected_query": {
      "operation": "query",
      "table": "users",
      "query_text": "搜索关键词"
    }
  }
}
```

---

## 九、各操作响应速查

| 操作 | data 内容 | total 含义 | 特殊字段 |
|------|----------|-----------|---------|
| `query`（select） | 查询结果行 | 符合条件总行数 | page, page_size, has_more |
| `query`（aggregate） | 聚合结果（含分组字段） | 分组数 | — |
| `query`（vector/text/hybrid） | 相似度排序结果 | 匹配总数 | — |
| `insert` | 插入的行（含生成 ID） | 插入行数 | — |
| `update` | 更新后的行 | 受影响行数 | — |
| `delete` | 空 `[]` | 删除行数 | — |
| `transact`（saga/pipeline） | 各步骤结果 | 步骤数 | partial_success 状态 |
| `memory`（remember） | 存储确认 | 1 | — |
| `memory`（recall） | 匹配的记忆 | 匹配数 | — |
| `watch` | 变更事件 | 事件数 | since |
| `graph` | 图/三元组结果 | 结果数 | — |
| `actuate` | 动作执行结果 | 1 | — |
| `dry_run`（模式） | 空 `[]` | null | valid, warnings |
| `explain`（模式） | 空 `[]` | null | explain |

---

> **相关文档**
> - [请求格式](request.md) — DSQP v1.5 请求结构说明
> - [过滤运算符](operators.md) — filters 支持的全部运算符（数学符号）
> - [错误码](error-codes.md) — 标准错误码与重试策略
> - [DSQP 操作清单](operations.md) — 9 个操作与内部引擎映射
