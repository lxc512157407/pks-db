# 事务模块 测试场景清单

> 基于 `docs/feature-inventory/transaction.md` 功能点盘点，本清单列出当前测试覆盖的场景、分支、错误路径、边界条件。
> 关联铁律：铁律 23（功能保全）、铁律 17（测试编写规范）、铁律 24（全量编译验证）。
> 主测试位置：`tests/transaction.rs`、`tests/plan0_transaction_equiv_tests.rs`、`tests/wal_tests.rs`、`crates/pks-storage/src/saga/tests.rs`、`crates/pks-storage/src/wal/tests.rs`、`tests/round8_p2_security_tests.rs`。
> 盘点范围：S0.10 指定的 saga.rs / txn.rs / wal.rs 三个原始文件及其当前实现。

## 当前覆盖率
- 总功能点数（原始）: 40
- 保留（含重构）: 40（100%）
- 直接精确测试: 27（67.5%）
- 含间接覆盖: 35（87.5%）
- 未测: 5（12.5%）
- 当前独有新增: 6（Saga 崩溃恢复日志 4 + WAL eMMC 优化 2）
- 覆盖率门禁: ≥99%（Plan 0 / 功能保全 / 核心模块）—— **当前不达标（87.5% < 90% 基线，更未达 99%）**

## 六类场景覆盖矩阵

### 1. 正常路径

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| begin → commit 提交事务 | TXN-01, TXN-02 | ✅ 已测 | tests/transaction.rs: begin_commit |
| begin → rollback 回滚事务 | TXN-01, TXN-03 | ✅ 已测 | tests/transaction.rs: rollback |
| A→B 转账（事务内多步） | TXN-01~03 | ✅ 已测 | a_to_b_transfer |
| Saga 全部成功（success） | SAGA-04 | ✅ 已测 | saga/tests.rs: success |
| Saga 失败 + 补偿 | SAGA-05 | ✅ 已测 | saga/tests.rs: failure_result |
| WAL 同步写入（阻塞等 fsync） | WAL-08 | ✅ 已测 | wal/tests.rs: write_read |
| WAL 异步写入（不等 fsync） | WAL-09 | ✅ 已测 | wal/tests.rs: write_async |
| WAL group commit 攒批 | WAL-11 | ✅ 已测 | wal/tests.rs: group_commit_batching |
| WAL current_lsn 递增 | WAL-10 | ✅ 已测 | wal_tests.rs: LSN 递增 |
| WAL 多操作类型（Insert/Update/Delete/Commit/Checkpoint） | WAL-02 | ✅ 已测 | wal_tests.rs: 多操作类型 |
| rollback 遍历快照恢复旧值 | TXN-08 | ✅ 已测 | tests/transaction.rs: rollback_delete |
| CRC32 校验计算 | WAL-14 | ✅ 已测 | wal/tests.rs: crc32 |

### 2. 边界值

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| Saga 单步骤事务 | SAGA-01~04 | ✅ 已测 | saga/tests.rs |
| WAL 空文件读取 | WAL-15~18 | ⚠️ 间接测 | 边界间接 |
| WAL 单条记录 | WAL-08 | ✅ 已测 | write_read |
| WalConfig 默认/高吞吐/eMMC 三档 | WAL-05,06,N1 | ✅ 已测 | wal_tests.rs: config/embedded_emmc |
| 空事务（begin 后立即 commit） | TXN-01,02 | ✅ 间接测 | begin_commit 间接 |
| txn_id=0 极小值 | — | ❌ 未测 | 无 ID 边界测试 |
| 快照为空时 rollback | TXN-08 | ⚠️ 间接测 | 间接覆盖 |
| WAL max_file_size 极小触发轮转 | WAL-19 | ❌ 未测（间接） | 无直接轮转断言 |

### 3. 异常路径

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| begin 重复 txn_id → TransactionError | TXN-04 | ✅ 已测 | duplicate_begin |
| commit 事务不存在 → TransactionError | TXN-05 | ✅ 已测 | commit_nonexistent |
| rollback 事务不存在 → TransactionError | TXN-05 | ✅ 已测 | rollback_nonexistent |
| commit/rollback 状态无效（非 Active） | TXN-06 | ❌ 未测 | 无 status != Active 分支测试（P0） |
| 事务锁 poisoned → DatabaseError | TXN-07 | ❌ 未测 | poisoned lock 难以构造（P2） |
| WAL channel closed → BrokenPipe | WAL-20 | ❌ 未测 | 无坏通道测试（P1） |
| WAL record truncated → UnexpectedEof | WAL-21 | ✅ 已测 | corruption_detection |
| invalid op type → InvalidData | WAL-22 | ❌ 未测 | 无坏 op 字节测试（P1） |
| WAL checksum mismatch → InvalidData | WAL-23 | ✅ 已测 | corruption_detection |
| WAL write/fsync failed 错误传播 | WAL-24 | ❌ 未测 | 无 fsync 注入失败测试（P1） |
| WAL Drop 关闭时刷新剩余请求 | WAL-13 | ✅ 已测 | WAL5 修复验证 |

### 4. 状态迁移/持久化

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| commit 后 flush 落盘 + Committed | TXN-02, TXN-09 | ✅ 间接测 | begin_commit 间接 |
| rollback 后 RolledBack | TXN-10 | ⚠️ 间接测 | PaxBackend 间接 |
| commit 后清理 snapshot 释放内存（H97） | TXN-02 | ✅ 已测 | H97 增强验证 |
| rollback 清理受影响表 ZoneMap（A63/A76） | TXN-03 | ✅ 已测 | A63/A76 增强 |
| rollback insert 前缀快照删除行 | TXN-03, TXN-08 | ✅ 已测 | rollback_delete |
| Saga 日志写入 + 完成标记 | SAGA-N2, SAGA-N3 | ✅ 已测 | round8_p2_security_tests |
| Saga 恢复未完成事务 | SAGA-N4 | ✅ 已测 | round8_p2_security_tests |
| WAL 文件轮转（rename .wal.old） | WAL-19 | ⚠️ 间接测 | 增强但无直接断言 |
| WAL eMMC flush_bytes_threshold 对齐 | WAL-N1 | ✅ 已测 | embedded_emmc |
| 崩溃后 WAL replay 全流程 | WAL-15~18 | ✅ 已测 | wal_tests.rs: 全流程 |
| commit 中途崩溃（部分写入） | — | ❌ 未测 | 无部分提交恢复测试 |

### 5. 并发/隔离

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| WAL 并发写入（group commit 序列化） | WAL-11 | ✅ 已测 | wal_tests.rs: 并发写入 |
| 多事务并发 begin 隔离 | TXN-01 | ✅ 间接测 | a_to_b_transfer 间接 |
| 两个事务写同一 key（写写冲突） | TXN-01~03 | ❌ 未测 | 无写写冲突隔离测试 |
| 并发 commit/rollback 竞争 | TXN-02, TXN-03 | ❌ 未测 | 无并发提交竞争测试 |
| 多表事务锁死锁 | TXN-07 | ❌ 未测 | 无死锁检测测试 |
| Saga 补偿步骤并发执行 | SAGA-05 | ❌ 未测 | 无并发补偿测试 |

### 6. 回归/golden

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| 事务行为等价性（Plan 0） | TXN-01~08 | ✅ 已测 | plan0_transaction_equiv_tests |
| Saga success/failure 行为固化 | SAGA-04, SAGA-05 | ✅ 已测 | saga/tests.rs |
| WAL 写读往返等价 | WAL-08, WAL-18 | ✅ 已测 | write_read |
| WAL 损坏检测回归 | WAL-21, WAL-23 | ✅ 已测 | corruption_detection |
| Saga failure_with_compensation 行为变更 | SAGA-05 | ✅ 已测 | total_steps==3 断言 |
| parse_snapshot_key 内联等价（TXN-11） | TXN-11 | ⚠️ 间接测 | 内联功能等价替代 |
| Drop 在途请求不丢失（WAL5） | WAL-13 | ✅ 已测 | WAL5 修复验证 |
| TransactionStatus 三态枚举回归 | TYPE-01 | ✅ 间接测 | 状态迁移间接 |

## 审核者补充场景（待补测）

> 以下场景由审核者基于数据库/存储/事务/崩溃恢复/并发行业经验补充，执行者必须返补测试。重点针对事务隔离性、崩溃恢复正确性、WAL 边界与错误路径盲区。

1. **commit/rollback 状态无效错误路径（P0）**: 对已 `Committed` 的事务再次 commit/rollback，对已 `RolledBack` 的事务再次操作，必须返回 `TransactionError`（非 panic）。当前 TXN-06 完全未测。关联功能点: TXN-06、TXN-05、TYPE-01。
2. **两个事务写同一 key 隔离性（写写冲突）**: T1 写 key=A，T2 并发写同一 key=B，验证 commit 顺序决定的最终值、未提交事务的中间值对其他事务不可见（脏读防护）。关联功能点: TXN-01、TXN-02、TXN-08。
3. **commit 中途崩溃恢复（部分持久化）**: 事务 commit 调用 `db().flush()` 成功但状态未置 Committed 前崩溃，重启后该事务应能通过 WAL replay 正确恢复为已提交，或回滚为未提交——必须断言其中一种确定性语义，而非静默处于中间态。关联功能点: TXN-02、TXN-09、WAL-08。
4. **WAL replay 后数据与内存一致**: 写入 N 条 WAL 记录后 reopen，逐条 `WalReader` 迭代验证 lsn/op_type/table/key/data/checksum 与写入时逐字段一致（含 Update/Delete/Commit/Checkpoint 全类型）。关联功能点: WAL-01、WAL-02、WAL-18。
5. **WAL 文件轮转端到端（WAL-19 P1）**: 设 `max_file_size` 极小（如 256 字节）触发轮转，断言 `.wal.old` 生成、旧文件内容可被读取、轮转后新文件 LSN 连续不重置；`.wal.old` 已存在时时间戳后缀不覆盖旧文件。关联功能点: WAL-19、WAL-12。
6. **WAL channel closed 路径（WAL-20 P1）**: Drop 后再调用 `write()` 应返回 `io::Error(BrokenPipe)`；构造发送端关闭后接收端阻塞 recv 的退出行为。关联功能点: WAL-20、WAL-13。
7. **invalid op type 路径（WAL-22 P1）**: 构造 op_type=0 或 op_type=6（非法值）的字节流，`WalReader` 迭代应返回 `io::Error(InvalidData)` 而非 panic 或静默跳过。关联功能点: WAL-02、WAL-22。
8. **WAL fsync 失败错误传播（WAL-24 P1）**: 注入 fsync 失败（写只读路径/磁盘满模拟），验证 `write()` 返回错误而非无限重试，且 notify_waiters 通知所有等待者错误。关联功能点: WAL-24、WAL-12。
9. **checksum 碰撞与篡改检测**: 构造 data 字段被篡改但 length 未变的记录，验证 `validate_checksum` 检测到不匹配返回错误；验证正常记录 checksum 正确通过（防止误报）。关联功能点: WAL-14、WAL-23。
10. **WAL 截断记录多级错误（WAL-21）**: 分别构造 length truncated（record_len 不完整）、record truncated（声明的 length 超过剩余数据）、字段 truncated（单字段读取越界）三种损坏，验证错误消息区分且 pos 推进至 end 不死循环。关联功能点: WAL-21、WAL-18。
11. **Saga 补偿失败传染（补偿步骤自身失败）**: Saga 执行到第 3 步失败，补偿前 2 步时补偿步骤 1 也失败，验证 `SagaResult` 的 `compensated` 状态、`error` 字段记录补偿失败、`step_results` 完整反映补偿结果（含 SAGA-05 行为变更）。关联功能点: SAGA-05、SAGA-N2~N4。
12. **Saga 崩溃恢复端到端**: 写入部分 Saga 日志后不写完成标记（模拟崩溃），`recover_incomplete()` 应返回未完成 saga 列表；写完成标记后该 saga 不在未完成列表中。关联功能点: SAGA-N2、SAGA-N3、SAGA-N4。
13. **快照键格式演进兼容性（TXN-11）**: 原始 `parse_snapshot_key` 用 `\x00` 分隔，当前 Bitcask 用 `split('\x00')`、PAX 用含 `insert:` 前缀的 `split_once(':')`。验证含 `\x00` 或 `:` 的 key 不被错误拆分（key 本身含分隔符的转义/冲突）。关联功能点: TXN-08、TXN-11。
14. **并发 commit/rollback 死锁与活锁**: 多事务并发操作不同表的 commit/rollback，验证无死锁；同表多事务竞争验证锁公平性（无饥饿）。关联功能点: TXN-07、TXN-02、TXN-03。
15. **WalConfig flush_bytes_threshold 阈值触发**: eMMC 配置下攒批字节数达 `flush_bytes_threshold`（4KB/16KB）应提前触发 flush 而非等 `max_batch_size` 条数，验证字节阈值与条数阈值取先达者。关联功能点: WAL-N1、WAL-04、WAL-11。
16. **空事务与超大快照边界**: begin 后立即 commit（零修改）应成功且无副作用；单事务修改 10 万 key 产生超大快照，rollback 应在合理时间内完成且内存不爆。关联功能点: TXN-01、TXN-02、TXN-08。
