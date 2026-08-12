# 专利技术交底书：一种存储后端设备无关的数据库冷分层持久化架构及透明切换方法

> **⚠️ 先有技术调查声明**：本文件的先有技术分析基于公开文献和领域知识，**未经过 Google Patents / CNIPA / USPTO 的独立数据库检索验证**。提交专利申请前，必须委托专利代理机构进行专业的专利数据库检索（FTO 检索），以确认本发明的真实新颖性。

---

## 发明名称

**一种存储后端设备无关的数据库冷分层持久化架构及透明切换方法**

---

## 项目背景介绍

### 2.1 现有技术的缺陷

数据库冷层持久化通常与**具体存储设备强耦合**：

- **本地盘文件系统**：路径硬编码、文件命名硬编码，换存储介质需改代码。
- **对象存储（S3/OSS）**：作为备份/归档 sink，不是热冷分层循环的**活动端点**。
- **RPC 存算分离**：计算节点通过远程过程调用访问存储，但冷块读写逻辑与本地盘混杂。
- **共享 WAL**：仅用于分布式日志复制，不用于冷块持久化。

问题在于：**TieredStore（热冷分层管理器）**在淘汰 Warm 块到 Cold 时，必须知道"冷层在哪里"——是本地盘文件、S3 对象、远程 RPC 服务，还是 SharedWal？这种设备感知让存储引擎无法做到"一次编写，到处运行"。

### 2.2 先有技术对比（待独立验证）

| 先有技术 | 年份/来源 | 关键特征 | 与本发明差异 |
|---------|----------|---------|-------------|
| LocalFileBlockPersistence | PKS-DB, 2026 | 块落到本地盘 `{data_dir}/cold/{table}/{block_idx}.blk` | 仅是四后端之一，非独立架构 |
| ObjectStoreBlockPersistence | PKS-DB, 2026 | 块落到 S3/OSS/MinIO `{prefix}/{table}/{block_idx}.blk` | 仅是四后端之一，非独立架构 |
| SharedWalBlockPersistence | PKS-DB, 2026 | 块进 SharedWal，LSN 作 handle | 仅是四后端之一，非独立架构 |
| RemoteBlockPersistence | PKS-DB, 2026 | RPC 转发到远程存储节点 | 仅是四后端之一，非独立架构 |
| Snowflake micro-partitions | Snowflake, 2016+ | 不可变微分区落在对象存储 | 对象存储是唯一冷层，无本地盘/SharedWal 切换 |
| Aurora storage service | AWS, 2017 | 日志结构化存储，计算节点无状态 | 存储服务是托管服务，非可插拔后端架构 |
| TiFlash / TiKV 分层 | PingCAP, 2016+ | 行存 TiKV + 列存 TiFlash | 两套独立引擎，非统一引擎内热冷分层 |

**本发明关键差异**：在**统一存储引擎**（PaxBackend）内部，定义 `BlockPersistence` trait 作为冷分层持久化的**设备无关抽象层**。TieredStore（热冷分层管理器）是纯内存数据结构，无 I/O 语义；PaxTable 持有 `Arc<dyn BlockPersistence>`，冷块淘汰/升迁时通过统一接口读写，不感知后端是本地盘、S3、RPC 还是 SharedWal。

---

## 项目实施过程

### 3.1 技术方案总览

本发明提供一种**存储后端设备无关的冷分层持久化架构**，核心思想是：

- **TieredStore 纯内存**：热冷分层决策（哪些块淘汰、何时升迁）完全在内存中完成，不感知持久化介质。
- **BlockPersistence trait**：定义 `write_block` / `read_block` / `delete_block` / `list_blocks` 四个方法，所有冷块 I/O 通过此 trait 进行。
- **四后端透明切换**：LocalFile / ObjectStore / Remote / SharedWal 实现同一 trait，运行时按配置注入，上层零改动。
- **Handle 不透明化**：`write_block` 返回 `BlockHandle`（`Vec<u8>`），对调用方不透明。SharedWal 用 LSN 作 handle，LocalFile 用文件路径作 handle，ObjectStore 用 object key 作 handle——TieredStore 不关心。

### 3.2 BlockPersistence trait 定义

```rust
/// Handle returned by `write_block`, identifying the persisted block.
/// For SharedWal this is the raw LSN bytes; for LocalFile/ObjectStore it is the
/// file path / object key bytes. Opaque to the caller.
pub type BlockHandle = Vec<u8>;

/// Persistence backend for cold-tier blocks.
pub trait BlockPersistence: Send + Sync {
    fn write_block(&self, table: &str, block_idx: usize, warm_block: &WarmBlock) -> Result<BlockHandle, String>;
    fn read_block(&self, table: &str, block_idx: usize, handle: &BlockHandle) -> Result<Option<WarmBlock>, String>;
    fn delete_block(&self, table: &str, block_idx: usize, handle: &BlockHandle) -> Result<(), String>;
    fn lsn_for(&self, table: &str, block_idx: usize) -> Option<u64> { None }  // default
    fn list_blocks(&self, table: &str) -> Result<Vec<(BlockHandle)>, String> { ... }  // default error
}
```

**关键设计**：
- `table` + `block_idx` 共同定位一个块；同一后端实例服务所有表。
- 返回值 `BlockHandle` 对调用方不透明——TieredStore 只存储和传递 handle，不解析。
- `list_blocks` 默认返回 error（unsupported），非强制实现。

### 3.3 四后端实现

| 后端 | 文件 | 设备 | Handle 语义 | 适用场景 |
|------|------|------|------------|---------|
| `LocalFileBlockPersistence` | `backends/local_file.rs` | 本地盘 SSD/HDD | `{data_dir}/cold/{table}/{block_idx}.blk` 文件路径 | 单机、嵌入式、边缘 |
| `ObjectStoreBlockPersistence` | `backends/object_store.rs` | S3/OSS/MinIO | `{prefix}/{table}/{block_idx}.blk` object key | 云原生、归档、灾备 |
| `SharedWalBlockPersistence` | `distributed/block_persistence.rs` | SharedWal（分布式日志） | WalLsn（WAL 条目 LSN） | Phase 3 存算分离、全局 LSN |
| `RemoteBlockPersistence` | `backends/rpc.rs` | 远程存储节点 RPC | 远程节点返回的 opaque handle | 存算分离、计算节点无状态 |

### 3.4 透明切换流程

运行时通过 `PaxBackend::with_block_persistence` 或 `inject_block_persistence` 注入后端：

```rust
// 本地盘模式（单机/嵌入式）
let backend = PaxBackend::open_path("/data/db")?
    .with_block_persistence(Arc::new(LocalFileBlockPersistence::new("/data/db/cold")));

// 对象存储模式（云原生）
let backend = PaxBackend::open_path("/data/db")?
    .with_block_persistence(Arc::new(ObjectStoreBlockPersistence::new(
        "s3://bucket/prefix",
        object_store_client,
    )?));

// SharedWal 模式（Phase 3 存算分离）
let backend = PaxBackend::open_path("/data/db")?
    .with_block_persistence(Arc::new(SharedWalBlockPersistence::new(shared_wal)));
```

注入后，所有已存在的 PaxTable 自动获得 persistence 实例：

```rust
pub fn inject_block_persistence_to_tables(&self) {
    if let Some(ref p) = *self.block_persistence.read() {
        for entry in self.tables.iter() {
            let mut table = entry.value().lock();
            if table.persistence.is_none() {
                table.persistence = Some(Arc::clone(p));
            }
        }
    }
}
```

**上层零改动**：`TieredStore::evict_cold` / `promote_warm` 只调用 `persistence.write_block` / `read_block` / `delete_block`，不感知后端类型。

### 3.5 与存储引擎的解耦

`TieredStore` 是纯内存数据结构：

```rust
pub struct TieredStore {
    config: TieredConfig,
    warm_blocks: HashMap<usize, WarmBlock>,
    cold_blocks: HashMap<usize, BlockHandle>,
    // ... 热度统计、LRU 队列
}
```

它不打开文件、不建立网络连接、不持有任何 I/O 句柄。所有持久化动作委托给 `BlockPersistence` trait。这种**纯内存决策 + 外挂持久化**的模式，使得 TieredStore 本身可以安全地在线热切换后端（只需替换 `Arc<dyn BlockPersistence>` 引用）。

### 3.6 崩溃恢复与数据一致性

- **LocalFile**：块文件持久化在磁盘，重启后 `open_path` 时从文件系统恢复。
- **ObjectStore**：块作为不可变对象存储，天然 crash-safe；list_blocks 可重建内存索引。
- **SharedWal**：块作为 WAL 条目持久化，崩溃后通过 `SharedWal::read_from(lsn)` 恢复；内存 index 可重建。
- **Remote**：冷块丢失时回退到 WAL replay 或 RPC 拉取 Leader 副本。

---

## 项目进展展示

### 4.1 已落地代码锚点

| 组件 | 文件 | 行号 | 状态 |
|------|------|------|------|
| `BlockPersistence` trait 定义 | `src/storage/tiered_store/persistence.rs` | 30-69 | ✅ 已落地 |
| `BlockHandle` 不透明类型 | `src/storage/tiered_store/persistence.rs` | 21 | ✅ 已落地 |
| `LocalFileBlockPersistence` | `src/storage/tiered_store/backends/local_file.rs` | — | ✅ 已落地 |
| `ObjectStoreBlockPersistence` | `src/storage/tiered_store/backends/object_store.rs` | — | ✅ 已落地 |
| `RemoteBlockPersistence` | `src/storage/tiered_store/backends/rpc.rs` | — | ✅ 已落地 |
| `SharedWalBlockPersistence` | `src/distributed/block_persistence.rs` | 1-80+ | ✅ 已落地 |
| `TieredStore` 纯内存数据结构 | `src/storage/pax_backend/pax_table_tiered.rs` | — | ✅ 已落地 |
| `PaxBackend::with_block_persistence` | `src/storage/pax_backend/mod.rs` | 270-276 | ✅ 已落地 |
| `inject_block_persistence_to_tables` | `src/storage/pax_backend/mod.rs` | 290-299 | ✅ 已落地 |
| `evict_cold_expired` / `remove_cold` | `src/storage/pax_backend/pax_table_tiered.rs` | — | ✅ 已落地 |
| 对象存储端到端测试 | `src/storage/tiered_store/backends/` | — | ✅ 已落地 |
| 冷块生命周期 GC 线程 | `src/storage/pax_backend/mod.rs` | 653-712 | ✅ 已落地 |

### 4.2 架构图

```
┌─────────────────────────────────────────────────────────────┐
│                    PaxBackend 存储引擎                        │
│  ┌─────────────┐    ┌──────────────────────────────────┐   │
│  │ L0 热区      │    │ L1 冷区                           │   │
│  │ Bitcask      │    │ PaxBlock 列块                      │   │
│  └─────────────┘    └───────────┬────────────────────────┘   │
│                                 │                            │
│                    ┌─────────────┴─────────────┐            │
│                    │   TieredStore (纯内存)     │            │
│                    │   warm_blocks / cold_blocks│            │
│                    └─────────────┬─────────────┘            │
│                                 │                            │
│                    ┌─────────────┴─────────────┐            │
│                    │ BlockPersistence trait     │            │
│                    │ (设备无关抽象层)            │            │
│                    └─────────────┬─────────────┘            │
│                                 │                            │
│          ┌──────────────────────┼──────────────────────┐    │
│          │                      │                      │    │
│          ▼                      ▼                      ▼    │
│  ┌──────────────┐    ┌──────────────┐    ┌──────────────┐  │
│  │ LocalFile    │    │ ObjectStore  │    │ Remote /     │  │
│  │ 本地盘 SSD   │    │ S3/OSS/MinIO │    │ SharedWal    │  │
│  └──────────────┘    └──────────────┘    └──────────────┘  │
└─────────────────────────────────────────────────────────────┘

上层（DsqpExecutor / PaxTable）只感知 TieredStore + BlockPersistence trait，
不感知冷层落盘在本地盘、对象存储、远程 RPC 还是 SharedWal。
```

**图 1**：存储后端设备无关的冷分层持久化架构图

---

## 权利要求（草案，供专利代理人深挖）

### 独立权利要求 1

一种数据库冷分层持久化架构，其特征在于，包括：

- **存储引擎**：采用 PAX 列存格式，内部包含 Bitcask 行缓冲区作为热区；
- **热冷分层管理器**：纯内存数据结构，维护热块集合和冷块句柄集合，根据访问热度决定块的淘汰与升迁，不感知持久化介质；
- **持久化抽象接口**：定义写块、读块、删除块和列举块的抽象方法，返回不透明块句柄；
- **多后端实现**：所述持久化抽象接口具有至少三种后端实现，包括本地文件系统后端、对象存储后端和远程过程调用后端；
- **透明注入机制**：存储引擎在运行时通过引用计数共享的接口实例向热冷分层管理器注入后端实现，冷块读写通过所述持久化抽象接口进行，上层应用零改动。

### 从属权利要求 2-5（草案）

2. 根据权利要求 1，其特征在于，所述本地文件系统后端将冷块按表名分目录存储，路径包含数据目录、表名和块索引三元组。
3. 根据权利要求 1，其特征在于，所述对象存储后端将冷块作为不可变对象存储，对象键包含前缀、表名和块索引，支持列表操作重建内存索引。
4. 根据权利要求 1，其特征在于，还包括 SharedWal 后端，将冷块序列化后作为 WAL 条目追加到共享日志，块句柄为 WAL 条目的逻辑序列号。
5. 根据权利要求 1，其特征在于，所述热冷分层管理器在淘汰冷块时调用所述持久化抽象接口的写块方法，在升迁热块时调用读块方法并随后调用删除块方法清理冷层副本，整个过程不感知后端设备类型。

---

*本交底书基于 PKS-DB 项目源码和架构文档整理，代码锚点已标注。提交前需补 Google Patents / CNIPA 独立验证。*
