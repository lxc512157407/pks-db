# storage/pax_double_buffer.rs 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/storage/pax_double_buffer.rs`（176 行）
> 基线：master @ 2a0f4de6
> 方法：逐文件精读 + grep 全仓引用点 + AUDIT-SOP §4 验证门
> **100% 源码复核：2026-08-07 完成 — 全部 3 项 findings 经 Read + grep 验证，0 项推翻；额外发现 1 项关联文件 bug（incremental_checkpoint.rs）**

---

## 0. 范围与基线

**审了什么**：`src/storage/pax_double_buffer.rs`（176 行）— 双缓冲 PaxBlock 概念定义（`DirtyBitmap` + `BufferState` + `CheckpointPolicy`）

**没审什么**：无（单文件小模块）。

**前置说明**：audit-reports/18-pax_backend.md 覆盖了 pax_backend 主模块但未提及本文件。本报告填补此缺口。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `DirtyBitmap` 结构 | `pax_double_buffer.rs:23-31` | `Vec<AtomicU64>` 位图，无锁标记，支持任意列数 |
| `mark_dirty` / `is_dirty` | `pax_double_buffer.rs:46-73` | 位运算正确（word_idx + bit_idx），越界保护（col_idx < num_columns） |
| `mark_all_dirty` | `pax_double_buffer.rs:57-62` | `fetch_or(!0u64)` 置全字为 1，正确 |
| `reset` | `pax_double_buffer.rs:108-113` | `store(0)` 清零所有字 + write_count，checkpoint 完成后调用 |
| Relaxed ordering | `pax_double_buffer.rs:50,52,59,61,72,99,103,110,112` | PaxTable 外层 `parking_lot::Mutex` 保证互斥，Relaxed 足够 |

---

## 2. 必须修（🔴）

**无。** 本模块为纯数据结构定义，无直接数据写入面、无持久化、无网络 IO。`DirtyBitmap` 的实际使用路径（`pax_table.rs:79,102,112,179,183`）在外层 Mutex 保护下正确。

---

## 3. 应该修（🟠）

**无。** 本模块未发现当前可达的数据安全/正确性 🟠 漏洞。

---

## 4. 可以修（🟡）

### 🟡-1 — 模块 doc comment 描述"Active/Stable Buffer 原子 swap"双缓冲模式，但 PaxTable 实际为 `Arc<Mutex<PaxTable>>`，无 ArcSwap / swap

**位置**：`pax_double_buffer.rs:1-15`（doc comment）

```rust
//! 双缓冲 PaxBlock — 读写零冲突
//!
//! 前台显示一帧，后台渲染下一帧，永远不卡
//!   - PaxTable 的 Active Buffer 接受写入，Stable Buffer 服务读取
//!   - Checkpoint 时原子 swap，Active 继续接受新写入（不受影响）
//!   - 后台线程将新 Stable save 到磁盘
//!   - save 完成后释放旧 Stable
```

**现象**：grep 全仓确认 PaxTable 的实际存储方式：

```rust
// pax_backend/mod.rs:142
tables: dashmap::DashMap<String, Arc<parking_lot::Mutex<PaxTable>>>,
```

- 无 `ArcSwap`、无 `swap()`、无 `DoubleBuffer` 结构体参与 PaxTable 生命周期
- checkpoint 路径（`mod.rs:505-544, 660-671`）直接 `entry.value().lock()` 取 MutexGuard，flush 后 `dirty.reset()`
- `BufferState` enum（`pax_double_buffer.rs:130-135`）定义了 `Normal` / `Checkpointing` 两态，但**全仓零调用方**

**验证门**：
- 🔍 `grep -rn "BufferState" src/` → 仅 `pax_double_buffer.rs:130` + `storage/mod.rs:93` re-export + `pax_incremental/double_buffer.rs`（同名不同模块）
- 🔍 `grep -rn "ArcSwap" src/storage/pax_backend/` → 零结果
- 🔍 `pax_backend/mod.rs:142` → `Arc<parking_lot::Mutex<PaxTable>>`

**结论**：模块 doc 描述的是一种** aspirational 设计**（显卡双缓冲类比），当前实现仅取了"列级脏标记"部分（`DirtyBitmap`），未实现"双缓冲 swap"部分。注释本身不造成运行时错误，但会误导维护者认为 PaxTable 有无锁 swap 语义。

**修复方向**：
- 选项 A（推荐）：修改 doc comment 删除"原子 swap / 后台线程 save"等未实现描述，只保留"列级脏标记用于增量 checkpoint"的实际功能
- 选项 B：实现真正的双缓冲（引入 `ArcSwap<PaxTable>` + `DoubleBuffer` 状态机），但这是架构级变更，超出本模块范围

---

### 🟡-2 — `BufferState` 和 `CheckpointPolicy` 是 pub 但全仓零生产调用方（死代码）

**位置**：
- `pax_double_buffer.rs:130-135` — `BufferState` enum（`Normal` / `Checkpointing`）
- `pax_double_buffer.rs:138-175` — `CheckpointPolicy` struct + `Default` + `embedded()` / `server()`

**现象**：grep 全仓确认：
- `BufferState`：仅本文件定义 + `storage/mod.rs:93` re-export（`DoubleBufferState` 是 `pax_incremental` 的同名不同模块）
- `CheckpointPolicy`：仅本文件定义 + `storage/mod.rs:91` re-export

`PaxTable::new()`（`pax_table.rs:58-84`）硬编码 `DirtyBitmap::new(entity.fields.len())`，不接收 `CheckpointPolicy` 参数。

**验证门**：
- 🔍 `grep -rn "CheckpointPolicy" src/` → 仅 `pax_double_buffer.rs` + `storage/mod.rs:91`
- 🔍 `grep -rn "BufferState" src/` → 仅 `pax_double_buffer.rs` + `storage/mod.rs:93` + `pax_incremental/double_buffer.rs`

**结论**：两个类型是**未接线死代码**。pub 导出但零调用方，占据公共 API 表面。

**修复方向**：
- 选项 A（推荐）：改为 `pub(crate)` 或 `#[doc(hidden)]`，缩小可见范围
- 选项 B：删除两个类型（如果确认未来也不需要）

---

### 🟡-3 — `DirtyBitmap::dirty_columns()` / `has_dirty()` / `write_count()` 是 pub 但全仓零生产调用方（死代码）

**位置**：
- `pax_double_buffer.rs:76-94` — `dirty_columns()` 分配 `Vec<usize>`
- `pax_double_buffer.rs:97-100` — `has_dirty()`
- `pax_double_buffer.rs:102-105` — `write_count()`

**现象**：grep 全仓确认三者仅在本文件定义，无任何外部调用。

checkpoint 路径实际使用的是：
- `block_dirty.dirty_blocks()`（`pax_backend/mod.rs:514`）— `BlockDirtyMap` 的方法，非 `DirtyBitmap`
- `table.dirty.reset()`（`pax_backend/mod.rs:523,670`）— 直接重置，不查询

**验证门**：
- 🔍 `grep -rn "dirty_columns" src/` → 仅 `pax_double_buffer.rs:76`
- 🔍 `grep -rn "has_dirty" src/storage/` → 仅 `pax_double_buffer.rs:98` + `pax_incremental/block_dirty_map.rs:139`（同名不同模块）
- 🔍 `grep -rn "write_count" src/storage/` → 仅 `pax_double_buffer.rs:103`

**修复方向**：
- 选项 A（推荐）：改为 `pub(crate)` 缩小可见范围
- 选项 B：删除三个方法

---

## 5. 系统性观察

### 5.1 `DirtyBitmap` vs `BlockDirtyMap` 分工

| 类型 | 模块 | 粒度 | 生产使用 |
|------|------|------|----------|
| `DirtyBitmap` | `pax_double_buffer` | 列级 | `mark_dirty` / `is_dirty` / `reset` 在用；`dirty_columns` / `has_dirty` / `write_count` 死代码 |
| `BlockDirtyMap` | `pax_incremental` | 块级 | `dirty_blocks()` / `reset()` 在用（`mod.rs:514,540,671`） |

两者互补：`BlockDirtyMap` 决定哪些块需要刷盘，`DirtyBitmap` 理论上可做列级增量（只写 dirty 列），但当前 `flush_table_to_file` / `write_pax_block` 未按 `dirty_columns` 裁剪——整块写入。列级增量 checkpoint 是**未接线功能**。

### 5.2 `storage/mod.rs` re-export 面

`storage/mod.rs:91` 导出 `CheckpointPolicy` 和 `DirtyBitmap`，`storage/mod.rs:93` 导出 `BlockDirtyMap` / `DoubleBuffer` / `DoubleBufferState` / `IncrementalCheckpoint` / `IncrementalStats`。其中 `CheckpointPolicy` / `DoubleBuffer` / `DoubleBufferState`（pax_double_buffer 版）为死代码。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟡-1 doc comment 修正 | 低 | < 10 分钟 | 低（消除误导） | 无 |
| 🟡-2 BufferState + CheckpointPolicy 缩小可见范围 | 低 | < 10 分钟 | 低（减少 API 噪音） | 确认 future 不需要 |
| 🟡-3 dirty_columns/has_dirty/write_count 缩小可见范围 | 低 | < 10 分钟 | 低 | 无 |

---

## 附：关联文件发现（超出 pax_double_buffer.rs 范围，同属 PAX 冷层）

> 审计方法：advisor 提示核查 pax_io.rs / incremental_checkpoint.rs 的 File::create 截断问题

#### incremental_checkpoint-🔴-1: incremental_checkpoint.rs:144 — `File::create(&delta_path)?` 直接写最终路径，崩溃半截

```rust
// incremental_checkpoint.rs:143-144
let delta_path = self.delta_path(pax_path);
let file = File::create(&delta_path)?;   // ← 直接创建最终路径，非 tmp
```

**对比 pax_io.rs 的正确模式：**
```rust
// pax_io.rs:112-118 — 写 tmp → fsync tmp → rename → fsync 父目录
let tmp_path = path.as_os_str().to_owned();
tmp_path.push(".tmp");
let _ = std::fs::remove_file(&tmp_path);
let file = File::create(&tmp_path)?;
// ... write ...
w.get_ref().sync_all()?;   // fsync tmp
drop(w);
std::fs::rename(&tmp_path, path)?;   // 原子 rename
sync_parent_dir(path);   // fsync 父目录
```

`incremental_checkpoint.rs` 仅有 `flush + sync_all(delta_path) + sync_parent_dir(pax_path)`，无 tmp → rename。
崩溃发生在写入中间时，`.pax_delta` 文件已被 `File::create` 截断，内容不完整。
重启后 `load_table_from_file` 读到撕裂的 delta 文件，增量脏块永久丢失。

**分类：** 3-CORRECTNESS（崩溃一致性）
**影响：** 增量 checkpoint 数据在崩溃后不可恢复，WAL replay 无法补全（delta 是独立文件）。
**建议：** 与 `pax_io.rs` 同模式：写 `delta_path.tmp` → fsync tmp → rename → fsync 父目录。

**验证门：**
- 🔍 `pax_io.rs:118` — `File::create(&tmp_path)?` + `sync_all()` + `rename()` + `sync_parent_dir()` — ✅ 完整四步
- 🔍 `incremental_checkpoint.rs:144` — `File::create(&delta_path)?` — ❌ 直接写最终路径

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟡-1 | `pax_double_buffer.rs:1-15` | `grep ArcSwap` / `grep DoubleBuffer` 在 pax_backend → 零结果；`mod.rs:142` 确认 `Arc<Mutex<PaxTable>>` | **反证成功** → doc 描述未实现 |
| 🟡-2 | `pax_double_buffer.rs:130-175` | `grep CheckpointPolicy` / `grep BufferState` → 仅定义 + re-export | **反证成功** → 死代码 |
| 🟡-3 | `pax_double_buffer.rs:76-105` | `grep dirty_columns` / `grep has_dirty` / `grep write_count` → 仅定义 | **反证成功** → 死代码 |
| incremental_checkpoint-🔴-1 | `incremental_checkpoint.rs:144` | 对比 `pax_io.rs:118-143` 四步模式 → 无 tmp → rename | **反证成功** → 确认直接写最终路径 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块无数据修改，DirtyBitmap 是标记位，checkpoint 在 pax_backend/mod.rs 持有 Mutex

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化代码，不适用

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路，不适用

[ ] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> 本模块无状态机

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> BufferState, CheckpointPolicy, dirty_columns, has_dirty, write_count 共 5 个死代码 API

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> pax_double_buffer.rs:1-15 注释描述"原子 swap"但实现无 swap → 注释说谎

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/pax_double_buffer.rs` + grep 全仓 `ArcSwap`/`DoubleBuffer`/`CheckpointPolicy`/`BufferState`/`dirty_columns`/`has_dirty`/`write_count` 调用点
- **结论**: 🟡-1 doc comment 描述"原子 swap"但实现无 ArcSwap CONFIRMED；🟡-2 `BufferState`/`CheckpointPolicy` 死代码 CONFIRMED；🟡-3 `dirty_columns`/`has_dirty`/`write_count` 死代码 CONFIRMED；incremental_checkpoint-🔴-1 `File::create` 直接写最终路径 CONFIRMED
- **订正**: 无

---
