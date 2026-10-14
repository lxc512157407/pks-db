# 事务隔离级别声明（代码实证版）

> 版本行：v1 2026-09-04（定级 RC + partial RR，丢失更新判"未验证"）→ v2 2026-10-14 重写至代码现状：plan61 P1.1 隔离级可声明 + plan53 §2.1/§2.2 OCC first-committer-wins 行级校验 + wait-for 死锁检测均已落地，v1 的"丢失更新可能发生"结论作废。
> 证据口径：行为段落均给**符号级锚点**（文件 + 函数/类型名，不写行号防漂移）；引用前请以 grep 复核符号仍在。
> 路线归 plan53（[超 MVCC 路线](./plans/plan53-super-mvcc-txn-roadmap.md)）管；本文只声明**当前代码实际行为**。

## 1. 隔离架构一句话

**写写 2PL（表级锁）+ OCC 工作集缓冲 + 提交时行级读集校验（first-committer-wins）**。
不做行级版本链（plan53 §0.1 拍板"不背版本链"）；MVCC 的功能卖点由拼装等效面承接（见 §5）。

## 2. 隔离级别可声明（plan61 P1.1，2026-10-08 落地）

三级枚举 + SQL 关键字解析，锚点 `crates/pks-common/src/transaction.rs`（`IsolationLevel`）：

| 级别 | 快照语义 | 提交时 OCC 校验 | 说明 |
|:--|:--|:--|:--|
| `read committed` | 语句级快照 | **跳过**（RC 不防丢失更新，设计如此） | `commits_with_occ_check()` 返回 false |
| `repeatable read`（**默认**） | 事务级快照（行快照 + scanned 冻结行集） | **执行** first-committer-wins | 与历史"无条件校验"语义对齐，默认不降级 |
| `serializable` | 同 RR | **执行** | **诚实注记：非 SSI**——无谓词锁/验证图（plan61 §五 明确不做），只比 RR 多声明面，勿按可串行化语义使用 |

- 默认 RR 的理由写在 `IsolationLevel::default()` 文档：若默认 RC 会让既有防丢失更新语义静默降级，属行为倒退。
- `read uncommitted` **直接拒绝解析**（引擎无脏读实现，虚接即撒谎；PG 亦将其作 RC 处理，本处选择拒绝更诚实）。
- 会话级默认可设（`txn_lifecycle.rs` 的 `set_isolation_level`），事务内可经 `SET TRANSACTION` 覆写（`set_txn_isolation_level`，begin 时继承会话默认态）。

## 3. 异常矩阵（按声明级别分列）

| 异常 | RC | RR（默认） | SR |
|:--|:--:|:--:|:--:|
| 脏读 | 不发生 | 不发生 | 不发生 |
| 不可重复读 | 可能（语句级快照） | 不发生 | 不发生 |
| 幻读 | 可能 | **可能** | **可能**（非 SSI） |
| 丢失更新 | **可能**（RC 设计上跳校验） | **不发生**（first-committer-wins） | 不发生 |
| 写偏序（write skew） | 可能 | 可能（校验只覆盖"要写的表"上读集∩写集的 key） | 可能（无谓词锁） |
| 表级锁死锁 | — 环检测立即报 `Deadlock`；key 级等待不进 wait-for 图，以超时兜底（三级别同） | 同左 | 同左 |

幻读结论的由来：`scanned` 只冻结已读行集（repeatable read），不阻止新插入行——这是 🟠-18.7 对"防幻读"错误注释的正式修正（锚点 `crates/pks-executor/src/write_buffer.rs` 的 `TableWorkspace::scanned` 文档）。幻读防护需间隙锁/谓词锁，当前架构未实现。

## 4. 关键机制锚点（全部已落地）

| 机制 | 锚点 | 要点 |
|:--|:--|:--|
| OCC 读集校验本体 | `crates/pks-executor/src/transaction/txn_workspace.rs` 的 `validate_occ_read_set` | 逐键比对读快照 vs 存储现值，三态（插入/删除/内容变更）皆判冲突即 abort；只校验有 pending 写的表 |
| 提交分级门控 | `crates/pks-executor/src/transaction/txn_lifecycle.rs`（COMMIT 路径按 `commits_with_occ_check()` 分流） | RC 跳过；RR/SR 校验失败完整 abort 清理（释放表锁/TTL/缓存失效，防锁泄漏全局挂死） |
| generation 快路径 | 同 `validate_occ_read_set`，凭据 `TableWorkspace::read_generation` | 表读访问 generation 未推进 ⇒ 零提交 ⇒ 整表免逐键校验；推进则回落逐键（key 级仲裁粒度不变） |
| 零拷贝快照 | `TableWorkspace::snapshot`（`Arc<Row>` 共享） | 快照/保存点/校验读均为指针级 |
| 快车道并行 | plan53 §2.2（key 级写集无交集事务并行） | 快车道残余风险由提交时 OCC 校验兜底（`crates/pks-executor/src/table_lock.rs` 注释锚） |
| 死锁检测 | `crates/pks-executor/src/state/state_locks.rs`（wait-for 边登记 + 环检测）；`crates/pks-executor/src/table_lock.rs`（表锁超时兜底） | 显式事务阻塞前登记 waiter→table 边，成环立即 Deadlock；key 级互等靠超时报错可重试 |
| 时间旅行（正交能力） | `crates/pks-storage/src/pax_backend/backend_snapshot.rs` 的 `scan_table_as_of` | commit_ts 轴 manifest 选代 + 代际文件 + 热区行级增量；SQL 面 AS OF 双语法已接（plan64） |

## 5. 生产语义要点（选型适配，非缺陷清单）

1. 默认 RR 下丢失更新已有真实防护——tpcc 守恒律违例曾暴露此洞，修复后有回归锚（`crates/pks-executor/src/transaction/transaction_txn_writes_tests.rs`、`crates/pks-executor/src/occ_fastpath_tests.rs`、`crates/pks-executor/src/transaction/tests_711.rs`）。
2. 幻读/write-skew 敏感的业务（如"读集合做约束再写"的库存/排他申报类），当前需应用层规避（重试 + 唯一约束/条件写兜底），或等 plan53 后续拼装项。
3. 高冲突负载下 OCC abort 是预期行为，客户端按可重试错误处理；表锁超时报 `Deadlock` 同样可重试。
4. 基线行为锚：`crates/pks-executor/src/concurrency_dirty_read_tests.rs`（现役 4 场景：脏读阻断 / rollback 不可见 / 读己写自跳过 / 写期间并发读无部分读；v1 文档列的 repeatable_read_same_key / phantom_read / lost_update 三测试已随重构不存，勿再引用）。
