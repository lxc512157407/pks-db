# 事务（transact）

ACID 事务保证，通过 `transact` 操作的 `mode` 参数管理交互式事务（begin/commit/rollback）和批量原子操作。

---

## 一、交互式事务

通过 `begin` → 操作 → `commit` / `rollback` 三阶段管理事务：

```json
// 1. 开启事务
{"operation": "transact", "mode": "begin"}
// 返回：{"transaction_id": "txn_1", "status": "active"}

// 2. 在事务内执行操作（携带 transaction_id）
{"operation": "insert", "table": "orders", "data": {"item": "书", "amount": 100}, "tx_id": "txn_1"}

{"operation": "update", "table": "accounts", "filters": {"id": 1}, "data": {"balance": {"$sub": 100}}, "tx_id": "txn_1"}

// 3a. 提交事务
{"operation": "transact", "mode": "commit", "tx_id": "txn_1"}
// 返回：{"transaction_id": "txn_1", "status": "committed"}

// 3b. 或回滚事务
{"operation": "transact", "mode": "rollback", "tx_id": "txn_1"}
// 返回：{"transaction_id": "txn_1", "status": "rolled_back"}
```

!!! info "tx_id 贯穿事务生命周期"
    `begin` 返回的 `transaction_id` 必须在后续所有操作中通过 `tx_id` 传递，确保操作在同一个事务上下文中执行。

---

## 二、mode 参数详解

### begin — 开启事务

```json
{"operation": "transact", "mode": "begin"}
```

可选自定义事务 ID：

```json
{"operation": "transact", "mode": "begin", "data": {"transaction_id": "my_txn"}}
```

| 参数 | 类型 | 必填 | 说明 |
|------|------|:----:|------|
| `mode` | `string` | 是 | 固定为 `"begin"` |
| `data.transaction_id` | `string` | 否 | 自定义事务 ID，不传则自动生成 `txn_N` |

### commit — 提交事务

```json
{"operation": "transact", "mode": "commit", "tx_id": "txn_1"}
```

提交后，事务内所有修改持久化生效。

### rollback — 回滚事务

```json
{"operation": "transact", "mode": "rollback", "tx_id": "txn_1"}
```

回滚后，事务内所有修改被撤销，数据恢复到事务开始前的状态。

!!! warning "事务超时"
    长时间未提交的事务会占用资源。建议在业务逻辑中设置超时保护，避免事务悬挂。

---

## 三、事务内的原子操作

事务内的 `update` 操作支持原子增量运算，避免读-改-写的竞态条件：

```json
{
  "operation": "update",
  "table": "accounts",
  "filters": {"id": 1},
  "data": {"balance": {"$sub": 100}},
  "tx_id": "txn_1"
}
```

| 操作符 | 说明 | 示例 |
|--------|------|------|
| `$add` | 原子加法 | `{"balance": {"$add": 50}}` |
| `$sub` | 原子减法 | `{"balance": {"$sub": 100}}` |

!!! tip "原子操作无需事务"
    `$add` / `$sub` 是单条原子操作，即使不在事务中也能保证并发安全。事务主要用于**跨表多操作**的一致性。

---

## 四、批量原子事务

将多个操作打包为原子批次，全部成功或全部回滚。使用 `transact` 的 `saga` 或 `pipeline` 模式：

```json
{
  "operation": "transact",
  "mode": "saga",
  "steps": [
    {"name": "扣款", "operation": "update", "table": "accounts", "filters": {"id": 1}, "data": {"balance": {"$sub": 100}}},
    {"name": "下单", "operation": "insert", "table": "orders", "data": {"item": "书", "amount": 100}}
  ]
}
```

!!! info "批量 vs 交互式"
    - **交互式事务**（begin/commit）：适合需要中间逻辑判断的场景
    - **批量事务**（saga/pipeline）：适合预先确定的操作序列，一次性提交
    - 详见 [Saga 补偿事务](saga.md) 和 [Pipeline 工作流](pipeline.md)

---

## 五、事务隔离

PKS-DB 采用快照隔离（Snapshot Isolation）级别：

| 特性 | 支持 | 说明 |
|------|:----:|------|
| 原子性（Atomicity） | ✅ | 全部成功或全部回滚 |
| 一致性（Consistency） | ✅ | 事务前后数据约束不变 |
| 隔离性（Isolation） | ✅ | 快照隔离，事务间互不干扰 |
| 持久性（Durability） | ✅ | commit 后通过 WAL 持久化 |

---

## 六、响应格式

```json
{
  "status": "success",
  "operation": "transact",
  "transaction_id": "txn_1",
  "data": [{}],
  "total": 1
}
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `status` | `string` | `"success"` 或 `"error"` |
| `operation` | `string` | 回显 `"transact"` |
| `transaction_id` | `string` | 事务 ID |
| `data` | `array` | 事务操作结果 |
| `total` | `integer` | 操作的记录数 |

---

## 相关文档

- [操作总览](overview.md)
- [Saga 补偿事务](saga.md) — `transact` + `mode: "saga"` 带补偿的跨表事务
- [Pipeline 工作流](pipeline.md) — `transact` + `mode: "pipeline"` 条件路由与并行执行
- [事务设计文档](../deep-dive/TRANSACTION_DESIGN.md) — 事务引擎内部实现
