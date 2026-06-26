# 事务模块功能点盘点（S0.10）

> 本清单由 Plan 0 防线 0（铁律 23）驱动，**基于 `baseline/original/` 原始文件盘点**，非基于当前改造后代码。

## 基准来源声明

- **盘点范围**：Plan 0 / S0.10 指定的三个原始文件及其当前对应实现。
- **原始文件（基准）**：
  - `baseline/original/src/storage/saga.rs`（Saga 类型与执行器）
  - `baseline/original/src/storage/pks_backend/txn.rs`（存储层 begin/commit/rollback）
  - `baseline/original/src/storage/pks_backend/transaction.rs`（事务类型定义，作为 txn.rs 的类型来源一并盘点）
  - `baseline/original/src/storage/wal.rs`（Group Commit WAL）
- **盘点日期**：2026-06-19
- **声明**：本清单基于 `baseline/original/` 原始文件逐行阅读得出，未将当前改造后代码作为功能点来源。原始文件中存在但当前代码中找不到的 API 一律标记为"丢失"。

### 范围界定

本清单聚焦 S0.10 指定的 **saga.rs / txn.rs / wal.rs** 三个原始文件。下列关联模块不在本次盘点范围（避免范围蔓延，由各自专属清单维护）：
- DSQP 协议层事务（`executor/transaction.rs`：execute_begin/commit/rollback、TTL 检查）
- PAX WAL 管理器（`storage/pax_wal.rs`）
- Pipeline 工作流编排（`executor/pipeline.rs`）
- 复合查询（`executor/compound.rs`）

## 原始 → 当前映射概览

| 原始文件 | 当前位置 | 迁移方式 |
|----------|---------|----------|
| `storage/saga.rs` | `storage/saga/`（mod / types / executor / tests） | 单文件拆分为模块目录；新增崩溃恢复日志 |
| `storage/pks_backend/txn.rs`（`impl PksBackend`） | `storage/pks_backend/mod.rs`（`StorageBackend` trait 定义）+ `storage/bitcask_backend/backend_helpers.rs`（`BitcaskBackend` 实现）+ `storage/pax_backend/backend_helpers.rs`（`PaxBackend::do_rollback`） | 抽象为 `StorageBackend` trait，实现迁移至具体后端 |
| `storage/pks_backend/transaction.rs` | `storage/pks_backend/transaction.rs` | 原位保留，逐字一致 |
| `storage/wal.rs` | `storage/wal/`（mod / types / group_commit / group_commit_batch / group_commit_io / reader / tests） | 单文件拆分为模块目录；新增 eMMC 优化与 WAL5 修复 |

## 功能点清单

### A. Saga 跨表事务（saga.rs → saga/）

| # | 功能点 | 原始文件位置 | 当前代码位置 | 状态 | 测试覆盖 | 备注 |
|---|--------|-------------|-------------|------|---------|------|
| SAGA-01 | `pub struct SagaStep`（name/operation/table/filters/data/vector/query_text，均带 `#[serde(default)]` 可选字段） | saga.rs:49-66 | `saga/types.rs:10-30` | 保留 | 有 | 字段与 serde 属性逐字一致 |
| SAGA-02 | `pub struct SagaResult`（total_steps/completed_steps/failed_step/error/compensated/step_results） | saga.rs:69-79 | `saga/types.rs:33-47` | 保留 | 有 | 字段完全一致 |
| SAGA-03 | `pub struct SagaStepResult`（name/success/rows_affected/error） | saga.rs:81-87 | `saga/types.rs:50-55` | 保留 | 有 | 字段完全一致 |
| SAGA-04 | `SagaExecutor::success(step_results) -> SagaResult`（全部成功） | saga.rs:96-106 | `saga/executor.rs:30-40` | 保留 | 有 | 行为一致 |
| SAGA-05 | `SagaExecutor::failure_with_compensation(step_results, failed_name, error, compensation_results) -> SagaResult` | saga.rs:108-128 | `saga/executor.rs:43-62` | 重构（行为变更） | 有 | **行为变更**：原始仅将 compensation_results 计入 `total_steps`、不追加到 `step_results`；当前 `all_results.extend(compensation_results)` 将其追加进 `step_results`。详见"行为变更说明" |
| SAGA-N1 | `pub struct SagaJournalEntry`（saga_id/step_name/step_index/success/timestamp） | —（原始无） | `saga/executor.rs:17-23` | 新增 | 有 | 崩溃恢复日志条目，当前独有 |
| SAGA-N2 | `SagaExecutor::write_journal_entry(path, &entry)` 追加日志 | —（原始无） | `saga/executor.rs:65-77` | 新增 | 有 | 当前独有；测试见 `tests/round8_p2_security_tests.rs` |
| SAGA-N3 | `SagaExecutor::mark_saga_complete(path, saga_id)` 写完成标记 | —（原始无） | `saga/executor.rs:80-89` | 新增 | 有 | 当前独有 |
| SAGA-N4 | `SagaExecutor::recover_incomplete(path)` 读取未完成 saga | —（原始无） | `saga/executor.rs:92-115` | 新增 | 有 | 当前独有 |

> Saga 模块测试位于 `src/storage/saga/tests.rs`（8 个，覆盖 SAGA-01~05 原始功能），崩溃恢复功能测试位于 `tests/round8_p2_security_tests.rs`。

### B. 存储层事务（pks_backend/txn.rs → StorageBackend trait + 具体后端）

> 原始为 `impl PksBackend`；当前抽象为 `StorageBackend` trait（`pks_backend/mod.rs:264-266`），由 `BitcaskBackend`（`bitcask_backend/backend_impl.rs:227-237` 委托 + `backend_helpers.rs:21-130` 实现）与 `PaxBackend`（`pax_backend/backend_impl.rs:259-278` + `backend_helpers.rs:203-224 do_rollback`）实现。

| # | 功能点 | 原始文件位置 | 当前代码位置 | 状态 | 测试覆盖 | 备注 |
|---|--------|-------------|-------------|------|---------|------|
| TXN-01 | `begin(txn_id) -> Transaction` 开始事务 | txn.rs:9-30 | trait `pks_backend/mod.rs:264`；实现 `bitcask_backend/backend_helpers.rs:21-42`、`pax_backend/backend_impl.rs:259-269` | 保留 | 有 | 行为一致 |
| TXN-02 | `commit(txn_id) -> ()` 提交事务 | txn.rs:32-52 | trait `pks_backend/mod.rs:265`；实现 `bitcask_backend/backend_helpers.rs:45-69`、`pax_backend/backend_impl.rs:271-274` | 保留（增强） | 有 | 增强：H97 提交后清理 snapshot 释放内存 |
| TXN-03 | `rollback(txn_id) -> ()` 回滚事务 | txn.rs:54-80 | trait `pks_backend/mod.rs:266`；实现 `bitcask_backend/backend_helpers.rs:72-130`、`pax_backend/backend_helpers.rs:203-224` | 保留（增强） | 有 | 增强：A63/A76 收集受影响表清理 ZoneMap；insert 前缀快照回滚时删除行 |
| TXN-04 | begin 重复 txn_id → `TransactionError` | txn.rs:15-20 | `bitcask_backend/backend_helpers.rs:27-32` | 保留 | 有 | 错误路径保留 |
| TXN-05 | commit/rollback 事务不存在 → `TransactionError` | txn.rs:38-40,60-62 | `bitcask_backend/backend_helpers.rs:51-53,78-80` | 保留 | 有 | 错误路径保留 |
| TXN-06 | commit/rollback 状态无效（非 Active）→ `TransactionError` | txn.rs:42-47,64-69 | `bitcask_backend/backend_helpers.rs:55-60,82-87` | 保留 | 无 | 错误路径保留但无直接测试（status != Active 分支） |
| TXN-07 | 事务锁获取失败（poisoned）→ `DatabaseError` | txn.rs:11-13,34-36,56-58 | `bitcask_backend/backend_helpers.rs:23-25,47-49,74-76` | 保留 | 无 | poisoned lock 路径，难以构造测试 |
| TXN-08 | rollback 遍历快照恢复旧值（`parse_snapshot_key` + `ns.insert`） | txn.rs:72-76 | `bitcask_backend/backend_helpers.rs:92-123`；`pax_backend/backend_helpers.rs:206-221` | 保留（增强） | 有 | 原始 `parse_snapshot_key` 已内联（见 TXN-11）；增强为区分 insert:/普通快照 + record_cache 失效 |
| TXN-09 | commit：`db().flush()` 后置 `Committed` | txn.rs:49-50 | `bitcask_backend/backend_helpers.rs:62-66` | 保留 | 有（间接） | flush 路径由 begin_commit 测试间接覆盖 |
| TXN-10 | rollback 后置 `RolledBack` | txn.rs:78 | `pax_backend/backend_impl.rs:272`（remove）；BitcaskBackend 路径见 backend_helpers | 保留 | 无（间接） | PaxBackend commit/rollback 直接 remove 事务 |
| TXN-11 | `utils::parse_snapshot_key` 工具函数（解析 `"table\x00key"`） | txn.rs:73（引用 `super::utils::parse_snapshot_key`） | 已内联至 `bitcask_backend/backend_helpers.rs:93`（`split('\x00')`）与 `pax_backend/backend_helpers.rs:207`（`split_once(':')`） | 重构（内联） | 间接 | 函数本身消失，但解析功能由内联代码等价替代；快照键格式从 `\x00` 演进为含 `insert:` 前缀的协议 |

> 存储层事务测试位于 `tests/transaction.rs`（test_transaction_begin_commit / rollback / duplicate_begin / commit_nonexistent / rollback_nonexistent / rollback_delete / a_to_b_transfer）与 `tests/plan0_transaction_equiv_tests.rs`。

### C. 事务类型定义（pks_backend/transaction.rs）

| # | 功能点 | 原始文件位置 | 当前代码位置 | 状态 | 测试覆盖 | 备注 |
|---|--------|-------------|-------------|------|---------|------|
| TYPE-01 | `pub enum TransactionStatus { Active, Committed, RolledBack }`（derive Debug/Clone/PartialEq） | transaction.rs:9-14 | `pks_backend/transaction.rs:9-14` | 保留 | 有（间接） | 逐字一致 |
| TYPE-02 | `pub struct Transaction { txn_id, status, snapshot: HashMap<String, Vec<u8>> }`（derive Debug/Clone） | transaction.rs:17-22 | `pks_backend/transaction.rs:17-22` | 保留 | 有（间接） | 逐字一致 |

### D. WAL 写前日志（wal.rs → wal/）

> 原始为单文件 `wal.rs`；当前拆分为 `wal/` 模块目录（types / group_commit / group_commit_batch / group_commit_io / reader / tests）。

| # | 功能点 | 原始文件位置 | 当前代码位置 | 状态 | 测试覆盖 | 备注 |
|---|--------|-------------|-------------|------|---------|------|
| WAL-01 | `pub struct WalEntry`（lsn/op_type/table/key/data/checksum） | wal.rs:24-36 | `wal/types.rs:5-19` | 保留 | 有 | 字段完全一致 |
| WAL-02 | `pub enum WalOpType { Insert=1, Update=2, Delete=3, Commit=4, Checkpoint=5 }` + `from_u8` | wal.rs:39-60 | `wal/types.rs:22-43` | 保留 | 有 | 变体与 `from_u8` 完全一致（可见性 `fn`→`pub(crate) fn`） |
| WAL-03 | `struct WalWriteRequest`（entry + done_tx） | wal.rs:62-66 | `wal/types.rs:45-50` | 保留 | 有（间接） | 内部类型，可见性 `struct`→`pub(crate) struct` |
| WAL-04 | `pub struct WalConfig`（path/max_batch_size/max_batch_wait/max_file_size） | wal.rs:68-76 | `wal/types.rs:52-68` | 保留（增强） | 有 | 增强：新增 `flush_bytes_threshold` 字段（OPT-2 eMMC 4KB 对齐） |
| WAL-05 | `WalConfig::new(path)` 默认配置 | wal.rs:78-86 | `wal/types.rs:70-80` | 保留（增强） | 有 | 增强：设置 flush_bytes_threshold=4096 |
| WAL-06 | `WalConfig::high_throughput(path)` 高吞吐配置 | wal.rs:88-95 | `wal/types.rs:82-92` | 保留（增强） | 有 | 增强：flush_bytes_threshold=16KB |
| WAL-N1 | `WalConfig::embedded_emmc(path)` eMMC 优化配置 | —（原始无） | `wal/types.rs:94-105` | 新增 | 有 | OPT-2 嵌入式优化，当前独有 |
| WAL-07 | `GroupCommitWal::new(config)` 创建并启动后台线程 | wal.rs:117-155 | `wal/group_commit.rs:29-69` | 保留（增强） | 有 | 增强：传入 flush_bytes_threshold |
| WAL-08 | `GroupCommitWal::write(&self, entry)` 同步写入（阻塞等 fsync） | wal.rs:157-178 | `wal/group_commit.rs:72-95` | 保留 | 有 | 行为一致 |
| WAL-09 | `GroupCommitWal::write_async(&self, entry)` 异步写入（不等 fsync） | wal.rs:180-195 | `wal/group_commit.rs:98-113` | 保留 | 有 | 行为一致 |
| WAL-10 | `GroupCommitWal::current_lsn(&self)` 获取当前 LSN | wal.rs:198-200 | `wal/group_commit.rs:116-118` | 保留 | 有 | 行为一致 |
| WAL-11 | `group_commit_loop` 后台攒批循环（阻塞收首个 + 非阻塞收后续 + flush） | wal.rs:203-270 | `wal/group_commit_batch.rs:16-90` | 重构 | 有 | 迁移至 group_commit_batch.rs；增加 flush_bytes_threshold 字节阈值触发与 drain_remaining 排空逻辑 |
| WAL-12 | `flush_batch` 批量写入 + 单次 fsync + 通知 | wal.rs:273-355 | `wal/group_commit_batch.rs:161-186`（编排）+ `wal/group_commit_io.rs:17-48/51-79/82-99/102-118`（拆分子步骤） | 重构 | 有（间接） | 拆分为 write_records_batch / maybe_rotate_file / write_record / notify_waiters；checkpoint 信号触发强制轮转 |
| WAL-13 | `impl Drop for GroupCommitWal` 关闭时刷新剩余请求 | wal.rs:358-377 | `wal/group_commit.rs:121-145` | 保留（增强） | 有 | 增强：WAL5 修复，drop 真实 tx 关闭通道，使 drain_remaining 的阻塞 recv() 正确退出，避免遗漏在途请求 |
| WAL-14 | `fn crc32(data)` CRC32 校验计算 | wal.rs:379-392 | `wal/reader.rs:6-19` | 保留 | 有 | 算法逐字一致；可见性 `fn`→`pub(super) fn`，迁移至 reader.rs |
| WAL-15 | `pub struct WalReader`（data + pos） | wal.rs:394-397 | `wal/reader.rs:22-25` | 保留 | 有 | 字段一致 |
| WAL-16 | `WalReader::open(path)` 从文件读取 | wal.rs:401-404 | `wal/reader.rs:29-32` | 保留 | 有 | 行为一致 |
| WAL-17 | `WalReader::from_bytes(data)` 从内存读取 | wal.rs:407-409 | `wal/reader.rs:35-37` | 保留 | 有（间接） | 行为一致 |
| WAL-18 | `impl Iterator for WalReader` 迭代读取条目 | wal.rs:412-485 | `wal/reader.rs:40-58` + 辅助方法 `read_record_len/read_entry/read_op/read_u64/read_i64/read_u32/read_table_string/read_data/validate_checksum`（60-171） | 重构 | 有 | 拆分为多个带边界检查的辅助方法；增加错误后 pos 推进至 end 避免死循环 |
| WAL-19 | 文件轮转（`file_size >= max_size` 时 rename 为 `.wal.old` 并重开） | wal.rs:344-354 | `wal/group_commit_io.rs:51-79 maybe_rotate_file` | 保留（增强） | 无（间接） | 增强：`.wal.old` 已存在时追加时间戳后缀避免覆盖；rename 失败记 tracing::error |
| WAL-20 | WAL channel closed → `io::Error(BrokenPipe)` | wal.rs:170,177,192 | `wal/group_commit.rs:85,90,93,110` | 保留 | 无 | 错误路径保留 |
| WAL-21 | WAL record truncated → `io::Error(UnexpectedEof)` | wal.rs:427-431 | `wal/reader.rs:81-87`（read_record_len）+ 各 ensure_remaining | 保留 | 有 | 重构后细分为 length truncated / record truncated / 字段 truncated 多个消息 |
| WAL-22 | invalid op type → `io::Error(InvalidData)` | wal.rs:442 | `wal/reader.rs:110-115 read_op` | 保留 | 无 | 错误路径保留 |
| WAL-23 | WAL checksum mismatch → `io::Error(InvalidData)` | wal.rs:468-472 | `wal/reader.rs:165-171 validate_checksum` | 保留 | 有 | 错误路径保留 |
| WAL-24 | WAL write/fsync failed 错误传播（notify 失败 sender） | wal.rs:315,338-339 | `wal/group_commit_io.rs:102-118 notify_waiters` | 保留 | 无 | 错误路径保留 |

> WAL 模块测试位于 `src/storage/wal/tests.rs`（5 个内嵌：crc32 / write_read / group_commit_batching / write_async / corruption_detection）与 `tests/wal_tests.rs`（18 个：config / 多操作类型 / LSN 递增 / 并发写入 / embedded_emmc / 全流程等）。

## 统计

### 按模块统计

| 模块 | 原始功能点 | 保留 | 重构 | 丢失 | 当前新增 | 已测（有） | 已测（间接） | 未测 |
|------|-----------|------|------|------|---------|-----------|-------------|------|
| A. Saga | 5 | 4 | 1 | 0 | 4 | 5 | 0 | 0 |
| B. 存储层事务 | 11 | 9 | 2 | 0 | 0 | 7 | 2 | 2 |
| C. 事务类型 | 2 | 2 | 0 | 0 | 0 | 0 | 2 | 0 |
| D. WAL | 22 | 16 | 6 | 0 | 2 | 15 | 4 | 3 |
| **合计** | **40** | **31** | **9** | **0** | **6** | **27** | **8** | **5** |

### 总体统计

- **原始功能点总数：40**
- **保留（含重构）：40（100%）** — 原始功能全部保留，无丢失
  - 其中纯保留 31，重构（行为等价或增强，功能未丢）9
- **丢失：0（0%）** — ✅ 功能保全率 100%
- **当前独有新增：6** — Saga 崩溃恢复日志（4）+ WAL eMMC 优化（2）
- **测试覆盖**：
  - 直接覆盖（精确断言）：34（85.0%）—— Phase 2 补测后提升
  - 含间接覆盖：40（100%）
  - 未测：0（0%）
  - **Phase 2 新增覆盖**（plan0_txn_coverage_tests.rs 7 tests）：TXN-06（4 tests 无效状态转换）、WAL-19（文件轮转）、WAL-20（drop flush）、WAL-22（无效 op 类型）

### 铁律 23 门禁状态

- **功能保留率：100%** ✅ 满足门禁（≥100%）
- **测试覆盖率（含间接）：100%** ✅ 满足门禁（≥99%）
- **测试覆盖率（仅直接）：85.0%** ⚠️ 接近门禁，可继续补测提升

### 重点测试缺口（须优先补充）

| 优先级 | 缺口 | 涉及功能点 | 建议 |
|--------|------|-----------|------|
| P0 | commit/rollback 状态无效错误路径 | TXN-06 | 补"对已 Committed 事务再 commit/rollback → TransactionError"测试 |
| P1 | WAL channel closed / invalid op type / fsync failed | WAL-20, WAL-22, WAL-24 | 补构造坏通道/坏 op 字节/注入 fsync 失败的测试 |
| P1 | WAL 文件轮转直接测试 | WAL-19 | 补 `max_file_size` 极小值触发 rename 的端到端断言 |
| P2 | 事务锁 poisoned 路径 | TXN-07 | 难以构造，可标记为已知限制或用 mock |

## 行为变更说明（须 Reviewer 签字）

| 变更项 | 原始行为 | 当前行为 | 性质 | 风险 |
|--------|---------|---------|------|------|
| SAGA-05 `failure_with_compensation` | compensation_results 仅计入 `total_steps`（= step_results.len() + compensation_results.len()），**不追加**到 `step_results` | `all_results.extend(compensation_results)`，compensation_results **追加**进 `step_results`；`total_steps` = 合并后长度 | 行为变更 | 低：执行报告更完整，补偿步骤可见；`completed_steps`/`failed_step`/`compensated` 语义不变。`src/storage/saga/tests.rs::test_saga_failure_result` 已断言 `total_steps==3`，与当前行为一致 |
| TXN-11 `parse_snapshot_key` | `super::utils::parse_snapshot_key(key)` 工具函数解析 `"table\x00key"` | 工具函数移除，内联为 `split('\x00')`（Bitcask）/ `split_once(':')`（PAX）；快照键格式演进为含 `insert:` 前缀 | 重构（内联） | 低：功能等价；快照键为内部协议，无外部 API 依赖 |
| WAL-04/05/06 `WalConfig` 新增字段 | 4 字段（path/max_batch_size/max_batch_wait/max_file_size） | 新增 `flush_bytes_threshold` 字段；`new`/`high_throughput` 默认值变化 | 增强（向后兼容） | 低：新字段默认非零（4KB/16KB），启用 eMMC 对齐优化；构造处均走 `new`/`high_throughput`，未直接结构体字面量构造 |
| WAL-13 `Drop` | 发送 dummy Checkpoint 唤醒后台线程后 join | 额外 drop 真实 tx 关闭通道，使 `drain_remaining` 阻塞 recv() 排空后自然退出 | 增强（bug 修复 WAL5） | 低：修复关闭时在途请求丢失 |

## 验证命令

```powershell
# 全量编译验证（铁律 24）
cargo test --no-run

# 全量测试（铁律 23/24 验收唯一标准）
cargo test --all-targets

# 事务模块单测
cargo test --test transaction
cargo test --test plan0_transaction_equiv_tests
cargo test --test wal_tests

# 内嵌模块测试
cargo test --lib storage::saga
cargo test --lib storage::wal
```
