# 事务隔离级别审计结论（plan41 V3 前置）

> 日期：2026-09-01  
> 范围：crates/pks-executor/src/write_buffer.rs + select.rs + concurrency_dirty_read_tests.rs  
> 结论：当前实现为 **Read Committed + Repeatable Read（已读行快照）**，**无幻读防护**。

## 1. 证据

| 行为 | 证据 | 含义 |
|------|------|------|
| 写缓冲在 executor 内存，不进存储 | `write_buffer.rs:6-7` | 其他事务读存储自然看不到未提交数据 → 防脏读 |
| SELECT 路径：pending → snapshot → storage | `select.rs:444-445` | 读己写（read-your-writes）+ 可重复读 + 读已提交 |
| snapshot 在**首次读时**建立，非 begin 时全局快照 | `write_buffer.rs:71-73` | 同一事务内首次读 key=1 后，key=2 若被其他事务插入则后续读可见（非 SI） |
| scanned 只冻结已读行集 | `write_buffer.rs:75-77` | 重复 scan 同一范围看到相同行集（repeatable read），不阻止新插入行（幻影） |
| 无 gap/predicate lock | `write_buffer.rs:67-68` 注释更正 | 幻读（phantom read）**允许发生** |

## 2. 隔离级别矩阵（ANSI SQL）

| Anomaly | 脏读 | 不可重复读 | 幻读 | 丢失更新 |
|---------|:----:|:----------:|:----:|:--------:|
| 当前实现 | **不会发生** | **不会发生**（已读行快照） | **允许发生** | 未验证（写锁/校验未知） |

## 3. 与标准隔离级别对照

- **Read Committed** ✅：读操作只看到已提交数据（写缓冲隔离）。
- **Repeatable Read** ✅（部分）：已读行在事务内不变（快照）。
- **Snapshot Isolation** ❌：无全局 begin_ts 快照，首次读后新插入行对本事务可见。
- **Serializable** ❌：无谓词锁/间隙锁，幻读允许。

## 4. 不变量（用于后续测试断言）

1. T1 未提交写 → T2 读不到（脏读隔离）。
2. T1 读 key=1 → T2 修改 key=1 并提交 → T1 再读 key=1 仍为旧值（已读行快照）。
3. T1 全表扫描得 N 行 → T2 插入新行并提交 → T1 再次全表扫描仍为 N 行（scanned 冻结）。
4. T1 读 key=1（不存在）→ T2 插入 key=1 并提交 → T1 再读 key=1 **可能**看到新行（幻读，因为 key=1 不在 T1 首次读快照中）。
5. 两事务并发更新同一 key：后提交者胜（last-write-wins），无 CAS/校验和 → 丢失更新可能。

## 5. 后续动作

- 将本文件作为 V3 isolation_matrix_tests.rs 的输入。
- 测试只断言"当前实现实际行为"，不强求达到 Serializable。
