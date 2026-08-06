# Viewcodes 审计报告：distributed/remaining 18 文件

> 审核日期：2026-08-07
> 审核人：ZCode
> 依据：AUDIT-SOP.md
> 范围：`src/distributed/` 下 18 个 audit-reports/04-distributed.md 未覆盖的 production 文件（runtime.rs / replication.rs / raft_log.rs / remote_backend.rs / grpc_transport.rs / shard_split.rs / state_machine.rs / two_phase.rs / shared_wal.rs / proto.rs / node_auth.rs / wal_hook.rs / grpc_node_client.rs / block_persistence.rs / cdc.rs / snapshot.rs / txn_id.rs / types.rs）
> 前置条件：04-distributed.md 覆盖 `shared_wal / state_machine / block_persistence / two_phase / replication / raft_log / shard_split / leader_lease / remote_backend / cdc / runtime`，本报告覆盖上述文件的 viewcodes 视角（04-distributed.md 未覆盖的细节 / 跨文件 wiring 问题）。
> 基线：master @ 2a0f4de6
> 方法：逐文件精读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：18 个 distributed production 文件，总计 ~13,296 行。

| 文件 | 行数 | 核心职责 |
|------|------|----------|
| `runtime.rs` | 1662 | 顶层集成层（builder + 后台线程 + Multi-Raft 接线） |
| `replication.rs` | 1631 | Raft 复制协调器（fsync + 并行复制 + 崩溃恢复） |
| `raft_log.rs` | 952 | Raft 日志持久化（BufWriter + 后台 fsync 线程） |
| `remote_backend.rs` | 1482 | RemoteShardBackend（跨节点 DML/DDL 转发） |
| `grpc_transport.rs` | 659 | gRPC Raft RPC 服务端/客户端（HTTP/2 + protobuf） |
| `shard_split.rs` | 1065 | 动态分片分裂 / 重平衡 / 合并 |
| `state_machine.rs` | 1091 | Raft 状态机 trait + PksDbStateMachine + ParallelRaft 乱序 Apply |
| `two_phase.rs` | 1194 | 两阶段提交（2PC）协调器 |
| `shared_wal.rs` | 622 | SharedWal 抽象（LocalSharedWal + PalfWal） |
| `proto.rs` | 512 | prost derive protobuf 消息定义 |
| `node_auth.rs` | 136 | 节点 SM9 身份认证配置 + 认证器 |
| `wal_hook.rs` | 512 | WAL 复制 Hook（RaftReplicationHook + ReplicatedWal） |
| `grpc_node_client.rs` | 357 | 跨节点 DSQP JSON 转发客户端 |
| `block_persistence.rs` | 204 | SharedWal-backed 冷块持久化 |
| `cdc.rs` | 492 | Change Data Capture 骨架（LocalCdcStream + SharedWalCdcStream） |
| `snapshot.rs` | 151 | SnapshotManager（快照生命周期） |
| `txn_id.rs` | 124 | 全局事务 ID 生成器（HLC 编码） |
| `types.rs` | 450 | 核心类型（NodeId / AckLevel / ClusterConfig / RaftLogEntry） |

**没审什么**：`integration_tests.rs`（集成测试，非 production 代码）。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `RaftLogStore::append_entries` + `fsync_loop` | `raft_log.rs:347-414` + `raft_log.rs:277-338` | 业务线程写 BufWriter + flush page cache → 后台线程攒批 `sync_all()`；shutdown 时 final `sync_all()`（raft_log.rs:336）覆盖所有 pending dirty pages；`Drop::drop`（raft_log.rs:673-686）join 线程保证退出前落盘 |
| `ReplicationCoordinator::replicate_batch` 并行 fsync + 复制 | `replication.rs:651-733` | `std::thread::scope` 线程 A 做 fsync、主线程发 AppendEntries，取 max 而非 sum；`persist_done` join 后判断成功与否（replication.rs:689-694） |
| `PksDbStateMachine::apply` 幂等保护 | `state_machine.rs:378-437` | `applied_index` 之后的才 Apply；insert/update/delete 不读 txn_id 直接落盘（已知限制，见 🟠-2 分析） |
| `ReplicatedWal::write` 单层攒批 | `wal_hook.rs:294-311` | GroupCommitWal 攒批 fsync → Hook 触发 Raft 复制；`Majority` 阻塞等 ACK，`LeaderOnly` 后台复制（wal_hook.rs:313-323） |
| `RaftLogEntry` / `WalEntryProto` 序列化 | `proto.rs:46-159` | `From` / `TryFrom` 双向转换完整，`wal_op_type_to_u32` / `u32_to_wal_op_type` 对称覆盖全部 16 种 WalOpType（proto.rs:80-121） |
| `ClusterConfig::apply_membership_change` 幂等 | `types.rs:345-366` | `nodes.push` 不重复添加、`retain` 移除、`single_node` 自动重算（types.rs:360-364） |

---

## 2. 必须修（🔴）

### 🔴-1 `RemoteShardBackend::create_table/drop_table` 触发即忘（DDL 不保证复制）

**file:line**: `remote_backend.rs:741` + `remote_backend.rs:757`

```rust
// remote_backend.rs:726-742
fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
    self.local.create_table(entity)?;
    let entity_json = serde_json::to_vec(entity)
        .map_err(|e| PksError::Internal(format!("EntityDef 序列化失败: {e}")))?;
    let entry = crate::storage::wal::WalEntry::new(
        0, 0, 0,
        crate::storage::wal::WalOpType::CreateTable,
        entity.table_name.clone(), 0, entity_json,
    );
    let _ = self.hook.on_batch_flushed(&[entry], super::types::AckLevel::Majority); // ← 丢弃结果
    Ok(())
}
```

```rust
// remote_backend.rs:745-759
fn drop_table(&self, table: &str) -> PksResult<()> {
    self.local.drop_table(table)?;
    let entry = crate::storage::wal::WalEntry::new(
        0, 0, 0,
        crate::storage::wal::WalOpType::DropTable,
        table.to_string(), 0, vec![],
    );
    let _ = self.hook.on_batch_flushed(&[entry], super::types::AckLevel::Majority); // ← 丢弃结果
    Ok(())
}
```

**现象**：两处均用 `let _ =` 丢弃 `on_batch_flushed` 的 `PksResult<()>`。本地 DDL 已执行（`self.local.create_table/drop_table`），但 Raft 复制 Hook 的失败被静默忽略。

**根因**：DDL 路径没有像 DML 路径那样检查复制结果。对比 `insert_binary`（remote_backend.rs:767+）会调用 `self.leader_dml(...)` 并传播错误，DDL 直接返回 `Ok(())`。

**验证门**：
- 🔍 `grep -n "on_batch_flushed" src/distributed/remote_backend.rs` → 仅 `:741` 和 `:757` 两处用 `let _ =` 丢弃
- 🔍 `grep -n "RemoteShardBackend" src/distributed/remote_backend.rs | head` → 结构体实现 `StorageBackend` trait，`create_table/drop_table` 是 trait 方法的直接实现
- 🔍 `grep -rn "RemoteShardBackend" src/ --include="*.rs"` → `runtime.rs:76` 字段 + `engine/builder.rs` 构造 + `remote_backend.rs` 定义，生产已接线

**影响面**：🔴 P1。多节点模式下，Leader 节点执行 DDL 后，如果 `on_batch_flushed` 失败（网络分区 / Follower 宕机 / transport 错误），本地表已创建/删除，但 Follower 不会收到 DDL 日志。后续对该表的读写在 Follower 上行为不一致（读不存在的表 / 写已删除的表）。

**修复方向**：
- 将 `let _ =` 改为 `?`，让复制失败传播给调用方
- 调用方（executor / HTTP handler）可根据 `AckLevel::Majority` 的语义向用户返回错误，或进入重试逻辑

**工作量**：~10 分钟（两行 `?` + 调用方 error handling 确认）。

**副作用**：无。DDL 本来就是同步操作，等待复制完成符合用户预期。

---

## 3. 应该修（🟠）

### 🟠-1 `state_machine.rs:620` `list_tables().unwrap_or_default()` 在快照路径静默丢表

**file:line**: `state_machine.rs:620`

```rust
// state_machine.rs:618-624
let mut data = Vec::new();
let tables = self.storage.list_tables().unwrap_or_default(); // ← 静默降级为空表列表
data.extend_from_slice(&(tables.len() as u32).to_le_bytes());
```

**现象**：`create_snapshot()` 在 `snapshot_freeze` 锁保护下调用 `list_tables()`。如果 storage backend 返回 `Err`（如 backend 内部错误、文件锁中毒），`unwrap_or_default()` 返回空 Vec。后续 `for table in &tables` 循环不执行，快照只包含 `table_count=0`，丢失所有表的结构信息。

**根因**：快照路径把 `list_tables()` 当作"最好有"的信息源，实际上它是快照完整性的前提——没有表名列表，`restore_snapshot` 无法重建任何表。

**验证门**：
- 🔍 `grep -n "create_snapshot" src/distributed/state_machine.rs` → `:438-449` Leader 主动创建 + `:652-650` restore
- 🔍 `grep -n "list_tables" src/distributed/state_machine.rs` → 仅 `:620` 一处
- 🔍 `grep -rn "create_snapshot\|restore_snapshot" src/ --include="*.rs" | grep -v test` → `snapshot.rs:67` + `runtime.rs:242` + `replication.rs:438-449`，生产已接线

**影响面**：🟠 中。`list_tables()` 在健康存储上几乎不失败，但一旦失败（如磁盘 I/O 错误、backend 内部 panic 后的不变量破坏），快照会静默变为空快照。`restore_snapshot` 后节点重启变成"无表"状态，需要从外部备份恢复。

**修复方向**：
- 将 `unwrap_or_default()` 改为 `?`，让 `create_snapshot()` 返回错误
- `SnapshotManager::create_and_push()`（snapshot.rs:65）收到错误后记录告警，不推送空快照

**工作量**：~20 分钟。

**副作用**：`create_snapshot()` 失败频率极低，即使不修也不会频繁触发。修后只是把"静默丢表"变成"快照失败可观测"。

---

### 🟠-2 `grpc_transport.rs:177` SM9 签名序列化失败被 `unwrap_or_default()` 静默替换为空字节

**file:line**: `grpc_transport.rs:177`

```rust
// grpc_transport.rs:163-178
if let Some(auth) = &self.node_auth {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let signed = auth
        .sign_message(body_bytes.clone(), now_ms)
        .map_err(|e| TransportError::Other(format!("节点消息签名失败: {}", e)))?;
    let sig_bytes = postcard::to_allocvec(&signed).unwrap_or_default(); // ← 序列化失败 → 空字节
    request_builder = request_builder.header(HEADER_NODE_SIGNATURE, base64::Engine::encode(&base64::engine::general_purpose::STANDARD, sig_bytes));
}
```

**现象**：`sign_message` 成功返回 `SignedNodeMessage` 后，`postcard::to_allocvec(&signed)` 序列化失败时被 `unwrap_or_default()` 替换为 `Vec::new()`。请求带着空 signature header 发出，对端 `verify_message` 会因反序列化失败返回 `PermissionDenied`。

**根因**：签名路径的序列化失败被当作"非关键"错误处理。实际上 postcard 序列化 `SignedNodeMessage` 在正常运行时不应失败（结构体只含 NodeIdentity + Vec<u8> + u64），但 trait bound / 内存不足 / 自定义 serializer panic 等边缘情况会导致 `Err`。

**验证门**：
- 🔍 `grep -n "unwrap_or_default" src/distributed/grpc_transport.rs` → `:172`（时间戳 fallback）+ `:177`（签名序列化）+ `:506`（base64 decode fallback）
- 🔍 `grep -n "HEADER_NODE_SIGNATURE" src/distributed/grpc_transport.rs` → `:178` 写入 + `:501` 读取验证
- 🔍 `grep -rn "with_node_auth" src/ --include="*.rs"` → `runtime.rs:323-324` 接线 `start_raft_server`，生产已启用

**影响面**：🟠 低。触发概率极低（postcard 序列化固定结构体几乎不失败），且失败后果是请求被拒而非被接受。但错误路径不透明：客户端收到 `PermissionDenied`，无法区分"对方未配置认证"与"本端序列化故障"。

**修复方向**：
- 将 `unwrap_or_default()` 改为 `?`，让序列化失败向上传播为 `TransportError`
- 调用方（`CoordinatorRpcHandler` / `MultiShardRpcHandler`）记录错误并返回 `TransportError::Other`

**工作量**：~10 分钟。

---

## 4. 可以修（🟡）

### 🟡-1 `runtime.rs:231-252` Snapshot compaction 线程无优雅退出

**file:line**: `runtime.rs:231-252`

```rust
// runtime.rs:231-252
std::thread::Builder::new()
    .name("pks-snapshot-compaction".into())
    .spawn(move || loop {
        std::thread::sleep(compaction_check_interval);
        if !coordinator.is_leader() { continue; }
        if snapshot.should_compact() {
            // ...
        }
    })
```

**现象**：`start_background_tasks()` 启动的 snapshot compaction 线程是无限循环，无 shutdown signal、无 JoinHandle 保存。进程退出时 OS 强制 kill，但数据库不支持 graceful shutdown。

**验证门**：
- 🔍 `grep -n "start_background_tasks" src/distributed/runtime.rs` → `:184-253` 定义 + 多处测试调用
- 🔍 `grep -n "JoinHandle\|shutdown\|stop_background" src/distributed/runtime.rs` → 零结果，compaction 线程句柄未保存

**影响面**：🟡 低。 compaction 频率低（30 秒一次），且 `RaftLogStore::drop`（raft_log.rs:673）正确处理了 fsync 线程退出。snapshot 线程的缺失是 consistency 问题（graceful shutdown 时不保证 compaction 完成）。

**修复方向**：将 `JoinHandle` 存入 `DistributedRuntime`，drop 时 signal shutdown + join。

---

### 🟡-2 `cdc.rs:284` SharedWalCdcStream 将 Begin/Commit/CLR/Abort 降级为 Insert

**file:line**: `cdc.rs:280-285`

```rust
// cdc.rs:280-285
change_type: match e.op_type {
    crate::storage::wal::types::WalOpType::Insert => ChangeEventType::Insert,
    crate::storage::wal::types::WalOpType::Update => ChangeEventType::Update,
    crate::storage::wal::types::WalOpType::Delete => ChangeEventType::Delete,
    _ => ChangeEventType::Insert, // Begin/Commit 降级为 Insert
},
```

**现象**：`_ => ChangeEventType::Insert` 将 Begin / Commit / Abort / CLR / Checkpoint 等事务控制条目全部映射为 `Insert`。

**验证门**：
- 🔍 `grep -n "ChangeEventType" src/protocol/event.rs` → 枚举含 Insert/Update/Delete/Begin/Commit/Abort/Checkpoint/CLR 等
- 🔍 `grep -n "SharedWalCdcStream" src/ --include="*.rs"` → 仅 `cdc.rs:260-311` 定义，当前零生产调用方（Phase 3 存算分离尚未接线）

**影响面**：🟡 低。当前 `SharedWalCdcStream` 未接线（零调用方），但 Phase 3 计算节点接入 CDC 后，consumer 会看到大量虚假 Insert 事件，导致本地缓存/索引错误重建。

**修复方向**：
- 为事务控制条目增加对应 `ChangeEventType`（Begin/Commit/Abort/Checkpoint/CLR）
- consumer 侧按 `change_type` 过滤事务边界事件

---

### 🟡-3 `cdc.rs:286` SharedWalCdcStream::pull 返回空 `after` 字段

**file:line**: `cdc.rs:286`

```rust
// cdc.rs:274-291
.map(|e| CdcEvent {
    table: e.table.clone(),
    id: e.key,
    change_type: ...,
    after: HashMap::new(), // 骨架：WAL 不存储完整行，需结合 snapshot/state_machine 重建
    lsn: e.lsn,
    timestamp: 0,
    source_node: NodeId::new(0),
})
```

**现象**：`after` 字段固定为空 `HashMap`。CDC consumer 期望的"变更后数据"缺失。

**验证门**：
- 🔍 `grep -n "after:" src/distributed/cdc.rs` → 仅 `:56` 定义 + `:286` 骨架赋值
- 🔍 `grep -rn "CdcEvent" src/ --include="*.rs"` → `cdc.rs` 内 + `storage/observer.rs` 类似结构，无跨模块 consumer

**影响面**：🟡 低。注释明确标注"骨架"，且 `SharedWalCdcStream` 零调用方。接入后需结合 `state_machine::restore_snapshot` 或 key-range scan 重建 `after`。

---

### 🟡-4 `txn_id.rs:10-16` 注释声称 44 位物理时间戳"覆盖 ~143 年"，实际仅 ~203 天

**file:line**: `txn_id.rs:10-16`

```rust
//! 分布式 txn_id = `(physical_ts << 20) | (node_id << 12) | (logical & 0xFFF)`
//! - 高 44 位为物理时间戳（微秒级，覆盖 ~143 年）
//! - 中 8 位为节点 ID（最多 256 个节点）
//! - 低 12 位为逻辑计数器（每微秒 4096 次操作）
```

**现象**：`physical_ts << 20` 在 u64 中只保留物理时间戳的低 44 位（高 20 位被 shift out）。44 位微秒 = `2^44 us` ≈ **203 天**，而非注释声称的 143 年（143 年需要 52 位）。每 ~203 天时间戳回绕一次，理论上可能产生重复 txn_id。

**反证**：
- 🔍 `hlc.rs:138-157` `now()` 返回 `physical_ts: u64`，当前值约 `1.786e15 us`（56 年 since epoch）
- 🔍 `txn_id.rs:64` 计算 `(ts.physical_ts << 20) | ...`，在 Rust u64 arithmetic 中 `1.786e15 << 20` 取模 `2^64`，结果约 `0x8613D241DA800000`，未溢出但只保留低 44 位有效时间信息
- 🔍 `txn_id.rs:100-124` 测试仅验证"两张 ID 不重复"（同物理时间窗口内），未覆盖 203 天回绕场景

**影响面**：🟡 低。203 天回绕后，若同一微秒内同一 node_id 产生相同 logical counter，则 txn_id 碰撞。概率极低（需精确对齐微秒 + logical=0），但分布式事务 ID 理论上不应有时效性回绕。

**修复方向**：
- 短期：修正注释为"覆盖 ~203 天"
- 长期：将编码改为 `(physical_ts << 16) | (node_id << 8) | (logical & 0xFF)` 或扩大物理位宽至 52 位（与 HLC encode 对齐）

---

## 5. 系统性观察

### 5.1 未接线骨架模块（built-but-not-wired）

| 模块 | 文件 | 当前状态 |
|------|------|----------|
| `SharedWalCdcStream` | `cdc.rs:260-311` | 零调用方，Phase 3 存算分离尚未接线 |
| `LocalCdcStream` | `cdc.rs:149-227` | 零调用方，依赖 ObserverSystem 本地事件 |
| `DistributedCdcManager` | `cdc.rs:324-398` | 零调用方，moka LRU consumer 缓存未激活 |
| `GrpcNodeClient` | `grpc_node_client.rs` | `remote_backend.rs` 使用 `PassthroughRpc` 而非 `GrpcNodeClient`，跨节点 DML 转发未接线 |
| `TwoPhaseCoordinator` | `two_phase.rs:318-655` | 04-distributed.md 覆盖但当前 executor 层未调用 2PC（单表事务不触发） |

### 5.2 异常路径 fail-open 汇总

| 位置 | 模式 | 当前行为 | 建议 |
|------|------|----------|------|
| `remote_backend.rs:741,757` | `let _ = hook.on_batch_flushed(...)` | DDL 复制失败被静默忽略 | 改为 `?` |
| `state_machine.rs:620` | `list_tables().unwrap_or_default()` | snapshot 静默丢失所有表 | 改为 `?` |
| `grpc_transport.rs:177` | `postcard::to_allocvec(...).unwrap_or_default()` | 签名序列化失败 → 空字节 | 改为 `?` |

### 5.3 HLC / txn_id 编码一致性

| 组件 | 位宽 | 覆盖时间 |
|------|------|----------|
| `HlcTimestamp::encode` | 物理 52 位 + 逻辑 12 位 | ~143 年 |
| `TxnIdGenerator::next_id` | 物理 44 位 + node_id 8 位 + 逻辑 12 位 | ~203 天（注释误写为 143 年） |

两者物理时间戳位宽不一致（52 vs 44），若未来 HLC 承担全局 txn_id 角色，需统一位宽。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🔴-1 | 高 | ~10 分钟 | 高（多节点 DDL 一致性） | 确认 executor DDL 路径 error handling |
| 🟠-1 | 中 | ~20 分钟 | 中（快照完整性） | 无 |
| 🟠-2 | 中 | ~10 分钟 | 中（签名路径可观测性） | 无 |
| 🟡-1 | 低 | ~30 分钟 | 低（graceful shutdown） | 需保存 JoinHandle |
| 🟡-2 | 低 | ~1 小时 | 中（CDC consumer 正确性） | SharedWalCdcStream 接线后触发 |
| 🟡-3 | 低 | ~2 小时 | 中（CDC after 重建） | 需 state_machine key-range scan |
| 🟡-4 | 低 | < 10 分钟 | 低（注释修正） | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🔴-1 | `remote_backend.rs:741,757` | `grep RemoteShardBackend` → 生产接线于 engine/builder.rs；`grep on_batch_flushed` → 仅两处 DDL 用 `let _ =`，DML 路径正常传播错误 | **反证失败** → 确认是唯一未检查复制结果的 DDL 路径 |
| 🟠-1 | `state_machine.rs:620` | `grep list_tables` → 仅 snapshot 创建处；`grep create_snapshot` → runtime.rs:242 + snapshot.rs:67 均在生产路径调用 | **反证失败** → 确认 reachable 且 fail-open |
| 🟠-2 | `grpc_transport.rs:177` | `grep with_node_auth` → runtime.rs:323-324 接线 start_raft_server；postcard 序列化 SignedNodeMessage 正常路径不失败，但 `Result` 类型显式允许 Err | **反证失败** → 确认是签名路径的静默降级 |
| 🟡-1 | `runtime.rs:231-252` | `grep JoinHandle` → runtime.rs 无 compaction 线程句柄；对比 raft_log.rs:683 保存 JoinHandle | **反证失败** → 确认无优雅退出 |
| 🟡-2 | `cdc.rs:284` | `grep SharedWalCdcStream` → 零调用方；`grep ChangeEventType` → protocol/event.rs 枚举完整 | **反证失败** → 确认 mapping 错误但当前不可达 |
| 🟡-3 | `cdc.rs:286` | `grep CdcEvent` → cdc.rs 内定义 + observer.rs 类似结构，无跨模块 consumer | **反证失败** → 确认是骨架实现 |
| 🟡-4 | `txn_id.rs:10-16` | 计算 `2^44 us / 86400 / 365.25 ≈ 203 天`；对比 HLC 52 位物理时间 ≈ 143 年 | **反证成功** → 注释确实夸大覆盖时间 263 倍 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口，都经过 generation fence + 缓存失效了吗？
    -> 🔴-1 发现 DDL 入口未检查复制结果；DML 路径正常

[ ] 所有声称"可恢复/已落盘"的路径，真的 fsync（文件+父目录）了吗？
    -> raft_log.rs 后台 fsync 线程 + Drop final sync_all 覆盖；snapshot 路径无独立 fsync 承诺（依赖 storage backend）

[ ] 数据通路有真流式吗？还是 collect 全量？batch_size 控读取吗？
    -> 本模块无数据通路（CDC 骨架未接线）

[ ] 所有存储 key 的哈希强吗？
    -> 本模块无 key 生成（HLC encode / txn_id 是时间戳编码非哈希）

[ ] 所有状态机 mutator 有 CAS/锁/version 吗？
    -> ReplicationCoordinator inner: Mutex；RaftLogStore term_for_index: Mutex；ClusterConfig: RwLock

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗？
    -> runtime.rs:309-331 start_raft_server 的 JoinHandle 未保存（🟡-1 同线程类问题）

[ ] 所有死代码（完整实现+单测+pub use 但无调用点）列出来了吗？
    -> SharedWalCdcStream / LocalCdcStream / GrpcNodeClient / TwoPhaseCoordinator（见 5.1）

[ ] resume/checkpoint 靠位置还是内容？SELECT 有 ORDER BY 吗？
    -> 本模块无 resumable 操作（shard_split 有迁移 plan 但靠 shard_id 路由，非 SQL）

[ ] 所有 SQL/路径拼接的输入，用户可控吗？
    -> 本模块无 SQL 拼接

[ ] 重启后外部表 provider 重新注册了吗？
    -> 本模块无外部表 provider

[ ] 注释里的"防 OOM/保证/先于.../版本号"和实现对得上吗？
    -> 🟡-4 txn_id.rs 注释夸大覆盖时间；runtime.rs:761 注释"已 fsync 的日志 100% 不丢"与 raft_log.rs 实现一致

[ ] 每条结论都带 file:line 且写了反证尝试吗？
    -> 是，见附：反证尝试记录
```

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/distributed/{remote_backend.rs:736-778, state_machine.rs:610-636, grpc_transport.rs:163-179, runtime.rs:229-252, cdc.rs:271-296, txn_id.rs:10-16}` + grep 全仓 `on_batch_flushed`/`list_tables`/`SharedWalCdcStream`/`ChangeEventType` 调用点
- **结论**: 🔴-1 `create_table/drop_table` 丢弃 `on_batch_flushed` 结果 CONFIRMED（`remote_backend.rs:760,776`）；🟠-1 `list_tables().unwrap_or_default()` 静默丢表 CONFIRMED（`state_machine.rs:613`）；🟠-2 `postcard::to_allocvec(...).unwrap_or_default()` 签名序列化静默降级 CONFIRMED（`grpc_transport.rs:177`）；🟡-1 snapshot compaction 线程无 JoinHandle/shutdown CONFIRMED（`runtime.rs:231-252`）；🟡-2 `SharedWalCdcStream` Begin/Commit 降级为 Insert CONFIRMED（`cdc.rs:284`）；🟡-3 `after` 字段空 HashMap CONFIRMED（`cdc.rs:286`）；🟡-4 txn_id 注释夸大覆盖时间 CONFIRMED（`txn_id.rs:13` 称 143 年，实际 44 位微秒 ≈ 203 天）
- **订正**: 无

---
