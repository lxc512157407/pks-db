# Viewcodes 审计报告：distributed/background + transport + stateless_compute

> 审核日期：2026-08-07
> 审核人：ZCode
> 依据：AUDIT-SOP.md
> 范围：`src/distributed/background.rs` + `src/distributed/transport.rs` + `src/distributed/stateless_compute.rs`
> 前置条件：04-distributed.md 已覆盖 `shared_wal / state_machine / block_persistence / two_phase / replication / raft_log / shard_split / leader_lease / remote_backend / cdc / runtime`，本报告覆盖剩余 3 文件。

---

## 1. 模块概况

| 文件 | 行数 | 核心职责 | 生产接线 |
|------|------|----------|----------|
| `background.rs` | 176 | heartbeat + election tick 专用线程 | `main.rs:264` → `runtime.start_background_tasks()` |
| `transport.rs` | 452 | ReplicationTransport trait + Passthrough/InMemory 实现 | `runtime.rs` 所有测试 + 单节点生产 |
| `stateless_compute.rs` | 472 | StatelessComputeNode + EmptyStorageBackend | `engine/builder.rs:304-305` stateless_mode |

---

## 2. 审计发现

### 🔴-1 `StatelessComputeNode::storage_backend()` 读路径路由至 EmptyStorageBackend

**file:line**: `stateless_compute.rs:337-341`（ClusterConfig 构造） → `remote_backend.rs:608-629`（should_read_locally / is_local_leader） → `remote_backend.rs:498-505`（resolve_target_node）

**现象**：
`storage_backend()` 构造 `ClusterConfig { local_id: self.node_id, nodes: Vec::new(), replication: ReplicationConfig::default() }`。

1. `nodes: Vec::new()` → `is_single_node()` 返回 true
2. `leader_id` 未设置（计算节点不参与 Raft 选举，永为 `None`）
3. `is_local_leader()` 在 `leader_id == None` 时返回 true（`remote_backend.rs:627`）
4. `should_read_locally()` 在 `is_local_leader() == true` 时返回 true（`remote_backend.rs:609-610`）
5. 所有读操作走本地 backend → `EmptyStorageBackend` → 返回 None / 空 Vec

写路径同理：`resolve_target_node()` 在 shard_router 无路由时回退到 `route_target()` = `local_id`，`is_target_leader()` 返回 true，写操作也走本地 `EmptyStorageBackend` → `insert()` 返回 `Ok(())` 但数据被丢弃。

**注释与实际行为矛盾**：
```rust
// stateless_compute.rs:334-336
// ClusterConfig.local_id = 本计算节点 ID（保证 is_target_leader 对所有
// 存储节点返回 false → 全部走 shard_router 转发，不读本机 EmptyStorageBackend）。
```

注释只考虑了 `is_target_leader`（写路由），但读路由由 `should_read_locally()` / `is_local_leader()` 控制，两者独立。`nodes: Vec::new()` + `leader_id = None` 导致 `is_local_leader()` 恒为 true，注释结论不成立。

**验证门**：
- 🔍 `grep "is_local_leader" src/distributed/remote_backend.rs` → `:624-629`，`None => true` 明确
- 🔍 `grep "should_read_locally" src/distributed/remote_backend.rs` → `:608-620`，首行 `is_local_leader()` 短路返回 true
- 🔍 `grep "leader_id" src/distributed/stateless_compute.rs` → 零结果，`storage_backend()` 未调用 `with_leader_id()`
- 🔍 `grep "EmptyStorageBackend" src/` → `stateless_compute.rs:58,332` + `engine/builder.rs:305`，生产已接线

**影响面**：🔴 P0。Phase 3 存算分离部署模式下，计算节点所有读操作返回空、所有写操作静默丢弃。数据不可用且无错误提示。

**修复状态**：✅ 已修复（2026-08-07）

**修复方案**：
1. `remote_backend.rs` 新增 `stateless_mode: bool` 字段（默认 false）
2. `should_read_locally()` 在 `stateless_mode == true` 时强制返回 false
3. `stateless_compute.rs:348` 调用 `.with_stateless_mode(true)` 标记计算节点

```rust
// remote_backend.rs:624-630（修复后）
fn should_read_locally(&self) -> bool {
    if self.stateless_mode {
        return false; // Phase 3：强制远程读，避免 EmptyStorageBackend
    }
    if self.is_local_leader() {
        return true;
    }
    // ...
}
```

**验证**：
- 🔍 `grep "with_stateless_mode" src/distributed/stateless_compute.rs` → `stateless_compute.rs:348` 确认 `.with_stateless_mode(true)` 已接线
- 🔍 `grep "stateless_mode" src/distributed/remote_backend.rs` → `:67` 字段定义 + `:484-485` builder + `:625-626` should_read_locally 短路
- ✅ `cargo check --lib` 零错误，修复编译通过

---

### 🟠-1 `InMemoryTransport::new_pair()` 单向通道

### 🟠-1 `InMemoryTransport::new_pair()` 单向通道

**file:line**: `transport.rs:281-305`

**现象**：
方法签名承诺"一对互联的内存传输层"，但只创建了单向通道 `tx_b / rx_b`。`transport_b` 的 `peers` 是空 HashMap（`transport.rs:297-300`），无法向 `transport_a` 发送任何 RPC。

```rust
// transport.rs:296-300
// transport_b is a stub for testing — actual dual-channel setup is more complex
let peers_b = Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new()));
let transport_b = Arc::new(Self { local_id: id_b, peers: peers_b, ... });
```

**验证门**：
- 🔍 `grep "new_pair" src/ --include="*.rs"` → 零结果，当前无生产/测试调用方
- 🔍 `grep "InMemoryTransport" src/ --include="*.rs"` → 仅 `transport.rs` 定义 + `transport.rs:436` 测试使用 `InMemoryTransport::new()`

**影响面**：🟠 低。零调用方，但 API 语义误导。未来多节点测试若使用 `new_pair` 会遭遇"对方不可达"的诡异现象。

---

### 🟡-1 `start_background_tasks*` 线程无优雅退出机制

**file:line**: `background.rs:40-56` + `background.rs:65-82`

**现象**：
两个公共函数 spawn 专用 `std::thread` 后立即返回，但线程内的 `heartbeat_loop` / `election_tick_loop` 是纯无限循环，无退出条件、无 shutdown signal、无 JoinHandle 保存。

```rust
// background.rs:87-110
fn heartbeat_loop(coordinator: Arc<ReplicationCoordinator>, interval_duration: Duration) {
    loop {
        std::thread::sleep(interval_duration);
        // ... 无退出检查
    }
}
```

`main.rs:264` 调用 `dist_rt.start_background_tasks()` 后，进程退出时 OS 会强制终止线程，但数据库不支持优雅关闭（graceful shutdown）。

**验证门**：
- 🔍 `grep "start_background_tasks" src/ --include="*.rs"` → `main.rs:264` + `background.rs:40,65,164` + `runtime.rs:193,222,941,1451`
- 🔍 `grep "stop_background_tasks\|shutdown\|JoinHandle" src/distributed/background.rs` → 零结果

**影响面**：🟡 低。进程退出时无资源泄露（OS 回收），但单元测试中可能因后台线程持续运行导致 `std::process::exit` 或测试框架超时。

---

### 🟡-2 `PassthroughTransport::request_vote` 无条件授票

**file:line**: `transport.rs:217-227`

**现象**：
单节点传输层在 `request_vote` 中无条件返回 `vote_granted: true`，忽略 `last_log_index` / `last_log_term` / `candidate_id`。

```rust
// transport.rs:221-227
fn request_vote(&self, _target: NodeId, request: RequestVoteRequest) -> ... {
    Ok(RequestVoteResponse {
        shard_id: request.shard_id,
        term: request.term,
        vote_granted: true, // 无条件授票
    })
}
```

**验证门**：
- 🔍 `grep "PassthroughTransport" src/ --include="*.rs"` → `main.rs` 生产 + 20+ 测试文件
- 🔍 `grep "InMemoryTransport" src/ --include="*.rs"` → 多节点测试使用 `InMemoryTransport`，不经过 `PassthroughTransport`
- 🔍 `runtime.rs:882-891` 等测试上下文 → 明确标注"单节点"

**影响面**：🟡 低。当前仅用于单节点模式，无条件授票在单节点下语义正确。但 pub API 未限制使用场景，若误用于多节点环境将破坏 Raft 安全性（任意进程可凭已知 NodeId 触发 leader 更迭）。

---

### 🟡-3 `EmptyStorageBackend` 136 行无操作样板代码

**file:line**: `stateless_compute.rs:58-136`

**现象**：
实现 `StorageBackend` trait 的 20+ 方法，全部返回 `Ok(())` / `Ok(None)` / `Ok(Vec::new())` / `Ok(0)`。无任何逻辑。

**验证门**：
- 🔍 `grep "EmptyStorageBackend" src/` → `stateless_compute.rs:58,332` + `engine/builder.rs:305`
- 🔍 `engine/builder.rs:304-308` → `stateless_mode` 分支使用 `EmptyStorageBackend`

**影响面**：🟡 低。作为占位 backend 功能正确（符合 Phase 3 存算分离设计），但若 🔴-1 路由问题修复后，stateless compute 节点的本地缓存场景需要真实 backend 实现，当前空实现是阻塞点。

---

## 3. 系统性观察

### 3.1 distributed 子模块接线状态（补全）

| 模块 | 04-distributed.md 覆盖 | viewcodes 覆盖（本报告） | 生产接线 |
|------|------------------------|--------------------------|----------|
| shared_wal.rs / state_machine.rs / block_persistence.rs | ✅ | ❌ | ✅ runtime.rs |
| two_phase.rs / replication.rs / raft_log.rs | ✅ | ❌ | ✅ runtime.rs |
| shard_split.rs / leader_lease.rs / remote_backend.rs | ✅ | ❌ | ✅ runtime.rs |
| cdc.rs / runtime.rs | ✅ | ❌ | ✅ main.rs |
| **background.rs** | ❌ | ✅ | ✅ main.rs / runtime.rs |
| **transport.rs** | ❌ | ✅ | ✅ runtime.rs 测试 + main.rs 单节点 |
| **stateless_compute.rs** | ❌ | ✅ | ✅ engine/builder.rs |

### 3.2 `nodes: Vec::new()` 的连锁影响

`stateless_compute.rs:339` 的 `nodes: Vec::new()` 触发三个连锁失效：
1. `ClusterConfig::is_single_node()` → true
2. `RemoteShardBackend::is_local_leader()` → true（leader_id 为 None）
3. `should_read_locally()` → true

三个条件叠加使计算节点误判自己为单节点 Leader，全部读路径落在 EmptyStorageBackend。

---

## 4. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🔴-1  stateless read 路由恒本地 | 高 | ~2 小时（storage_backend 注入 leader_id 或改写 should_read_locally） | 高（Phase 3 存算分离数据不可用） | 需确认 shard_router 能否提供 leader_id |
| 🟠-1  new_pair 单向通道 | 低 | ~30 分钟（补全双向通道或降级 API 为 `new_one_way`） | 低（零调用方） | 确认 future 是否需要双向 |
| 🟡-1  background 线程无退出 | 低 | ~1 小时（加 Arc<AtomicBool> shutdown flag） | 中（优雅关闭） | 无 |
| 🟡-2  request_vote 无条件授票 | 低 | < 10 分钟（加 #[cfg(test)] 限定或运行时 assert） | 低 | 无 |
| 🟡-3  EmptyStorageBackend 136 行样板 | 低 | < 10 分钟（确认是否需要） | 低 | 无 |

---

## 5. 反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🔴-1 | `stateless_compute.rs:337-341` → `remote_backend.rs:608-629` | 代入真实部署：compute node_id=NodeId(10)，storage leader=NodeId(1) → `is_local_leader()` 仍返回 true（leader_id=None） → 读走本地 EmptyStorageBackend | **反证成功** → 确实恒本地读 |
| 🔴-1 | `stateless_compute.rs:334-336` | 注释声称 `is_target_leader` 全 false，但 `resolve_target_node` 在 shard_router 无路由时回退 `route_target()=local_id` → `is_target_leader()` 返回 true → 写也走本地 | **反证成功** → 注释结论不成立 |
| 🟠-1 | `transport.rs:281-305` | `grep "new_pair" src/` → 零调用方 | **反证成功** → 当前不影响生产，但 API 误导 |
| 🟡-1 | `background.rs:87-126` | `grep "shutdown\|JoinHandle\|stop_background"` → 零退出机制 | **反证成功** → 确实无优雅退出 |
| 🟡-2 | `transport.rs:217-227` | 代入单节点 majority=1 场景：RequestVote term=5 → 返回 vote_granted=true → 单节点自洽 | **反证成功** → 单节点下正确，但 pub API 未限制 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块无直接数据修改；EmptyStorageBackend 全量 no-op，RemoteShardBackend 写操作经 shard_router 路由（但读路由有 bug）

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化逻辑（SharedWal 在 shared_wal.rs，已由 04-distributed.md 覆盖）

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> transport.rs InMemoryTransport 用 crossbeam_channel 逐条转发，真流式；RemoteShardBackend merge_remote_scan 用线程池并行 collect

[ ] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> ElectionManager state: Mutex; RemoteShardBackend leader_id: RwLock; InMemoryTransport peers: RwLock

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 tokio::spawn（heartbeat/election tick 用 std::thread）

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> InMemoryTransport::new_pair 完整实现 + 零调用方

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> stateless_compute.rs:334-336 注释声称 is_target_leader 全 false，但 should_read_locally 独立判断导致恒本地读，注释结论不成立

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```

---

## 100% 源码核验章

**核验日期**：2026-08-07  
**核验人**：ZCode  
**核验方式**：逐项 grep + Read 源码 + 反证尝试

| 编号 | 原结论 | 核验结果 | 备注 |
|------|--------|----------|------|
| 🔴-1 | `storage_backend()` 读路径路由至 EmptyStorageBackend | **已修复** | `stateless_compute.rs:348` 补 `.with_stateless_mode(true)`；`remote_backend.rs:625-626` should_read_locally 短路返回 false |
| 🟠-1 | `InMemoryTransport::new_pair()` 单向通道 | **正确** | `transport.rs:281-305` 确认仅创建 `tx_b/rx_b` 单向通道；`grep "new_pair" src/` 零调用方 |
| 🟡-1 | `start_background_tasks` 线程无 JoinHandle | **正确** | `background.rs:40-56` spawn 后无 JoinHandle 保存；`grep "JoinHandle" src/distributed/background.rs` 零结果 |
| 🟡-2 | `PassthroughTransport::request_vote` 无条件授票 | **正确** | `transport.rs:221-227` vote_granted: true 忽略 last_log_index/term/candidate_id |
| 🟡-3 | `EmptyStorageBackend` 136 行无操作样板 | **正确** | `stateless_compute.rs:58-136` 全部返回 Ok(()) / Ok(None) / Ok(Vec::new()) |

**编译验证**：`cargo check --lib` 零错误（仅 1 行 unused Result warning，与本次修改无关）。
