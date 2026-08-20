# Rust API 使用

本指南介绍如何在 Rust 项目中使用 PKS-DB，包括依赖添加、数据库打开、表创建、DSQP 请求执行、错误处理以及 Feature Flags 配置。

!!! info "PKS-DB 是原生 Rust 库"
    PKS-DB 本身用 Rust 编写，Rust API 是最直接、性能最高的使用方式。所有 DSQP 操作通过 `PksDb::execute()` 方法执行。

---

## 1. 添加依赖

在 `Cargo.toml` 中添加 PKS-DB 依赖：

```toml
[dependencies]
pks-db = { version = "0.8", features = ["default"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
```

!!! tip "从源码构建"
    如果使用未发布的版本，可直接引用本地源码：
    ```toml
    pks-db = { path = "../pks-db" }
    ```

---

## 2. 打开数据库

PKS-DB 支持三种打开模式：

```rust
use pks_db::PksDb;

// 模式1: 内存数据库（最快，进程退出后数据丢失）
let db = PksDb::open_memory()?;

// 模式2: 持久化数据库（文件存储，自动加载向量索引）
let db = PksDb::open_path(std::path::Path::new("./data/mydb"))?;

// 模式3: PAX 列存内存数据库（适合分析型查询）
let db = PksDb::open_pax_memory()?;
```

| 模式 | 方法 | 适用场景 | 持久化 |
|:---|:---|:---|:---|
| 内存模式 | `open_memory()` | 测试、原型、短期任务 | ❌ |
| 文件模式 | `open_path(path)` | 生产环境、需要持久化 | ✅ |
| PAX 内存 | `open_pax_memory()` | OLAP 分析、列式扫描 | ❌ |

!!! info "open_path 的自动恢复"
    `open_path` 打开时会自动加载已持久化的 HNSW 向量索引，无需手动恢复。

---

## 3. 使用配置文件打开数据库

PKS-DB 提供统一的 `PksConfig` 配置对象，支持从 TOML 文件加载并传入 `open_with_config`。

```rust
use pks_db::{PksDb, config::PksConfig};
use std::path::Path;

// 从 TOML 文件加载配置
let config = PksConfig::load("pks.toml")?;

// 使用配置打开持久化数据库
let db = PksDb::open_with_config(Path::new("./data/mydb"), config)?;
```

### 3.1 保存与导出配置

```rust
use pks_db::config::PksConfig;
use std::path::Path;

// 使用默认值并微调
let mut config = PksConfig::default();
config.bitcask.region_size_mb = 128;
config.hnsw.ef_construction = 400;
config.bm25.k1 = 1.8;

// 校验并保存到文件
config.validate()?;
config.save(Path::new("pks.toml"))?;
```

### 3.2 示例 `pks.toml`

```toml
version = 1

[bitcask]
region_size_mb = 64
gc_threshold_regions = 4
flush_interval_ms = 10

[hnsw]
m = 16
ef_construction = 200
ef_search = 100

[bm25]
k1 = 1.5
b = 0.75

[semantic_cache]
max_entries = 1000
default_ttl_secs = 300
```

!!! tip "配置分层"
    `ConfigHierarchy` 支持 `global > instance > table` 三级覆盖。后续 `PksDbBuilder` 会默认使用分层配置解析。

---

## 4. 创建表（EntityDef）

使用 `EntityDef` 和 `FieldDef` 定义表结构：

```rust
use pks_db::{PksDb, entity::{EntityDef, FieldDef, FieldType}};
use std::collections::HashMap;

let db = PksDb::open_memory()?;

db.create_table(EntityDef {
    table_name: "users".into(),
    fields: vec![
        FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        },
        FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        },
        FieldDef {
            name: "age".into(),
            field_type: FieldType::I64,
            zone_map: true,  // 为有序字段构建 Zone Map
            ..Default::default()
        },
        FieldDef {
            name: "embedding".into(),
            field_type: FieldType::Vector(128),
            ..Default::default()
        },
    ],
    relations: HashMap::new(),
    ..Default::default()
})?;
```

!!! tip "FieldType 枚举"
    支持的类型：`I64`、`F64`、`String`、`Bool`、`Bytes`、`Vector(dim)`、`Json`。
    详见 [Schema 定义](schema.md)。

---

## 5. 执行 DSQP 请求

所有操作通过 `DsqpRequest` 结构体描述，`db.execute()` 执行：

```rust
use pks_db::{DsqpRequest, DsqpOperation};

// 插入数据
let insert_req = DsqpRequest {
    operation: DsqpOperation::Insert,
    table: "users".into(),
    data: serde_json::json!({"id": 1, "name": "张三", "age": 25}),
    ..Default::default()
};
let res = db.execute(&insert_req)?;
println!("插入结果: {:?}", res);

// 查询数据
let query_req = DsqpRequest {
    operation: DsqpOperation::Select,
    table: "users".into(),
    filters: HashMap::from([("age".into(), serde_json::json!({">": 20}))]),
    ..Default::default()
};
let res = db.execute(&query_req)?;
println!("查询到 {} 条记录", res.data.len());

// 向量搜索
let vector_req = DsqpRequest {
    operation: DsqpOperation::Select,
    table: "users".into(),
    vector: Some(vec![0.1, 0.2, 0.3]),
    top_k: Some(5),
    ..Default::default()
};
let res = db.execute(&vector_req)?;
```

### 4.1 MCP → 内部操作映射

Rust API 的 `DsqpOperation` 枚举是内部表示。当 AI Agent 通过 MCP 发送 DSQP v1.5 JSON 时，PKS-DB 会自动将 v1.5 操作名映射到内部枚举：

| DSQP v1.5（MCP JSON） | Rust 内部枚举 | 说明 |
|:---|:---|:---|
| `"operation": "query"` | `DsqpOperation::Select` | 查询数据（含文本/向量/混合检索） |
| `"operation": "insert"` | `DsqpOperation::Insert` | 插入数据 |
| `"operation": "update"` | `DsqpOperation::Update` | 更新数据 |
| `"operation": "delete"` | `DsqpOperation::Delete` | 删除数据 |
| `"operation": "transact"` | `DsqpOperation::Saga` | 事务（`mode: "saga"`） |
| `"operation": "memory"` | `DsqpOperation::Remember` / `Recall` / `Forget` | AI 记忆（根据 `action` 区分） |
| `"operation": "watch"` | `DsqpOperation::Observe` | 变更监听 |
| `"operation": "graph"` | `DsqpOperation::Graph` | 图查询 |
| `"operation": "actuate"` | `DsqpOperation::Actuate` | 外部服务调用 |

!!! tip "Rust 开发者注意事项"
    - Rust API 使用 `DsqpOperation::Select` 枚举值，这是内部实现细节。
    - 通过 MCP 发送的 DSQP v1.5 JSON 使用 `"operation": "query"`。
    - MCP Server 内部自动完成 v1.5 操作名到 Rust 枚举的映射。
    - 过滤运算符在两种接口中都使用数学符号：`{">": 20}`（而非 `$gt`）。

### 4.2 DSQP v1.5 JSON 示例（AI Agent 通过 MCP 看到的格式）

以下是 AI Agent 通过 MCP 发送的 DSQP v1.5 JSON，与上面的 Rust 代码等价：

```json
// 查询数据
{
  "operation": "query",
  "table": "users",
  "filters": {"age": {">": 20}},
  "select": ["name", "age"],
  "page": 1,
  "page_size": 20
}

// 向量搜索
{
  "operation": "query",
  "table": "users",
  "vector": [0.1, 0.2, 0.3],
  "top_k": 5
}

// 全文检索
{
  "operation": "query",
  "table": "users",
  "query_text": "张三",
  "top_k": 5
}

// Saga 事务
{
  "operation": "transact",
  "mode": "saga",
  "steps": [...],
  "compensations": {...}
}
```

---

## 6. 处理响应

`execute()` 返回 `DsqpResponse`，包含数据和元信息：

```rust
use pks_db::protocol::DsqpResponse;

let res: DsqpResponse = db.execute(&query_req)?;

// 访问返回数据
for row in &res.data {
    let name = row.get("name").and_then(|v| v.as_str()).unwrap_or("未知");
    let age = row.get("age").and_then(|v| v.as_i64()).unwrap_or(0);
    println!("{}: {} 岁", name, age);
}

// 检查错误
if let Some(err) = &res.error {
    eprintln!("查询失败: {} (code: {:?})", err, res.error_code);
}

// 总记录数
if let Some(total) = res.total {
    println!("共 {} 条记录", total);
}
```

---

## 7. 错误处理（PksResult）

PKS-DB 使用 `PksResult<T>` 作为统一的返回类型，基于 `thiserror`：

```rust
use pks_db::error::{PksResult, PksError};

fn example(db: &PksDb) -> PksResult<()> {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nonexistent".into(),
        ..Default::default()
    };

    match db.execute(&req) {
        Ok(res) => { /* 成功 */ }
        Err(PksError::TableNotFound(table)) => {
            eprintln!("表 {} 不存在", table);
        }
        Err(PksError::FieldNotFound(field)) => {
            eprintln!("字段 {} 不存在", field);
        }
        Err(e) => {
            eprintln!("其他错误: {}", e);
        }
    }
    Ok(())
}
```

!!! tip "? 操作符传播错误"
    使用 `?` 操作符可自动传播错误，无需手动 match：
    ```rust
    let res = db.execute(&req)?;  // 错误自动向上传播
    ```

### 常见错误类型

| 错误 | 说明 |
|:---|:---|
| `PksError::TableNotFound` | 表不存在 |
| `PksError::FieldNotFound` | 字段不存在 |
| `PksError::DuplicateKey` | 主键冲突 |
| `PksError::InvalidType` | 类型不匹配 |
| `PksError::EngineError` | 存储引擎内部错误 |

---

## 8. 批量执行

`execute_batch` 可一次执行多个请求，减少开销：

```rust
let requests = vec![
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: serde_json::json!({"id": 1, "name": "张三"}),
        ..Default::default()
    },
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: serde_json::json!({"id": 2, "name": "李四"}),
        ..Default::default()
    },
];

let results = db.execute_batch(&requests);
for (i, res) in results.iter().enumerate() {
    println!("请求 {}: {:?}", i, res.status);
}
```

---

## 9. 异步 API

PKS-DB 内部使用 Tokio 异步运行时，支持高并发查询：

```rust
use tokio::task::JoinSet;

#[tokio::main]
async fn main() {
    let db = std::sync::Arc::new(PksDb::open_memory().unwrap());
    db.create_table(EntityDef {
        table_name: "items".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
        ],
        ..Default::default()
    }).unwrap();

    let mut tasks = JoinSet::new();

    // 并发执行 100 个查询
    for i in 0..100 {
        let db_clone = std::sync::Arc::clone(&db);
        tasks.spawn(async move {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "items".into(),
                filters: HashMap::from([("id".into(), serde_json::json!(i))]),
                ..Default::default()
            };
            db_clone.execute(&req)
        });
    }

    while let Some(result) = tasks.join_next().await {
        let res = result.unwrap().unwrap();
        println!("查询到 {} 条", res.data.len());
    }
}
```

!!! info "线程安全"
    `PksDb` 内部使用 `Arc<dyn StorageBackend>`，是线程安全的。可通过 `Arc<PksDb>` 在多个异步任务间共享。

---

## 10. Feature Flags

PKS-DB 通过 Cargo Features 控制可选功能：

```toml
[dependencies]
pks-db = { version = "0.8", features = ["gpu", "http-server"] }
```

Note: `metrics` is not a Cargo feature. Metrics are exposed through the built-in DSQP/MCP interfaces. The `full` feature enables only `http-server`, `remote-embed`, and `sec-xinchuang`; it is not an alias for every optional feature.

| Feature | 默认 | 说明 |
|:---|:---|:---|
| `default` | ✅ | 包含 `gpu` |
| `gpu` | ✅ | GPU 加速（Vulkan/ash），加速向量距离计算 |
| `http-server` | ❌ | 内嵌 HTTP 服务器，提供 REST API |
| `metrics` | ❌ | 已移除；指标通过内置 DSQP/MCP 接口提供 |
| `remote-embed` | ❌ | 远程 Embedding API 调用（reqwest） |
| `full` | ❌ | 启用 `http-server`、`remote-embed`、`sec-xinchuang` |

!!! tip "按需启用"
    - **嵌入式场景**：默认配置即可，GPU 加速已内置。
    - **微服务场景**：启用 `http-server`；指标通过 `/metrics` 和管理接口提供。
    - **RAG 场景**：启用 `remote-embed` 调用外部 Embedding 模型。

### 构建命令

```bash
# 默认构建（含 GPU）
cargo build --release

# 纯 CPU 构建（禁用 GPU）
cargo build --release --no-default-features

# 全功能构建
cargo build --release --features full
```

!!! warning "GPU 构建要求"
    `gpu` feature 需要 Vulkan 驱动。无 GPU 环境下用 `--no-default-features` 构建。

---

## 11. C ABI 导出

PKS-DB 编译为动态库（`cdylib`），可供 Python/Go/C# 等语言通过 FFI 调用：

```bash
# 编译为动态库
cargo build --release
# 产物：target/release/pks_db.dll (Windows)
#       target/release/libpks_db.so (Linux)
```

导出的 C ABI 函数：

| 函数 | 说明 |
|:---|:---|
| `dsqp_init(path, len)` | 初始化数据库 |
| `dsqp_execute(input, len)` | 执行 DSQP JSON 请求 |
| `dsqp_result_len()` | 获取结果字节长度 |
| `dsqp_create_table(json, len)` | 创建表 |

详见 [Python SDK 使用](python-sdk.md)。

---

## 下一步

- [Python SDK 使用](python-sdk.md) — 通过 ctypes 调用 Rust 编译的 DLL
- [Schema 定义](schema.md) — EntityDef 和 FieldDef 完整参考
- [性能调优](performance.md) — Rust 侧的性能优化技巧
