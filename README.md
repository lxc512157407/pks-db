# PKS-DB: AI Agent 原生数据库

<p align="center">
  <strong>全球首个原生支持 DSQP 协议的嵌入式数据库</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/language-Rust-orange" alt="Rust">
  <img src="https://img.shields.io/badge/license-Apache%202.0-blue" alt="License">
  <img src="https://img.shields.io/badge/protocol-DSQP%20v1-green" alt="DSQP">
  <img src="https://img.shields.io/badge/storage-Bitcask%20(自研)-purple" alt="Bitcask">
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
| **Bitcask 引擎** | 自研 Bitcask，mmap + hash index，读 8-25x 快于 B-tree |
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
        FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
    ],
    ..Default::default()
})?;

// 插入
let res = db.execute(&DsqpRequest {
    operation: DsqpOperation::Insert,
    table: "users".into(),
    data: HashMap::from([
        ("name".into(), json!("Alice")),
        ("age".into(), json!(28)),
    ]),
    ..Default::default()
})?;

// 查询（v0.5 多表格式：filters key=表名，fields key=表名）
let res = db.execute(&DsqpRequest {
    operation: DsqpOperation::Select,
    table: "users".into(),
    filters: HashMap::from([("users".into(), json!({"age": {"$gt": 25}}))]),
    fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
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

# 查询（v0.5 多表格式：filters key=表名，fields key=表名）
result = db.execute({
    "operation": "select",
    "table": "users",
    "filters": {"users": {"age": {"$gt": 25}}},
    "fields": {"users": ["name", "age"]}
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
  "filters": { "users": { "status": 1, "age": { "$gt": 25 } } },
  "fields": { "users": ["id", "name"] },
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
│  自研 Bitcask (纯 Rust, ACID)            │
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
│   ├── roadmap.md           # 优化路线图
│   ├── ROADMAP1.md          # 全阶段技术审计报告
│   ├── TRANSACTION_DESIGN.md # 事务设计文档
│   ├── DSQP_V05_DESIGN.md   # DSQP v0.5 协议设计
│   ├── dsqp.md              # DSQP v0.5 协议规范
│   ├── development-status.md # 开发状态总览
│   ├── storage-comparison.md # 存储引擎对比分析
│   ├── emdb.md              # emdb 技术文档（参考）
│   └── optimization_report.md # 优化报告
├── src/
│   ├── lib.rs              # 库入口 + C ABI 导出
│   ├── main.rs             # CLI 示例
│   ├── protocol.rs         # DSQP v0.5 协议定义
│   ├── executor.rs         # DSQP 直译执行器（多跳 JOIN）
│   ├── engine.rs           # PksDb 顶层 API（同步 + 异步）
│   ├── entity.rs           # 实体图谱 + 关系 BFS
│   ├── cache.rs            # moka TinyLFU 查询缓存
│   ├── error.rs            # 错误类型
│   └── storage/
│       ├── mod.rs
│       ├── bitcask/        # 自研 Bitcask 存储引擎
│       │   ├── engine.rs   # PksEngine 核心（CRUD/compact/recovery）
│       │   ├── format.rs   # 紧凑帧格式（PKS 魔数 + 4 种 tag）
│       │   ├── index.rs    # 64-shard seqlock 开放寻址哈希索引
│       │   ├── journal.rs  # WAL + Group Commit
│       │   ├── region.rs   # Region 分区管理 + Zone Map
│       │   ├── vlog.rs     # KV 分离（WiscKey 风格）
│       │   └── field_index.rs # 字段级 Posting List 索引
│       ├── bitcask_backend.rs # StorageBackend trait 实现
│       ├── pks_backend.rs  # emdb 存储后端（参考对照）
│       ├── field_index.rs  # 字段索引（Bitmap + FieldIndex）
│       ├── planner.rs      # 查询计划生成器
│       ├── gc_worker.rs    # GC 后台回收
│       ├── observe.rs      # 变更事件总线
│       ├── region.rs       # Region 管理（对外接口）
│       ├── sm4_encrypt.rs  # SM4-GCM 信创加密
│       ├── storage_strategy.rs # 存储策略选择
│       └── value_compress.rs   # 值压缩（Snappy）
├── sdk/python/pksdb/       # Python SDK (ctypes)
├── tests/                  # 集成测试（11 个文件）
├── benches/                # 性能基准测试（4 个）
└── Cargo.toml
```

---

## 技术栈

| 组件 | 技术 | 版本 |
|---|---|---|
| 语言 | Rust (Edition 2021) | - |
| 存储 | 自研 Bitcask 引擎（参考 emdb 设计） | v0.3 |
| 缓存 | moka (TinyLFU) | v0.12 |
| 序列化 | serde_json + bincode（内部存储） | v1 |
| 并发 | DashMap + parking_lot + tokio | - |
| 加密 | SM4-GCM（信创） | - |
| Python 绑定 | ctypes (零依赖) | - |

---

## 文档

| 文档 | 说明 |
|------|------|
| [roadmap.md](docs/roadmap.md) | 优化路线图，版本规划和论文研究 |
| [ROADMAP1.md](docs/ROADMAP1.md) | 全阶段技术审计报告（45+ 篇论文覆盖） |
| [TRANSACTION_DESIGN.md](docs/TRANSACTION_DESIGN.md) | 事务设计文档，包含四种事务模式 |
| [DSQP_V05_DESIGN.md](docs/DSQP_V05_DESIGN.md) | DSQP v0.5 协议优化设计 |
| [dsqp.md](docs/dsqp.md) | DSQP v0.5 完整协议规范 |
| [development-status.md](docs/development-status.md) | 开发状态总览 |
| [storage-comparison.md](docs/storage-comparison.md) | 存储引擎对比分析 |
| [emdb.md](docs/emdb.md) | emdb 技术文档（参考对照） |

---

## License

Apache-2.0
