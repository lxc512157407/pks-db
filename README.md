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
  <img src="https://img.shields.io/badge/version-v0.8.3-blueviolet" alt="Version">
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

PKS-DB 是一款专为 AI Agent 设计的**主存储数据库**。它直接执行 **DSQP (Dynamic-Static Query Protocol)** 声明式 JSON 指令，**不经过 SQL 解析层**，零 SQL 开销。

### 核心定位

**PKS-DB 是主存储，不是缓存。**

| 组件 | 角色 | 说明 |
|------|------|------|
| **PKS-DB** | 主存储 | 完整数据、向量索引、文本索引、事务日志 |
| **传统数据库** | 备份 | 数据备份、未命中查询回退、数据恢复 |

### 和传统数据库的区别

```
传统路径:  DSQP JSON → 生成SQL → SQL解析 → 查询规划 → 执行 → 返回
PKS-DB:    DSQP JSON → 校验 → Bitcask直操作 → 返回
```

### 和 Redis 的区别

| 维度 | Redis | PKS-DB |
|------|-------|--------|
| **定位** | 缓存层 | 主存储层 |
| **持久化** | 可选 | 必须 |
| **数据完整性** | 不保证 | 保证 |
| **索引能力** | 无 | 向量 + 文本 |
| **查询能力** | KV | DSQP 全功能 |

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
│   ├── README.md            # 文档中心门户
│   ├── install.md           # 安装指南
│   ├── CONTRIBUTING.md      # 贡献指南
│   ├── CODE_OF_CONDUCT.md   # 行为准则
│   ├── SECURITY.md          # 安全政策
│   ├── hello-world.md       # 3 分钟快速体验
│   ├── getting-started.md   # 完整入门教程
│   ├── dsqp.md              # DSQP v0.5 协议规范
│   ├── architecture.md      # 架构设计
│   ├── roadmap.md           # 版本路线图
│   ├── faq.md               # 常见问题
│   ├── changelog.md         # 版本历史
│   ├── operations/          # 60+ 种操作详解
│   ├── storage/             # 存储引擎文档
│   ├── search/              # 检索引擎文档
│   ├── features/            # 高级功能文档
│   ├── guides/              # 开发指南
│   ├── benchmarks/          # 性能基准
│   ├── examples/            # 场景案例
│   ├── reference/           # API 参考
│   └── archive/             # 历史归档
├── src/
│   ├── lib.rs              # 库入口 + C ABI 导出
│   ├── main.rs             # CLI 示例
│   ├── protocol/           # DSQP v0.5 协议模块
│   │   ├── filter.rs       # 协议过滤器（401行）
│   │   └── mod.rs          # 协议模块入口
│   ├── executor/           # DSQP 直译执行器（多跳 JOIN）
│   │   ├── state.rs        # 执行器状态管理（502行）
│   │   ├── pipeline/       # 流水线执行模块
│   │   │   └── pipeline_serial.rs # 流水线序列化（444行）
│   │   └── mod.rs          # 执行器模块入口
│   ├── engine.rs           # PksDb 顶层 API（547行）
│   ├── entity/             # 实体图谱 + 关系 BFS
│   │   ├── extended_types.rs # 类型扩展（486行）
│   │   └── mod.rs          # 实体模块入口
│   ├── net_guard/          # SSRF 防护模块
│   │   ├── net_guard.rs        # 网络守护主API（249行）
│   │   ├── net_guard_core.rs   # SSRF防护核心逻辑（418行）
│   │   └── mod.rs          # 网络守护模块入口
│   ├── cache/              # moka TinyLFU 查询缓存
│   │   ├── intelligent.rs      # 智能缓存管理（336行）
│   │   ├── intelligent_config.rs # 智能缓存配置（90行）
│   │   └── mod.rs          # 缓存模块入口
│   ├── sql_compat/         # SQL 兼容层
│   │   ├── functions.rs       # SQL函数主入口（106行）
│   │   ├── date_functions.rs  # 日期时间函数（250行）
│   │   ├── decimal_functions.rs # Decimal数学函数（167行）
│   │   ├── array_enum_uuid_functions.rs # 数组/枚举/UUID函数（233行）
│   │   ├── translator.rs     # SQL转译器主模块（390行）
│   │   ├── translator_filters.rs # 过滤器提取（182行）
│   │   └── mod.rs           # SQL兼容层入口
│   ├── mcp/                # MCP 服务器模块
│   │   ├── http.rs           # HTTP服务器主逻辑（504行）
│   │   ├── http_security.rs  # 认证和CORS策略（105行）
│   │   ├── http_dsqp.rs      # DSQP协议处理
│   │   ├── http_mcp.rs       # MCP协议处理
│   │   ├── http_sql.rs       # SQL兼容处理
│   │   ├── http_sse.rs       # SSE流式响应
│   │   └── mod.rs           # MCP模块入口
│   ├── datafusion/         # DataFusion 集成
│   │   ├── router.rs         # 数据路由主逻辑（418行）
│   │   ├── router_utils.rs   # 路由辅助函数（204行）
│   │   └── mod.rs           # DataFusion模块入口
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
├── examples/               # 示例代码
│   ├── basic_operations.rs # CRUD 基础操作示例
│   ├── sm9_signature.rs    # SM9 签名验签示例
│   ├── vector_search.rs    # 向量检索示例
│   └── pks.toml            # 配置文件示例
├── tests/                  # 集成测试（11 个文件）
├── benches/                # 性能基准测试（4 个）
└── Cargo.toml
```

---

## 技术栈

| 组件 | 技术 | 版本 |
|---|---|---|
| 语言 | Rust (Edition 2024) | - |
| 存储 | 自研 Bitcask 引擎（参考 emdb 设计） | v0.3 |
| 缓存 | moka (TinyLFU) | v0.12 |
| 序列化 | serde_json + bincode（内部存储） | v1 |
| 并发 | DashMap + parking_lot + tokio | - |
| 加密 | SM4-GCM（信创） | - |
| Python 绑定 | ctypes (零依赖) | - |

---

## 文档

### 入门

| 文档 | 说明 |
|------|------|
| [文档中心](docs/README.md) | 完整文档导航门户 |
| [安装指南](docs/install.md) | 各平台编译安装说明 |
| [3 分钟 Hello World](docs/hello-world.md) | 最快上手指南 |
| [快速开始](docs/getting-started.md) | 完整入门教程 |

### 核心参考

| 文档 | 说明 |
|------|------|
| [DSQP 协议规范](docs/dsqp.md) | DSQP v0.5 完整协议规范 |
| [架构设计](docs/architecture.md) | 系统架构与设计决策 |
| [操作总览](docs/operations/overview.md) | 全部 60+ 种操作详解 |
| [性能基准](docs/benchmarks/index.md) | 多维度性能测试报告 |
| [术语表](docs/glossary.md) | 核心概念与术语定义 |
| [常见问题](docs/faq.md) | FAQ 与 troubleshooting |
| [版本历史](docs/changelog.md) | 变更日志 |
| [路线图](docs/roadmap.md) | 版本规划与论文研究 |
| [全阶段审计](docs/ROADMAP1.md) | 全阶段技术审计报告 |
| [开发状态](docs/development-status.md) | 开发进度总览 |
| [事务设计](docs/TRANSACTION_DESIGN.md) | 四种事务模式设计 |
| [DSQP 设计](docs/DSQP_V05_DESIGN.md) | DSQP v0.5 协议优化设计 |
| [emdb 参考](docs/emdb.md) | emdb 技术文档（参考对照） |

### 社区 & 贡献

| 文档 | 说明 |
|------|------|
| [贡献指南](docs/CONTRIBUTING.md) | 开发环境、代码规范、PR 流程 |
| [行为准则](docs/CODE_OF_CONDUCT.md) | 社区行为准则 |
| [安全政策](docs/SECURITY.md) | 漏洞报告与安全声明 |

---

## License

Apache-2.0
