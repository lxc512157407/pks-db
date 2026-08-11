# PKS-DB 多形态内核：Write Once, Deploy Anywhere

> **核心卖点**：一套 Rust 内核覆盖 5 种部署形态，应用代码零修改迁移。
>
> 可运行证明：`cargo run --bin demo_multi_form --features "distributed,crypto-gm"`

---

## TL;DR

传统数据库每个部署形态是独立产品。PKS-DB 用**一套内核**覆盖全部 5 种：

| 形态 | 传统方案 | PKS-DB |
|:---|:---|:---|
| 嵌入式 | SQLite / RocksDB | `PksDbBuilder::memory()` |
| 持久化嵌入式 | SQLite + WAL | `PksDbBuilder::persistent(path)` |
| 传统 C/S | PostgreSQL / MySQL | `+ ClusterConfig::single_node()` + HTTP server |
| 分布式 | CockroachDB / TiDB / ScyllaDB | `+ ClusterConfig::three_node()` + Raft |
| 云原生 | Snowflake / Aurora | `+ stateless_compute + K8s Operator` |

**应用代码完全相同**——同一份 `DsqpRequest`，同一份 `db.execute()`，同一份响应处理。

---

## 1. 问题：碎片化的数据库市场

当前数据库市场按部署形态严重碎片化：

```
嵌入式          C/S            分布式          AI原生          云原生
─────         ────           ──────         ──────         ──────
SQLite        PostgreSQL     CockroachDB    Pinecone       Snowflake
RocksDB       MySQL          TiDB           Weaviate       Aurora
DuckDB        Oracle         ScyllaDB       Milvus         BigQuery
LevelDB       SQL Server     YugabyteDB     Qdrant         Redshift
```

**每跨一个形态 = 重写**：
- SQLite → PostgreSQL：换语言（C → C++）、换协议（嵌入式 API → 网络协议）、换运维
- PostgreSQL → CockroachDB：换部署（单机 → 多节点）、换一致性模型、换运维
- 任何 → 云原生：换计费模型、换存储层、换运维

企业从开发到生产的演进路径（嵌入式 → C/S → 分布式 → 云原生）意味着**至少 3 次重写**。

## 2. PKS-DB 方案：一套内核，5 种形态

### 2.1 架构基础

PKS-DB 的内核设计使得部署形态只是**配置差异**，而非代码差异：

```
┌─────────────────────────────────────────────────────────┐
│              应用代码（DsqpRequest + execute）            │
│                 ↓ 对所有形态完全相同 ↓                   │
├─────────────────────────────────────────────────────────┤
│                    PksDb 内核                            │
│  ┌──────────┐ ┌──────────┐ ┌──────────┐ ┌──────────┐  │
│  │ 查询引擎 │ │ 存储引擎 │ │ 复制引擎 │ │ 安全引擎 │  │
│  │(DsqpExec)│ │(PaxBackend)│ │(Raft+HLC)│ │(SM9/RBAC)│  │
│  └──────────┘ └──────────┘ └──────────┘ └──────────┘  │
├─────────────────────────────────────────────────────────┤
│          部署形态层（Builder 配置切换）                  │
│  memory() │ persistent() │ + cluster_config │ + stateless│
└─────────────────────────────────────────────────────────┘
```

关键设计：
1. **`PksDb` trait 统一接口**：上层（executor / SQL router / DataFusion provider）只认 `Arc<dyn StorageBackend>`
2. **`PksDbBuilder` 配置驱动**：形态切换 = 改 Builder 方法，不改业务代码
3. **Feature 编译时裁剪**：不需要分布式？`--no-default-features` 去掉 Raft/CXL/shared WAL

### 2.2 五种形态配置

#### 形态 1：嵌入式（纯内存）
```rust
let db = PksDbBuilder::memory().build()?;
```
场景：开发测试、单元测试、临时计算。零部署开销，进程退出数据消失。

#### 形态 2：嵌入式（磁盘持久化）
```rust
let db = PksDbBuilder::persistent("/data/myapp.db").build()?;
```
场景：边缘设备、桌面应用、IoT。单机持久化，bitcask LSM 存储。

#### 形态 3：传统 C/S
```rust
let cluster = ClusterConfig::single_node();
let db = PksDbBuilder::memory()
    .with_cluster_config(cluster)
    .build()?;
// + 启动 HTTP/MCP server（mcp/http.rs）
```
场景：单机服务端，客户端通过 HTTP/MCP 协议访问。与形态 1/2 共用同一内核。

#### 形态 4：分布式（Raft 多节点）
```rust
let cluster = ClusterConfig::three_node(local_id, node_addrs);
let db = PksDbBuilder::memory()
    .with_cluster_config(cluster)
    .with_transport(transport)
    .build()?;
```
场景：多副本高可用，Raft 强一致，自动 leader 选举、故障转移。同一内核代码。

#### 形态 5：云原生
```rust
let db = PksDbBuilder::memory()
    .with_cluster_config(cluster)
    .with_stateless_compute(rpc, shard_router)  // 存算分离
    .enable_unified_hooks()                      // 审计/监控/加密横切
    .build()?;
// + K8s Operator（deploy/ 目录 Helm chart）
```
场景：K8s 部署、存算分离、Serverless 冷热分层。

### 2.3 应用代码：完全相同

无论哪种形态，**业务代码**完全一致：

```rust
// 建表
db.create_table(EntityDef {
    table_name: "products".into(),
    fields: vec![/* ... */],
    ..Default::default()
})?;

// 插入
let resp = db.execute(&DsqpRequest {
    operation: DsqpOperation::Insert,
    table: "products".into(),
    data: json!({"id": 1, "name": "Widget", "price": 9.99}),
    ..Default::default()
})?;

// 查询
let resp = db.execute(&DsqpRequest {
    operation: DsqpOperation::Select,
    table: "products".into(),
    ..Default::default()
})?;
```

**从形态 1 迁移到形态 4，应用代码零行修改**——只需改 `PksDbBuilder` 配置。

## 3. 可运行证明

```sh
# 运行多形态演示（5/5 形态通过）
cargo run --bin demo_multi_form --features "distributed,crypto-gm"
```

输出（节选）：
```
┌─ 形态 1/5：嵌入式（纯内存）── ✅ 通过
┌─ 形态 2/5：嵌入式（磁盘持久化）── ✅ 通过
┌─ 形态 3/5：传统 C/S ── ✅ 通过
┌─ 形态 4/5：分布式（Raft 多节点）── ✅ 通过
┌─ 形态 5/5：云原生 ── ✅ 通过

结果：5/5 形态通过
🎯 核心论点验证成功：同一份 Rust 应用代码，在全部 5 种部署形态下零修改运行通过。
```

演示源码：`src/bin/demo_multi_form.rs`。完整的 `app_logic()` 函数（建表+插入+查询）对部署形态完全无感知。

## 4. 竞争优势

### 对开发者
- **学习一次**：一套 API（DsqpRequest）、一套查询语言（DSQP + SQL 兼容）
- **迁移零成本**：从嵌入式到分布式，改 Builder 配置即可
- **无供应商锁定**：内核是 Rust 库，不是云服务

### 对运维
- **一套运维工具**：监控、备份、升级流程统一
- **渐进式扩展**：开发用嵌入式、上线用 C/S、扩容用分布式、上云用云原生
- **Feature 裁剪**：`--no-default-features` 去掉不需要的能力，二进制最小化

### 对企业
- **降低 TCO**：一套技能栈、一套运维流程，而非 SQLite DBA + PostgreSQL DBA + 分布式 DBA
- **平滑演进**：业务从原型到生产无需重写数据层
- **合规友好**：国密 SM2/3/4/9 内置，信创市场首选（见 crypto-gm feature）

## 5. 技术实现要点

### 5.1 存储后端 trait 抽象
`StorageBackend` trait 定义了所有形态共用的接口（insert/update/delete/scan/create_table/...）。`RemoteShardBackend`（分布式）和 `BitcaskBackend`（本地）实现同一 trait，上层无感知。

### 5.2 编译时 Feature 裁剪
```toml
[features]
default = ["gpu", "distributed", "crypto-gm", "vector-search", ...]
# 最小嵌入式：cargo build --no-default-features
# 纯国密分布式：cargo build --no-default-features --features "distributed,crypto-gm"
```

### 5.3 运行时 Builder 配置
`PksDbBuilder` 用建造者模式按需注入：cluster_config / transport / shared_wal / stateless_compute / hook_registry / cdc_manager / cluster_scaler。

## 6. 对比表

| 维度 | SQLite | PostgreSQL | CockroachDB | PKS-DB |
|:---|:---|:---|:---|:---|
| 嵌入式 | ✅ | ❌ | ❌ | ✅ |
| C/S | ❌ | ✅ | ✅ | ✅ |
| 分布式 | ❌ | ❌（需扩展） | ✅ | ✅ |
| AI 原生（向量） | ❌ | ❌（需 pgvector） | ❌ | ✅ |
| 云原生（存算分离） | ❌ | ❌ | 部分 | ✅ |
| **同一代码库** | — | — | — | **✅** |
| **迁移零重写** | — | — | — | **✅** |

---

*Phase 2-B 路线图交付。可运行证明见 `src/bin/demo_multi_form.rs`。*
