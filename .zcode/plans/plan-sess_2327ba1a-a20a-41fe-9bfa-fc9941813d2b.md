# 三大并发 Bug 修复计划(修订版 · 真修复 · 含崩溃恢复)

## 对评审质疑的核实结论(诚实告知)

评审者担忧的"崩溃后永久脏读"**最终状态属实**,但其描述的"Raft 重放 WAL"机制**在生产代码里没接上**(`recover_from_log_store` 仅测试调用)。真实成因更基础:**write-through + 内存 undo 的既有缺陷**——insert 返回即落盘 journal(`engine/insert.rs:84-118`),undo 存内存 `Transaction.snapshot`(`transaction.rs:21-29`),崩溃即丢,重启 `recover_runtime_state`(`engine/open.rs:40-93`)无差别重建所有 Insert。

**关键事实:仓库里有一套 [Full] 实现的 ARIES**(`src/storage/wal/recovery.rs`,analysis/redo/undo + CLR)和 `WalTxnManager`(`wal_manager.rs`,Begin/Insert/Commit/Abort + prev_lsn undo 链),**但都没接进写路径和生产恢复**。Phase 4 的本质是**接通这套闲置基础设施**,不是从零造。

**我的 2PL 方案在崩溃恢复维度与现状一字不差**(不恶化也不消除)。但鉴于"安全第一、不是搪塞",Phase 4 纳入,把 ACID 的 A/D 层拉齐到 I 层承诺,消除"运行期不脏读、崩溃后却暴露"的语义不对称。

---

## 验证结论(均经代码核实)

| Bug | 现状根因 |
|------|---------|
| PK 插入 TOCTOU | `insert.rs:79`check→`:101`write 无锁,存储纯覆盖语义;分布式 `update`/`update_atomic`(`remote_backend.rs:798-814`)绕过 Leader |
| 缓存中毒 | DSQP `Arc<CacheManager>` 每节点独立、零跨节点失效;读存储→put 间写可提交 |
| 脏读(运行期) | write-through,`commit_ts` 被丢弃,读路径零可见性过滤 |
| 崩溃后脏读 | write-through + 内存 undo;重启无差别重建未提交数据 |

**二级索引非 txn-aware**(向量/文本/GSI 在 executor 层写即生效)→ **2PL 是本架构的真修复**(锁统一覆盖存储+索引),MVCC 反要在索引层留漏洞(假修复)。故脏读到 **Read Committed**;Snapshot Isolation(不可重复读/幻读)列为后续。

---

## Phase 0:共享基础设施(多 bug 复用)

`src/executor/state.rs` DsqpExecutor 新增(沿用 `entity_graph`/`vector_stores` 的 DashMap+builder 范式):
- `table_locks: Arc<DashMap<String, Arc<parking_lot::RwLock<()>>>>`
- `table_generations: Arc<DashMap<String, Arc<AtomicU64>>>`
- builder `with_*` + `src/engine/mod.rs:83-88` 接线(确保衍生 executor 共享)。
`Transaction`(`transaction.rs`)加 `held_write_tables: Vec<String>`。

---

## Phase 1:PK 插入 TOCTOU 修复

1. `src/executor/insert.rs` `execute_insert`:PK 检查(:79)前取表写锁,持锁到 `insert_many_with_txn`(:101)。`execute_upsert_update`(:183)同纳入。
2. **堵分布式旁路**:`src/distributed/remote_backend.rs:798-814` `update`/`update_atomic` 改为与 `update_binary`(:785)一致——`is_target_leader` 判定,非 Leader 转发。
3. 测试(`tests/pk_toctou_test.rs`):并发插同 PK 恰好 1 成功,无 last-write-wins;分布式转发场景同验。

---

## Phase 2:缓存中毒修复(Raft 广播失效,彻底)

1. **统一失效点** `src/distributed/state_machine.rs:340` `apply_wal_entry`:`Insert/Update/Delete`(及 Bulk)apply 后对该 `entry.table` 调 `bump_generation` + `invalidate_table`。Leader(`replication.rs:619`)与 follower(`:872`)都走此路径 → 跨节点失效天然成立。给 `PksDbStateMachine` 注入 `Option<Arc<CacheManager>>` + generation map + instance_id(`None` 跳过,由 dispatch_post 兜底)。
2. **读路径 fencing** `dispatch.rs:124` Select:读前 `gen_before=read_generation`;`dispatch_post.rs:182` put 前 `if read_generation==gen_before {put}else{skip}`(版本已变=读窗口内有写,放弃缓存)。
3. **幂等兜底**:保留 `dispatch_post.rs:222` invalidate(覆盖 single-node)。
4. **修 fp 不一致**:`dispatch.rs:124` 用裸 `req.table`、`dispatch_post.rs:182` 用 `cache_table_key`,统一为 `cache_table_key`。
5. 测试(`tests/cache_poisoning_test.rs`):读→put 间注入 UPDATE → fp 未入缓存;无并发写时命中;分布式双节点 N1 写→N2 SELECT 前已失效。

---

## Phase 3:脏读修复(表级 2PL → Read Committed · 运行期隔离)

**锁语义**:写锁覆盖存储+二级索引更新;读锁覆盖存储+索引查询;读写互斥消除运行期脏读。

- **3a 写路径** `insert.rs`/`update.rs`/`delete.rs`:显式事务首次写某表取写锁记入 `held_write_tables`,持锁到 COMMIT/ROLLBACK;自动提交语句级取写锁。Phase 1 的 PK 锁即此写锁。
- **3b 读路径** `select.rs`/`dispatch.rs`:语句级取读锁。**自跳过**:当前事务已持该表写锁则不取读锁(防 RwLock 自死锁,write-through 天然 read-your-writes)。
- **3c commit/rollback 释放锁** `transaction.rs` `execute_commit`(:73)/`execute_rollback`(:121):遍历 `held_write_tables` 释放。rollback undo-log 回放保留。
- **3d 死锁防护**:多表写按表名字典序取锁;`try_write_for(5s)` 超时 abort 返回 `Deadlock`。
- **3e 分布式读路由 Leader** `remote_backend.rs` 读方法(:770/:824/:829 等):新增 `strict_isolation` 配置(默认 true),true 时强制读转发 Leader,由 Leader executor 取读锁与写锁互斥(防 follower 本地读脏读)。代价:读压 Leader。
- **3f 二级索引**:向量/文本/GSI 更新在写路径、查询在读路径,**已被表锁天然覆盖**,无需单独改造。
- 测试(`tests/dirty_read_isolation_test.rs`):运行期脏读不复现、rollback 不可见、read-your-writes、二级索引一致、死锁超时、分布式 follower 读转发。

---

## Phase 4:崩溃恢复修复(undo 持久化 + 接通 ARIES · 回应评审)

**定位**:修复既有 A/D 层缺陷(write-through + 内存 undo → 崩溃后永久脏读),接通现成 [Full] 实现的 `WalTxnManager` + `AriesRecovery`。这是评审者担忧的"重启回滚",修的是**现存缺陷**,非 Phase 3 引入。

### 4a. undo 持久化(接通 WalTxnManager)
- `src/storage/bitcask_backend/insert.rs`/`update.rs`/`delete.rs`:`*_with_txn_impl` 在 `txn_id.is_some()` 时,经 `WalTxnManager` 写 **Begin/Insert|Update|Delete/Commit|Abort** 条目 + 维护 prev_lsn undo 链(旧值入 `entry.data`),**替代**内存 `Transaction.snapshot`(内存 snapshot 退化为缓存/可选)。
- 自动提交路径(`txn_id=None`):仍可走 WalTxnManager(隐式 Begin+Commit),保证一致性;或保留 write-through 直写(因单语句原子,崩溃后无悬挂)。

### 4b. 生产恢复接 ARIES
- `src/storage/bitcask_backend/open.rs` `open_path`:启动时在 `PksEngine::open` 后、对外服务前,调用 `AriesRecovery::recover()`(`recovery.rs`)跑 analysis→redo→undo:
  - Analysis 重建 txn_table,识别 **Active 悬挂事务**(有 Begin/Insert 无 Commit/Abort)。
  - Redo 重放所有已落盘操作(幂等)。
  - **Undo 对悬挂事务逆序生成 CLR**(`WalOpType::CLR`),物理回滚未提交数据(insert 删除/update 恢复旧值/delete 恢复)。
- 恢复完成后清空内存锁表,再对外服务。

### 4c. 分布式事务边界
- `src/distributed/remote_backend.rs:597` `leader_dml`:多节点路径补齐事务语义——为显式事务的 DML 生成 Begin(事务首条)与 Commit/Abort(事务终结)条目(当前 txn_id 硬编码 0、无边界)。`insert_many_with_txn`(:692)已透传 txn_id,补 Begin/Commit 即可。
- follower `apply_wal_entry`(`state_machine.rs:340`)已处理 Begin/Commit/Abort 变体(:353-361),无需改。

### 4d. Checkpoint(长 WAL 的清理)
- `WalTxnManager` + `recovery.rs` 已支持 checkpoint(`checkpoint.rs` decode_checkpoint)。启用周期性 checkpoint 截断 WAL,避免无限增长。配置 checkpoint 间隔。

### 4e. 测试(`tests/crash_recovery_test.rs`)
- **拔电源测试**:T1 `BEGIN;INSERT`(经 WalTxnManager 落盘)未 COMMIT → 模拟崩溃(drop 进程/引擎)→ 重启跑 ARIES recover → T2 `SELECT` **读不到** T1 数据(被 undo 清除)。
- **commit 后崩溃**:T1 COMMIT 后崩溃 → 重启 → T1 数据**仍在**(redo 保留)。
- **混合**:多事务部分 commit 部分 abort → 重启后状态正确。
- **CLR 正确性**:undo 生成的 CLR 在二次崩溃后仍幂等。

---

## 隔离级别与代价(明确告知)

- **达成**:Read Committed(运行期无脏读)+ 崩溃 atomicity(重启无悬挂脏数据)。覆盖存储+二级索引+分布式。**真修复,非搪塞,扛得住拔电源**。
- **未达成**:Repeatable Read/Snapshot(不可重复读、幻读)——不同异常现象,列为后续。
- **代价**:
  1. 同表写串行化(per-table 写锁);跨表并发保留。
  2. 分布式 strict_isolation 读压 Leader。
  3. 长事务持写锁阻塞;缓解:5s 超时 abort。
  4. **Phase 4 性能**:undo 入 WAL 增加写放大(每条 DML 额外一条 undo 日志 + fsync)。checkpoint 截断缓解。

## 已知范围外(明确列出)
- `datafusion/copy_engine.rs:173`、`remote_backend.rs:659` 写转发:第一版不纳入表锁,文档化。
- 完整 MVCC / Snapshot Isolation:后续大版本(需重写二级索引层为 txn-aware)。

## 交付与顺序
Phase 0 → 1 → 2 → 3 → 4,每 Phase 独立可测可提交。Phase 3/4 改动最大,建议单独评审。整体一次完整交付,符合"安全第一、上线可后移"。
