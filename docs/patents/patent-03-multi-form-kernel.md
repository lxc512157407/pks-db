# 专利技术交底书：五态合一多形态数据库内核及配置驱动形态切换方法

> **⚠️ 先有技术调查声明**：本文件的先有技术分析基于公开文献和领域知识，**未经过 Google Patents / CNIPA / USPTO 的独立数据库检索验证**。提交专利申请前，必须委托专利代理机构进行专业的专利数据库检索（FTO 检索），以确认本发明的真实新颖性。

---

## 发明名称

**一种五态合一多形态数据库内核及基于 Builder 配置的运行时形态切换方法**

---

## 项目背景介绍

### 2.1 现有技术的缺陷

传统数据库市场按部署形态严重碎片化：

| 形态 | 典型产品 | 问题 |
|------|---------|------|
| 嵌入式 | SQLite、RocksDB、DuckDB | 只能嵌入式，无法直接升级为 C/S 或分布式 |
| 传统 C/S | PostgreSQL、MySQL | 单机瓶颈，无法水平扩展为分布式 |
| 分布式 | CockroachDB、TiDB、YugabyteDB | 运维复杂，不适合边缘/嵌入式场景 |
| AI 原生 | Pinecone、Weaviate、Milvus | 仅向量检索，缺乏事务、SQL 兼容、分布式能力 |
| 云原生 | Snowflake、Aurora、BigQuery | 依赖云厂商，无法下沉到边缘或嵌入式 |

企业从开发到生产的演进路径（嵌入式 → C/S → 分布式 → 云原生）意味着**至少 3 次数据层重写**，每次重写涉及：
- 更换语言驱动（C → C++ → Go/Rust）。
- 更换协议（嵌入式 API → 网络协议 → gRPC）。
- 更换运维体系（单机备份 → 主从复制 → 多租户弹性伸缩）。

现有产品的"多形态"通常指**功能叠加**（如 PostgreSQL 有 FDW 联邦查询、pgvector 向量扩展），而非**内核统一**。没有一种数据库能用**同一套 Rust 内核**同时覆盖五种部署形态。

### 2.2 先有技术对比（待独立验证）

| 先有技术 | 年份/来源 | 关键特征 | 与本发明差异 |
|---------|----------|---------|-------------|
| SQLite | public domain | 纯嵌入式，零配置 | 仅嵌入式，无 C/S、分布式、AI 原生、云原生 |
| DuckDB | 2018+ | 嵌入式分析型，进程内 | 仅嵌入式 OLAP，无分布式、无 AI 原生 |
| H-Store / VoltDB | Brown, VLDB 2008 | 单节点和分布式内存数据库 | 不覆盖嵌入式、AI 原生、云原生 |
| Oracle Multitenant | Oracle, ~2013 | 单实例多租户 | 不覆盖嵌入式、AI 原生、云原生形态切换 |
| Snowflake | SIGMOD 2016-2018 | 云原生存算分离 | 仅云原生，无法下沉为嵌入式或 C/S |
| TiDB / CockroachDB | 2015+ | 分布式 NewSQL | 不覆盖嵌入式、AI 原生形态 |
| Milvus / Pinecone | 2020+ | 专用向量数据库 | 仅 AI 原生场景，无事务、无分布式强一致 |

**本发明关键差异**：**单二进制、单代码库、同一套内核**，通过 Builder 配置驱动切换五种部署形态，应用代码（`DsqpRequest` + `execute`）**零行修改**。

---

## 项目实施过程

### 3.1 技术方案总览

本发明涉及一种**五态合一多形态数据库内核架构**，核心思想是：

- **一套内核**：`PaxBackend`（PAX 列存 + Bitcask 行缓冲）、`DsqpExecutor`（统一执行器）、`PksHook`（横切面钩子）、SM9/SM2/SM3/SM4 国密安全引擎，全部形态共用。
- **配置驱动切换**：`PksDbBuilder` 用建造者模式按需注入组件，形态切换 = 改 Builder 方法，不改业务代码。
- **编译时裁剪**：Feature 门控（`--no-default-features` + 挑选 feature），不需要的能力不编译进二进制。
- **单节点 = 分布式特例**：`RemoteShardBackend` 在 `shard_router=None` 时直接透传本地 backend，零 RPC 开销。

### 3.2 五种形态的配置路径

#### 形态 1：嵌入式（纯内存）

```rust
let db = PksDbBuilder::memory().build()?;
```

- 无 WAL、无 Raft、无网络。
- 数据驻留进程内存，退出即丢失。
- 适用：开发测试、单元测试、临时计算。

#### 形态 2：嵌入式（磁盘持久化）

```rust
let db = PksDbBuilder::persistent("/data/myapp.db").build()?;
```

- 启用 `GroupCommitWal`（bitcask region 即 WAL）。
- 单节点 crash-safe，append-before-index 原子性。
- 适用：边缘设备、桌面应用、IoT。

#### 形态 3：传统 C/S

```rust
let cluster = ClusterConfig::single_node();
let db = PksDbBuilder::persistent(path)
    .with_cluster_config(cluster)
    .build()?;
// + 启动 HTTP/MCP server（mcp/http.rs）
```

- 单节点 + HTTP/MCP 网络入口。
- 与形态 1/2 共用同一内核，只是加了 server 壳。
- 适用：单机服务端、网络访问。

#### 形态 4：分布式（Multi-Raft）

```rust
let cluster = ClusterConfig::three_node(local_id, node_addrs);
let db = PksDbBuilder::persistent(path)
    .with_cluster_config(cluster)
    .with_transport(transport)
    .with_hook_registry(registry)
    .build()?;
```

- Multi-Raft 多分片，RPC 节点间复制。
- `RemoteShardBackend` 按 shard_key 路由 DML，DDL 走 Raft 日志。
- 适用：多副本高可用、水平扩展。

#### 形态 5：云原生（存算分离）

```rust
let db = PksDbBuilder::persistent(path)
    .with_cluster_config(cluster)
    .with_stateless_compute(rpc, shard_router)
    .with_block_persistence(object_store_backend)
    .enable_unified_hooks()
    .build()?;
```

- 存储节点：WAL + Raft 日志 + 热区 bitcask + 冷区对象存储（S3/OSS）。
- 计算节点：无状态（`StatelessComputeNode`），秒级扩缩容，增量重放。
- 适用：K8s 部署、Serverless、弹性伸缩。

### 3.3 核心抽象：StorageBackend trait

所有形态的上层（`DsqpExecutor`、`PksSqlRouter`、`PksTableProvider`）只持有 `Arc<dyn StorageBackend>`，不感知后端是本地还是远程。

```rust
#[async_trait]
pub trait StorageBackend: Send + Sync {
    fn insert(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()>;
    fn update(&self, table: &str, key: i64, updates: &[(String, CompactValue)]) -> PksResult<()>;
    fn delete(&self, table: &str, key: i64) -> PksResult<()>;
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Vec<CompactValue>>>;
    fn scan(&self, table: &str, range: Range<i64>) -> PksResult<Vec<(i64, Vec<CompactValue>)>>;
    // ...
}
```

实现类：
- `BitcaskBackend`：本地行存（形态 1/2/3/4 本地节点）。
- `PaxBackend`：PAX 列存引擎（所有形态共用）。
- `RemoteShardBackend`：分布式透明路由（形态 4/5），按 shard_key 路由到目标分片 Leader。

**单节点透明性**：`shard_router=None` 时，DML 直接透传到 `local` backend，零 RPC 开销。这就是"单节点 = 分布式特例"的存储层体现。

### 3.4 编译时 Feature 裁剪

```toml
[features]
default = ["gpu", "distributed", "crypto-gm", "vector-search", ...]
# 最小嵌入式：cargo build --no-default-features
# 纯国密分布式：cargo build --no-default-features --features "distributed,crypto-gm"
```

Feature 与运行时钩子挂载是一体两面：
- **运行时**：不需要的能力不挂载钩子（安装即生效，不安装即不存在）。
- **编译时**：不需要的能力不编译进二进制（`#[cfg(feature)]` 门控）。

### 3.5 统一 Hook 体系横切

五种形态共用同一套 `PksHook` trait（10 挂载点）+ `HookRegistry`：

- ② `on_access`：访问记录（凡到即记，认证之前）。
- ③ `before_gate` / `after_gate`：权限闸门（before 可短路）。
- ④ `before_wal` / `after_wal`：WAL 前后（热区注册、审计取值）。
- ⑤ `before_batch` / `on_batch` / `after_batch`：攒批 + Raft flow。
- 节点 `before_node` / `after_node`：apply 前后（观测、缓存失效、ACL 变更）。

横切能力（审计/加密/监控/RLS/CDC/热区）做成插件挂到挂载点，主路径零改动。不安装就不存在，不编译就不打包。

---

## 项目进展展示

### 4.1 已落地代码锚点

| 组件 | 文件 | 行号 | 状态 |
|------|------|------|------|
| `StorageBackend` trait | `src/storage/pks_backend/mod.rs` | — | ✅ 已落地 |
| `PksDbBuilder` 建造者模式 | `src/engine/builder.rs` | — | ✅ 已落地 |
| `RemoteShardBackend` 透明路由 | `src/distributed/remote_backend.rs` | 58+ | ✅ 已落地 |
| `ClusterConfig` 单节点/多节点 | `src/engine/config.rs` | — | ✅ 已落地 |
| `StatelessComputeNode` 存算分离 | `src/distributed/stateless_compute.rs` | — | ✅ 已落地 |
| `BlockPersistence` 冷层后端抽象 | `src/storage/tiered_store/backends/` | — | ✅ 已落地 |
| Feature 裁剪配置 | `Cargo.toml` | — | ✅ 已落地 |
| `PksHook` trait + HookRegistry | `src/hooks/mod.rs` | 192-395 | ✅ 已落地 |
| 9 个 PksHook 插件实现（首批，现 17 个） | `src/hooks/adapters/`（按插件分文件） | — | ✅ 已落地 |
| 五种形态演示 | `src/bin/demo_multi_form.rs` | — | ✅ 5/5 通过 |

### 4.2 可运行演示

```sh
# 五形态全通过
cargo run --bin demo_multi_form --features "distributed,crypto-gm"
```

输出：
```
┌─ 形态 1/5：嵌入式（纯内存）── ✅ 通过
┌─ 形态 2/5：嵌入式（磁盘持久化）── ✅ 通过
┌─ 形态 3/5：传统 C/S ── ✅ 通过
┌─ 形态 4/5：分布式（Raft 多节点）── ✅ 通过
┌─ 形态 5/5：云原生 ── ✅ 通过
```

### 4.3 架构图

```
┌─────────────────────────────────────────────────────────────┐
│              应用代码（DsqpRequest + execute）                │
│                 ↓ 对所有形态完全相同 ↓                       │
├─────────────────────────────────────────────────────────────┤
│                    PksDb 内核                                │
│  ┌──────────┐ ┌──────────┐ ┌──────────┐ ┌──────────┐      │
│  │ 查询引擎  │ │ 存储引擎  │ │ 复制引擎  │ │ 安全引擎  │      │
│  │(DsqpExec)│ │(PaxBackend│ │(Raft+HLC)│ │(SM9/RBAC)│      │
│  └──────────┘ └──────────┘ └──────────┘ └──────────┘      │
├─────────────────────────────────────────────────────────────┤
│          部署形态层（Builder 配置切换）                       │
│  memory() │ persistent() │ + cluster_config │ + stateless  │
└─────────────────────────────────────────────────────────────┘
```

**图 1**：五态合一多形态数据库内核架构图

---

## 权利要求（草案，供专利代理人深挖）

### 独立权利要求 1

一种多形态数据库内核架构，其特征在于，包括：

- **统一存储后端抽象层**：定义 `StorageBackend` 接口，上层执行器仅持有该接口的引用，不感知后端具体实现；
- **本地后端实现**：提供基于 Bitcask 行缓冲和 PAX 列存的 `PaxBackend` 实现，支持内存模式和持久化模式；
- **分布式后端实现**：提供 `RemoteShardBackend`，按分片键路由请求到目标 Raft 组 Leader，DDL 操作通过 Raft 日志复制；
- **配置驱动形态切换模块**：通过 Builder 模式在运行时按需注入集群配置、传输层、共享 WAL、无状态计算节点和钩子注册中心，实现嵌入式、C/S、分布式、AI 原生和云原生五种部署形态的切换；
- **编译时功能裁剪机制**：通过 Cargo Feature 门控，在编译时选择性包含分布式、国密、向量搜索和 GPU 加速能力。

### 从属权利要求 2-5（草案）

2. 根据权利要求 1，其特征在于，所述分布式后端实现在无分片路由器配置时，直接将请求透传到本地存储后端，实现单节点模式与分布式模式的内核统一。
3. 根据权利要求 1，其特征在于，所述五种部署形态包括：纯内存嵌入式、磁盘持久化嵌入式、客户端/服务器模式、Multi-Raft 分布式模式和存算分离云原生模式。
4. 根据权利要求 1，其特征在于，所述统一存储后端抽象层进一步通过 `PksHook` trait 在 WAL 前后、闸门前后、攒批前后和节点 apply 前后提供横切挂载点，审计、加密、监控和热区管理能力以插件形式挂载，主路径零改动。
5. 根据权利要求 1，其特征在于，所述配置驱动形态切换模块采用建造者模式，应用代码通过链式调用配置数据库实例，从嵌入式迁移到分布式时无需修改业务代码。

---

*本交底书基于 PKS-DB 项目源码和架构文档整理，代码锚点已标注。提交前需补 Google Patents / CNIPA 独立验证。*
