# 事务隔离级别与异常矩阵（plan41 V3）

> 版本行：v1 2026-09-04 定级 RC + partial RR → v2 2026-10-14 同步 [隔离级别声明](./isolation-level-declaration.md)：隔离级已可声明（plan61 P1.1）、OCC first-committer-wins 行级校验落地（plan53 §2.1/§2.2），"丢失更新可能发生"结论作废。行为锚点与分级语义详见声明文档，本文件保留 plan41 V3 视角的异常矩阵与测试覆盖。

## 1. 当前隔离级别定级

**默认 Repeatable Read**（可声明 RC / RR / SR，见 `IsolationLevel`；`read uncommitted` 拒绝解析）

- 写缓冲在 executor 内存不进存储 → 无脏读
- 事务级行快照 + scanned 冻结行集 → 防不可重复读
- 提交时 OCC 行级 first-committer-wins 校验（RC 声明时跳过）→ **防丢失更新**
- **不保证**：幻读（无间隙锁/谓词锁）、写偏序（校验只覆盖要写的表）、SR 非 SSI

## 2. 异常矩阵（默认 RR 口径；RC 列见差异注）

| 异常 | 定义 | 表现 | 测试覆盖 |
|------|------|-------------------|----------|
| Dirty Read | 读未提交数据 | ✅ 不发生（写缓冲隔离） | concurrency_dirty_read_tests |
| Non-Repeatable Read | 同事务内同一行被其他事务修改后两次读取不同 | ✅ 不发生（行快照；声明 RC 时可能） | select_insert_cov_tests |
| Phantom Read | 同事务内重复范围查询看到新增/删除的行 | ✅ 可能发生（scanned 只冻结已读行集，🟠-18.7 修正） | —（行为注释锚：write_buffer.rs TableWorkspace） |
| Lost Update | 两事务 T1/T2 读同一行，T1 写回，T2 写回覆盖 T1 | ✅ **不发生**（提交时 OCC first-committer-wins；声明 RC 时可能） | transaction/transaction_txn_writes_tests / occ_fastpath_tests |
| Write Skew | 两事务读取重叠集合，各自更新不同行，约束被破坏 | ✅ 可能发生（无谓词锁；SR 亦非 SSI） | 待补 |

## 3. 已覆盖场景（concurrency_dirty_read_tests.rs，现役 4 项）

| 场景 | 验证内容 | 结果 |
|------|----------|------|
| test_dirty_read_blocked_until_commit | T1 未提交时 T2 读不到脏数据 | ✅ |
| test_rollback_invisible | ROLLBACK 后缓冲写不可见 | ✅ |
| test_read_your_writes_self_skip | 同事务持写锁读同表不阻塞、读己写可见 | ✅ |
| test_concurrent_selects_during_write_no_partial_reads | 4 并发 SELECT 在 T1 写期间无部分读 | ✅ |

（v1 列出的 repeatable_read_same_key / phantom_read_visible / lost_update_last_write_wins 三测试已随重构不存；防丢失更新的现役回归锚在 `transaction/transaction_txn_writes_tests.rs` 与 `occ_fastpath_tests.rs`。）

## 4. 待补场景（高优先级）

| 场景 | 优先级 | 说明 |
|------|--------|------|
| Write Skew 检测 | P1 | 两事务读取重叠集合，各自更新不同行 |
| 跨行范围快照一致性 | P2 | 两次范围扫描是否看到同一快照 |
| 可串行化快照隔离（SSI） | P3 | 远期：plan61 §五 明确不做，变更需先推翻该决策 |

## 5. 与 TLP 蜕变测试的关联

`tests/sql_tlp_metamorphic_tests.rs` 覆盖三类值语义蜕变，与隔离级别正交：
- TLP 三分支：查询结果集划分恒等
- SUM 拆分：聚合值语义不变
- ORDER BY 传递性：排序全序保持
- NULL 恒等：COUNT 语义不变
- JOIN 交换律：内连接行数上界

这些测试在当前隔离栈（默认 RR）下通过，说明**单语句执行正确性**不受当前隔离级别限制。
