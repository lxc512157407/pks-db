# BATCH-112：plan66 S3 矩阵首跑——BulkUpsert 数组只处理首元素 / 协议枚举测试长期红

> 2026-10-21。plan66 S3（DSQP 操作矩阵 `tests/dsqp_op_matrix.rs`）首跑暴露。
> 第一条为产品缺陷（静默漏写），第二条为测试自身欠账（阻断全量回归）；
> 均由矩阵与相邻回归实测实锤，非推断。

## 一、BulkUpsert 数组载荷只处理首元素（🔴 静默漏写）

**现象**（矩阵 b2）：`BulkInsert` 数组两条（id=1,2）成功；随后
`BulkUpsert` 数组两条（id=2 更新、id=3 新增）——`id=3` **未插入、无错误、
无响应行**（行集仍 `[1,2]`）。

**根因**（`crates/pks-executor/src/insert/insert_upsert.rs`）：`execute_upsert`
从 `req.data_map()` 取值，而 `DsqpRequest::data_map()` 对数组**只取首个对象**
（`request.rs`：`Value::Array(arr) → arr.first()`）。`BulkUpsert` 变体文档
声称"与 Insert 批同语义"（Insert 走 `data_array()` 逐条），实际实现未循环，
第 2..N 个元素被静默丢弃。W8 引入该操作名时未补数组分支。

**修复**：`execute_upsert` 入口识别数组载荷，逐元素克隆请求递归复用单行
路径（各元素独立取键/取锁/判分支），响应行合并、`total` 为合并行数。
空数组维持原行为（落入单行路径 → 空数据校验错误）。单对象/单元素数组
行为不变（`data_map` 取首元素 = 递归唯一元素）。

**回归**：`dsqp_op_matrix::b2_bulk_insert_and_upsert_array`（矩阵锚点）；
相邻回归 `bulk_operation_boundary_tests` 8/8、`protocol_operation_tests` 78/78。

**语义边界**：数组 + 非空 filters 时按逐元素独立 upsert（filters 参与每个
元素的命中判定）——批量形态规范上不应带 filters；不做跨元素原子性保证
（与 Insert 批同口径，事务内由外层 BEGIN/COMMIT 兜底）。

## 二、协议枚举测试手工计数/清单长期滞后（🟠 测试欠账，阻断全量回归）

**现象**（`tests/protocol_operation_tests.rs`，2 红）：
- `all_operation_names_count_matches_variants`：pin 75，实际 **79**；
- `every_display_output_exists_in_all_operation_names`：手写
  `all_variants_list()` 缺 4 个变体 → 唯一 Display 名 75 ≠ 名称表 79。

**根因**：`DsqpOperation` 由 `declare_dsqp_operations!` 宏单源生成长度
79 的 `ALL`/`all_operation_names`；测试用**手工常量**（75）和**手写清单**
（缺 `PaxQuery` / `Savepoint` / `RollbackToSavepoint` / `ReleaseSavepoint`）
对拍。每次新增变体都要人工同步，漏一次即长期红（本次发现时两断言均已红，
此前未被 nightly 覆盖到单测面）。同文件 proptest 采样域也 pin 了 75。

**修复**：计数断言改为 `all_operation_names().len() == DsqpOperation::ALL.len()`
（两个宏生成物互拍，新增变体零维护）；手写清单补齐四变体；proptest 采样域
0..79。**不改产品**——宏生成本身无缺陷。

**回归**：`protocol_operation_tests` 78/78 全绿（修复前 76 pass / 2 fail）。

## 验证与锚点

- 矩阵：`tests/dsqp_op_matrix.rs`（26 条不变量 + 4 条 builder 测试 = 30 全绿）：
  A 事务（读己写/回滚/提交/保存点/RELEASE/无事务 fail-closed）、B 幂等
  （Upsert/BulkUpsert/DedupCheck/DedupFind）、C 记忆（Remember/Recall/Forget）、
  D 图（AddEdge/QueryEdge/Degree/TopNodes）、E 搜索（Vector/Text/Hybrid）、
  F Saga/Pipeline、G 错误类别稳定。
- **读己写契约的矩阵实证**：事务内写与 Select **都必须携带 transaction_id**
  （写不带 = 自动提交，Rollback 无效；Select 不带 = 不合并工作集）。此契约
  此前无集成测试钉住，矩阵 A1/A2/A4 现已钉死。
- 相邻回归：`bulk_operation_boundary_tests` 8/8、`protocol_operation_tests`
  78/78（`executor_transaction_tests` 见 S3 收口记录）。
- `retire_when`：BulkUpsert 语义重定义（如要求跨元素原子性）或协议枚举
  改为非宏生成时复审。

## 待修/边界

1. 【边界】向量/文本/混合检索的**结果包含/排序关系**尚未构造（矩阵当前
   只锁 fail-closed 与空查询稳定性）——需建带向量列的 fixture（Vector
   FieldType + 距离排序），列入 S3b。
2. 【观察】GraphQueryDegree 两分支响应字段不一致（有索引：
   `out_degree/in_degree/total_weight`；无索引：`degree/exists`）——协议面
   双形态，矩阵分别钉住；是否统一留给协议评审。
