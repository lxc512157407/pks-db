# Saga 补偿事务

通过 `transact` 操作的 `mode: "saga"` 实现多步骤跨表事务编排。任一步骤失败时自动逆序执行补偿（undo）操作，保证最终一致性。

---

## 一、模式说明

Saga 模式（Garcia-Molina & Salem, 1987）将长事务拆分为多个短步骤，每步都有对应的**补偿操作**。当某步失败时，已完成的步骤按**逆序**执行补偿，实现回滚。

```
步骤1(扣款) ──成功──→ 步骤2(下单) ──成功──→ 步骤3(发货) ──失败！
                                                    │
                          ←── 逆序补偿 ──────────────┘
                          │
步骤3补偿(取消发货) ← 步骤2补偿(取消订单) ← 步骤1补偿(退款)
```

!!! info "Saga vs 传统事务"
    传统事务（transact begin/commit）在单库内保证 ACID。Saga 适用于**跨表/跨服务**场景，通过补偿机制保证**最终一致性**，不锁定资源。

---

## 二、基本用法

```json
{
  "operation": "transact",
  "mode": "saga",
  "steps": [
    {
      "name": "扣款",
      "operation": "update",
      "table": "accounts",
      "filters": {"id": 1},
      "data": {"balance": {"$sub": 100}}
    },
    {
      "name": "下单",
      "operation": "insert",
      "table": "orders",
      "data": {"user_id": 1, "item": "书", "amount": 100}
    },
    {
      "name": "扣库存",
      "operation": "update",
      "table": "inventory",
      "filters": {"sku": "BOOK_001"},
      "data": {"stock": {"$sub": 1}}
    }
  ],
  "compensations": {
    "扣款": {
      "name": "退款",
      "operation": "update",
      "table": "accounts",
      "filters": {"id": 1},
      "data": {"balance": {"$add": 100}}
    },
    "下单": {
      "name": "取消订单",
      "operation": "delete",
      "table": "orders",
      "filters": {"user_id": 1, "item": "书"}
    },
    "扣库存": {
      "name": "恢复库存",
      "operation": "update",
      "table": "inventory",
      "filters": {"sku": "BOOK_001"},
      "data": {"stock": {"$add": 1}}
    }
  }
}
```

---

## 三、参数说明

| 参数 | 类型 | 必填 | 说明 |
|------|------|:----:|------|
| `operation` | `string` | 是 | 固定为 `"transact"` |
| `mode` | `string` | 是 | 固定为 `"saga"` |
| `steps` | `array` | 是 | 正向执行步骤列表（上限 20 步） |
| `compensations` | `object` | 否 | 补偿操作映射，key 为步骤 `name` |

### SagaStep 结构

| 字段 | 类型 | 必填 | 说明 |
|------|------|:----:|------|
| `name` | `string` | 是 | 步骤名称（关联补偿操作的 key） |
| `operation` | `string` | 是 | DSQP 操作：`insert` / `update` / `delete` / `query` |
| `table` | `string` | 是 | 目标表 |
| `filters` | `object` | 否 | 过滤条件（update/delete），使用数学运算符 |
| `data` | `object` | 否 | 操作数据（insert/update） |

!!! warning "步数上限"
    单次 Saga 最多 **20 个步骤**，超过返回 `BATCH_LIMIT_EXCEEDED` 错误。

---

## 四、补偿执行机制

```
执行 steps[0] → 成功 → 记录 completed = ["扣款"]
执行 steps[1] → 成功 → 记录 completed = ["扣款", "下单"]
执行 steps[2] → 失败！

触发补偿（逆序）：
  1. 查找 compensations["下单"] → 执行"取消订单"
  2. 查找 compensations["扣款"] → 执行"退款"
```

!!! tip "补偿映射的 key"
    `compensations` 的 key 必须与 `steps` 中的 `name` 完全一致。没有对应补偿的步骤在回滚时会被跳过。

---

## 五、响应格式

```json
{
  "status": "success",
  "operation": "transact",
  "mode": "saga",
  "data": [
    {"name": "扣款", "success": true, "rows_affected": 1, "error": null},
    {"name": "下单", "success": true, "rows_affected": 1, "error": null},
    {"name": "扣库存", "success": false, "rows_affected": 0, "error": "库存不足"}
  ],
  "total": 3
}
```

补偿触发时的响应会额外包含补偿执行结果。

---

## 六、典型用例

### 电商订单处理

```json
{
  "operation": "transact",
  "mode": "saga",
  "steps": [
    {"name": "支付", "operation": "update", "table": "payments", "filters": {"id": 1}, "data": {"status": "paid"}},
    {"name": "创建订单", "operation": "insert", "table": "orders", "data": {"user_id": 1, "amount": 100}},
    {"name": "扣减库存", "operation": "update", "table": "inventory", "filters": {"sku": "BOOK_001"}, "data": {"stock": {"$sub": 1}}}
  ],
  "compensations": {
    "支付": {"name": "退款", "operation": "update", "table": "payments", "filters": {"id": 1}, "data": {"status": "refunded"}},
    "创建订单": {"name": "删除订单", "operation": "delete", "table": "orders", "filters": {"user_id": 1}},
    "扣减库存": {"name": "恢复库存", "operation": "update", "table": "inventory", "filters": {"sku": "BOOK_001"}, "data": {"stock": {"$add": 1}}}
  }
}
```

---

## 相关文档

- [操作总览](overview.md)
- [事务（transact）](transaction.md) — `mode: "begin/commit/rollback"` 单库 ACID 事务
- [Pipeline 工作流](pipeline.md) — `mode: "pipeline"` 条件路由与并行编排
- [Saga 功能设计](../features/saga.md) — Saga 引擎架构
