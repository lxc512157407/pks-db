# BATCH-132：RESP WATCH CAS 解锁（WATCH/UNWATCH 从显式拒绝到乐观 CAS）

> 2026-10-23。用户拍板解锁 Redis 定性不做清单（HANDOFF §三-5）。

## 实现

- **全局 key 版本表**（新模块 `src/watch.rs`）：`(db,key) → u64` 版本 +
  全局 flush 代数；`snapshot/bump/bump_flush`。
- **记账点**（`handlers::dispatch` 尾部）：命令成功（非 Error 回复）且
  `is_key_write_cmd` 时，按 `touched_keys` 递增版本——复用 BATCH-126 的
  key 提取表（覆盖 del/pop/TTL/位图/HLL/事务写面；`flushdb`/`flushall`
  递增全局代数）。
- **WATCH/UNWATCH**（`multi.rs`）：连接私有快照存 `MultiState.watched`；
  MULTI 内 WATCH 拒绝（Redis "WATCH inside MULTI is not allowed"）。
- **EXEC**：执行前 `watch_aborted` 比对（任一 key 版本或 flush 代数变化 ⇒
  放弃队列回 `NullArray`）；EXEC 成功/放弃/DISCARD 均清 watch 集。
- 旧契约清理：dispatch 原 `watch/unwatch => 显式报错` 移除；旧测试断言
  「WATCH not supported」（v1 边界）按 BATCH-108 先例随契约更新为
  「MULTI 内拒绝」。

## 验证

| 测试 | 覆盖 |
|---|---|
| `watch::tests::version_bumps_and_snapshot_observes` | 版本递增/flush 代数隔离 |
| `flush_epoch_invalidates_all` | FLUSH 全局失效 |
| `commands_ext_tests::a32_watch_cas_cross_connection_and_lifecycle` | 跨连接 CAS/自写失效/UNWATCH/DISCARD 生命周期 |
| `a32_watch_edges_and_flush_invalidation` | MULTI 内拒绝/无参错误/FLUSHDB 失效 |

## 边界（诚实登记）

- **check-then-act 窗口**：CAS 校验与 EXEC 执行之间其他连接仍可插入写（本实现
  多连接并发；Redis 单线程无此窗）。WATCH 保证「执行前最后一次观察」，不保证
  执行期原子隔离——README 边界登记。
- `MOVE key db` 只递增源库 key（目标库同名 key 的 WATCH 不失效）——窄边界。
- 版本表只增不清（每 key 8B），长跑进程内存 = O(历史写过的 key 数)。
