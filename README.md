# PKS-DB: AI Agent 原生数据库

<p align="center">
  <strong>全球首个原生支持 DSQP 协议的嵌入式数据库</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/language-Rust-orange" alt="Rust">
  <img src="https://img.shields.io/badge/license-Apache%202.0-blue" alt="License">
  <img src="https://img.shields.io/badge/protocol-DSQP%20v1-green" alt="DSQP">
  <img src="https://img.shields.io/badge/storage-redb%20B--tree-purple" alt="redb">
  <img src="https://img.shields.io/badge/Python-ctypes-yellow" alt="Python ctypes">
</p>

## 什么是 PKS-DB？

PKS-DB 是一款专为 AI Agent 设计的原生嵌入式数据库。它直接执行 **DSQP (Dynamic-Static Query Protocol)** 声明式 JSON 指令，**不经过 SQL 解析层**，零 SQL 开销。

### 和传统数据库的区别

```
传统路径:  DSQP JSON → 生成SQL → SQL解析 → 查询规划 → 执行 → 返回
PKS-DB:    DSQP JSON → 校验 → B-tree直操作 → 返回
```

## 核心特性

- **零 SQL** - DSQP 协议直译执行，没有 SQL 注入风险
- **纯 Rust** - 编译期内存安全，无 C/C++ 依赖链
- **嵌入式** - 无需独立服务进程，进程内调用
- **Python ctypes** - 编译出 dll 后 Python 直接调用，无需 pip/PyO3
- **指纹缓存** - SHA256 请求级缓存
- **并发安全** - DashMap + parking_lot
- **C ABI 导出** - 任何语言都能通过 FFI 调用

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

支持 8 种操作：`select` / `insert` / `update` / `delete` / `observe` / `actuate` / `subscribe` / `call`

支持过滤运算符：`$eq` / `$ne` / `$gt` / `$gte` / `$lt` / `$lte` / `$in` / `$like`

## 架构

```
┌──────────────────────────────────────────┐
│              PKS-DB Engine               │
│                                          │
│  DSQP JSON → 校验 → 过滤/排序/投影       │
│       ↓                                  │
│  redb B-tree (纯 Rust, ACID)            │
│       ↓                                  │
│  SHA256 指纹缓存 (DashMap)               │
└──────────────────────────────────────────┘
        ↕ C ABI (零拷贝)
┌──────────────────────────────────────────┐
│  Rust binary  │  Python ctypes  │  Go FFI │
└──────────────────────────────────────────┘
```

## 项目结构

```
pks-db/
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
│       └── redb_backend.rs  # redb 存储后端
├── sdk/python/pksdb/        # Python SDK (ctypes)
├── benches/                 # 性能基准测试
└── Cargo.toml
```

## 技术栈

| 组件 | 技术 |
|---|---|
| 语言 | Rust (Edition 2021) |
| 存储 | redb 2.2 (纯 Rust B-tree, ACID) |
| 并发 | DashMap + parking_lot |
| Python 绑定 | ctypes (零依赖) |
| 缓存 | SHA256 指纹 + DashMap |

## License

Apache-2.0
