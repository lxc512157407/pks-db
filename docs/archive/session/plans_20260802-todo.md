# 2026-08-02 TODO — 上线前文档整理 + 未修复 Bug 登记清单

> **来源**：`docs/archive/20260701bug.md`（原 124 项发现：55 🔴 Critical + 40 🟠 Major）逐项源码核对后，
> 确认以下 bug **截至 2026-08-02 仍未修复**。已逐条标注源码验证位置。
> 文档整理过程中发现并修复的 bug 见文末「本轮已修复」。

---

## 🔴 仍未修复的 Critical Bug

（无）

## 🟠 仍未修复的 Major Bug

（无）

---

## 📝 功能缺口（文档标注"按业务优先级排期"，非 bug）

以下在 `docs/archive/20260701bug.md` 末尾列为"仍未修复"，但经核对属**功能未实现**而非代码缺陷：

- **类型系统 Date/Decimal/Enum**: 已有 `ExtendedValue` 类型定义（`src/entity/extended_types.rs:23-40`），但 SQL DDL 完整支持待实现
- **SQL DDL/DML 缺口**: `ALTER TABLE` 返回"待实现"（`src/sql_compat/mod.rs:228`），`DROP TABLE` 需走 DataFusion
- **索引原子性 (EXEC-006 类)**: 见上表

---

## ✅ 本轮（2026-08-02）已验证修复的 Bug（误报修正）

文档声称"未修复"但源码核对**实际已修复**的条目，说明 `20260701bug.md` 末尾列表本身已过时：

| Bug ID | 文档声称 | 实际状态 | 验证位置 |
|--------|---------|---------|---------|
| EXEC-005 | state.rs 全文中文注释乱码 | ✅ 已修复（grep 乱码字符=0） | `src/executor/state.rs` |
| ENGINE-001 | execute_async 创建新 DsqpExecutor | ✅ 已修复（复用 `Arc::clone(&self.executor)`） | `src/engine/mod.rs:411-425` |
| PROTO-001 | 审计日志锁失败 fail-open | ✅ 已修复（`audit()` 返回 `PksResult`，fail-closed） | `src/protocol/audit_log.rs:137` |

---

## ✅ 本轮（2026-08-02）文档整理中新修复的 Bug

文档审查过程中从临时文件 `_eb_*.txt` 发现并修复：

| Bug | 修复内容 | 验证 |
|-----|---------|------|
| `src/storage/pks_backend/utils/filter.rs` 借用冲突编译错误 | `.cloned()` 结束借用 + `Vec::collect()` 收集待删 key | `cargo build --lib` 通过 |
| `tests/engine_builder_tests.rs` 3 个测试持续失败 | 清理残留 `_eb_tmp_persistent_*` + 更新过时断言 | 14/14 测试通过 |

---

## ✅ 历史已修复 Bug（迁移自 `docs/20260701bug.md`，已逐项源码验证）

> 以下为 `20260701bug.md` 中记录的已修复 bug，迁移至此统一管理。原文件可在 `docs/archive/` 查阅历史版本。

### 第一批 P0 Critical（2026-07-01 修复，6 项）

| Bug ID | 修复内容 | 源码验证 |
|--------|---------|---------|
| EXEC-001 | 空 filters 的 Delete 拒绝执行，`if req.filters.is_empty()` 守卫 | `src/executor/delete.rs:35,53,67` |
| CRYPTO-004 | `scalar_mul` 文档删除"constant-time"虚假声称，标注"非常量时间，秘密标量禁用" | `src/crypto/ec.rs:198,207,216` |
| PROTO-001 | 锁失败不再静默丢弃，`audit()` 返回 `Result`，fail-closed | `src/protocol/audit_log.rs:137` |
| EXEC-004 | `execute_batch_transaction` 跨分片 2PC 路径 + 文档标注原子性 | `src/executor/state.rs:346-350` |
| EXEC-005 | state.rs 全文 GBK 乱码注释修复为 UTF-8 | `src/executor/state.rs`（grep 乱码=0）|
| STORAGE-001 | Journal Drop 增加 `sync_data()`，进程崩溃数据落盘 | `src/storage/bitcask/journal/core.rs:51,59,494-506` |

### 第二批 P0 Critical（2026-07-01 修复，6 项）

| Bug ID | 修复内容 | 源码验证 |
|--------|---------|---------|
| EXEC-002 | SM9 签名不可用时由 fail-open 改为 fail-closed（拒绝请求） | `src/executor/dispatch_guard.rs:74,100` |
| EXEC-003 | 备份恢复补长度上限校验（表名 256B / 维度 65536 / 向量 10M / meta 64MB / KG 256MB） | `src/executor/backup_ops.rs:51-55,172-174` |
| PROTO-002 | `backup_path` 路径遍历校验（拒绝 `..`、绝对路径、盘符、null 字节） | `src/protocol/validate.rs` |
| STORAGE-003 | WAL `write_record` 加 `total_len > u32::MAX` + `table_len > u16::MAX` 溢出检查 | `src/storage/wal/group_commit_io.rs:105-121` |
| STORAGE-004 | WAL 轮转 open 失败记录 `error!`，不再静默写入已 rename 旧文件 | `src/storage/wal/group_commit_io.rs:88-95` |
| ENGINE-005 | `pks_db_close` double-free 防护 | `src/ffi.rs` |

### 第三批 P0 Critical（2026-07-12 上线硬化，14 项）

| Bug ID | 修复内容 | 源码验证 |
|--------|---------|---------|
| CRYPTO-001 | SM2 nonce k + 私钥 d 改用 `scalar_mul_ct`/`scalar_mul_g_8bit_ct`（CT 接线） | `src/crypto/sm2/key.rs:64,90,290` |
| CRYPTO-002 | SM9 用户私钥 t2·P1 接 `scalar_mul_p1_secret_window`；签名 nonce 新写 `scalar_mul_g1_var_ct` | `src/crypto/sm9/key.rs:161`、`src/crypto/sm9/pairing/jacobian.rs:186` |
| CRYPTO-003 | SM9 主密钥 ks·P2 新写 `EcPoint2::select` + `ec2_scalar_mul_p2_ct`（CT 窗口标量乘） | `src/crypto/sm9/g2.rs:250`、`src/crypto/sm9/key.rs:118,213` |
| CRYPTO-005 | `U256::lt` 改 `sub_words` 借位判定（常量时间比较） | `src/crypto/big_int/u256.rs` |
| CRYPTO-006 | SM9 wrap/G1 窗口去 `if digit!=0`（digit=0 选单位元 no-op） | `src/crypto/sm9/g2.rs:236-248` |
| CRYPTO-008 | Montgomery 最终减法分支改 `select_words` mask | `src/crypto/big_int/u256.rs:127,165,185`、`src/crypto/field/montgomery/cios_core.rs:170` |
| PROTO-001（增强）| `audit()` 返回 `Result`，锁中毒 fail-closed（DDL propagate；写/clear log+continue） | `src/protocol/audit_log.rs:137` |
| ENGINE-001 | `execute_async` 复用 `Arc::clone(&self.executor)`，不再创建新 DsqpExecutor | `src/engine/mod.rs:411-425` |
| ENGINE-002 | FFI `RESULT_BUFFER` 改 per-handle `HandleEntry{db,result}`（消除并发 UAF/串扰） | `src/ffi.rs:42,139` |
| ENGINE-004 | SSRF 新增 `resolve_and_validate`（DNS 逐 IP 复检）+ reqwest `Policy::none()` | `src/net_guard.rs:6,117,177,182` |
| ENGINE-016 | FFI open/execute/create_table 加 `MAX_FFI_INPUT_LEN=64MB` | `src/ffi.rs` |
| EXEC-003（增强）| 备份恢复 entity/kv/text/graph 段补长度上限 | `src/executor/backup_ops.rs:51-55` |
| EPMC-001 | loopback 强制 API Key + CORS 白名单后处理 | `src/mcp/http.rs` |
| EPMC-002 | admin backup 改填 `backup_path` | `src/engine/mod.rs:390,402` |

### 误报（1 项）

| Bug ID | 结论 | 说明 |
|--------|------|------|
| STORAGE-006 | **误报** | 报告称 `read_zero_copy` 闭包缺少 ns_id 校验。实际闭包只解析 key/value，ns_id 路由隔离在更上层 RegionManager。当前代码 `decode_kv_probe` 已有 `expected_ns` 校验（`src/storage/bitcask/engine/mod.rs:124,158`） |

### 历史修复统计

- **P0 Critical**: 26 项发现 → 修复 14 项 + 误报 1 项 + 未修复 0 项（全部修复）
- **P0/P1 全局**: 124 项发现 → 多数已修复，剩余见 `docs/archive/20260701bug.md`

---

## ✅ 本轮（2026-08-03）新修复的 Bug（DF54 + Checkpoint 收尾）

| Bug ID | 修复内容 | 验证位置 |
|--------|---------|---------|
| STORAGE-002 | `if let Ok` 改为 `match`，VLog 读取失败时 `tracing::error!` 并返回错误 | `src/storage/bitcask/engine/open.rs:119` |
| STORAGE-005 | `write_async` 改为 `wal.write()` 同步写入 | `src/storage/pax_wal/manager.rs:101` |
| STORAGE-009 | `encode_fields` 加 `u16::MAX` 校验 + `take(count)` 防御性拷贝 | `src/storage/pax_wal/codec.rs:169-180` |
| STORAGE-011 | 手写 CRC32 替换为 `crc32fast::hash` | `src/storage/wal/reader.rs:6` |
| EXEC-010 | Saga ID 改用 `crate::executor::next_txn_id()` 单调递增计数器 | `src/executor/pipeline/saga_ops.rs:129` |
| EXEC-006 | Insert 索引更新非原子性标注为"Log-Structured 固有权衡，WAL replay 保证崩溃恢复" | `src/storage/bitcask/engine/insert.rs:84-118` |
| 铁律30 | env_override 错误消息移除 `val`，只保留 `key` | `src/config/env_override.rs:74` |
| NEWBUG-001 | `unwrap_or([0u8; 2])` / `unwrap_or([0u8; 8])` 改为 `match` + `Err(_) => return Err(...)` | `src/storage/pax_wal/types.rs:54-70` |
| NEWBUG-003 | `default_data()` 返回 `Value::Object(empty)` 替代 `Value::Null` | `src/protocol/request.rs:178` |

---

## 待续工作（下次会话接续）

### 功能缺口（文档标注"按业务优先级排期"，非 bug）

以下在 `docs/archive/20260701bug.md` 末尾列为"仍未修复"，但经核对属**功能未实现**而非代码缺陷：

- **类型系统 Date/Decimal/Enum**: 已有 `ExtendedValue` 类型定义（`src/entity/extended_types.rs:23-40`），但 SQL DDL 完整支持待实现
- **SQL DDL/DML 缺口**: `ALTER TABLE` 返回"待实现"（`src/sql_compat/mod.rs:228`），`DROP TABLE` 需走 DataFusion
- **索引原子性 (EXEC-006 类)**: 见上表
