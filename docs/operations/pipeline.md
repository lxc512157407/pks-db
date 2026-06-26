# Pipeline 工作流

通过 `transact` 操作的 `mode: "pipeline"` 实现多步骤操作编排引擎，支持串行执行、条件路由、重试策略和错误处理。

---

## 一、概述

Pipeline 是比 [Saga](saga.md) 更通用的编排机制：

| 特性 | Saga（`mode: "saga"`） | Pipeline（`mode: "pipeline"`） |
|------|:----:|:--------:|
| 顺序执行 | ✅ | ✅ |
| 补偿回滚 | ✅ | ❌ |
| 条件路由 | ❌ | ✅ |
| 重试策略 | ❌ | ✅ |
| 错误处理策略 | 固定 | 可配置 |

---

## 二、串行 Pipeline

```json
{
  "operation": "transact",
  "mode": "pipeline",
  "steps": [
    {"name": "查用户", "operation": "query", "table": "users", "filters": {"id": 1}},
    {
      "name": "查VIP",
      "operation": "query",
      "table": "vip",
      "filters": {"user_id": 1},
      "when": {"step": "查用户", "field": "result_count", "operator": "greaterThan", "value": 0}
    },
    {"name": "创建订单", "operation": "insert", "table": "orders", "data": {"item": "书"}}
  ],
  "error_policy": "fail_fast"
}
```

---

## 三、参数说明

| 参数 | 类型 | 必填 | 说明 |
|------|------|:----:|------|
| `operation` | `string` | 是 | 固定为 `"transact"` |
| `mode` | `string` | 是 | 固定为 `"pipeline"` |
| `steps` | `array` | 是 | 串行步骤列表 |
| `error_policy` | `string` | 否 | `fail_fast`（默认）/ `continue` / `abort` |
| `on_error` | `array` | 否 | 错误处理器步骤 |

### PipelineStep 结构

| 字段 | 类型 | 必填 | 说明 |
|------|------|:----:|------|
| `name` | `string` | 是 | 步骤名称 |
| `operation` | `string` | 是 | DSQP 操作类型 |
| `table` | `string` | 否 | 目标表 |
| `filters` | `object` | 否 | 过滤条件（数学运算符） |
| `data` | `object` | 否 | 操作数据 |
| `when` | `object` | 否 | 条件表达式 |
| `retry` | `object` | 否 | 重试策略 `{max_attempts, delay_ms}` |

---

## 四、条件路由（when）

通过 `when` 条件控制步骤是否执行：

```json
{
  "name": "发VIP优惠券",
  "operation": "insert",
  "table": "coupons",
  "data": {"type": "vip_discount"},
  "when": {
    "and": [
      {"step": "查用户", "field": "result_count", "operator": "greaterThan", "value": 0},
      {"step": "查VIP", "field": "status", "operator": "equals", "value": "success"}
    ]
  }
}
```

!!! tip "条件不满足时"
    条件为 `false` 时，该步骤被标记为 `skipped`，不执行操作，也不影响后续步骤。

---

## 五、重试策略（retry）

```json
{
  "name": "调用外部API",
  "operation": "actuate",
  "data": {"target": "service", "action": "http_request"},
  "retry": {"max_attempts": 3, "delay_ms": 500}
}
```

---

## 六、响应格式

```json
{
  "status": "success",
  "operation": "transact",
  "mode": "pipeline",
  "data": [
    {"name": "查用户", "success": true, "skipped": false, "rows_affected": 1, "attempts": 1, "error": null},
    {"name": "查VIP", "success": true, "skipped": false, "rows_affected": 1, "attempts": 1, "error": null},
    {"name": "创建订单", "success": true, "skipped": false, "rows_affected": 1, "attempts": 1, "error": null}
  ],
  "total": 3
}
```

部分失败时（`error_policy: "continue"`），失败步骤标记 `success: false`，依赖它的后续步骤标记 `skipped: true`。

!!! warning "步数上限"
    Pipeline 步骤总数上限 **20 步**。

---

## 七、典型用例

### 条件分支

```json
{
  "operation": "transact",
  "mode": "pipeline",
  "steps": [
    {"name": "检查余额", "operation": "query", "table": "accounts", "filters": {"id": 1}},
    {
      "name": "扣款",
      "operation": "update",
      "table": "accounts",
      "filters": {"id": 1},
      "data": {"balance": {"$sub": 100}},
      "when": {"step": "检查余额", "field": "balance", "operator": "greaterThanOrEqual", "value": 100}
    }
  ],
  "error_policy": "fail_fast"
}
```

---

## 相关文档

- [操作总览](overview.md)
- [Saga 补偿事务](saga.md) — `mode: "saga"` 带补偿回滚的跨表事务
- [事务（transact）](transaction.md) — `mode: "begin/commit/rollback"` 交互式 ACID 事务
