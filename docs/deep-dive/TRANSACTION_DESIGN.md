# DSQP 事务设计文档：A2B 转账场景

## 一、需求分析

### 业务场景
**A2B 转账**：用户 A 向用户 B 转账 100 元

### 事务要求（ACID）
| 特性 | 说明 |
|------|------|
| **原子性** | A 扣款成功 ↔ B 收款成功，要么都成功，要么都失败 |
| **一致性** | 转账前后总金额不变 |
| **隔离性** | 并发转账互不干扰 |
| **持久性** | 成功后数据持久化 |

---

## 二、DSQP 事务协议设计

### 2.1 核心设计理念：列表 + 映射

**列表（Array）解决顺序，映射（Map）解决逻辑**。

| 数据结构 | 天然优势 | 适用场景 |
|----------|----------|----------|
| **列表** | 顺序执行 | 批量事务、线性操作 |
| **映射** | 命名、条件、依赖 | 条件分支、补偿事务、工作流 |

### 2.2 统一事务描述语言

```json
{
"type": "batch",    // "batch" | "conditional" | "saga" | "workflow"
"spec": { ... }     // 根据 type 不同，spec 可以是数组或对象
}
```

---

### 2.3 模式 A：批量事务（列表，默认）

**适用场景**：简单顺序执行、AI Agent、无状态场景

```json
{
"type": "batch",
"spec": [
    {
    "operation": "update",
    "table": "accounts",
    "filters": { "accounts": { "id": 1 } },
    "data": { "balance": { "$sub": 100 } }
    },
    {
    "operation": "update",
    "table": "accounts",
    "filters": { "accounts": { "id": 2 } },
    "data": { "balance": { "$add": 100 } }
    }
]
}
```

**简化语法**（省略 type）：

```json
{
"transaction": [
    { "operation": "update", "table": "accounts", "filters": { "accounts": { "id": 1 } }, "data": { "balance": { "$sub": 100 } } },
    { "operation": "update", "table": "accounts", "filters": { "accounts": { "id": 2 } }, "data": { "balance": { "$add": 100 } } }
]
}
```

---

### 2.4 模式 B：条件事务（映射）

**适用场景**：需要条件分支的场景

```json
{
"type": "conditional",
"spec": {
    "if": { "balance": { "$gte": 100 } },
    "then": {
    "operation": "update",
    "table": "accounts",
    "filters": { "accounts": { "id": 1 } },
    "data": { "balance": { "$sub": 100 } }
    },
    "else": {
    "operation": "insert",
    "table": "alerts",
    "data": { "message": "余额不足", "user_id": 1 }
    }
}
}
```

**优势**：
- 无需模板表达式
- 结构清晰，AI 易于理解
- `if/then/else` 接近自然语言

---

### 2.5 模式 C：Saga 补偿事务（映射 + 列表）

**适用场景**：长事务、需要补偿机制的场景

```json
{
"type": "saga",
"spec": {
    "steps": [
    {
        "do": {
        "operation": "update",
        "table": "inventory",
        "filters": { "inventory": { "id": 456 } },
        "data": { "stock": { "$dec": 1 } }
        },
        "undo": {
        "operation": "update",
        "table": "inventory",
        "filters": { "inventory": { "id": 456 } },
        "data": { "stock": { "$inc": 1 } }
        }
    },
    {
        "do": {
        "operation": "update",
        "table": "accounts",
        "filters": { "accounts": { "id": 123 } },
        "data": { "balance": { "$sub": 299.99 } }
        },
        "undo": {
        "operation": "update",
        "table": "accounts",
        "filters": { "accounts": { "id": 123 } },
        "data": { "balance": { "$add": 299.99 } }
        }
    }
    ]
}
}
```

**执行逻辑**：
1. 按顺序执行 `do` 操作
2. 任一步失败，逆向执行已完成的 `undo` 操作
3. 无状态，适合无服务器环境

---

### 2.6 模式 D：依赖工作流（映射）

**适用场景**：复杂依赖关系、并行执行

```json
{
"type": "workflow",
"spec": {
    "steps": {
    "check_balance": {
        "operation": "select",
        "table": "accounts",
        "filters": { "accounts": { "id": 1 } },
        "save": "balance_result"
    },
    "debit": {
        "operation": "update",
        "table": "accounts",
        "filters": { "accounts": { "id": 1 } },
        "data": { "balance": { "$sub": 100 } },
        "depends_on": ["check_balance"],
        "condition": "{{balance_result[0].balance >= 100}}"
    },
    "credit": {
        "operation": "update",
        "table": "accounts",
        "filters": { "accounts": { "id": 2 } },
        "data": { "balance": { "$add": 100 } },
        "depends_on": ["debit"]
    }
    },
    "output": "credit"
}
}
```

**执行逻辑**：
1. 解析 `depends_on` 构建依赖图
2. 拓扑排序确定执行顺序
3. 无依赖的操作可并行执行
4. 条件表达式决定是否执行

---

### 2.7 四种模式对比

| 模式 | 数据结构 | 适用场景 | 复杂度 | AI 友好度 |
|------|----------|----------|--------|----------|
| **批量事务** | 列表 | 简单顺序操作 | 低 | ⭐⭐⭐⭐⭐ |
| **条件事务** | 映射 | 条件分支 | 中 | ⭐⭐⭐⭐⭐ |
| **Saga 事务** | 映射+列表 | 长事务、补偿 | 中 | ⭐⭐⭐⭐ |
| **工作流** | 映射 | 复杂依赖、并行 | 高 | ⭐⭐⭐⭐ |

---

### 2.8 为什么映射对 AI 更友好？

AI（尤其是 LLM）在生成 JSON 时，对**键名**的理解能力远强于对**隐式顺序**的理解。

| 维度 | 列表 | 映射 |
|------|------|------|
| **语义化** | 隐式索引 | 显式命名（如 `"debit_account"`） |
| **依赖关系** | 需记住顺序 | 显式 `depends_on` |
| **可读性** | 线性 | 接近自然语言 |
| **AI 生成** | 需记住顺序 | 语义化命名更直观 |

**示例**：映射事务更接近自然语言

```
自然语言："先检查余额，如果够就扣款，否则报警"

映射事务：
{
  "check_balance": {...},
  "debit": {"depends_on": ["check_balance"], "condition": "..."},
  "alert": {"depends_on": ["check_balance"], "condition": "..."}
}
```

### 2.9 原子操作运算符

| 运算符 | 含义 | 示例 |
|--------|------|------|
| `$add` | 加法 | `{ "balance": { "$add": 100 } }` |
| `$sub` | 减法 | `{ "balance": { "$sub": 100 } }` |
| `$mul` | 乘法 | `{ "price": { "$mul": 0.8 } }` |
| `$div` | 除法 | `{ "total": { "$div": 2 } }` |
| `$inc` | 自增 1 | `{ "version": { "$inc": 1 } }` |
| `$dec` | 自减 1 | `{ "stock": { "$dec": 1 } }` |

---

## 三、A2B 转账完整流程

### 3.1 流程时序图

```
AI Agent                    PKS-DB
   |                           |
   |--- begin transaction ---->|
   |                           |
   |<--- txn_id: "txn-xxx" ----|
   |                           |
   |--- execute ops ----------->|
   |     [扣 A 账户 100]        |
   |     [加 B 账户 100]        |
   |                           |
   |<--- success --------------|
   |                           |
   |--- commit --------------->|
   |                           |
   |<--- committed -----------|
```

### 3.2 完整 DSQP 请求示例

#### 步骤 1：开始事务

```json
{
  "transaction_id": "txn-20260604-001",
  "operation": "begin",
  "isolation_level": "read_committed"
}
```

#### 步骤 2：执行事务内操作（原子更新）

```json
{
  "transaction_id": "txn-20260604-001",
  "operation": "execute",
  "batch": [
    {
      "operation": "update",
      "table": "accounts",
      "filters": { "accounts": { "id": 1 } },
      "data": { "balance": { "$sub": 100 }, "version": { "$inc": 1 } }
    },
    {
      "operation": "update",
      "table": "accounts",
      "filters": { "accounts": { "id": 2 } },
      "data": { "balance": { "$add": 100 }, "version": { "$inc": 1 } }
    }
  ]
}
```

#### 步骤 3：提交事务

```json
{
  "transaction_id": "txn-20260604-001",
  "operation": "commit"
}
```

#### 步骤 4：回滚事务（异常情况）

```json
{
  "transaction_id": "txn-20260604-001",
  "operation": "rollback"
}
```

---

## 四、数据库实现方案

### 4.0 存储引擎能力评估（防重复造轮子检查）

| 自研 Bitcask 引擎 API | 当前支持 | 事务相关 |
|---|---|---|
| `PksEngine::insert/get/delete` | ✅ KV 操作 | ❌ |
| `PksEngine::insert_many` | ✅ 批量写入 | ❌ |
| `PksEngine::compact` | ✅ 压缩 | ❌ |
| 事务 API | ❌ 未实现 | ⚠️ 需要自研 |

**结论**：自研 Bitcask 引擎不提供事务 API，需要在 DSQP 执行器层实现。事务协议层设计是 PKS-DB 独特的 AI 友好接口。

### 4.1 存储层事务接口

```rust
// 事务状态
pub enum TransactionStatus {
    Active,
    Committed,
    RolledBack,
}

// 事务上下文
pub struct Transaction {
    txn_id: String,
    status: TransactionStatus,
    operations: Vec<Operation>,
    snapshot: HashMap<String, Vec<u8>>,  // 乐观锁快照（用于回滚）
}

// 存储后端事务能力
pub trait TransactionalStorageBackend: StorageBackend {
    /// 开始事务（创建快照）
    fn begin(&self, txn_id: &str) -> PksResult<Transaction>;
    
    /// 执行原子操作（在事务内）
    fn execute_atomic(&self, txn_id: &str, ops: &[AtomicOperation]) -> PksResult<()>;
    
    /// 提交事务（刷盘）
    fn commit(&self, txn_id: &str) -> PksResult<()>;
    
    /// 回滚事务（恢复快照）
    fn rollback(&self, txn_id: &str) -> PksResult<()>;
}
```

### 4.2 原子操作实现

```rust
// 原子操作定义
pub enum AtomicOp {
    Add(f64),
    Sub(f64),
    Mul(f64),
    Div(f64),
    Inc,
    Dec,
}

// 原子更新实现
fn apply_atomic_update(value: &mut Value, op: &AtomicOp) -> PksResult<()> {
    match (value, op) {
        (Value::Number(n), AtomicOp::Add(v)) => {
            let new_val = n.as_f64().unwrap_or(0.0) + v;
            *value = Value::Number(serde_json::Number::from_f64(new_val).unwrap());
        }
        (Value::Number(n), AtomicOp::Sub(v)) => {
            let new_val = n.as_f64().unwrap_or(0.0) - v;
            if new_val < 0.0 {
                return Err(PksError::ValidationError("余额不能为负".into()));
            }
            *value = Value::Number(serde_json::Number::from_f64(new_val).unwrap());
        }
        // ... 其他操作
    }
    Ok(())
}
```

### 4.3 事务日志（WAL）

```
WAL 格式：[txn_id] [operation] [table] [key] [old_value] [new_value]

示例：
txn-001 BEGIN
txn-001 UPDATE accounts 1 {"balance":1000} {"balance":900}
txn-001 UPDATE accounts 2 {"balance":500} {"balance":600}
txn-001 COMMIT
```

---

## 五、AI Agent 友好设计

### 5.1 自然语言到 DSQP 映射

**AI 输入**："从用户 1 的账户转 100 元到用户 2"

**DSQP 输出**（自动生成）：

```json
{
  "transaction_id": "auto-generated",
  "operation": "begin",
  "batch": [
    {
      "operation": "update",
      "table": "accounts",
      "filters": { "accounts": { "user_id": 1 } },
      "data": { "balance": { "$sub": 100 } }
    },
    {
      "operation": "update", 
      "table": "accounts",
      "filters": { "accounts": { "user_id": 2 } },
      "data": { "balance": { "$add": 100 } }
    }
  ]
}
```

### 5.2 简化接口（AI 专用）

```json
{
  "action": "transfer",
  "from": { "table": "accounts", "id": 1 },
  "to": { "table": "accounts", "id": 2 },
  "amount": 100,
  "currency": "CNY"
}
```

---

## 六、错误处理与回滚

### 6.1 错误场景

| 场景 | 错误类型 | 处理方式 |
|------|----------|----------|
| 余额不足 | `InsufficientBalance` | 回滚事务 |
| 账户不存在 | `AccountNotFound` | 回滚事务 |
| 并发冲突 | `ConcurrentModification` | 重试或回滚 |
| 系统异常 | `SystemError` | 自动回滚 |

### 6.2 回滚机制

```rust
fn rollback_transaction(txn_id: &str) -> PksResult<()> {
    // 1. 读取 WAL 日志
    let entries = read_wal_entries(txn_id)?;
    
    // 2. 逆向执行操作（恢复旧值）
    for entry in entries.iter().rev() {
        restore_value(entry.table, entry.key, entry.old_value)?;
    }
    
    // 3. 标记事务为已回滚
    mark_transaction_rolled_back(txn_id)?;
    
    Ok(())
}
```

---

## 七、总结

### 7.1 重复造轮子评估

| 维度 | 是否重复 | 说明 |
|------|----------|------|
| **DSQP 事务协议** | ❌ 不重复 | 面向 AI Agent 的声明式接口，独特设计 |
| **存储层事务实现** | ⚠️ 必要 | 自研 Bitcask 引擎不提供事务 API，需要在执行器层实现 |
| **原子操作运算符** | ❌ 不重复 | DSQP 层扩展，需下推到存储层 |
| **WAL 日志** | ⚠️ 必要 | 自研 journal 有 append-only log，但无事务回滚支持 |

**核心结论**：
- ✅ **协议层设计不重复** — DSQP `begin/commit/rollback` 是 PKS-DB 独特的 AI 友好接口
- ✅ **存储层实现必要** — 自研引擎未提供事务 API，需要自行实现乐观锁 + 快照回滚
- ✅ **原子操作是合理扩展** — 自研引擎只支持 KV 操作，需要在事务内实现 read-modify-write

### 7.2 设计优势

| 维度 | 说明 |
|------|------|
| **AI 友好** | 声明式 JSON，易于理解和生成 |
| **原子操作** | `$add/$sub` 等运算符保证操作原子性 |
| **简单实现** | 数据库只需实现基础事务接口 |
| **可扩展** | 支持复杂事务和嵌套操作 |
| **高性能** | 乐观锁 + WAL，无锁竞争 |

### 7.3 防重复优化建议

| 步骤 | 行动 | 目的 |
|------|------|------|
| 1 | 持续关注 emdb 版本更新 | 未来 emdb 可能添加事务 API，可考虑迁移 |
| 2 | 事务实现与 DSQP 协议解耦 | 便于未来替换存储后端 |
| 3 | 使用 emdb 的 `insert_many` 批量写入 | 复用已有优化，提升事务提交性能 |
| 4 | 事务日志复用 emdb 的 append-only log | 避免重复实现持久化 |

### 7.4 演进路径

| 阶段 | 版本 | 功能 | 数据结构 | 理由 |
|------|------|------|----------|------|
| **Phase 1** | v0.3 | 批量事务 | 列表 | 最简单，立即可用 |
| **Phase 2** | v0.4 | 条件事务 | 映射 | 解决分支需求，无需表达式引擎 |
| **Phase 3** | v0.5 | Saga 事务 | 映射+列表 | 替代分段事务，无状态补偿 |
| **Phase 4** | v0.6 | 依赖工作流 | 映射 | 强大的复杂事务编排 |

---

### 7.5 统一执行引擎架构

```
DSQP 事务请求
      │
      ▼
┌─────────────────┐
│ 类型识别器      │  识别 "type" 字段
└────────┬────────┘
         │
    ┌────┴────┬─────────────┬─────────────┐
    ▼         ▼             ▼             ▼
┌───────┐ ┌───────┐   ┌───────┐   ┌───────┐
│批量   │ │条件   │   │Saga   │   │工作流 │
│解析器 │ │解析器 │   │解析器 │   │解析器 │
└───┬───┘ └───┬───┘   └───┬───┘   └───┬───┘
    │         │             │             │
    └─────────┴─────────────┴─────────────┘
                     │
                     ▼
           ┌─────────────────┐
           │ 统一执行引擎    │
           │ (emdb 事务)     │
           └─────────────────┘
```

**关键设计**：
- 不同解析器前端，共享同一执行引擎
- 执行引擎只需调用 `emdb.transaction()` + 循环执行
- 易于扩展新的交易模式