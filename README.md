# PKS-DB: AI Agent 原生数据库

<p align="center">
  <strong>全球首个原生支持 DSQP 协议的嵌入式数据库</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/language-Rust-orange" alt="Rust">
  <img src="https://img.shields.io/badge/license-Apache%202.0-blue" alt="License">
  <img src="https://img.shields.io/badge/protocol-DSQP%20v1-green" alt="DSQP">
  <img src="https://img.shields.io/badge/storage-emdb%20Bitcask-purple" alt="emdb">
  <img src="https://img.shields.io/badge/cache-moka%20TinyLFU-yellow" alt="moka">
</p>

---

## 📖 目录

- [什么是 PKS-DB？](#什么是-pks-db)
- [核心特性](#核心特性)
- [性能指标](#性能指标)
- [快速开始](#快速开始)
- [DSQP 协议](#dsqp-协议)
- [事务支持](#事务支持)
- [架构](#架构)
- [项目结构](#项目结构)
- [技术栈](#技术栈)
- [文档](#文档)
- [License](#license)

---

## 什么是 PKS-DB？

PKS-DB 是一款专为 AI Agent 设计的原生嵌入式数据库。它直接执行 **DSQP (Dynamic-Static Query Protocol)** 声明式 JSON 指令，**不经过 SQL 解析层**，零 SQL 开销。

### 和传统数据库的区别

```
传统路径:  DSQP JSON → 生成SQL → SQL解析 → 查询规划 → 执行 → 返回
PKS-DB:    DSQP JSON → 校验 → Bitcask直操作 → 返回
```

---

## 核心特性

| 特性 | 说明 |
|---|---|
| **零 SQL** | DSQP 协议直译执行，没有 SQL 注入风险 |
| **纯 Rust** | 编译期内存安全，无 C/C++ 依赖链 |
| **嵌入式** | 无需独立服务进程，进程内调用 |
| **emdb Bitcask** | mmap + hash index，读 8-25x 快于 B-tree |
| **moka 缓存** | TinyLFU 淘汰算法，内置 TTL |
| **事务支持** | 批量事务、条件事务、Saga 补偿（规划中） |
| **AI 原生** | observe/subscribe/call 三大 AI Agent 专用操作 |

---

## 性能指标

| 指标 | 目标 | 说明 |
|------|------|------|
| **点查延迟** | <5μs | 零网络开销 |
| **批量写入** | >100万 ops/s | insert_many 优化 |
| **内存占用** | <30MB | Rust 零 GC |
| **缓存命中** | >90% | TinyLFU 淘汰 |

---

## 快速开始

### 编译

```bash
cargo build --release
# 产物: target/release/pks_db.dll (Windows) / libpks_db.so (Linux) / libpks_db.dylib (macOS)
```

### Rust 使用

```rust
use pks_db::{PksDb, DsqpRequest, DsqpOperation};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;

let db = PksDb::open_memory()?;

db.create_table(EntityDef {
    table_name: "users".into(),
    fields: vec![
        FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
        FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
    ],
    ..Default::default()
})?;

// 查询
let res = db.execute(&DsqpRequest {
    operation: DsqpOperation::Select,
    table: "users".into(),
    filters: HashMap::from([("age".into(), json!({"$gt": 25}))]),
    fields: vec!["name".into()],
    ..Default::default()
})?;
```

### Python 使用（零安装，ctypes 直调 dll）

```python
from pksdb import PksDb

# 加载 dll，打开内存数据库
db = PksDb()

# 创建表
db.create_table({
    "table_name": "users",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True},
        {"name": "name", "field_type": "string"},
        {"name": "age", "field_type": "i64"},
    ],
    "relations": {}
})

# 插入
db.execute({
    "operation": "insert",
    "table": "users",
    "data": {"name": "Alice", "age": 28}
})

# 查询
result = db.execute({
    "operation": "select",
    "table": "users",
    "filters": {"age": {"$gt": 25}},
    "fields": ["name", "age"]
})
print(result)
# {"data": [{"name": "Alice", "age": 28}], "total": 1, ...}
```

**不需要 pip install，不需要 PyO3，不需要 maturin。** `cargo build --release` 后把 dll 路径告诉 SDK 就行。

---

## DSQP 协议

```json
{
  "operation": "select",
  "table": "users",
  "filters": { "status": 1, "age": { "$gt": 25 } },
  "fields": ["id", "name"],
  "pagination": { "limit": 10, "offset": 0 },
  "order_by": [{ "field": "name", "direction": "asc" }],
  "sensitive": ["email"]
}
```

### 支持的操作

| 操作 | 说明 |
|------|------|
| `select` | 查询数据 |
| `insert` | 插入数据 |
| `update` | 更新数据 |
| `delete` | 删除数据 |
| `observe` | 事件监听（AI Agent 专用） |
| `actuate` | 受控行动（AI Agent 专用） |
| `subscribe` | 长时订阅（AI Agent 专用） |
| `call` | AI 算子调用（AI Agent 专用） |

### 支持的过滤运算符

`$eq` / `$ne` / `$gt` / `$gte` / `$lt` / `$lte` / `$in` / `$like`

---

## 事务支持

### 批量事务（已实现）

```json
{
  "transaction": [
    { "operation": "update", "table": "accounts", "filters": {"id": 1}, "atomic_data": {"balance": {"$sub": 100}} },
    { "operation": "update", "table": "accounts", "filters": {"id": 2}, "atomic_data": {"balance": {"$add": 100}} }
  ]
}
```

### 条件事务（规划中）

```json
{
  "type": "conditional",
  "spec": {
    "if": { "balance": { "$gte": 100 } },
    "then": { "operation": "update", ... },
    "else": { "operation": "insert", "table": "alerts", ... }
  }
}
```

### Saga 补偿事务（规划中）

```json
{
  "type": "saga",
  "spec": {
    "steps": [
      { "do": { "operation": "update", ... }, "undo": { "operation": "update", ... } }
    ]
  }
}
```

---

## 架构

```
┌──────────────────────────────────────────┐
│              PKS-DB Engine               │
│                                          │
│  DSQP JSON → 校验 → 过滤/排序/投影       │
│       ↓                                  │
│  emdb Bitcask (纯 Rust, ACID)           │
│       ↓                                  │
│  moka TinyLFU 缓存                       │
└──────────────────────────────────────────┘
        ↕ C ABI (零拷贝)
┌──────────────────────────────────────────┐
│  Rust binary  │  Python ctypes  │  Go FFI │
└──────────────────────────────────────────┘
```

---

## 项目结构

```
pks-db/
├── .ai/
│   └── context.md           # AI 上下文文档
├── .trae/
│   └── rules/
│       └── pks-db-rules.md  # 项目规则
├── docs/
│   ├── ROADMAP.md           # 技术路线图
│   ├── TRANSACTION_DESIGN.md # 事务设计文档
│   ├── papers-2025-2026.md  # 论文研究
│   └── storage-comparison.md # 存储对比
├── src/
│   ├── lib.rs              # 库入口 + C ABI 导出
│   ├── main.rs             # CLI 示例
│   ├── protocol.rs         # DSQP 协议定义
│   ├── executor.rs         # DSQP 直译执行器
│   ├── engine.rs           # 数据库顶层 API
│   ├── entity.rs           # 实体图谱
│   ├── cache.rs            # 指纹缓存
│   ├── error.rs            # 错误类型
│   └── storage/
│       ├── mod.rs
│       └── emdb_backend.rs # emdb 存储后端
├── sdk/python/pksdb/       # Python SDK (ctypes)
├── benches/                # 性能基准测试
└── Cargo.toml
```

---

## 技术栈

| 组件 | 技术 | 版本 |
|---|---|---|
| 语言 | Rust (Edition 2021) | - |
| 存储 | emdb (Bitcask + SkipMap) | v1.0 |
| 缓存 | moka (TinyLFU) | v0.12 |
| 并发 | DashMap + parking_lot | - |
| Python 绑定 | ctypes (零依赖) | - |
| 序列化 | serde_json | v1 |

---

## 文档

| 文档 | 说明 |
|------|------|
| [ROADMAP.md](docs/ROADMAP.md) | 技术路线图，包含版本规划和论文研究 |
| [TRANSACTION_DESIGN.md](docs/TRANSACTION_DESIGN.md) | 事务设计文档，包含四种事务模式 |
| [papers-2025-2026.md](docs/papers-2025-2026.md) | 2025-2026 年数据库论文研究 |
| [storage-comparison.md](docs/storage-comparison.md) | 存储引擎对比分析 |
| [DIALOGUE_SUMMARY.md](docs/DIALOGUE_SUMMARY.md) | 项目对话记录，包含所有设计决策和讨论 |

---

## License

Apache-2.0
