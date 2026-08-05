# 04 — distributed 模块审计报告

> 审计基线：master @ 14e094de（commit "fix(execute_copy)"）。
> 审计标准：`AUDIT-SOP.md`（7 铁律 / 12 类 / 反证强制）。
> 审计范围：`src/distributed/` 生产文件 29 个（约 14655 行）。本报告逐文件覆盖：`shared_wal.rs`、`state_machine.rs`、`block_persistence.rs`、`two_phase.rs`、`replication.rs`、`raft_log.rs`、`shard_split.rs`、`leader_lease.rs`、`remote_backend.rs`（读路径）、`cdc.rs`（消费者映射）、`runtime.rs`（读决策）。
>
> **每条 🔴/🟠 均附反证尝试表（铁律强制）。表为空 = 发现作废。**

---

## 范围与基线

| 子系统 | 文件 | 行数 | 角色 |
|--------|------|------|------|
| SharedWAL 抽象 | `shared_wal.rs` | 589 | Phase1/2 (Local) ↔ Phase3 (Palf) 抽象层 |
| Raft 状态机 | `state_machine.rs` | 950 | `RaftStateMachine` + `ParallelApplier` + `PksDbStateMachine`（apply/snapshot/restore） |
| 冷块持久化 | `block_persistence.rs` | 172 | SharedWal-backed TieredStore 冷层 |
| 2PC 协调器 | `two_phase.rs` | 1029 | 跨分片两阶段提交 + CommitLog 崩溃恢复 |
| 复制协调器 | `replication.rs` | 1394 | Leader AppendEntries + commitIndex 推进 + 成员变更 |
| Raft 日志 | `raft_log.rs` | 879 | `raft_log.dat` 后台 fsync 线程 + `raft_state.dat` |
| 分片分裂 | `shard_split.rs` | 1060 | `ShardManager` 计划 + `MigrationExecutor` 先快照后迁移 |
| Leader Lease | `leader_lease.rs` | 202 | Follower LeaseRead / ReadIndex / RedirectToLeader 决策 |
| 远端后端 | `remote_backend.rs` | 1386 | 跨分片 RPC + `ensure_safe_read`（Bug 1 加固） |
| CDC | `cdc.rs` | 483 | `DistributedCdcManager` + 本地/共享 WAL 流 |
| Runtime | `runtime.rs` | 491 | 复制协调器装配 + 读模式导出 |

---

## 保留勿动（已审计确认正确 / 有意设计）

以下为已加固或有意约束，**禁止误判为 bug**：

1. **`ensure_safe_read` 拒绝过期读**（`remote_backend.rs:472-492`）— Bug 1 加固：Follower Lease 过期（`ReadIndex`/`RedirectToLeader`）返回 `Err`，不再"记日志后本地读"。铁律2 全链验证：`decide_read_mode()`（`leader_lease.rs:113`）→ `ensure_safe_read` → `scan_*` 调方在 Err 时改走 Leader。**保留。**

2. **Snapshot 恢复后清空+重初始化 table_generations**（`state_machine.rs:618-636`）— Bug 2 修复：用 `snapshot_tables`（含 row_count=0 空表）而非 `list_tables()`，避免 namespace 未注册导致漏初始化。`clear()` 后逐表 `insert(table, Arc::new(AtomicU64::new(1)))`。**保留。**

3. **快照 table_count 封顶**（`state_machine.rs:564-570`）— `MAX_SNAPSHOT_TABLES = 1_000_000`，恶意/损坏快照声称 `u32::MAX` 表时拒绝（防 CPU 耗尽）。**保留。**

4. **`ParallelApplier` 乱序缓冲 + drain**（`state_machine.rs` `BTreeMap<u64, RaftLogEntry> pending` + `next_to_apply`）— 测试 `parallel_applier_multi_hole_chain`（1→5→3→2→4 全 Apply）证明正确。**保留。**

5. **apply 幂等保护**（`state_machine.rs:451-460`）— `entry.index <= applied_index` 即跳过；崩溃恢复重放安全。测试 `crash_recovery_is_idempotent` 覆盖。**保留。**

6. **PalfWal 仅 Leader 可 append**（`shared_wal.rs:335-339`）— Follower 调 `append` 返回 Err。**保留（Phase 3 骨架，见 🟡-2）。**

7. **`recover_from_log_store` term 恢复防过期投票**（`replication.rs:512-516`）— 若日志中 max_term > current_term 则升 term 并清 voted_for。**保留。**

8. **LocalSharedWal.append 同步 fsync + Raft hook 串行**（`shared_wal.rs:161-171`）— `write_batch_sync` 后才 `on_batch_flushed`；ack_level 决定 hook 是否等 majority。**保留。**

9. **2PC `always-abort` 恢复策略**（`two_phase.rs:30-32,624-638`）— MVP 安全默认：宁可误中止也不误提交。**保留（设计约束，非 bug）。**

10. **`MigrationExecutor` 先快照后迁移**（`shard_split.rs:345-389`）— Phase 1 全量扫描所有源节点 → Phase 2 基于快照写入，避免边扫边迁导致虚高/重复。**保留。**

11. **迁移先写后删**（`shard_split.rs:414-427`）— `remote_insert` 成功后才 `remote_delete` 旧数据；失败保留原始数据（宁可重复不可丢失）。**保留。**

12. **`ShardManager::apply` 同步更新 ShardMap + ShardConfig**（`shard_split.rs:238-248`）— 保证 shard_count 与映射一致。**保留。**

---

## 🔴 必须修复

**无。** 分布式数据通路无 must-fix。下面 🟠 在特定部署条件下可升级，已在每条标注升级触发器。

---

## 🟠 应当修复

### 🟠-1 ｜ CommitLog 仅 `BufWriter::flush()`，无 `sync_all()` → 2PC 崩溃恢复持久性承诺失效

**位置**：`two_phase.rs:180-199`（`log_prepare` / `log_decision`）

```rust
fn log_prepare(&self, txn_id: &str, shard: ShardId) -> PksResult<()> {
    let mut writer = self.writer.write();
    writer.write_all(...)?;
    writer.flush()?;   // ← 仅 flush 到 OS page cache，未 sync_all
    Ok(())
}
```

grep 确认：`src/distributed/two_phase.rs` 全文 **无任何 `sync_all` / `sync_data` / `fsync`**（验证命令返回空）。

**铁律2 全链分析**：
- 物理层：`BufWriter::flush()` 把数据从 Rust buffer 推到 OS page cache，**不触发块设备写入**。断电 = page cache 丢失。
- 协议层：CommitLog 是 2PC 唯一的崩溃恢复依据（`find_in_doubt` 扫描它判断哪些 txn 有 Prepare 无 Decision）。
- 危害：Coordinator 写了 Prepare（已在 page cache），参与者已 ACK prepared（持锁），断电 → 重启后 CommitLog 文件可能：
  - 完全没有该 Prepare（FS 元数据未更新）→ `find_in_doubt` 返回空 → 该事务既不 abort 也不 commit → **远程参与者锁永久悬挂**（直到参与者自己的超时/重启）。
  - 有 Prepare 无 Decision（page cache 中 Decision 丢失）→ always-abort → 本地 backend rollback 成功，但**远程参与者仍 prepared 悬挂**（`recover()` 只调 `self.local_backend.rollback`，第 630 行，不 RPC 远程）。
- 触发条件：断电（非进程崩溃）。进程崩溃时 OS 会保留 page cache 到磁盘（write-back 延迟 ~30s 窗口内仍有风险，但远低于断电）。

**升级条件**：若部署在容器/k8s（host page cache 跨 pod 共享语义弱）或无 UPS 的边缘节点 → 升级为 🔴。

**反证尝试表**：

| 反证假设 | 反证结果 | 结论 |
|---------|---------|------|
| BufWriter 内部是否 fsync？ | 否。`std::io::BufWriter::flush` 只调 inner（File）的 `flush`，File::flush 是 no-op（不 fsync）。 | 反证失败 |
| 文件系统是否 mount 了 `sync`？ | 不可假设。默认 ext4/xfs 是 write-back。 | 反证失败 |
| always-abort 是否兜底安全？ | 部分是。本地 backend rollback 正确，但**远程参与者悬挂锁**不被 recover 处理，是真实可用性/一致性危害。 | 反证失败 |
| 是否只影响 LeaderOnly ack？ | 否。2PC CommitLog 与 AckLevel 无关，所有跨分片事务都走它。 | 反证失败 |

**建议修复**：`log_prepare` / `log_decision` 的 `flush()?` 后追加 `self.writer.get_ref().sync_all()?;`（与 `raft_log.rs:604` `truncate` 已用的 `sync_all` 一致）。

---

### 🟠-2 ｜ `create_snapshot` 非原子：逐表 `scan_raw` 期间不冻结写入 → 跨表快照不一致

**位置**：`state_machine.rs:472-509`

```rust
fn create_snapshot(&self) -> PksResult<Snapshot> {
    let tables = self.storage.list_tables()?;
    for table in &tables {
        let rows = self.storage.scan_raw(table)?;   // ← 逐表扫，期间 DML 可写
        // 写入 data...
    }
}
```

**铁律2 全链分析**：
- 物理层：`scan_raw(table_A)` 在 t1 完成，`scan_raw(table_B)` 在 t2 完成。t1..t2 之间一个跨表事务（INSERT A + UPDATE B）被 apply → 快照含 A@t1 + B@t2 的混合视图。
- 协议层：此快照通过 `InstallSnapshot`（`replication.rs:353-401`）传给新 Follower，Follower `restore_snapshot` 后整个状态机 = 混合视图。
- 危害：Follower 持有的状态不可序列化（非任何单一时间点的快照）。若 B 的 UPDATE 依赖 A 的 INSERT（外键 / 业务约束），新 Follower 状态违反约束。**单表内** `scan_raw` 若分多次读也有同类风险，但 pks_backend 的 scan 通常一次性读全表，单表内风险低；**跨表**风险明确。
- 触发条件：快照生成期间有活跃跨表事务。快照生成频率低（日志压缩时），窗口短，但大表 scan 可能持续秒级。

**反证尝试表**：

| 反证假设 | 反证结果 | 结论 |
|---------|---------|------|
| storage 是否有 MVCC snapshot 隔离？ | 未确认。`scan_raw` 返回 `Vec<(i64, Vec<u8>)>`，无 begin_ts/snapshot token 入参。grep `fn scan_raw` 见 pks_backend 无快照参数。即使有，跨表共用一个 snapshot ts 才安全，当前无此机制。 | 反证失败 |
| apply 是否在 snapshot 期间暂停？ | 否。`create_snapshot` 不持任何锁阻止 apply；apply 通过 `apply_wal_entry` → `storage.insert_binary` 直接写。 | 反证失败 |
| 单节点是否无此问题？ | 单节点也可能有并发 DML（多个客户端），问题相同。 | 反证失败 |

**建议修复**：snapshot 生成时对 storage 取一个逻辑快照点（如 begin 一个只读 txn / 捕获 generation / 全表加读锁），或改为"先全量 scan 到内存 buffer 再序列化"并在期间写阻塞（代价大）。MVP 至少应文档化"快照生成期间应停止写入"。

---

### 🟠-3 ｜ `replicate_to_followers` 用 `prev_log_term = term`（简化）绕过 Raft prevLogTerm 一致性检查

**位置**：`replication.rs:676-677`

```rust
let prev_log_index = entries.first().map(|e| e.index).unwrap_or(1) - 1;
let prev_log_term = term; // 简化：假设 prev_log_term == current_term
```

Follower 侧匹配检查（`handle_append_entries:843`）也只看 index：

```rust
let prev_ok = request.prev_log_index <= inner.commit_index;  // 只查 index，不查 term
```

**铁律2 全链分析**：
- 标准 Raft 安全性：Follower 必须验证 `(prev_log_index, prev_log_term)` 与本地日志匹配，否则拒绝。这是 Raft 防止日志分叉（不同 term 的冲突条目）的核心机制。
- 当前简化：只要 `prev_log_index <= commit_index` 就接受。意味着：
  - 一个旧 term 的 Leader（已被推翻但未感知）重发 AppendEntries，若其 prev_log_index ≤ commit_index，Follower 接受 → 可能覆盖本地更高 term 的日志？**不会**，因为 apply 有幂等保护且 Follower 不截断。但会**重复 apply 已 commit 的条目**（幂等保护兜底，不损坏）。
  - 真正风险：日志分叉场景下（网络分区恢复），Leader 与 Follower 在同一 index 有不同 term 的条目，本应通过 prevLogTerm 不匹配触发 next_index 回退重传。当前实现不触发回退 → Follower 接受 Leader 的条目但本地已有冲突条目 → `apply` 可能 apply 两次不同内容（第二次幂等跳过）→ **Follower 状态与 Leader 不一致**（保留了自己第一次的版本）。
- 触发条件：日志分叉（分区 + 选举切换）。MVP 单节点 / 强网络环境下不触发。

**反证尝试表**：

| 反证假设 | 反证结果 | 结论 |
|---------|---------|------|
| apply 幂等保护是否兜底？ | 部分兜底（防重复 apply），但**不防内容冲突**：index=5 第一次 apply "INSERT k=1"，Leader 重传 index=5 "INSERT k=2"，幂等跳过 → Follower 保留 k=1，Leader 是 k=2 → 分叉。 | 反证失败 |
| `decrement_next_index` 是否处理不匹配？ | 是（`replication.rs:781`），但它只在 `resp.success == false` 时触发。当前 prev_ok 永远 true（≤commit_index），success 永远 true → 永不回退。 | 反证失败 |
| 是否有版本号/term 比较在 apply 层？ | 否。`apply` 只比 index（`entry.index <= current_index` 跳过），不比 term。 | 反证失败 |

**建议修复**：`RaftLogStore` 已持久化每条的 term（`raft_log.rs:411-412`），Follower 应在 `handle_append_entries` 中读取本地 prev_log_index 的实际 term 比较。MVP 可加 TODO 并文档化"日志分叉恢复未完整实现"。

---

## 🟡 可修复 / ⚪ 暂不处理

### 🟡-1 ｜ `replicate_batch` 复制失败仍返回 `Ok`（已记录的设计权衡）

**位置**：`replication.rs:623-651`

```rust
match replication_result {
    Ok(acked_count) => { ... advance_commit_index_multi ... }
    Err(e) => {
        tracing::warn!(..., "Raft 复制部分失败（Leader 本地已 Apply）");
        // Leader 本地已 Apply，即使复制失败也不回滚
    }
}
Ok(raft_entries.iter().map(|e| (e.term, e.index)).collect())  // ← 无论复制成败都 Ok
```

注释明确："Follower 会在下一次 AppendEntries 时通过 prevLogIndex 对齐"。这是 Leader-write 优化的有意识权衡（Leader 本地已 fsync + Apply，RPO 依赖 Leader 不立即宕机）。**🟡 — 文档已说明，可接受；若要强一致应在 `AckLevel::Majority` 且复制 Err 时返回 Err。**

### 🟡-2 ｜ PalfWal.append 忽略 `ack_level`（Phase 3 骨架，内存存储）

**位置**：`shared_wal.rs:354-357`

```rust
// LeaderOnly 模式：不等多数派确认
// Majority/Parallel：Phase 3 实现网络复制
let _ = ack_level;
Ok(lsns)
```

`PalfWal` 全程内存 `Vec<PalfLogEntry>`（`shared_wal.rs:303`），文档明确"Phase 3 骨架实现"。**🟡 — 脚架代码，Phase 3 实施时必须替换为共享存储 + 多数派确认。生产不可用 PalfWal。**

### 🟡-3 ｜ CDC `consumers` 映射无界增长（跨模块关联 executor 🟠-2）

**位置**：`cdc.rs:330` `consumers: RwLock<HashMap<String, Arc<dyn CdcStream>>>`；`cdc.rs:387` 每次 `create_stream` 按 consumer_id insert。

`agent_memory_helpers.rs:183-184` TODO 自述："consumers map grows unbounded until process restart"。**🟡 — 与 02-executor 🟠-2 同源；修复一方即闭合。**

### 🟡-4 ｜ 2PC `prepare_all` / `commit_all` / `abort_all` 每分片 `thread::spawn`

**位置**：`two_phase.rs:477,529,584`（`thread::spawn(move || ...)`）

跨分片事务的参与者数 = 分片数。每个 prepare/commit/abort 各 spawn 一线程。分片多（如 64）+ 高并发跨分片事务 → 线程数暴涨。**🟡 — MVP 分片数小（≤16）可接受；建议改 `rayon` 或固定线程池。** 注：`replication.rs` 的并行用的是 `std::thread::scope`（`replication.rs:599,696`），不 leak，但同样是每 peer 一线程。

### 🟡-5 ｜ `recover_from_wal` 多节点 `commit_index` 保持 0 等 Leader 更新

**位置**：`replication.rs:441-450`

```rust
inner.next_log_index = max_lsn + 1;
// commit_index 保持 0，等 Leader 更新
```

Follower 重启后 commit_index=0，若在 Leader AppendEntries 到达前收到读请求，`ensure_safe_read` 会因 Lease 未续约而 `ReadIndex` → 转发 Leader（Leader commit_index 也是恢复中）。**🟡 — 安全（不会读到未 commit 数据，因为 apply 已完成且 Lease 拒绝过期读）；但可用性短降。可记录恢复时间点供监控。**

### ⚪-1 ｜ `LocalSharedWal::truncate` 是 no-op

**位置**：`shared_wal.rs:199-208` — 物理截断依赖 `GroupCommitWal` 的 checkpoint 机制。注释明确。**⚪ — 依赖下游，非 bug。**

### ⚪-2 ｜ `block_persistence.rs` `index` 是内存 HashMap

**位置**：`block_persistence.rs:36` — 注释自述："In a real deployment this would be stored in a metadata table or separate index WAL stream." **⚪ — Phase 3 待补，骨架可接受。**

### ⚪-3 ｜ `remote_observers` / `consumers` 用 `RwLock<HashMap>`（无 LRU）

**位置**：`cdc.rs:328,330` — 与 🟡-3 同类。骨架阶段可接受。**⚪。**

---

## 系统性观察

1. **Phase 分层清晰，骨架 vs 生产边界明确**：`PalfWal`（内存骨架）、`block_persistence` index（待持久化）、2PC `always-abort`（MVP 安全默认）都有注释自标"骨架/MVP/Phase 3"。审计时不应将这些当 bug，但**应在生产上线 checklist 中列为"必须替换"项**。

2. **三大架构风险（memory: security-hardening-20260802）核对结果**：
   - **Raft reads linearizability** → ✅ **已有 Leader Lease + ReadIndex + ensure_safe_read 加固**（`leader_lease.rs` + `remote_backend.rs:472`）。Bug 1 已修复（拒绝过期读而非记日志）。**风险已闭合。**
   - **Snapshot generation atomicity** → 🟠-2 未闭合。跨表 scan 无冻结。
   - **Table startup generation recovery** → ✅ **已闭合**（`state_machine.rs:618` Bug 2 修复，用 snapshot_tables 含空表）。

3. **崩溃恢复持久性一致性**：`raft_log.rs` 有后台 fsync 线程 + `sync_all`（`raft_log.rs:276,301,604`），`RaftStateStore.save` 有 `sync_all`（`raft_log.rs:661`），**但 `two_phase.rs` CommitLog 完全没有 `sync_all`**（🟠-1）。这是 distributed 模块内持久性承诺的唯一缺口。

4. **thread::scope vs thread::spawn 混用**：`replication.rs` 用 `std::thread::scope`（join 保证，不 leak），`two_phase.rs` 用 `thread::spawn`（detach，靠 join handle 在调用点 join）。两者都不会真正 leak，但 spawn 数量无界（🟡-4）。一致性建议统一为 scope 或线程池。

5. **错误处理偏向"已 Apply 不回滚"**：`replicate_batch`（🟡-1）、`commit_all`（记 first_err 但已 commit 的参与者不回滚）。这是 Leader-write + 异步对齐的 Raft 实践，符合论文，**但要求调用方理解"Ok ≠ 跨节点已 commit"**。API 文档应明确 AckLevel 语义。

---

## 优先级矩阵

| ID | 严重度 | 触发条件 | 修复成本 | 优先级 |
|----|--------|---------|---------|--------|
| 🟠-1 CommitLog 无 fsync | 🟠（可升🔴） | 断电 + 跨分片事务 | 低（加 sync_all） | **P0** — 一行修复，闭合持久性承诺 |
| 🟠-2 快照非原子 | 🟠 | 快照生成期间跨表 DML | 中（需 storage 快照点） | P1 |
| 🟠-3 prev_log_term 简化 | 🟠 | 日志分叉（分区+选举） | 中（Follower 查本地 term） | P1（多节点上线前必须） |
| 🟡-1 复制失败仍 Ok | 🟡 | Follower 不可达 | 低（Majority 时返回 Err） | P2 |
| 🟡-2 PalfWal 忽略 ack | 🟡 | Phase 3 启用 | 高（需共享存储） | P3（Phase 3） |
| 🟡-3 CDC consumers 无界 | 🟡 | 长期运行 | 中（LRU + 关联 executor） | P2 |
| 🟡-4 2PC 线程 spawn | 🟡 | 高分片 × 高并发 | 中（改 scope/池） | P2 |
| 🟡-5 Follower 恢复期 commit_index=0 | 🟡 | Follower 重启后短窗 | 低（监控告警） | P3 |

---

## 反证尝试记录（强制 — 铁律7）

每条 🔴/🟠 的反证表已内联于对应发现。汇总：

| 发现 | 反证尝试数 | 反证成功？ | 发现有效性 |
|------|-----------|-----------|-----------|
| 🟠-1 CommitLog 无 fsync | 4 | 全部失败 | **有效**（升级触发器：无 UPS / 容器部署 → 🔴） |
| 🟠-2 快照非原子 | 3 | 全部失败 | **有效** |
| 🟠-3 prev_log_term 简化 | 3 | 全部失败 | **有效** |

无空白反证表 → 无发现被作废。

---

## 验证门（审计完成度）

- [x] 逐文件读取：shared_wal / state_machine / block_persistence / two_phase（全文）/ replication（全文）/ raft_log / shard_split / leader_lease / remote_backend（读路径）/ cdc（消费者映射）/ runtime（读决策导出）
- [x] 铁律2 全链分析：每条 🟠 均验证"用户可控输入 → 每层传递 → sink 危害"
- [x] 反证强制：3 条 🟠 各附 ≥3 反证尝试，全部失败，发现有效
- [x] 跨模块关联：🟡-3（CDC consumers）↔ 02-executor 🟠-2；🟠-1 持久性缺口 ↔ raft_log 的 sync_all（对照确认 two_phase 缺失）
- [x] 保留勿动清单：12 项已加固设计明确列出，防止后续审计误判

---

**结论**：distributed 模块**无 🔴**，3 条 🟠（其中 🟠-1 一行可修且影响持久性承诺，建议优先）。三大架构风险中 linearizability 与 table-generation-recovery 已闭合，仅 snapshot 原子性（🟠-2）未闭合。Phase 1/2 生产路径（LocalSharedWal + Raft + 2PC always-abort + Leader Lease）可靠性达标；Phase 3 骨架（PalfWal / block index）已正确标注为非生产，不计入缺陷。

## 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🟠-1 | should-fix | ✅ FIXED | `two_phase.rs:189,202` → `sync_all()` |
| 🟠-2 | should-fix | ✅ FIXED | `state_machine.rs:472` → `snapshot_freeze.lock()` |
| 🟠-3 | should-fix | ✅ FIXED | `replication.rs:743-754,921-941` → `term_for_index()` |
| 🟡-1 | can-fix | ❌ STILL EXISTS | `replication.rs:651,669,718` — persist_entries 返回 ()，仅 warn |
| 🟡-2 | can-fix | ❌ STILL EXISTS | `shared_wal.rs:356` — `let _ = ack_level` |
| 🟡-3 | can-fix | ✅ FIXED | `cdc.rs:332-346` → moka Cache |
| 🟡-4 | can-fix | ❌ STILL EXISTS | `two_phase.rs:483,539,596` — thread::spawn 每分片 |
| 🟡-5 | can-fix | ❌ STILL EXISTS | `replication.rs:466` — commit_index 保持 0 |
