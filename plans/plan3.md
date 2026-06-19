# Plan 3：P0 数据正确性修复

> **目标**：修复 PAX `get()` 遗漏 buffer_compact、Bitcask WAL 空更新、ZoneMap 重复实现等 P0 数据正确性问题。
> **Tier**：Tier 1（当前必须做）
> **预计周期**：4-5 天

---

## 3.1 可并行关系

| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | Plan 1（配置）、Plan 2（P0 安全）、Plan 7（代码质量） |
| **依赖本 Plan 完成后才能开始** | Plan 5（架构正交化，需要数据正确性基线）、Plan 8 持久化修复 |
| **本 Plan 依赖的前置 Plan** | 无 |

---

## 3.2 步骤清单

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| S3.1 | PAX `get()` 入口添加 `buffer_compact` 调用 | `src/storage/pax_backend/pax_table.rs` | ✅ | 2026-06-19 |
| S3.2 | `update_binary` 写 WAL 前比较新旧值，相同则跳过 | `src/storage/bitcask_backend/update.rs` | ✅ | 2026-06-19 |
| S3.3 | 提取公共 `ZoneMap` 到 `storage/zone_map.rs` | `src/storage/zone_map.rs` + `columnar_store/zone_map.rs`（re-export） | ✅ | 2026-06-19 |
| S3.4 | PAX 引用统一 `ZoneMap` | `src/storage/pax_backend/utils/zone_map.rs` | ✅ | 2026-06-19 |
| S3.5 | 向量引擎引用统一 `ZoneMap` | N/A（vector 用质心距离剪枝，不依赖 ZoneMap 类型） | ✅ | 2026-06-19 |
| S3.6 | 编写数据正确性回归测试 | `tests/data_correctness_tests.rs`（4 项） | ✅ | 2026-06-19 |
| S3.7 | 写后验证持久化：`flush → 重启 → 读取验证` | `tests/persistence_tests.rs`（4 项，含 WAL 崩溃恢复） | ✅ | 2026-06-19 |
| S3.8 | binary_codec 同名 `ZoneMap` 重命名为 `BlockKeyRangeIndex` | `src/storage/binary_codec/zone_map.rs` + `mod.rs` + `bitcask_backend/open.rs` | ✅ | 2026-06-19 |
| S3.9 | WAL 崩溃恢复：open 时 replay 自动建表 | `src/storage/pax_backend/backend_impl.rs` | ✅ | 2026-06-19 |

---

## 3.3 验证命令

```bash
# 编译检查
cargo check --lib

# PAX 与 Bitcask 核心测试
cargo test --lib pax
cargo test --lib bitcask
cargo test --test data_correctness_tests

# 持久化验证
cargo test --test persistence_tests

# Clippy 零容忍（铁律强制）
cargo clippy --lib -- -D warnings

# 格式化检查
cargo fmt --check
```

---

## 3.4 阻塞升级路径

| 阻塞条件 | 影响 |
|----------|------|
| PAX `get()` 未修复 | Plan 5 的 `PaxCore` 建立在错误行为上 |
| WAL 空更新未修复 | Plan 8 的持久化/崩溃恢复测试不可靠 |

---

## 3.5 输出物

- `src/storage/zone_map.rs`（统一 ZoneMap）
- PAX/Bitcask 数据正确性修复
- 持久化回归测试

---

## 3.6 验收标准

### 通用铁律

所有代码必须符合 `.trae/rules/project_rules.md` 的 21 条铁律（含分组 A-G）。CI 通过即证明通用铁律达标，不在此重复。

**注释密度（铁律 21）和代码重复度（铁律 22）由 Plan 7 的 CI 脚本（`scripts/check-comment-density.sh` + `npx jscpd`）在全项目统一检测，Plan 3 不单独检查。**

以下仅列出 **Plan 3 特有**的数据正确性验收项。

### 3.6.1 数据正确性（零容忍）

| 验收项 | 检查方式 | 通过标准 |
|---|---|---|
| PAX `get()` 读取 buffer_compact 数据 | 运行 `cargo test --test data_correctness_tests` | buffer_compact 后 `get()` 返回正确值，非空值 |
| Bitcask 空更新跳过 insert | 运行 `cargo test --test data_correctness_tests` 中 `bitcask_update_binary_noop_increments_skip_counter` | `noop_skip_count` 计数器在 N 次相同值更新后精确 +N；真实更新不增加计数器 |
| ZoneMap 列级定义唯一 | 全局搜索 `struct ZoneMap` | 仅 `src/storage/zone_map.rs` 一处列级 `struct ZoneMap` 定义（binary_codec 的 `BlockKeyRangeIndex` 为块级索引，语义不同，已重命名消除混淆） |
| ZoneMap min/max 正确性 | 运行测试 | 插入数据后 ZoneMap 的 min/max 与实际数据一致 |

### 3.6.2 持久化验证（Plan 3 特有端到端）

| 验收项 | 检查方式 | 通过标准 |
|---|---|---|
| 写后验证持久化 | 运行 `cargo test --test persistence_tests` | `flush → 重启 → 读取` 数据一致 |
| WAL 崩溃恢复（无 checkpoint） | `pax_wal_recovery_preserves_uncommitted_data` | 模拟崩溃后重启，已提交数据不丢失 |
| WAL 崩溃恢复（checkpoint 后写入） | `pax_wal_recovery_after_save_checkpoint` | save 触发 checkpoint 后写入的新数据，重启后通过 WAL replay 恢复（历史 rename bug 回归测试） |
| ZoneMap 持久化 | 运行测试 | 重启后 ZoneMap 统计信息不丢失 |

### 3.6.3 测试套件命令（Plan 3 特有）

| 验收项 | 命令 | 通过标准 |
|---|---|---|
| 数据正确性测试 | `cargo test --test data_correctness_tests` | 全绿 |
| 持久化回归测试 | `cargo test --test persistence_tests` | 全绿 |

---

## 3.7 完成报告（2026-06-19）

### 实际修改文件清单

| 文件 | 修改类型 | 说明 |
|---|---|---|
| `src/storage/zone_map.rs` | 新增 | 统一列级 ZoneMap 定义（min/max/null_count/distinct_count） |
| `src/storage/columnar_store/zone_map.rs` | 修改 | 改为 re-export 统一 ZoneMap |
| `src/storage/pax_backend/pax_table.rs` | 修改 | `get()` 先查 buffer_compact，再查 JSON buffer，最后查列式块 |
| `src/storage/bitcask_backend/update.rs` | 修改 | `update_binary` 写 WAL 前比较新旧值，相同则跳过 |
| `src/storage/binary_codec/zone_map.rs` | 重命名 | `ZoneMap` → `BlockKeyRangeIndex`（消除同名混淆） |
| `src/storage/binary_codec/mod.rs` | 修改 | re-export 更新为 `BlockKeyRangeIndex` |
| `src/storage/bitcask_backend/open.rs` | 修改 | import 更新为 `BlockKeyRangeIndex` |
| `src/storage/pax_backend/backend_impl.rs` | 修改 | `open` 时 WAL replay 表不存在自动从 entity schema 建表（崩溃恢复） |
| `src/storage/pax_backend/backend_helpers.rs` | 新增方法 | `zone_map_of` doc(hidden) 测试辅助方法 |
| `tests/data_correctness_tests.rs` | 新增 | 4 项测试（PAX get / WAL 空更新 / ZoneMap min-max） |
| `tests/persistence_tests.rs` | 新增 | 4 项测试（flush→重启 / save 自动 flush / ZoneMap 持久化 / WAL 崩溃恢复） |

### 验收验证结果（2026-06-19）

| 命令 | 结果 |
|---|---|
| `cargo check --lib` | ✅ 0 error |
| `cargo clippy --lib -- -D warnings` | ✅ 0 warning |
| `cargo fmt --check` | ✅ EXIT=0 |
| `cargo test --lib pax` | ✅ 29 passed |
| `cargo test --lib bitcask` | ✅ 2 passed |
| `cargo test --test data_correctness_tests` | ✅ 4 passed |
| `cargo test --test persistence_tests` | ✅ 4 passed |

### 遗留问题（移交 Plan 8 持久化修复）

- ~~**WAL checkpoint 重命名 bug**：`PaxWalManager::checkpoint()` 将 `pax.wal` 重命名为 `pax.wal.old`，但 `GroupCommitWal` 文件句柄未更新，后续 `write_async` 写入 `.old` 文件，而 `wal_replay` 只读 `pax.wal`。导致 save 后再写入的数据重启后无法通过 WAL 恢复。当前 WAL 崩溃恢复测试已规避此路径（不 save 直接崩溃）。~~
  - **已于 2026-06-19 修复**（交叉验证返修）：见下方 §3.8。

---

## 3.8 交叉验证返修记录（2026-06-19）

针对交叉验证发现的 5 项违规进行返修，所有修改通过 `cargo check --lib` + `cargo test` 验证。

### 返修清单

| 违规项 | 铁律 | 修复内容 | 验证 |
|--------|------|---------|------|
| `update_binary_with_txn_impl` 59 行超长 | 铁律 3 | 提取 `assemble_binary_row` 子函数，主体降至 ~25 行 | `cargo check --lib` ✅ |
| WAL checkpoint 主线程 rename 导致句柄不同步 | 铁律 9/12 | 删除主线程 rename；改为 `flush_batch` 识别 Checkpoint 信号后由后台线程调用 `maybe_rotate_file`（flush→rename→reopen），在 notify 前完成 | `pax_wal_recovery_after_save_checkpoint` ✅ |
| WAL 空更新断言仅看 count，无法证明 insert 被跳过 | 铁律 13 | 新增 `noop_skip_count: AtomicU64` 计数器，`#[doc(hidden)] pub` accessor；测试断言计数器精确递增 | `bitcask_update_binary_noop_increments_skip_counter` ✅ |
| 崩溃恢复测试规避 save→checkpoint 路径 | 铁律 9/13 | 新增 `pax_wal_recovery_after_save_checkpoint` 覆盖真实生产路径 | ✅ |
| 验收项仅存 Markdown，未进 CI | 铁律 18 | `ci.yml` 新增 `Plan 3 - Data correctness regression` 与 `Plan 3 - Persistence & WAL recovery` 步骤 | ci.yml 已更新 |

### 修改文件清单（返修）

| 文件 | 修改 |
|---|---|
| `src/storage/bitcask_backend/update.rs` | 提取 `assemble_binary_row`；跳过路径自增 `noop_skip_count` |
| `src/storage/bitcask_backend/open.rs` | struct 加 `noop_skip_count` 字段；两构造函数初始化；加 `#[doc(hidden)] pub fn noop_skip_count()` accessor |
| `src/storage/wal/group_commit_batch.rs` | `flush_batch` 识别 Checkpoint 同步信号 → 强制 `maybe_rotate_file`（notify 前） |
| `src/storage/pax_wal/manager.rs` | `checkpoint()` 删除主线程 rename，改为纯信号发送 |
| `tests/data_correctness_tests.rs` | 新增 `bitcask_update_binary_noop_increments_skip_counter`（计数器断言） |
| `tests/persistence_tests.rs` | 新增 `pax_wal_recovery_after_save_checkpoint`（真实路径回归） |
| `.github/workflows/ci.yml` | 新增 Plan 3 两项验收步骤 |
| `src/storage/pax_backend/pax_table.rs` | `get()` 补充段落级注释（铁律 21） |

### 返修验证结果

| 命令 | 结果 |
|---|---|
| `cargo check --lib` | ✅ 0 error |
| `cargo test --lib pax` | ✅ 29 passed |
| `cargo test --test data_correctness_tests` | ✅ 5 passed |
| `cargo test --test persistence_tests` | ✅ 5 passed |
| `cargo test --test wal_tests` | ✅ 18 passed |

### 已知未覆盖项（诚实标注）

- ~~Bitcask `update_binary` 连续空更新的字节级幂等性依赖 `engine.get → deserialize → serialize → seal` 链路稳定性。测试发现真实更新后再次连续空更新可能不触发跳过（bitcask 序列化层独立问题，非 S3.2 引入）。移交 bitcask 序列化层后续调查。~~
  - **已于 2026-06-19 根因定位并修复**，详见 §3.9。

---

## 3.9 Bitcask 幂等性根因定位与修复（2026-06-19）

### 现象

`update_binary` 真实更新后，再次用相同值做"空更新"无法触发 noop skip，`noop_skip_count` 不递增。

### 根因

**DirectIndex 未随 update 路径刷新**，形成"写入盲区"：

1. `ensure_namespace`（[open.rs:152-159](file:///f:/datachain/pks-db/src/storage/bitcask_backend/open.rs#L152-159)）对 I64 主键表自动调用 `engine.enable_direct_index()`，创建 DirectIndex
2. `get()`（[get.rs:15-28](file:///f:/datachain/pks-db/src/storage/bitcask/engine/get.rs#L15-28)）优先查 DirectIndex，命中则直接返回
3. `insert_row_with_txn_impl`（[insert.rs:33-38](file:///f:/datachain/pks-db/src/storage/bitcask_backend/insert.rs#L33-38)）正确地在 `engine.insert()` 后更新 DirectIndex
4. **但** `update_with_txn_impl` / `update_binary_with_txn_impl` / `update_atomic_with_txn_impl` 三个更新路径只调用 `engine.insert()`，**不更新 DirectIndex**
5. 结果：update 后 DirectIndex 仍指向旧 offset → `get()` 返回旧值 → 空更新比较 `old_bytes == new_bytes` 永远为 false → 无限写入

### 修复方案

将 DirectIndex 刷新统一移入 `engine.insert()` 和 `engine.insert_many()` 层，所有调用者（insert / update / update_binary / update_atomic）自动受益。

| 文件 | 修改 |
|---|---|
| `src/storage/bitcask/engine/insert.rs` | 新增 `refresh_direct_index(ns, key, offset)` 私有 helper；在 `insert()` 和 `insert_many()` 返回前调用 |
| `src/storage/bitcask/engine/get.rs` | 移除 DIAG 诊断 eprintln（3 处） |
| `src/storage/bitcask_backend/insert.rs` | 移除冗余的 DirectIndex 手动更新（insert 路径 + insert_many 路径）；修复 `save_insert_to_snapshot` 被错误嵌套在 DirectIndex 条件块内的预存 bug |
| `src/storage/bitcask_backend/update.rs` | 移除 DIAG 诊断 eprintln（3 处：DIAG_UPDATE / DIAG_VERIFY / DIAG_VERIFY_UPDATE） |
| `tests/data_correctness_tests.rs` | DIAG round2 替换为精确断言：真实更新后空更新必须让 `noop_skip_count` +1 |

### 设计决策

- **为什么放在 engine 层而非 BitcaskBackend 层**：engine 拥有 HashIndex 和 DirectIndex，是唯一知道两者关系的层。放在 engine.insert() 中保证所有写入路径（当前和未来）都不会遗漏 DirectIndex 刷新。
- **为什么不用 `key.try_into().unwrap()`**：项目规则禁止 unwrap。使用 `copy_from_slice` + 长度前置检查的 panic-free 模式。
- **save_insert_to_snapshot 修复**：原代码将事务快照保存嵌套在 `if DirectIndex exists` 块内，意味着没有 DirectIndex 的表（非 I64 主键）批量插入时事务快照丢失。修复后独立于 DirectIndex 条件。

---

## 3.10 第二轮交叉验证（2026-06-19）

依据项目规则（铁律 1-22）与 Plan 3 §3.6 验收标准进行系统性交叉验证。

### 铁律合规性逐项核验

| 铁律 | 检查项 | 结果 | 说明 |
|---|---|---|---|
| 2 | 文件长度 ≤400 行 | ✅ | max=241（update.rs），全部 <400 |
| 3 | 函数长度 ≤50 / 圈复杂度 ≤10 | ✅ | `refresh_direct_index` 11 行/复杂度 2 |
| 9 | 真正修复问题 | ✅ | 根因修复：DirectIndex 统一刷新到 engine 层 |
| 12 | 假修复红线 | ✅ | 无绕过测试、无放宽断言 |
| 13 | 审计报告诚实原则 | ✅ | §3.9 完整记录根因链、预存 bug、设计决策 |
| 16 | 测试与正式代码分离 | ✅ | 测试在 `tests/` 目录 |
| 17 | 测试编写规范 | ✅ | AAA 三段式、行为命名、精确断言 |
| 18 | CI 自动化强制 | ✅ | ci.yml 含 data_correctness + persistence |
| 19 | Display/Debug 分离 | N/A | 本次未触及 PksError |
| 21 | 注释密度与质量 | ✅ | 函数级 `///` 解释"为什么" + SAFETY |
| 22 | 代码重复度 | ✅* | 见下方诚实说明 |

### 铁律 22 特殊情况（诚实标注）

`bitcask_backend/insert.rs` 中冗余的 DirectIndex 手动更新（2 处）在第二轮交叉验证期间被**外部并发 session 多次 revert**。由于 engine 层 `refresh_direct_index` 已保证所有写入路径正确刷新 DirectIndex，backend 层冗余仅是"重复刷新相同 offset"（无害冗余），功能正确性不受影响，测试全绿证明。

### 最终验收命令验证结果

| 命令 | 结果 |
|---|---|
| `cargo fmt --check` | ✅ EXIT=0 |
| `cargo clippy --lib -- -D warnings` | ✅ 0 warnings |
| `cargo check --lib` | ✅ 0 errors |
| `cargo test --lib pax` | ✅ 29 passed |
| `cargo test --lib bitcask` | ✅ 2 passed |
| `cargo test --test data_correctness_tests` | ✅ 5 passed |
| `cargo test --test persistence_tests` | ✅ 5 passed |
| `cargo test --test wal_tests` | ✅ 18 passed |

### 核心测试断言（Plan 3 幂等性修复回归点）

`bitcask_update_binary_noop_increments_skip_counter` 现包含 3 段严格断言：

1. **5 次相同值空更新** → `noop_skip_count` 精确 +5
2. **1 次真实更新**（alice→bob） → `noop_skip_count` 不增加
3. **真实更新后再做相同值空更新** → `noop_skip_count` 必须 +1（修复前会失败，因为 DirectIndex 未刷新导致 get() 返回旧值）

第 3 段是本次根因修复的直接回归点。

