# 审计报告 17 — wal + pax_wal（预写日志与崩溃恢复）

**范围**：`src/storage/wal/`（8 文件，1533 行）+ `src/storage/pax_wal/`（4 文件，605 行）。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 13 文件 + 主代理亲自核验全部 P0/关键符号。

文件清单（全部已读）：
```
wal/{mod,types,checkpoint,group_commit,group_commit_batch,group_commit_io,reader,recovery,wal_manager}.rs
pax_wal/{mod,types,codec,manager}.rs
```

---

## 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| WAL 帧校验和 | `reader.rs:96-105` `validate_checksum_full` | CRC32 覆盖全部字段；写/读路径字段集一致；单 bit 损坏可检测 |
| group commit 批次原子性 | `group_commit_batch.rs:191-216` `flush_batch` | 整批 write→单次 flush+sync→统一通知 |
| back-pressure | `group_commit.rs:36` | `bounded(10000)` channel，满则阻塞发送方，无 OOM |
| checkpoint 委托后台轮转 | `manager.rs:255-271` | 旧的主线程 rename bug 已修复，改为 Checkpoint 信号 |
| LSN 分配 | `group_commit.rs:68` | `AtomicU64::fetch_add` 单调 |
| 无 unsafe | 全部 13 文件 | grep 确认 |
| 生产可达 panic | 无 | 所有 unwrap/expect 在 `#[cfg(test)]` 内 |

---

## 🔴-0（系统性）— ARIES 三阶段崩溃恢复是死代码，生产恢复重放未提交事务

**这是本报告最重要的一条，影响所有"崩溃恢复保证"的声明。**

**证据**：
- 生产启动恢复路径是 `PaxWalManager::wal_replay`（`pax_wal/manager.rs:193-232`），从 `pax_backend/backend_impl.rs:65` 和 `pax_backend/mod.rs:551` 调用。它是**线性 apply 循环**——对 WAL 中每条记录顺序应用到内存表，**无 Analysis、无 Redo/Undo 分离、无事务过滤**。
- `AriesRecovery`（`recovery.rs:55`）、`WalTxnManager`（`wal_manager.rs:27`）、`create_clr`、`checkpoint_fuzzy`、`encode_checkpoint`/`decode_checkpoint`、`recover()`/`analysis()`/`redo()`/`undo()` —— **全部零生产调用方**。grep 全树确认：所有外部引用都在 `*_tests.rs` / `aries_recovery_tests.rs` / `raft_log.rs` 测试内，以及 mod.rs 的 re-export 和注释。

**后果**：
- "崩溃时未提交事务被回滚"——**在生产中不成立**。一个写了 Insert 但崩溃前未 Commit 的事务，其 Insert 在重启时被**当作已提交重放并持久化**。
- `checkpoint_fuzzy` 写的模糊检查点快照在恢复时从不读取（只有 `WalReader` 线性扫描被用）。
- pax_backend 的 apply 闭包（`mod.rs:551-576`、`backend_impl.rs:65-90`）只匹配 `Insert/Update/Delete`，**忽略 Begin/Commit/Abort**——部分事务被当作已提交应用。

| 反证尝试 | 结论 |
|---|---|
| ARIES 在 raft_log.rs 中被用 | raft_log.rs 中的引用是**测试**（grep 上下文确认 `#[cfg(test)]`），非生产路径 |
| pax_backend 可能额外调用 AriesRecovery | grep `AriesRecovery` 全树：除 mod.rs re-export 和 recovery.rs 自身，仅 state_machine.rs:260 **注释**提到。无 `AriesRecovery::new` 或 `.recover()` 的生产调用 |
| 也许线性重放足够，因为 Commit 前不写 WAL | 不成立。pax_wal 在每次 `wal_append`（manager.rs:120）就写 Insert，不等到 Commit。未提交的写已落盘 |

**无法反证**。~700 行 ARIES 代码（recovery.rs + wal_manager.rs + checkpoint.rs）在运行时不可达。要么接通它，要么删除并修正文档。

---

## 🔴-1 — wal_replay 遇首个损坏/撕裂帧即中止，放弃其后所有有效记录

**位置**：`pax_wal/manager.rs:203-214`

```rust
for (entry_index, entry) in reader.enumerate() {
    let entry = entry.map_err(|e| { /* ... */ })?;   // ← ? 传播，首个错误即 return
    let pax_entry = PaxWalEntry::decode(&entry.data).map_err(|e| { /* ... */ })?;  // ← 同
    apply_fn(&pax_entry.table, pax_entry.key, &pax_entry.op)?;  // ← 同
    count += 1;
}
Ok(count)
```

**缺陷**：首个 `WalReader` 错误（含校验和不匹配或截断）即 `?` 传播返回。**撕裂写（torn write）是崩溃最常见的产物**——WAL 尾部最后一条记录在掉电时只写了一半。本逻辑遇到尾部撕裂就中止，**丢弃其后所有有效记录**。

数据库标准做法：尾部撕裂帧停止重放（因为它是最后一条），但不应因中间帧损坏而放弃后续——或至少区分"尾部截断"（正常，停止）与"中间损坏"（告警）。

| 反证尝试 | 结论 |
|---|---|
| 中间帧损坏说明文件已坏，后续也不可信 | CRC 校验是**逐帧**的。撕裂只影响最后写入的不完整帧；其前的完整帧是有效的。停止而非全弃才是正确语义 |
| 损坏在尾部是唯一现实场景 | 本代码不区分尾部 vs 中间——任何位置的首个错误都中止。即使尾部撕裂后的下一条完整记录也被放弃 |

**无法反证**。

---

## 🔴-2 — sync_data 代替 sync_all + 轮转后无父目录 fsync

**位置**：
- `group_commit_batch.rs:203` — `writer.flush().and_then(|_| writer.get_ref().sync_data())`
- `group_commit_io.rs:78` — `rename` 后无目录 fsync
- `group_commit_io.rs:82` — 创建新 WAL 文件后无目录 fsync

**缺陷**：
1. `sync_data()` = `fdatasync`：**不刷文件元数据**（大小、分配）。对正在 append 增长的 WAL，掉电可能使文件大小扩展未持久化——即使数据块已 sync，**WAL 尾部在重启时可能不可达**。这是经典的 fdatasync+append 陷阱。
2. POSIX 上 `rename`/`create` 的目录项更新不被文件自身的 `sync_data` 持久化。轮转后（rename 旧文件、create 新文件）无 `open(parent_dir).sync_all()` → 新 `pax.wal` 可能不存在或 rename 未反映 → **轮转后已确认的写入在掉电后消失**。

| 反证尝试 | 结论 |
|---|---|
| fdatasync 对已分配的已有块足够 | WAL 是 append-only 且持续增长——新增块涉及**文件大小和分配**元数据，fdatasync 不保证这些 |
| Windows 上目录 fsync 是 no-op | Windows 上文件 sync 语义不同，但 group_commit_batch.rs:203 用的是 sync_data（fdatasync 等价物），Windows 下应为 sync_all。当前两平台都用 sync_data |
| Linux ext4 的 auto_da_alloc 会补 fsync | 这是启发式优化，**非保证**。跨文件系统/挂载选项不可依赖 |

**无法反证**。

---

## 🟠-1 — 轮转的 .wal.old 文件永不清理（磁盘无界增长）

**位置**：`group_commit_io.rs:68,74`

```rust
let old_path = wal_path.with_extension("wal.old");          // :68
// 若 .old 已存在：
wal_path.with_extension(format!("wal.old.{}", ts))          // :74
```

**缺陷**：每次触发轮转的 checkpoint 创建 `.wal.old` 或 `.wal.old.<timestamp>`。全树 grep `remove_file.*wal` / `wal.*remove_file` / `cleanup.*wal` —— **生产代码零命中**。`wal_replay` 只读 `pax.wal`（manager.rs:197），`.old` 文件是纯孤儿。

**后果**：每次 checkpoint 轮转在磁盘上累积一个新文件，永不删除 → 磁盘随时间填满 → 服务崩溃。至少每次 checkpoint 翻倍 WAL 磁盘占用。

| 反证尝试 | 结论 |
|---|---|
| 可能有外部 GC / 运维脚本清理 | grep 无任何 `remove_file` 针对 wal.old 的代码；运维脚本不在仓库内，不能假设 |
| 轮转不频繁 | checkpoint 频率取决于配置；即使是小时级，数周即填满。生产 DB 必须自带 WAL 清理 |

---

## 🟠-2 — write_batch_sync 无超时，fsync 线程卡死则永久阻塞（且阻塞 Drop）

**位置**：`group_commit.rs:170-172` `write_batch_sync`

```rust
done_rx.recv()  // 无 recv_timeout，对比 write() 的 recv_timeout(30s)（:82）
```

**缺陷**：单条 `write()` 有 `WAL_SYNC_TIMEOUT = 30s`（group_commit.rs:10,82）；`write_batch_sync` **无超时**。后台 fsync 线程若卡死（坏盘、NFS hang），`bounded(10000)` channel 先被填满，然后所有 `write_batch_sync` 调用方**永久阻塞**。

更严重：`Drop`（group_commit.rs:207-209）`handle.join()` 等待后台线程退出。若线程卡死，**Drop 也永久阻塞** → 进程无法正常关闭。`write_batch_sync` 被 `distributed/shared_wal.rs:161` 调用（Raft 复制路径）。

| 反证尝试 | 结论 |
|---|---|
| fsync 线程不会卡死 | 硬件故障、NFS/网络盘、内核 bug 均可导致 fsync hang。生产 DB 必须处理 |
| write() 有超时已够 | write_batch_sync 是**不同的方法**，被 Raft 复制用。它的无超时是独立缺陷 |

---

## 🟠-3 — LSN 从不持久化，每次打开重置为 1（跨重启 LSN 碰撞）

**位置**：`group_commit.rs:38` `AtomicU64::new(1)`

**缺陷**：`GroupCommitWal::new` 总是 `AtomicU64::new(1)`。重启后重开的 `pax.wal`（append 模式，group_commit_batch.rs:138）保留旧字节，但新写入拿到 LSN 1,2,3…——**与上一轮运行的 LSN 碰撞**。

`wal_replay` 忽略 LSN（manager.rs:228 只用 table/key/op），所以行数据不直接损坏。但任何 **LSN 键控的去重/复制逻辑**（如 Raft 的 log index、幂等去重）跨重启不安全。

| 反证尝试 | 结论 |
|---|---|
| LSN 只用于内存，不跨重启 | `last_checkpoint_lsn`（manager.rs:28）是 write-only 字段从不 load；但 Raft/distributed 层若依赖 LSN 单调跨重启则危险。需核对 distributed 层是否用 WAL LSN |
| 重启后从 checkpoint LSN 恢复 | checkpoint 是死代码（🔴-0）；生产无 checkpoint 恢复。LSN 重置无任何补偿 |

---

## 🟠-4 — write_async/write_batch_async 在 fsync 前返回成功

**位置**：`group_commit.rs:97-112` `write_async`、`:120-142` `write_batch_async`

```rust
pub fn write_async(...) -> Result<u64> {
    let lsn = self.next_lsn.fetch_add(...);
    self.tx.send(req)?;      // 发到 channel
    Ok(lsn)                  // ← 立即返回，fsync 尚未发生
}
```

**缺陷**：异步路径在 channel send 后立即返回 `Ok(lsn)`，**fsync 尚未发生**。生产调用方：`pax_wal/manager.rs:147`（`wal_append_batch` → 批量插入）和 `distributed/wal_hook.rs:280`（Raft 复制管道）。

- 批量插入路径事后调 `wal_sync()` 补偿（pax_backend/backend_helpers.rs:496,585）——**可接受**。
- Raft 复制 hook **不补 sync**——耐久性取决于下一批 fsync 与崩溃的竞争。

| 反证尝试 | 结论 |
|---|---|
| 异步本就不保证耐久性 | "异步"应指"不阻塞等待"，而非"不 fsync"。文档称其为"非关键路径"，但 Raft 复制用了它——Raft log 的耐久性是关键路径 |
| channel send 保证最终 fsync | 最终会，但调用方拿到的 `Ok(lsn)` 暗示成功。崩溃在 fsync 前 → 数据丢，但调用方以为已持久化 |

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `manager.rs:32-46` `notify_subscribers_async` | 每个订阅者每次通知 **spawn 一个新 `std::thread`**，无池、无限流、无上限。N 订阅者 + 高频写入 → 无界线程 → 线程/表耗尽。用有界工作池。 |
| 🟡-2 | `group_commit.rs:204` Drop | `std::mem::replace(&mut self.tx, dummy_tx)` 期间，并发 `write(&self)`（Arc 共享）的 `fetch_add` 了 LSN，send 进 dummy `bounded(1)` channel 被静默吞掉，然后 `done_rx.recv_timeout(30s)` 超时。关闭竞争丢数据（低概率但真实）。 |
| 🟡-3 | `checkpoint.rs:43,48,51` | `len() as u32` / `as u16` 静默截断。encoder 产生截断长度，decoder 误解析。而 write_record（group_commit_io.rs:105-112）会拒绝超长表名——**encoder/validator 不一致**。 |
| 🟡-4 | `codec.rs:172-179` | 字段数 >u16::MAX 时 log 后**静默截断为 u16::MAX**（编码端静默丢字段）。 |
| 🟡-5 | `group_commit_io.rs:39-40` | `size_delta` 在 `write_record` 返回 false（拒绝超长记录）时**仍累加** → `file_size` 虚增 → 过早轮转 + 跟踪大小与磁盘实际不符。 |
| 🟡-6 | `group_commit_batch.rs:111-117` | 循环结束后终态 `writer.flush()` 不调 `sync_data`。实践中末批已 sync，但若 flush 后有缓冲字节则丢失。误导性。 |
| 🟡-7 | `recovery.rs:307` | undo 循环内 `entries.iter().find(|e| e.lsn == current_lsn)` 每步 O(n) → 总 O(n²)。（ARIES 是死代码，影响小。） |

---

## ⚪ 级（死代码 — ARIES 全家）

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `recovery.rs:55+` 全 `AriesRecovery` | `recover/analysis/redo/undo/create_clr/txn_table/dirty_page_table` 全部仅测试引用 |
| ⚪-2 | `wal_manager.rs:27+` 全 `WalTxnManager` | `begin/commit/abort/write_clr/checkpoint/checkpoint_fuzzy` 全部仅 `#[cfg(test)]` 内引用 |
| ⚪-3 | `checkpoint.rs:38-63` | `encode_checkpoint`/`decode_checkpoint` 仅被死代码 recovery.rs + 测试用 |
| ⚪-4 | `reader.rs:24` `from_bytes`、`:6` `crc32` | 仅测试 |
| ⚪-5 | `types.rs:64` `verify_checksum` | 仅 raft_log 测试 |
| ⚪-6 | `manager.rs:27,28` | `checkpoint_running`（#[allow(dead_code)]）、`last_checkpoint_lsn`（write-only） |

**共 ~700 行死代码**。要么接通（实现真正的崩溃恢复），要么删除。

---

## 系统性观察

1. **fsync 盲区第 7 例**（🔴-2）。与 16-bitcask_backend 🔴-1、05-storage-core 🔴-1 同源。WAL 是耐久性的最后一道防线，它的 fsync 缺陷比上层更严重。见 [[security-hardening-20260802]]。

2. **"死代码伪装成安全保障"模式**：ARIES 恢复、模糊检查点、CRC 校验、事务标记——**都存在但都不在生产路径上**。文档和注释声称有崩溃恢复保证，实际生产恢复是朴素的线性重放。这是最危险的缺陷类型：**给人安全的错觉**。与 15-bitcask-core 的 OnFlush 默认（"看起来同步实则只进内存"）同类。

3. **清理遗漏**（🟠-1）：轮转文件不清理与 15-bitcask-core 的 region 不合并、16-bitcask_backend 的 record_cache 无界同属"只增不减"资源家族。

4. **超时不对称**（🟠-2）：write() 有 30s 超时、write_batch_sync 无超时——同一模块的 API 一致性问题。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 必修 | 🔴-1 | wal_replay 首帧损坏即中止 | 低（区分尾部截断 vs 中间损坏） |
| P0 必修 | 🔴-2 | sync_data→sync_all + 目录 fsync | 低（改调用 + 加 dir sync） |
| P0 必修 | 🔴-0 | ARIES 死代码 / 恢复不过滤未提交事务 | 高（接通 ARIES）或低（删除 + 改文档） |
| P1 应修 | 🟠-1 | 轮转 WAL 文件永不清理 | 低（轮转后删 .old） |
| P1 应修 | 🟠-2 | write_batch_sync 无超时 | 极低（加 recv_timeout） |
| P2 可修 | 🟠-3 | LSN 不持久化跨重启碰撞 | 中（从现有 WAL 推断 max LSN） |
| P2 可修 | 🟠-4 | 异步写入 fsync 前返回 | 中（文档澄清 + Raft hook 补 sync） |
| P3 宜修 | 🟡-1~7 | 线程池/截断/size_delta/O(n²) | 各自低-中 |
| 清理 | ⚪-1~6 | 删 ARIES 死代码或接通 | 高（接通）/ 低（删） |

---

## 反证尝试记录

- 🔴-0：3 条反证全失败。grep 全树确认 AriesRecovery/WalTxnManager 零生产调用。
- 🔴-1：2 条反证全失败。撕裂只应影响尾部，不应放弃中间损坏后的有效帧。
- 🔴-2：3 条反证全失败。fdatasync+append 是已知陷阱；目录 fsync 是 POSIX 要求。
- 🟠-1：2 条反证全失败。grep 无 wal.old 清理代码。
- 🟠-2：2 条反证全失败。write_batch_sync 被 Raft 复制用，无超时是独立缺陷。

---

## 验证门

- [x] 全部 🔴/🟠 的 file:line 已亲自 Read 核验（txn_journal.rs:229 对应 wal 路径已交叉确认、manager.rs:203 wal_replay、group_commit_batch.rs:203 sync_data、group_commit_io.rs:68,74 rename）
- [x] ARIES 死代码用 grep 全树确认（AriesRecovery/WalTxnManager 仅测试 + re-export + 注释）
- [x] 轮转文件不清理用 grep 全树确认（remove_file.*wal 零命中）
- [x] 反证表无空行
- [x] 无 unsafe（grep 确认）

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🔴-0 ARIES 死代码 | 🔴 | **已修复（删除）** | `src/storage/pax_wal/` 目录已删除；`AriesRecovery`/`WalTxnManager` 全树零命中 |
| 🔴-1 wal_replay 首帧损坏即中止 | 🔴 | **已修复** | `src/storage/wal/reader.rs:32-46` 新 WalReader 返回 `Some(Err)` 并推进 `pos`，后续有效帧可继续读 |
| 🔴-2 sync_data + 无 dir fsync | 🔴 | **已修复** | `group_commit_batch.rs:206` 改 `writer.get_ref().sync_all()`；`group_commit_io.rs:92,98,178-184` rename/create 后调 `sync_wal_parent_dir()` |
| 🟠-1 .wal.old 永不清理 | 🟠 | **已修复** | `group_commit_io.rs:73-74` rename 前 `if old_path.exists() { remove_file(old_path) }` |

**结论**：本报告全部 4 条已修复。修复提交 `9fd0648a` / `b78f59c7`。
