# `storage/pax_incremental/` 审计报告

**日期**: 2026-08-07  
**模块**: `src/storage/pax_incremental/` (6 files, ~450 lines)  
**审计人**: ZCode + user  

---

## 1. 模块概览

| 文件 | 行数 | 职责 |
|------|------|------|
| `mod.rs` | 28 | 模块声明 + re-exports |
| `delta.rs` | 260 | BitPatch + RunLength 增量载荷编码 |
| `double_buffer.rs` | 125 | Active/Stable 双缓冲 checkpoint |
| `incremental_checkpoint.rs` | 331 | 脏块追踪 + 增量文件读写 |
| `block_dirty_map.rs` | 162 | AtomicU64 位图脏块追踪 |
| `stats.rs` | 46 | IncrementalStats 性能统计 |
| **合计** | **~952** | — |

**设计定位**: PaxTable 增量 checkpoint 基础设施。两大创意：
1. 增量检查点：只写脏块到 `.pax_delta`，IO 从 1000 块降到 1 块
2. 双缓冲：checkpoint 期间读写不阻塞

---

## 2. 接入状态验证

| 结构体/函数 | 调用点 | 状态 |
|-------------|--------|------|
| `IncrementalCheckpoint` | `PaxBackend.incremental` 字段 | 活 |
| `BlockDirtyMap` | `PaxBackend.block_dirty` 字段 | 活 |
| `DoubleBuffer<T>` | PaxTable flush 路径 | 活 |
| `IncrementalStats` | PaxBackend metrics | 活 |
| `encode_delta_payload` / `decode_delta_payload` | `incremental_checkpoint.rs` write/read_delta | 活 |
| `BitPatch` | delta.rs (内部 + tests) | 半活（内部编码使用） |

> **结论**: 核心结构体均已接入生产路径。BitPatch 主要用于内部编码。

---

## 3. 发现清单

### 🔴 必须修复

**无**  
`write_delta` 已添加 `sync_all()` + `sync_parent_dir`（报告 18-🔴-1 修复）。

### 🟠 建议修复

| # | 严重度 | 文件 | 行 | 问题 | 影响 |
|---|--------|-----|-----|------|------|
| 1 | 🟠 | `delta.rs` | 217-247 | `coalesce_run_length` 每字节扫描 + `flush_literal` 动态分配，对 256MB 增量文件 O(n) 且大量 small alloc | 大 block 增量 checkpoint 时 CPU + 内存峰值高 |
| 2 | 🟠 | `incremental_checkpoint.rs` | 177-184 | `write_delta_header` 用 `#[repr(C, packed)]` + `from_raw_parts` 写头 | 平台依赖（x86 允许 unaligned，ARM 可能 fault） |
| 3 | 🟠 | `incremental_checkpoint.rs` | 204-211 | `write_delta_block` 同样用 packed struct from_raw_parts | 同 2 |
| 4 | 🟠 | `block_dirty_map.rs` | 19 | `#[allow(dead_code)]` 抑制 `block_count` 字段 lint | block_count 从未被读取（dead field），但整个 struct 是活的 |

### 🟡 轻微 / 设计

| # | 文件 | 行 | 问题 | 说明 |
|---|-----|------|------|------|
| 1 | `double_buffer.rs` | 57 | `state.load(Ordering::Relaxed)` 读 checkpoint 状态 | Relaxed 足够（仅用于选择读哪个 buffer），但 Release on write 确保可见性 |
| 2 | `double_buffer.rs` | 83-92 | `begin_checkpoint` 读锁 clone Active → 写 stable → Release store state | 正确 A-67 修复（原版释放锁后 end_checkpoint 置 None 导致 panic） |
| 3 | `delta.rs` | 33-55 | `BitPatch::diff` 逐字节 XOR 比较，O(n) 且零压缩时比 raw 大 2x+ | 仅适合小 delta（hot block 小范围修改） |
| 4 | `incremental_checkpoint.rs` | 138-161 | `write_delta` 回调 `Fn(&mut Vec<u8>, usize) -> io::Result<()>` 每块调用一次 | 设计合理，但回调 panic 会导致增量文件不完整且无回滚 |
| 5 | `stats.rs` | 30 | `io_saved_percent` 用 `max(0.0)` 钳位，可能掩盖负压缩（dirty > total） | dirty > total 不应发生（dirty ⊆ total），但防御性钳位合理 |

---

## 4. 并发安全

| 结构体 | 线程安全 | 约束 |
|--------|----------|------|
| `BlockDirtyMap` | 线程安全 | AtomicU64 + parking_lot::RwLock |
| `IncrementalCheckpoint` | 线程安全 | 内部 BlockDirtyMap 线程安全 |
| `DoubleBuffer<T>` | 线程安全 | parking_lot::RwLock + AtomicBool |
| `IncrementalStats` | 非线程安全 | 无锁，仅 `PaxBackend` 单线程 metrics 路径使用 |

> **注意**: `IncrementalStats` 非线程安全，但当前仅在单线程 PaxBackend metrics 路径使用，无并发风险。

---

## 5. 边界条件

| 场景 | 处理 | 状态 |
|------|------|------|
| `dirty.is_empty()` | 提前返回 Ok(()) | ✅ |
| `delta_path.exists()` | 提前返回空 Vec | ✅ |
| `data.len() < header_size` | InvalidData error | ✅ |
| `num_dirty_blocks > MAX_DIRTY_BLOCKS` | InvalidData error | ✅ (1M 上限) |
| `payload_len == 0` | InvalidData error | ✅ (修复 18-🔴-3) |
| `pos + payload_len > data.len()` | InvalidData error | ✅ |
| `out.len() != original_len` | InvalidData error | ✅ |
| `pos != stored.len()` | InvalidData error（trailing bytes） | ✅ |
| `repeat run out.len() + len > original_len` | InvalidData error | ✅ |

> **结论**: `read_delta_blocks` 边界条件覆盖非常完整（18-🔴-3 加固后）。

---

## 6. 修复记录

| 时间 | 修复 | 文件 | 行 | 验证 |
|------|------|------|-----|------|
| 2026-08-07 | 无新修复 | — | — | — |
| 历史 | `.pax_delta` fsync + sync_parent_dir | `incremental_checkpoint.rs` | 158-159 | 已合入 |
| 历史 | `payload_len == 0` 拒绝 + `MAX_DIRTY_BLOCKS` 上界 + trailing bytes 校验 | `incremental_checkpoint.rs` | 268-320 | 已合入 |
| 历史 | `mark_all_dirty` 扩展区全置脏修复 | `block_dirty_map.rs` | 81-86 | 已合入 |
| 历史 | `begin_checkpoint` A-67 修复 | `double_buffer.rs` | 83-92 | 已合入 |

---

## 7. 结论

`storage/pax_incremental/` 是本次审计第二干净的模块（仅次于 secondary_index）。

- **🔴 0 项**：fsync 已修复
- **🟠 4 项**：packed struct 跨平台 + 大文件 alloc + dead field
- **🟡 5 项**：设计权衡

**关键风险**: `write_delta_header` / `write_delta_block` 用 `#[repr(C, packed)]` + `from_raw_parts` 在 ARM/RISC-V 等非 x86 平台可能触发 unaligned access fault。建议改用 `bytemuck` crate 或手动逐字段写。
