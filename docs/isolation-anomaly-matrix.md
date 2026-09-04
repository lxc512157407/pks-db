# 事务隔离级别与异常矩阵（plan41 V3）

> 本文件记录 PKS-DB 当前 OCC 实现所保证的隔离级别，以及各异常在不同场景下的表现。

## 1. 当前隔离级别定级

**Read Committed + 部分 Repeatable Read**

- 读操作不阻塞写（RC 典型）
- 同一事务内对同一行的**重复读取**看到首次读取时的快照（partial RR）
- **不保证**：
  - 幻读（Phantom Read）：新插入行可能在事务内可见
  - 可重复读的跨行扩展：非 PK 范围扫描可能看到新插入的行
  - 写偏序（Write Skew）：两个事务可同时读取重叠数据集并各自更新不同行

## 2. 异常矩阵

| 异常 | 定义 | RC+partial RR 表现 | 测试覆盖 |
|------|------|-------------------|----------|
| Dirty Read | 读未提交数据 | ✅ 不会发生 | concurrency_dirty_read_tests |
| Non-Repeatable Read | 同事务内同一行被其他事务修改后两次读取不同 | ✅ 可能发生（RC 允许） | concurrency_dirty_read_tests |
| Phantom Read | 同事务内重复范围查询看到新增/删除的行 | ✅ 可能发生（partial RR 不保证范围快照） | concurrency_dirty_read_tests |
| Lost Update | 两事务 T1/T2 读同一行，T1 写回，T2 写回覆盖 T1 | ✅ 可能发生（无乐观锁/CAS） | concurrency_dirty_read_tests |
| Write Skew | 两事务读取重叠集合，各自更新不同行，约束被破坏 | ✅ 可能发生（RC 不检测写偏序） | 待补 |

## 3. 已覆盖场景（concurrency_dirty_read_tests.rs）

| 场景 | 验证内容 | 结果 |
|------|----------|------|
| test_dirty_read_blocked_until_commit | T1 未提交时 T2 读不到脏数据 | ✅ |
| test_concurrent_selects_during_write_no_partial_reads | 4 并发 SELECT 在 T1 写期间无部分读 | ✅ |
| test_repeatable_read_same_key_unchanged | 同一事务内同一 PK 重复读值不变 | ✅ |
| test_phantom_read_new_insert_visible_after_scan | 事务内范围扫描后新插入行可见 | ✅ |
| test_lost_update_last_write_wins | 两事务并发更新同一行，后者覆盖前者 | ✅ |

## 4. 待补场景（高优先级）

| 场景 | 优先级 | 说明 |
|------|--------|------|
| Write Skew 检测 | P1 | 两事务读取重叠集合，各自更新不同行 |
| Read Your Writes | P1 | 同一事务内写后立即可读 |
| 跨行范围快照一致性 | P2 | 两次范围扫描是否看到同一快照 |
| 可串行化快照隔离（SSI） | P3 | 远期：检测写偏序并中止 |

## 5. 与 TLP 蜕变测试的关联

`tests/sql_tlp_metamorphic_tests.rs` 覆盖三类值语义蜕变，与隔离级别正交：
- TLP 三分支：查询结果集划分恒等
- SUM 拆分：聚合值语义不变
- ORDER BY 传递性：排序全序保持
- NULL 恒等：COUNT 语义不变
- JOIN 交换律：内连接行数上界

这些测试在 RC+partial RR 下通过，说明**单语句执行正确性**不受当前隔离级别限制。
