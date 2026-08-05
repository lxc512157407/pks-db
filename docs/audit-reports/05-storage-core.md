# 05 — storage 模块核心审计报告（持久化子层）

> 审计基线：master @ 14e094de。
> 审计标准：`AUDIT-SOP.md`（7 铁律 / 12 类 / 反证强制）。
> 审计范围：`src/storage/` 中**持久化关键子层**——`wal/`（全 9 文件 2049 行）、`bitcask/journal/core.rs`、`bitcask_backend/`（open / txn_journal / crash_recovery / backend_impl）、`pax_wal/manager.rs`、`engine/mod.rs` 恢复路径。
> **不含**：列存/vector/graph/tokenizer/近似查询等（这些是独立功能子系统，非崩溃恢复路径，留待后续专项报告；本次聚焦 AUDIT-SOP 标记的"持久化"焦点）。
>
> **每条 🔴/🟠 均附反证尝试表（铁律强制）。表为空 = 发现作废。**

---

## 范围与基线

| 子系统 | 文件 | 行数 | 角色 |
|--------|------|------|------|
| WAL 写入 | `wal/group_commit.rs` | 211 | 攒批 + 后台 fsync + bounded channel 背压 |
| WAL 批循环 | `wal/group_commit_batch.rs` | 217 | `group_commit_loop` + flush_batch + drain_remaining |
| WAL IO | `wal/group_commit_io.rs` | 161 | write_record / rotate / notify |
| ARIES 恢复 | `wal/recovery.rs` | 372 | Analysis/Redo/Undo 三阶段 |
| WAL 读 | `wal/reader.rs` | 211 | CRC32 校验 + 边界安全读 |
| Fuzzy Checkpoint | `wal/checkpoint.rs` | 219 | 内嵌 txn/dirty-page 载荷编解码 |
| WAL 事务管理 | `wal/wal_manager.rs` | 276 | Begin/Commit/Abort + prev_lsn 链 |
| WAL 类型 | `wal/types.rs` | 202 | WalEntry/WalOpType/WalConfig |
| Bitcask Journal | `bitcask/journal/core.rs` | ~400（节选） | write-through/group-commit/async 三策略 + mmap |
| Bitcask 后端 | `bitcask_backend/open.rs` | 200+ | open_path/open_memory + recover_pending_txns |
| Txn Journal | `bitcask_backend/txn_journal.rs` | 239 | undo 日志持久化（全量重写+换名） |
| 崩溃恢复 | `bitcask_backend/crash_recovery.rs` | 190 | 重启回放未提交事务 undo |
| 后端 impl | `bitcask_backend/backend_impl.rs` | 339 | StorageBackend trait 转发 |
| PAX WAL 管理器 | `pax_wal/manager.rs` | 278 | GroupCommitWal 适配 + 回放 + checkpoint 修复 |
| 引擎恢复 | `engine/mod.rs:185-261` | — | recover_from_disk（entity/AUTO_ID） |

---

## 保留勿动（已审计确认正确 / 有意设计）

1. **WAL flush_batch 单次 fsync**（`group_commit_batch.rs:203`）— `writer.flush().and_then(|_| writer.get_ref().sync_data())`，Group Commit 核心。**保留。**

2. **WAL bounded channel 背压**（`group_commit.rs:36`）— `bounded(10000)` B41 修复，防 OOM。**保留。**

3. **WAL 写入超时**（`group_commit.rs:10,82-88`）— `WAL_SYNC_TIMEOUT=30s`，防后台 fsync hang 永久阻塞调用方。**保留。**

4. **Drop 关闭用 try_send + drop(tx)**（`group_commit.rs:182-210`）— WAL5 修复：用 dummy tx 替换并 drop 真实 tx → 通道断开 → `drain_remaining` 的 `recv()` 排空后 Disconnected 退出。避免 bounded channel 满时 Drop 死锁。**保留。**

5. **WAL record_len u32 封顶 + table_len u16 封顶**（`group_commit_io.rs:104-123`）— STORAGE-003 修复：超长表名/记录拒绝写，防帧错位损坏。**保留。**

6. **WAL 轮转前 sync_data**（`group_commit_io.rs:64`）— `maybe_rotate_file` 先 `writer.flush().and_then(|_| writer.get_ref().sync_data())` 再 rename，保证旧文件落盘后才轮转。**保留。**

7. **WAL 轮转后新文件 open 失败记录错误**（`group_commit_io.rs:88-93`）— STORAGE-004 修复，不静默吞错。**保留。**

8. **ARIES 三阶段 + Fuzzy Checkpoint 内嵌快照**（`recovery.rs` + `checkpoint.rs`）— Analysis 从最后一个 Checkpoint 开始种子化 txn/dirty-page 表；checkpoint 载荷损坏回退全日志（`recovery.rs:219-225`）。decode 有 `count × min_bytes > remaining` 上界防 CPU 耗尽（`checkpoint.rs:68,80`）。**保留。**

9. **WAL Reader CRC32 全字段校验**（`reader.rs:121-145`）— 用 `crc32fast` 覆盖 lsn/txn_id/prev_lsn/op/table/key/data，与 writer 一致（STORAGE-011 修复）。损坏条目返回 InvalidData，不 panic。**保留。**

10. **bitcask journal write-through `sync_data()`**（`journal/core.rs:186,266`）— WriteThrough 与 append_batch_writethrough 每写必 fsync。**保留。**

11. **bitcask async IO 线程 Drop 兜底 sync_all**（`journal/core.rs:59`）— 线程退出前最后一次 `sync_all`，兜底 fire-and-forget 写入。**保留。**

12. **PAX WAL checkpoint 文件句柄同步切换**（`pax_wal/manager.rs:246-271`）— Plan3 bug 修复：改用同步 `wal.write(Checkpoint)` 发信号给后台线程在 `flush_batch` 内做 flush→rename→reopen，保证文件句柄切换，而非主线程 rename（旧句柄仍指向旧文件）。**保留。**

13. **PAX WAL append 用同步 write**（`pax_wal/manager.rs:99-101`）— STORAGE-005 修复：原 `write_async` 仅 page cache，断电丢数据；改同步 write() 等 fsync。**保留。**

14. **PAX WAL replay 传播闭包错误**（`pax_wal/manager.rs:227-228`）— B86 修复：`apply_fn` 返回 Err 不再静默吞没。**保留。**

15. **create_table TOCTOU 写锁**（`backend_impl.rs:28-38`）— F7：`entity_graph.write()` 保证"存在性检查 + 插入"原子。**保留。**

16. **drop_table 物理删除打 tombstone**（`backend_impl.rs:41-76`）— F2：逐 key remove 打 tombstone，使 compact 时 Remove 胜出 → 物理回收；只取 key 快照不读 value 避免大表 OOM。**保留。**

17. **key_locks 固定分片**（`open.rs:51-71`）— I1 修复：65536 固定分片，防 DashMap per-key 锁内存泄漏；parking_lot::Mutex 不中毒。**保留。**

18. **region_size_mb checked_mul 防溢出**（`backend_impl.rs:295-307`）— STORAGE-016 修复。**保留。**

19. **recover_from_disk 两条打开路径共用**（`engine/mod.rs:185-261`）— F8/F18：open_path 与 open_with_config 共用 recover_from_disk，杜绝恢复行为不对等；AUTO_ID 优先从文件恢复，无文件才全表扫描。**保留。**

20. **recover_from_disk create_table 容忍 ValidationError**（`engine/mod.rs:228-231`）— F1：已注册表返回 ValidationError 是正常恢复路径（容忍），其他错误传播。**保留。**

---

## 🔴 必须修复

### 🔴-1 ｜ `TxnJournal::persist` 全量重写+换名，但 `.tmp` 与父目录均无 fsync → 断电后 undo 日志变空文件，幻影数据永久残留

**位置**：`bitcask_backend/txn_journal.rs:229-237`

```rust
fn persist(&self) -> std::io::Result<()> {
    let tmp = self.path.with_extension("dat.tmp");
    let content = serde_json::to_string(&self.records)?;
    std::fs::write(&tmp, content)?;        // ← 仅写 page cache，无 fsync
    std::fs::rename(&tmp, &self.path)      // ← 改目录项，目录元数据无 fsync
}
```

grep 验证：`txn_journal.rs` 全文 **无 `sync_all` / `sync_data` / `fsync`**（验证命令返回 NONE）。全 storage 亦无任何**目录 fsync**。

**铁律2 全链分析**：
- 物理层：
  - `std::fs::write` 把 JSON 写入 `.tmp` 的 page cache，**未 fsync**。文件系统元数据（目录项）的持久化由 journal/fs 决定，通常延迟数秒。
  - `std::fs::rename` 改目录项。**ext4 默认元数据与数据不按序持久化**（除非 mount data=journal 或显式 fsync 父目录）。极端情况：rename 的目录项已落盘，但 `.tmp` 的**数据页未落盘** → 重启后 `txn_journal.dat` 是**0 字节文件**（或部分内容）。
- 协议层：
  - `TxnJournal` 是 Phase 4 崩溃恢复的**唯一依据**。`pending_undo()` 据其判断哪些事务需 undo。
  - 崩溃前：begin_txn/append_undo 已 persist（注释 line 152 强调"必须先于数据落盘"），但若 persist 本身不可靠 → 崩溃后 journal 为空 → `pending_undo()` 返回空 → `recover_pending_txns`（crash_recovery.rs:56）直接返回 → **engine.recover_runtime_state 无差别重放的未提交幻影行永久残留**。
- 危害：违反 ACID Atomicity。未提交事务的数据成为永久脏数据。这与 Phase 4 设计目标（"重启后无悬挂脏数据"，open.rs:172）直接冲突。
- 触发条件：`persist` 后（begin/append_undo/commit/rollback 调用）短时间窗内断电（~30s write-back 延迟）。**概率**：每次事务终态写入都有此窗口；高频小事务放大风险。

**与 memory 对照**：security-hardening-20260802 / code-quality-audit-20260803 标记的 **A1 "no-fsync-undo-log"** —— **本审计确认该风险成立，升级为 🔴**（持久化承诺失效，影响 ACID，非仅性能/理论）。

**反证尝试表**：

| 反证假设 | 反证结果 | 结论 |
|---------|---------|------|
| rename 是否隐式 fsync 父目录？ | 否。POSIX 不保证 rename 隐式持久化父目录元数据；Linux ext4 默认不保证数据先于元数据（journal=data 除外）。 | 反证失败 |
| 是否有周期性 fsync 兜底？ | 否。GcWorker / WAL 后台线程 fsync 的是各自的 journal/wal 文件，不覆盖 txn_journal.dat。 | 反证失败 |
| engine.flush() 是否同时刷 txn_journal？ | 否。`engine.flush()`（backend_impl.rs:267）刷的是 PksEngine journal，txn_journal 独立 persist。crash_recovery.rs:177 的 flush 也是 engine flush。 | 反证失败 |
| 幻影行残留是否被后续 GC 清理？ | 否。幻影行是合法 key 的 insert，GC 按 sealed region 压缩，不识别"未提交"。 | 反证失败 |
| 是否仅内存模式受影响？ | 否。内存模式 TxnJournal::disabled()（open.rs:109），不受影响。**但持久化模式（open.rs:167）全部受影响**。 | 反证失败 |

**建议修复**（最小改动）：
```rust
fn persist(&self) -> std::io::Result<()> {
    let tmp = self.path.with_extension("dat.tmp");
    let content = serde_json::to_string(&self.records)?;
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()?;                      // ← 数据落盘
    drop(f);
    std::fs::rename(&tmp, &self.path)?;
    // 目录元数据 fsync（可选但推荐）：
    if let Some(parent) = self.path.parent() {
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}
```

---

## 🟠 应当修复

### 🟠-1 ｜ `GroupCommitWal` LSN 计数器重启不重播种 → LSN 从 1 重来，与残留 WAL 条目碰撞

**位置**：`group_commit.rs:29-63`（`new` 硬编码 `lsn: AtomicU64::new(1)`）

```rust
pub fn new(config: WalConfig) -> io::Result<Self> {
    ...
    let lsn = Arc::new(AtomicU64::new(1));   // ← 永远从 1 开始，不读已有 WAL
```

grep 验证：`src/storage/` 与 `src/engine/` 全无 `recover_lsn` / `seed_lsn` / `init_lsn`（验证命令返回空）。`pax_wal/manager.rs:197` 的 `wal_replay` 读已有 WAL 重放数据，但 **不回填 `GroupCommitWal.lsn`**。

**铁律2 全链分析**：
- 物理层：`GroupCommitWal.lsn` 是进程内 AtomicU64，重启归零。但 WAL 文件 `pax.wal` 持久存在（checkpoint 后才清空）。
- 协议层：
  - 若 checkpoint 后 WAL 已轮转为空文件 → 重启 lsn=1 正确（旧数据已 checkpoint）。
  - 若**未 checkpoint**（崩溃 / 测试未 save）→ WAL 文件含 lsn=1..N 的条目；重启后 `GroupCommitWal.lsn=1` → 新写入分配 lsn=1,2,... → **新条目与旧条目 lsn 重复**。
  - `wal_replay` 用 `WalReader` 顺序读旧条目（`pax_wal/manager.rs:201`），apply 到引擎。若之后有新写入产生 lsn=1 的条目追加到同一文件 → **文件内出现两个 lsn=1** → 下次 replay 读到两份 → 重复 apply（PAX 层无幂等保护，insert_binary 是 upsert，重复 apply 多数无害；但 delete 重复 / 依赖 lsn 单调的逻辑会错乱）。
- 危害：LSN 单调性破坏，影响任何依赖 lsn 顺序的下游（CDC `since_lsn` 拉取会重复/漏取；`prev_lsn` Undo 链断裂）。
- 触发条件：未 checkpoint 就重启（崩溃恢复场景、或开发环境反复重启）。

**降级条件**：若保证"每次打开数据库前必 checkpoint 且 WAL 必为空"（pax_wal checkpoint 已做轮转清空），则 lsn=1 正确。但 `open_path`→`PaxBackend::new_with_wal` 路径**未强制 checkpoint**，崩溃后 WAL 非空。

**反证尝试表**：

| 反证假设 | 反证结果 | 结论 |
|---------|---------|------|
| WAL 重启后是否 truncate？ | 否。`GroupCommitWal::new` open 用 `append(true)`（group_commit_batch.rs:138），保留旧内容。 | 反证失败 |
| checkpoint 是否总在打开时执行？ | 否。`open_path` 不调用 checkpoint。pax checkpoint 仅由 save 显式触发。 | 反证失败 |
| replay 是否幂等吸收重复 lsn？ | PAX insert 是 upsert（部分幂等），但 delete / 跨表 txn 不幂等；CDC `since_lsn` 拉取按 lsn 过滤，重复 lsn 导致重复事件。 | 反证失败 |
| 是否只有 pax_wal 受影响？ | 生产唯一 GroupCommitWal::new 调用点是 pax_wal/manager.rs:63。pks.data 路径（bitcask）用独立 journal 不走 GroupCommitWal.lsn。 | 影响面确认，反证失败 |

**建议修复**：`GroupCommitWal::new` 打开后扫描已有 WAL 取 max lsn 作为 lsn 初值（与 `RaftLogStore::open` 的 `read_existing` 对齐，`raft_log.rs:561`）。或在 `pax_wal/manager.rs::new_with_wal` 中先 replay 取 max lsn 再 store 到 `wal`（但 lsn 是私有字段，需暴露 setter 或在 new 时传入 seed）。

---

### 🟠-2 ｜ `recover_pending_txns` 对 undo 失败仅 warn，残留幻影行不阻塞启动

**位置**：`crash_recovery.rs:65-186`（`failed_count` 累加但函数始终返回 `Ok`）

```rust
for entry in &undo_entries {
    // ...
    Err(_) => { failed_count += 1; }   // key 解析失败
    // engine.insert/remove Err → failed_count += 1
}
// 最后：
Ok(())   // ← 即使 failed_count > 0
```

**铁律2 全链分析**：
- 物理/协议层：undo 失败（key 解析错 / engine 写错）→ 幻影行未删除 / 旧值未恢复 → `failed_count` 记录但函数返回 Ok → `open_path`（open.rs:173-176）仅当 Err 才 abort，Ok 则正常启动 → **数据库带脏数据对外服务**。
- 危害：ACID Atomicity 静默破坏。比 🔴-1 更隐蔽（🔴-1 是日志为空导致不 undo；本条是日志有数据但 undo 执行失败导致部分 undo）。
- 触发条件：undo 条目格式损坏（key 非数字）/ engine 写入临时失败（磁盘满）。

**反证尝试表**：

| 反证假设 | 反证结果 | 结论 |
|---------|---------|------|
| undo 是否幂等可后续重试？ | `mark_rolled_back` 已把这些 txn 标记终态并清理（crash_recovery.rs:167-173）→ **不会重试**。即便二次崩溃重跑，journal 已无这些记录。 | 反证失败（失败即永久） |
| engine 写入失败是否致命？ | engine.insert 返回 Err 通常磁盘满/IO 错误，此时继续启动会持续失败。 | 反证失败 |
| 是否有 fail-fast 选项？ | 无。 | 反证失败 |

**建议修复**：`failed_count > 0` 时返回 `Err`（或至少 panic / 配置项控制），阻塞启动让运维介入，而非静默带脏启动。

---

## 🟡 可修复 / ⚪ 暂不处理

### 🟡-1 ｜ ARIES `undo` 用 `entries.iter().find(|e| e.lsn == current_lsn)` 沿 prev_lsn 链回溯，O(N) 查找

**位置**：`recovery.rs:306-316`

```rust
while current_lsn > 0 {
    if let Some(entry) = entries.iter().find(|e| e.lsn == current_lsn) {  // ← 全表线性扫
        ...
        current_lsn = entry.prev_lsn;
    } else { break; }
}
```

每个活跃事务的 undo 链每步都对全日志做线性 find。T 个活跃事务 × L 条日志 × 链长 D → O(T·L·D)。崩溃恢复通常日志大。**🟡 — 建议先建 `HashMap<u64, &WalEntry>` 索引再回溯。**（不影响正确性，仅恢复耗时。）

### 🟡-2 ｜ `txn_journal.append_undo` 每次全量重写整个 records（N 次 append → N 次全量重写）

**位置**：`txn_journal.rs:175-196` — 每次 `append_undo` 调 `self.persist()`，而 `persist` 序列化**整个** `records` HashMap。

长事务（多次写）→ 每次 undo 追加都全量重写 JSON → 写放大严重。配合 🔴-1 的 fsync 缺失，每次重写都在 page cache 累积。**🟡 — 性能/写放大问题；长事务下 IO 放大显著。可改 append-only 日志格式。**

### 🟡-3 ｜ bitcask async IO 写失败仅记日志（fire-and-forget）

**位置**：`journal/core.rs:42`

```rust
AsyncTask::Write(chunk) => {
    let _ = file.write_all(&chunk);  // ← 失败吞没
}
```

注释自述"前台已返回成功，无法回滚"。Drop 的 `sync_all` 兜底仅刷已写入的 chunk，不能补救 write 失败的 chunk。**🟡 — AsyncFlush 模式有数据丢失风险，应在文档明确"AsyncFlush = 弱持久化"，或 write 失败时通知前台。** WriteThrough / GroupCommit 模式不受影响（它们同步 fsync 并返回 Err）。

### ⚪-1 ｜ `WalTxnManager.next_txn_id` 重启不恢复

**位置**：`wal_manager.rs:31,45` — `AtomicU64::new(1)`，重启从 1 开始。txn_id 与 lsn 不同：txn_id 重复不会导致数据错乱（ARIES 按 txn_id 分组 undo，重复 txn_id 的旧事务已 Committed 不在 pending）。**⚪ — 影响 CDC/审计的 txn 唯一性，但崩溃恢复正确性不受影响。**

### ⚪-2 ｜ `decode_wal_entry`（raft_log.rs）与 `write_record`（group_commit_io.rs）布局独立维护

两处手写二进制布局（frame_len + lsn + txn_id + ...），无共享常量。改一处漏改另一处会静默损坏。已有 BUG-FIX 注释（group_commit_io.rs:37）记录过一次漏算 16 字节的事故。**⚪ — 建议抽共享常量，但非当前缺陷。**

### ⚪-3 ｜ `record_cache` 无容量上限（open.rs:35 `PLRwLock<HashMap<...>>`）

per-table 行缓存，大表全量 scan 会填满。**⚪ — 与 cache 模块专项相关，留待 09-cache。**

---

## 系统性观察

1. **持久化分层一致性**：WAL（group_commit）与 bitcask journal 都有严格 fsync（`sync_data`），**但 txn_journal 与 raft 2PC CommitLog（04-distributed 🟠-1）是两个 fsync 盲区**。两者都是"元数据/控制日志"而非"数据日志"，容易被遗漏。建议建立 **"所有持久化点必须 fsync"的 lint / review checklist**，统一覆盖：WAL flush、journal sync、txn_journal persist、2PC commit_log、RaftStateStore save（已 fsync，raft_log.rs:661 ✓）、RaftLogStore append（已 fsync ✓）。

2. **崩溃恢复路径三条，需对账**：
   - bitcask journal → `recover_runtime_state`（无差别重放所有 insert，含未提交幻影行）
   - txn_journal → `recover_pending_txns`（回滚未提交）
   - pax WAL → `wal_replay`（重放 PAX 列存）
   三者顺序：open_path 先 `PksEngine::open`（含 recover_runtime_state，open.rs:132）→ 再 `recover_pending_txns`（open.rs:173）。**顺序正确**（先重放再 undo）。但若 recover_pending_txns 因 🔴-1/🟠-2 失败，幻影行残留。

3. **LSN 重播种缺失是模式性遗漏**：`GroupCommitWal.lsn`、`WalTxnManager.next_txn_id`、`PaxWalManager.last_checkpoint_lsn` 重启均归零/保留内存值。`RaftLogStore` 是唯一正确重播种的（`read_existing`，raft_log.rs:561）。建议统一"重启从持久化恢复计数器"模式。

4. **写放大**：txn_journal 全量重写（🟡-2）+ group_commit 每次 append_undo 持久化 → 高频小事务场景 IO 压力大。CAMAL 调优（memtable/batch）针对的是 bitcask journal，未覆盖 txn_journal。

5. **边界安全到位**：WAL reader（reader.rs 全文）、checkpoint decode（checkpoint.rs）、record_len/table_len 封顶（group_commit_io.rs）均做了 `ensure_remaining` / 上界检查 / 返回 Result 而非 panic。这是本模块的稳健面。

---

## 优先级矩阵

| ID | 严重度 | 触发条件 | 修复成本 | 优先级 |
|----|--------|---------|---------|--------|
| 🔴-1 txn_journal 无 fsync | 🔴 | 断电（30s 窗口） | 低（加 sync_all + dir fsync） | **P0** — 闭合 ACID Atomicity 持久化承诺 |
| 🟠-1 GroupCommitWal lsn 不重播种 | 🟠 | 未 checkpoint 重启 | 中（扫描 WAL 取 max lsn） | P1 |
| 🟠-2 recover_pending_txns 失败静默 Ok | 🟠 | undo 条目损坏 / IO 错 | 低（failed_count>0 返回 Err） | P1 |
| 🟡-1 ARIES undo 线性 find | 🟡 | 大日志崩溃恢复 | 低（建 HashMap 索引） | P2 |
| 🟡-2 txn_journal 全量重写 | 🟡 | 长事务 | 中（改 append-only 格式） | P2 |
| 🟡-3 async IO write 失败吞没 | 🟡 | AsyncFlush 模式 | 低（文档/通知前台） | P3 |
| ⚪-1 next_txn_id 不恢复 | ⚪ | 重启 | 低 | P3 |
| ⚪-2 WAL 布局常量未共享 | ⚪ | 改布局时 | 低（重构） | P3 |

---

## 反证尝试记录（强制 — 铁律7）

| 发现 | 反证尝试数 | 反证成功？ | 发现有效性 |
|------|-----------|-----------|-----------|
| 🔴-1 txn_journal 无 fsync | 5 | 全部失败 | **有效**（升级 memory A1 → 🔴，持久化承诺失效） |
| 🟠-1 lsn 不重播种 | 4 | 全部失败 | **有效**（降级条件：保证打开前 checkpoint） |
| 🟠-2 undo 失败静默 Ok | 3 | 全部失败 | **有效** |

无空白反证表 → 无发现被作废。

---

## 验证门（审计完成度）

- [x] 逐文件读取：wal/ 全 9 文件、bitcask_backend/（open/txn_journal/crash_recovery/backend_impl）、bitcask/journal/core.rs 节选、pax_wal/manager.rs 全、engine/mod.rs 恢复段
- [x] 铁律2 全链分析：每条 🔴/🟠 验证"持久化点 → 物理落盘 → 重启恢复 → 危害"
- [x] 反证强制：3 条 🔴/🟠 各附 ≥3 反证尝试，全部失败，发现有效
- [x] grep 核验：txn_journal 全文无 fsync（命令返回 NONE）；storage 全局无目录 fsync；无 lsn 重播种代码
- [x] 跨模块关联：🔴-1 ↔ 04-distributed 🟠-1（2PC CommitLog 同类 fsync 盲区）；🔴-1 ↔ memory A1（code-quality-audit-20260803 标记的 no-fsync-undo-log，本审计确认并升级）
- [x] 保留勿动清单：20 项已加固设计明确列出，防止后续审计误判

---

**结论**：storage 持久化核心**1 🔴（txn_journal 无 fsync，P0 一行级修复但影响 ACID）+ 2 🟠（lsn 不重播种 / undo 失败静默）+ 3 🟡 + 3 ⚪**。WAL 子系统（group_commit + ARIES + reader + checkpoint）是本模块最稳健部分——fsync 严格、CRC 全校验、边界安全、背压到位。bitcask journal 同样达标。**唯一持久化盲区是 txn_journal（🔴-1）**，与 04-distributed 的 2PC CommitLog 形成模式性遗漏，建议统一"持久化点必 fsync"检查。本次未覆盖列存/vector/graph 等功能子系统（非崩溃恢复路径），留待后续专项。

## 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🔴-1 | must-fix | ✅ FIXED | `txn_journal.rs:284` → `append_frame` + `sync_all` |
| 🟠-1 | should-fix | ✅ FIXED | `group_commit.rs:40-46` → `seed_lsn_from_existing_wal()` |
| 🟠-2 | should-fix | ✅ FIXED | `crash_recovery.rs:183-188` → `failed_count > 0` 返回 Err |
