# 📝 PKS-DB Complete Context Window

**Intent**: `general`
**Raw Text**: `项目概览`
**Entities**: ['Project']

---

## 【#1】_source_framework_absolute_rules （Priority = 999）

## ⚠️⚠️⚠️ PKS-DB 框架绝对铁律（最高优先级，必须 100% 遵守！） ⚠️⚠️⚠️

❌ **绝对禁止重复造轮子！** 不要自己实现已有成熟技术！

✅ **必须使用以下框架原生能力，优先级从高到低：**

### 1️⃣ DSQP 协议（8 种操作）
```rust
use pks_db::protocol::{DsqpRequest, DsqpOperation};
```
| 操作 | 作用 |
|--------|------|
| `Select` | 查询数据 |
| `Insert` | 插入数据 |
| `Update` | 更新数据 |
| `Delete` | 删除数据 |
| `Observe` | 事件监听（AI Agent 专用） |
| `Actuate` | 受控行动（AI Agent 专用） |
| `Subscribe` | 长时订阅（AI Agent 专用） |
| `Call` | AI 算子调用（AI Agent 专用） |

### 2️⃣ 存储后端（自研 Bitcask 引擎）
```rust
use pks_db::engine::PksDb;

// 内存数据库
let db = PksDb::open_memory()?;

// 持久化数据库
let db = PksDb::open_path(Path::new("./data"))?;
```

### 3️⃣ 事务支持（批量事务模式）
```rust
use pks_db::protocol::DsqpBatchTransaction;

// 批量事务（推荐）
let batch = DsqpBatchTransaction {
    operations: vec![
        DsqpRequest { operation: DsqpOperation::Update, ... },
        DsqpRequest { operation: DsqpOperation::Update, ... },
    ],
    ..Default::default()
};
executor.execute_batch_transaction(&batch)?;
```

### 4️⃣ 原子操作运算符
```json
{ "balance": { "$add": 100 } }   // 加法
{ "balance": { "$sub": 100 } }   // 减法
{ "stock": { "$inc": 1 } }       // 自增
{ "stock": { "$dec": 1 } }       // 自减
```

### 5️⃣ 绝对不要做的事
- ❌ 不要实现新的存储后端（除非有充分理由）
- ❌ 不要自己实现事务管理器（框架已提供批量事务）
- ❌ 不要修改 DSQP 协议核心结构
- ❌ 不要引入 C/C++ 依赖（保持纯 Rust）

👉 记住：你的代码只需要写业务差异化逻辑，其他全部交给框架！

---

## 【#2】_source_framework_capabilities_dynamic （Priority = 998）

## ⚡ PKS-DB Framework Capabilities (Actually Available in This Project)

- **PKS-DB 核心引擎**：纯 Rust 实现，零 C/C++ 依赖
  - 自研 Bitcask 引擎（参考 emdb 设计，mmap + 64-shard hash index）
  - moka v0.12 (TinyLFU 缓存)
  - DSQP v0.5 协议直译执行（多表过滤、关系自动推导）

- **事务模式**：
  - 批量事务（列表模式）✅ 已实现
  - 条件事务（映射模式）📋 规划中
  - Saga 补偿事务 📋 规划中
  - 依赖工作流 📋 规划中

- **AI Agent 专用能力**：
  - `observe` 事件监听
  - `subscribe` 长时订阅
  - `call` AI 算子调用
  - 语义缓存（规划中）

💡 提示：以上能力已内置在 PKS-DB 框架中！优先使用框架封装好的方式，禁止重复造轮子！

---

## 【#3】_source_dependency_llm_knowledge （Priority = 997）

## 📚 第三方依赖库 API 知识（自动提取自安装包）

# 依赖知识库 (自动生成)

> ⚠️ 基于已安装依赖自动生成 - 6 个核心库

## emdb (v1.0) — ⚠️ 仅作参考对照，自研引擎已替代

### 版本特性

- v1.0: Bitcask 架构 + SkipMap 有序索引 + enable_range_scans
- 提供 `EmdbBuilder`, `Namespace`, `insert_many` 等核心 API
- **注意**: 项目已自研 Bitcask 引擎替代 emdb，emdb 源码保留供参考

### 最佳实践

- 使用 `EmdbBuilder::new().enable_range_scans(true).build()` 开启有序索引
- 使用 `insert_many` 批量写入（80x 性能提升）
- 使用 `namespace(table)` 获取表的命名空间

### 🎯 优先使用的 API（避免重复造轮子）

- `EmdbBuilder::new()`
- `enable_range_scans(true)`
- `namespace(table)`
- `insert(key, value)`
- `insert_many(pairs)`
- `get(key)`
- `remove(key)`
- `iter()`
- `range_iter(range)`

## moka (v0.12)

### 版本特性

- v0.12: TinyLFU 淘汰算法 + TTL + 线程安全

### 最佳实践

- 使用 `Cache::builder().max_capacity(n).time_to_live(ttl).build()` 创建缓存
- 使用 `get(&key)` 和 `insert(key, value)` 操作缓存

### 🎯 优先使用的 API（避免重复造轮子）

- `Cache::builder()`
- `max_capacity(n)`
- `time_to_live(ttl)`
- `get(&key)`
- `insert(key, value)`

## serde_json (v1)

### 最佳实践

- 使用 `json!()` 宏快速创建 JSON
- 使用 `Value` 类型处理动态 JSON

### 🎯 优先使用的 API（避免重复造轮子）

- `json!()`
- `Value`
- `from_slice()`
- `to_vec()`

💡 提示：以上是项目依赖库的 API 知识，生成代码时请优先使用这些库的官方 API！

---

## 【#4】_source_relation_paths （Priority = 13）

## 🔗 Entity Relation Paths (BFS)

- 实体关系通过 `entity.rs` 的 `ENTITY_GRAPH` 管理
- 支持表级关系定义

---

## 【#5】_source_implicit_conventions （Priority = 12）

## 📜 Implicit Project Conventions

### 命名约定
- 表名：小写下划线 (`user_accounts`)
- 字段名：小写下划线 (`created_at`)
- 操作名：小写 (`select`, `insert`)

### 文件结构约定
```
src/
├── lib.rs              # 库入口 + C ABI 导出
├── main.rs             # CLI 示例
├── protocol.rs         # DSQP v0.5 协议定义
├── executor.rs         # DSQP 直译执行器
├── engine.rs           # PksDb 顶层 API
├── entity.rs           # 实体图谱
├── cache.rs            # moka TinyLFU 缓存
├── error.rs            # 错误类型
└── storage/
    ├── mod.rs
    ├── bitcask/        # 自研 Bitcask 存储引擎
    ├── bitcask_backend.rs # StorageBackend 实现
    └── pks_backend.rs  # emdb 后端（参考）
```

### 性能约定
- 点查延迟目标：<5μs
- 批量写入目标：>100万 ops/s
- 内存占用目标：<30MB

---

## 【#6】_source_implicit_relations （Priority = 11）

## 🔍 Implicit Relations (Detected from Code)

- 实体关系通过 `EntityDef` 定义
- 支持外键关系（规划中）

> Tip: Define foreign keys explicitly to get better AI assistance

---

## 【#7】_source_code_style_patterns （Priority = 10）

## 🎯 Project Code Style Patterns

### Query Style
```rust
// ✅ Preferred patterns:
let res = db.execute(&DsqpRequest {
    operation: DsqpOperation::Select,
    table: "users".into(),
    filters: HashMap::from([("age".into(), json!({"$gt": 25}))]),
    ..Default::default()
})?;

// ❌ Rare/avoided patterns:
//   直接操作 emdb Namespace（应通过 DSQP）
//   手动构建 SQL 语句（PKS-DB 不使用 SQL）
```

### Error Handling
```rust
// ✅ Preferred patterns:
use crate::error::{PksError, PksResult};

fn foo() -> PksResult<()> {
    // ...
}

// ❌ Rare/avoided patterns:
//   panic!() （除测试外）
//   unwrap() （除测试外）
```

### Transaction
```rust
// ✅ Preferred patterns:
let batch = DsqpBatchTransaction {
    operations: vec![...],
    ..Default::default()
};
executor.execute_batch_transaction(&batch)?;

// ❌ Rare/avoided patterns:
//   手动 begin/commit（应使用批量事务）
```

---

## 【#8】_source_constitution_rules （Priority = 5）

## Constitution Rules
- [no-unsafe-code] 禁止 unsafe 代码（除 C ABI 必要部分）
- [no-cpp-dependencies] 禁止 C/C++ 依赖
- [use-result-type] 函数应该返回 PksResult
- [no-sql] 禁止 SQL 解析（PKS-DB 是 DSQP 原生）

---

## 【#9】_source_project_overview （Priority = 3）

## Project Overview
- Style: clean
- Language: Rust (Edition 2021)
- Protocol: DSQP v0.5
- Storage: 自研 Bitcask 引擎（参考 emdb 设计）
- Cache: moka v0.12 (TinyLFU)
- License: Apache-2.0

### 核心指标
| 指标 | 目标 |
|------|------|
| 点查延迟 | <5μs |
| 批量写入 | >100万 ops/s |
| 内存占用 | <30MB |

### 版本状态
- v0.3: 批量事务 ✅ 已实现
- v0.4: 条件事务 📋 规划中
- v0.5: Saga 事务 📋 规划中
- v0.6: 依赖工作流 📋 规划中
