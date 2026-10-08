# TableHandle 组合 测试场景清单

> 关联模块：`crates/pks-storage/src/table/handle.rs`（**Plan 5 S5.10-S5.16 目标，尚未实现**）
> 关联铁律：铁律 23（功能保全，Plan 5 前置）、铁律 14（智能适配器模式）
> 测试文件：**❌ 无（零测试，组件尚未实现）**

## 1. 模块概述

`TableHandle` 是 Plan 5（架构正交化）S5.2.2 定义的**组合根**，用于替代旧的 `TableState` 上帝对象。根据 `plans/plan5.md`，`TableHandle` 将组合：

| 字段 | 类型 | 来源步骤 |
|------|------|----------|
| 存储引擎 | `Arc<dyn StorageEngine>` | S5.11 |
| 索引插件集 | `Vec<Arc<dyn IndexPlugin>>` | S5.12 |
| 统计收集器 | `Arc<dyn StatsCollector>` | S5.13 |

设计目标：
- `create_table` 根据 DSQP 选项动态选择引擎（S5.14）
- 移除旧 `TableState` 上帝对象（S5.15）
- 编写组合测试（S5.16）

**当前状态**：`crates/pks-storage/src/table/handle.rs` **尚未创建**，`TableHandle` 仅存在于 Plan 5 文档定义中。`src/` 内无 `TableHandle` 符号。因此本清单是**前置测试规划**，用于 Plan 5 实现时同步落地测试（铁律 23 防线 0：先定义基线再改造）。

## 2. 当前测试覆盖场景

**❌ 零测试。** `TableHandle` 未实现，无任何测试。

`plans/plan5.md` 验收标准引用：
- `cargo test --test table_composition_tests`（全通过）
- `cargo test --lib table_handle`

这两个命令当前无对应测试文件。

## 3. 覆盖的分支 / 错误路径 / 边界条件

**全部未覆盖**（组件未实现）。以下是基于 Plan 5 定义的**应覆盖分支**，供实现时同步补测试：

| 类型 | 场景 | 实现后须测 |
|------|------|-----------|
| 正常路径 | 构造 TableHandle（engine + indexes + stats） | ❌ 待实现 |
| 正常路径 | 通过 handle 执行 insert/select/update/delete | ❌ 待实现 |
| 正常路径 | 多索引插件同时挂载 | ❌ 待实现 |
| 错误路径 | engine 为空 / None 时操作 | ❌ 待实现 |
| 错误路径 | 索引插件与引擎能力不匹配 | ❌ 待实现 |
| 边界值 | 0 个索引插件 | ❌ 待实现 |
| 边界值 | 单个索引插件 | ❌ 待实现 |

## 4. 并发 / 隔离场景

**全部未覆盖。** `TableHandle` 持有 `Arc<dyn ...>`，预期被多线程共享。Arc 的引用计数、内部可变状态（`Mutex`/`RwLock`/lock-free）的并发安全性均待实现后验证。

## 5. 回归 / Golden 行为

**无 golden 基线**（组件未实现）。

关键回归风险：Plan 5 S5.15 移除旧 `TableState` 上帝对象时，必须保证 `TableHandle` 提供等价能力（铁律 23 功能保全）。因此**实现 TableHandle 前必须先为旧 `TableState` 建立 golden 基线**，改造后对比一致。

## 6. 审核者补充场景（重点，待 Plan 5 实现时补测试）

> 本组件零测试且未实现，审核者补充场景即为 **Plan 5 实现时的完整测试规划**。实现者须在 S5.10-S5.16 编码时同步落地。

### 6.1 构造与组合正确性（S5.10-S5.13）

1. **最小构造**：TableHandle::new(engine) 仅引擎，无索引，能执行基础 CRUD。
2. **完整构造**：engine + 3 个 index plugin + stats collector，全部挂载成功。
3. **Arc 共享语义**：clone TableHandle（Arc clone）后，两份 handle 指向同一底层状态。
4. **引擎动态选择**（S5.14）：create_table 根据 DSQP 选项（如 `engine=bitcask`/`engine=pax`）选择不同 StorageEngine 实现。
5. **索引插件按需挂载**：根据 entity 定义（含 `$vector` 字段 → 挂 HNSW，含全文 → 挂 BM25）自动选择 index plugin。
6. **stats collector 注入**：构造时注入 collector，后续操作能上报统计。

### 6.2 数据面操作（CRUD 通过 handle）

7. **insert 经 handle**：handle.insert(row) 路由到 engine，同时更新所有 index plugin。
8. **select 经 handle**：handle.get(key) 路由到 engine，返回精确值。
9. **update 经 handle**：handle.update 更新 engine + 同步刷新所有 index（交叉引用 data_correctness.md #5 DirectIndex 刷新）。
10. **delete 经 handle**：handle.delete 删除 engine 数据 + 从所有 index 移除。
11. **vector search 经 handle**：handle.vector_search(query) 路由到向量 index plugin。
12. **全文搜索经 handle**：handle.text_search(query) 路由到 BM25 index plugin。
13. **scan 经 handle**：handle.scan(filter) 路由到 engine，ZoneMap 剪枝生效。

### 6.3 多引擎与多索引组合

14. **Bitcask + HNSW 组合**：OLTP 点查 + 向量检索共存于一个 handle。
15. **PAX + BM25 组合**：OLAP 扫描 + 全文检索共存。
16. **多索引一致性**：同一数据写入后，所有挂载的 index 都能搜到（写扩散正确性）。
17. **索引选择性**：handle 能根据查询类型选择最优 index（智能适配器，铁律 14）。
18. **索引失效/重建**：大量更新后 index 标记 `needs_rebuild`，重建后查询一致。

### 6.4 控制面/数据面分离（S5.17-S5.22 配合）

19. **stats 上报**（S5.18）：每次操作经 handle 触发 stats 上报（MPSC 到 UnifiedLearner）。
20. **配置热切换**（S5.20）：`ArcSwap<PksConfig>` 切换瞬间，handle 看到的配置不撕裂。
21. **事务上下文**（S5.21-S5.22）：handle 操作可绑定 TransactionContext，实现 Saga 隔离。

### 6.5 并发与隔离

22. **多线程共享 handle**：`Arc<TableHandle>` 被 N 线程并发 CRUD，无 data race。
23. **并发写多 index**：并发 insert 触发多 index 更新，无死锁、无索引不一致。
24. **读 during 重建**：index 重建中 handle.search 返回旧或新结果（不撕裂、不 panic）。
25. **handle 跨实例隔离**：两个 PksDb 实例的 TableHandle 独立（交叉引用 multi_instance.md）。
26. **Arc 引用计数**：handle clone/drop 时引用计数精确，无泄漏、无提前释放。

### 6.6 错误路径与降级

27. **engine 错误传播**：engine.insert 返回错误，handle 包装为 PksError（铁律 19 错误链）。
28. **index plugin 错误**：某 index 更新失败，是否回滚 engine 写入（一致性）还是降级（标记 index 失效）。
29. **index plugin panic**：某 index panic，handle 是否 catch_unwind 隔离，不影响 engine。
30. **engine 不支持的操作**：Bitcask 不支持 scan，handle.scan 返回明确错误而非 panic。
31. **空 index 列表**：0 个 index 时纯 engine 操作正常。

### 6.7 持久化与崩溃恢复

32. **handle 状态持久化**：handle 持有的 engine/index 状态落盘，重启后重建 handle 可读。
33. **index 持久化**：HNSW/DiskANN 索引文件落盘，重启后 handle.vector_search 可用。
34. **崩溃恢复一致性**：engine 已写但 index 未更新的中间状态，重启后检测并修复（或标记 rebuild）。
35. **WAL 回放后 handle 一致**：崩溃后 WAL 回放，handle 重建后数据 + 索引一致。

### 6.8 功能保全（Plan 5 S5.15 移除 TableState）

36. **行为等价基线**：改造前用旧 `TableState` 跑全量 CRUD/向量/BM25 golden，改造后用 `TableHandle` 跑相同 golden，结果一致（铁律 23 防线 2）。
37. **API 等价**：旧 TableState 的每个 public 方法，TableHandle 必须有等价替代 + 迁移路径。
38. **无功能丢失**：旧 TableState 的隐藏行为（如隐式索引刷新、缓存）必须在 TableHandle 中保留或显式标注废弃。

### 6.9 性能与退化

39. **handle 间接调用开销**：经 handle 调用 vs 直接调用 engine 的延迟差（Arc deref + 路由），应 < 10ns。
40. **多 index 写扩散成本**：N 个 index 的 insert 延迟（应线性，无指数退化）。
41. **stats 上报开销**：MPSC 上报不应阻塞数据面热路径。

### 6.10 安全攻击面

42. **越权 index 注入**：能否通过 DSQP 注入恶意 index plugin 到 handle。
43. **handle 句柄泄漏**：FFI 层暴露 handle 后，能否越权访问其他表的 handle。

## 7. 当前门禁状态

- 组件状态：**❌ 未实现**（仅 Plan 5 文档定义）。
- 测试数量：**0**。
- `cargo test --test table_composition_tests`：❌ 无此文件。
- 覆盖率报告：❌ 不适用（无代码）。
- **结论**：TableHandle 是 Plan 5/6 的组合根，**未实现 = Plan 5/6 无法启动**。本清单作为 Plan 5 实现时的测试规划，实现者须在 S5.10-S5.16 编码时**同步落地第 6 节测试**，并在 S5.15 移除旧 TableState 前先为旧对象建立 golden 基线（铁律 23 防线 0）。功能保全是硬性门禁：TableHandle 必须等价替代 TableState 的全部行为，任何功能丢失即返修。
