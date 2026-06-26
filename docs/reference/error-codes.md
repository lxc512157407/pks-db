# 错误码（Error Codes）

> DSQP 协议 v1.5 · 参考文档
> 源码定义：`src/protocol/response.rs` → `DsqpErrorCode`

本文档列出 DSQP v1.5 全部标准错误码，包含错误码名称、HTTP 等价状态码、描述、是否可重试、常见原因和修复建议。所有示例均使用 DSQP v1.5 格式（数学符号运算符、`query` 操作）。

---

## 目录

- [一、错误码总览](#一错误码总览)
- [二、4xx 客户端错误](#二4xx-客户端错误)
- [三、5xx 服务端错误](#三5xx-服务端错误)
- [四、可重试错误码详解](#四可重试错误码详解)
- [五、向后兼容别名](#五向后兼容别名)
- [六、错误处理最佳实践](#六错误处理最佳实践)

---

## 一、错误码总览

| 类别 | 数量 | retryable | 说明 |
|------|------|-----------|------|
| 4xx 客户端错误 | 23 个 | 大部分不可重试（仅 CONFIRM_REQUIRED、RATE_LIMITED 可重试） | 请求有误，需修改后重发 |
| 5xx 服务端错误 | 5 个 | 全部可重试 | 服务端临时故障，可直接重试 |

**可重试错误码一览**（共 8 个）：

| 错误码 | 类别 | 重试策略 |
|--------|------|---------|
| `CONFIRM_REQUIRED` | 4xx | 携带 confirm 令牌重试 |
| `ENGINE_ERROR` | 5xx | 指数退避重试 |
| `TIMEOUT` | 5xx | 指数退避重试 |
| `SERVICE_UNAVAILABLE` | 5xx | 指数退避重试 |
| `CACHE_STALE` | 5xx | 重新发起查询 |
| `RATE_LIMITED` | 4xx | 等待后重试 |
| `TRANSACTION_CONFLICT` | 5xx | 立即重试 |
| `TRANSACTION_TIMEOUT` | 5xx | 指数退避重试 |

---

## 二、4xx 客户端错误

### 表 / 字段 / 操作类

| 错误码 | HTTP 等价 | 描述 | retryable | 常见原因 | 修复建议 |
|--------|----------|------|-----------|---------|---------|
| `TABLE_NOT_FOUND` | 404 | 表不存在 | false | 表名拼写错误；表未创建；表已被删除 | 检查表名拼写；通过 `list_tables` 确认表是否存在 |
| `FIELD_NOT_FOUND` | 404 | 字段不存在 | false | 字段名拼写错误；字段在关联表中未用点号指定 | 检查字段名；使用 `table.field` 点号格式指定关联表字段 |
| `OPERATION_NOT_SUPPORTED` | 405 | 操作不支持 | false | 对该表执行了不支持的操作（如对无向量字段的表执行向量搜索） | 检查表配置；使用支持的操作替代 |
| `NOT_SUPPORTED` | 501 | 版本协商不匹配 | false | 请求的协议版本或功能在当前服务端不支持 | 降低协议版本或联系管理员升级 |

### 请求格式类

| 错误码 | HTTP 等价 | 描述 | retryable | 常见原因 | 修复建议 |
|--------|----------|------|-----------|---------|---------|
| `INVALID_FILTER` | 400 | 过滤条件格式错误 | false | 运算符拼写错误；filters 结构不合法；使用了已废弃的 `$gt`/`$gte` 等 | 检查 filters 格式，改用数学符号 `>`/`>=`/`<`/`<=`/`=`/`!=`，参考 [过滤运算符](operators.md) |
| `INVALID_TYPE` | 400 | 类型不匹配（自动转换失败） | false | 字段类型与值类型不兼容且无法自动转换 | 检查字段类型定义，提供正确类型的值 |
| `MISSING_REQUIRED` | 400 | 缺少必填参数 | false | 未提供 operation、table 等必填字段 | 补充缺少的必填字段 |
| `INVALID_REQUEST` | 400 | 请求格式不合法 | false | JSON 格式错误；必填字段缺失；dry_run 校验失败 | 检查请求 JSON 格式和字段完整性 |

### 数据约束类

| 错误码 | HTTP 等价 | 描述 | retryable | 常见原因 | 修复建议 |
|--------|----------|------|-----------|---------|---------|
| `DUPLICATE_KEY` | 409 | 主键冲突 | false | insert 时主键已存在 | 使用含主键的 insert（upsert 语义）；或先 delete 再 insert |
| `NOT_FOUND` | 404 | 目标数据不存在 | false | update/delete 操作的过滤条件未匹配任何记录 | 检查过滤条件是否正确 |
| `FOREIGN_KEY_VIOLATION` | 409 | 外键约束违反 | false | 插入/更新的外键值在关联表中不存在 | 先确保关联表存在对应记录 |
| `NOT_NULL_VIOLATION` | 400 | 非空约束违反 | false | 未提供必填（NOT NULL）字段的值 | 补充所有非空字段的值 |

### 事务类

| 错误码 | HTTP 等价 | 描述 | retryable | 常见原因 | 修复建议 |
|--------|----------|------|-----------|---------|---------|
| `TRANSACTION_NOT_FOUND` | 404 | 事务不存在 | false | begin/commit/rollback 使用了不存在的事务 ID | 检查事务 ID 是否正确；事务可能已超时 |
| `TRANSACTION_CONFLICT` | 409 | 事务冲突 | **true** | 并发事务修改了相同数据（乐观锁冲突） | 立即重试（通常第二次能成功） |
| `TRANSACTION_TIMEOUT` | 408 | 事务超时 | **true** | 事务执行超过 30 秒上限 | 减少事务步骤数；或拆分为多个小事务 |

### 安全 / 权限类

| 错误码 | HTTP 等价 | 描述 | retryable | 常见原因 | 修复建议 |
|--------|----------|------|-----------|---------|---------|
| `ACTION_NOT_ALLOWED` | 403 | actuate 操作不在白名单中 | false | 尝试执行未注册的 actuate 动作 | 联系管理员将动作加入白名单 |
| `SSRF_BLOCKED` | 403 | 目标地址被安全策略拦截 | false | actuate 的 http_request 目标为内网地址 | 使用公网地址；内网地址需管理员配置白名单 |
| `CONFIRM_REQUIRED` | 449 | 敏感操作需要二次确认 | **true** | admin/backup/actuate(device) 操作未携带 confirm 令牌 | 使用响应中的 confirm_token 重新发送请求 |

### 容量 / 限制类

| 错误码 | HTTP 等价 | 描述 | retryable | 常见原因 | 修复建议 |
|--------|----------|------|-----------|---------|---------|
| `CAPACITY_EXCEEDED` | 413 | 超出容量限制 | false | 单次请求体超过 1MB 等容量限制 | 减小请求体积；分批处理 |
| `BATCH_LIMIT_EXCEEDED` | 413 | 超过批量操作上限 | false | 单次 insert 超过 10000 行；transact 超过 20 步 | 减小批量大小；分多次提交 |
| `VECTOR_DIM_LIMIT` | 413 | 向量维度超过上限 | false | 向量维度超过 4096 维上限 | 降低向量维度；或联系管理员调整上限 |
| `RESULT_TRUNCATED` | 413 | 结果超过上限被截断 | false | 查询返回行数超过 10000 行强制上限 | 增加过滤条件缩小范围；使用分页 |
| `RATE_LIMITED` | 429 | 请求频率超过限制 | **true** | 单 Agent 每秒请求超过 100 QPS | 降低请求频率；使用指数退避重试 |

---

## 三、5xx 服务端错误

| 错误码 | HTTP 等价 | 描述 | retryable | 常见原因 | 修复建议 |
|--------|----------|------|-----------|---------|---------|
| `ENGINE_ERROR` | 500 | 存储引擎内部错误 | **true** | Bitcask/PAX/HNSW 引擎内部异常；磁盘 I/O 错误 | 指数退避重试；若持续失败联系管理员检查磁盘 |
| `TIMEOUT` | 504 | 执行超时 | **true** | 查询执行超过超时限制（默认 30 秒） | 指数退避重试；优化查询（加索引/缩小范围） |
| `SERVICE_UNAVAILABLE` | 503 | 服务暂时不可用 | **true** | 服务正在重启；资源耗尽（内存/连接池满） | 指数退避重试；等待服务恢复 |
| `CACHE_STALE` | 5xx | 缓存失效 | **true** | 游标分页的 cursor 失效（排序字段被修改或 schema 变更） | 重新发起查询获取新的 cursor |
| `INTERNAL_ERROR` | 500 | 内部错误 | false | 未预期的内部异常（兜底错误码） | 检查错误详情；联系管理员排查日志 |
| `Unknown(s)` | — | 未知错误码（保留原值） | false | 反序列化到当前版本不认识的错误码（如新版本新增的码） | 检查错误码字符串；升级客户端版本 |

---

## 四、可重试错误码详解

以下 8 个错误码的 `retryable` 为 `true`，AI 可不修改请求直接重试：

| 错误码 | 推荐重试策略 | 最大重试次数 | 重试间隔 |
|--------|-------------|-------------|---------|
| `CONFIRM_REQUIRED` | 携带 confirm 令牌重试 | 1 次 | 立即 |
| `RATE_LIMITED` | 指数退避 | 5 次 | 1s → 2s → 4s → 8s → 16s |
| `TRANSACTION_CONFLICT` | 立即重试 | 3 次 | 立即（冲突通常瞬间解决） |
| `TRANSACTION_TIMEOUT` | 指数退避 | 3 次 | 5s → 10s → 20s |
| `ENGINE_ERROR` | 指数退避 | 3 次 | 1s → 2s → 4s |
| `TIMEOUT` | 指数退避 | 3 次 | 5s → 10s → 20s |
| `SERVICE_UNAVAILABLE` | 指数退避 | 5 次 | 2s → 4s → 8s → 16s → 32s |
| `CACHE_STALE` | 重新发起查询 | 1 次 | 立即（需重新获取 cursor） |

### 重试伪代码

```
function executeWithRetry(request, maxRetries):
    for attempt in range(maxRetries):
        response = send(request)
        if response.status == "success":
            return response
        if response.retryable == false:
            return response  // 不可重试，直接返回
        // 可重试错误
        if response.error_code == "CONFIRM_REQUIRED":
            request.confirm = response.confirm_token
            continue
        sleep(calculateBackoff(attempt, response.error_code))
    return lastResponse
```

---

## 五、向后兼容别名

DSQP 支持旧的错误码命名格式，自动映射到新标准码。以下别名在反序列化时被接受：

| 旧别名（snake_case / PascalCase） | 标准错误码 |
|----------------------------------|-----------|
| `table_not_found` / `TableNotFound` | `TABLE_NOT_FOUND` |
| `field_not_found` / `FieldNotFound` | `FIELD_NOT_FOUND` |
| `invalid_filter` / `InvalidFilter` | `INVALID_FILTER` |
| `type_mismatch` / `TypeMismatch` | `INVALID_TYPE` |
| `validation_failed` / `ValidationFailed` | `MISSING_REQUIRED` |
| `unique_violation` / `UniqueViolation` | `DUPLICATE_KEY` |
| `not_null_violation` / `NotNullViolation` | `NOT_NULL_VIOLATION` |
| `foreign_key_violation` / `ForeignKeyViolation` | `FOREIGN_KEY_VIOLATION` |
| `transaction_not_found` / `TransactionNotFound` | `TRANSACTION_NOT_FOUND` |
| `transaction_conflict` / `TransactionConflict` | `TRANSACTION_CONFLICT` |
| `transaction_timeout` / `TransactionTimeout` | `TRANSACTION_TIMEOUT` |
| `storage_error` / `StorageError` | `ENGINE_ERROR` |
| `permission_denied` / `PermissionDenied` | `ACTION_NOT_ALLOWED` |
| `invalid_operation` / `InvalidOperation` | `OPERATION_NOT_SUPPORTED` |
| `invalid_request` / `InvalidRequest` | `INVALID_REQUEST` |
| `capacity_exceeded` / `CapacityExceeded` | `CAPACITY_EXCEEDED` |
| `internal_error` / `InternalError` | `INTERNAL_ERROR` |
| 未知错误码 | `Unknown(原始字符串)` — PR6 修复：保留原始码值，不再静默降级为 INTERNAL_ERROR |

> **序列化方向**：响应中始终输出标准 SCREAMING_SNAKE_CASE 格式。旧格式仅在请求解析时被接受（向后兼容）。

---

## 六、错误处理最佳实践

### 6.1 AI Agent 错误处理流程

```
收到响应
  │
  ├── status == "success" → 处理 data
  │
  └── status == "error"
        │
        ├── 有 suggestion? → 使用 corrected_query 重新发送
        │
        ├── retryable == true? → 按重试策略重试
        │
        └── retryable == false? → 报告错误给用户
```

### 6.2 常见错误处理示例

**字段不存在（FIELD_NOT_FOUND）**：
```json
// 请求（错误：amount 在关联表 orders 中）
{
  "operation": "query",
  "table": "users",
  "select": ["name", "amount"]
}

// 响应包含修正建议
{
  "status": "error",
  "error_code": "FIELD_NOT_FOUND",
  "error": "字段 'amount' 不在表 'users' 中",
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
// AI 行为：直接使用 corrected_query 重新发送
```

**过滤条件格式错误（INVALID_FILTER）**——使用了已废弃的 `$gt`：
```json
// 请求（错误：使用了 v1.4 的 $gt）
{
  "operation": "query",
  "table": "users",
  "filters": {"age": {"$gt": 20}}
}

// 响应
{
  "status": "error",
  "error_code": "INVALID_FILTER",
  "error": "不支持的运算符 '$gt'，请使用数学符号 '>'",
  "retryable": false,
  "suggestion": {
    "message": "v1.5 使用数学符号运算符，请将 '$gt' 改为 '>'",
    "corrected_query": {
      "operation": "query",
      "table": "users",
      "filters": {"age": {">": 20}}
    }
  }
}
// AI 行为：使用 corrected_query 重新发送
```

**速率限制（RATE_LIMITED）**：
```json
// 请求
{
  "operation": "query",
  "table": "users",
  "filters": {"age": {">=": 18}},
  "page": 1,
  "page_size": 20
}

// 响应
{
  "status": "error",
  "error_code": "RATE_LIMITED",
  "retryable": true,
  "error": "请求频率超过限制（100 QPS）"
}
// AI 行为：等待 1 秒后重试
```

**敏感操作需确认（CONFIRM_REQUIRED）**：
```json
// 首次请求
{
  "operation": "actuate",
  "table": "actions",
  "data": {"target": "device", "action": "turn_off", "params": {"device_id": "server-1"}}
}

// 响应
{
  "status": "error",
  "error_code": "CONFIRM_REQUIRED",
  "retryable": true,
  "error": "敏感操作需要二次确认",
  "suggestion": {"message": "请携带 confirm 令牌重新发送"}
}

// AI 行为：携带 confirm 重发
{
  "operation": "actuate",
  "table": "actions",
  "data": {"target": "device", "action": "turn_off", "params": {"device_id": "server-1"}},
  "confirm": "token-xxx"
}
```

**表不存在（TABLE_NOT_FOUND）**：
```json
// 请求
{
  "operation": "query",
  "table": "usres",
  "select": ["name"],
  "filters": {"age": {">": 20}}
}

// 响应
{
  "status": "error",
  "error_code": "TABLE_NOT_FOUND",
  "error": "表 'usres' 不存在",
  "retryable": false,
  "suggestion": {
    "message": "表名可能拼写错误，是否指 'users'？",
    "corrected_query": {
      "operation": "query",
      "table": "users",
      "select": ["name"],
      "filters": {"age": {">": 20}}
    }
  }
}
```

---

> **相关文档**
> - [请求格式](request.md) — DSQP v1.5 请求结构说明
> - [响应格式](response.md) — DSQP v1.5 响应结构说明
> - [过滤运算符](operators.md) — filters 支持的全部运算符（数学符号）
> - [DSQP 操作清单](operations.md) — 9 个操作与内部引擎映射
