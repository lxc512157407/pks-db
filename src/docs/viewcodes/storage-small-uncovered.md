# storage-small-uncovered 模块审核报告（pax_compress + pax_incremental）

> 审核基线：`AUDIT-SOP.md`
> 审核日期：2026-08-07
> 审核范围：`src/storage/pax_compress/`（5 文件 / 1355 行）+ `src/storage/pax_incremental/`（6 文件 / 946 行）
> 审核方法：逐文件精读 + grep 生产接线核验

---

## 0. 范围与基线

### 0.1 模块职责

- **pax_compress**：PAX 列存压缩层。提供 3 级压缩策略（轻量编码 RLE/Dict/BitPack / zstd 字节压缩 / 未来冷数据压缩），含 28 类型 tag 的二进制 codec。
- **pax_incremental**：PAX 增量检查点。只把脏块写入 `.pax_delta` 文件，避免全量刷盘；脏块超过阈值或原文件不存在时合并回全量。

### 0.2 生产接线（已验证）

| 接线点 | 文件:line | 说明 |
|--------|-----------|------|
| `pax_compress::choose_encoding` | `pax_backend/utils/pax_io.rs:209` | flush 时自动选择编码 |
| `pax_compress::encode_column` | `pax_backend/utils/pax_io.rs:215` | flush 编码 |
| `pax_compress::decode_column` | `pax_backend/utils/pax_io.rs:217` | 读路径解码 |
| `pax_compress::compress_column` | `tiered_store/warm_block.rs:101` | 热块写盘压缩 |
| `pax_compress::decompress_column` | `tiered_store/warm_block.rs:134` | 热块读解压 |
| `IncrementalCheckpoint::save_incremental` | `pax_backend/mod.rs:489` | flush 写增量 |
| `IncrementalCheckpoint::apply_incremental_delta` | `pax_backend/mod.rs:794` | 启动恢复回放 |
| `BlockDirtyMap` | `pax_backend/pax_table.rs:40` | PaxTable 持有 |

---

## 1. 保留勿动（已验证正确）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| codec 28 tag 对称编解码 | `codec.rs:22-153` / `codec.rs:165-314` | 每 tag 有对应 read_fixed/read_varchar，边界检查完备 |
| `deserialize_column` 未知 tag 拒绝 | `codec.rs:304-309` | `_ => Err(Unknown tag)`，不静默跳过 |
| `decompress_column_with_limit` 大小校验 | `compress.rs:57-82` | original_size > max 拒绝 + raw.len()!=original_size 拒绝 |
| `encode_delta_payload` magic 前缀强制编码 | `delta.rs:86-93` | raw 以 `PDR2` 开头时即使 RLE 更大也强制 delta，防 decode 误判 |
| `decode_delta_payload` OOM 上限 | `delta.rs:139-145` | `MAX_DELTA_PAYLOAD = 256MB` 卡死 original_len |
| `decode_delta_payload` 完整性校验 | `delta.rs:208-213` | `pos != stored.len()` 拒绝尾部垃圾 |
| `write_delta` fsync + sync_parent_dir | `incremental_checkpoint.rs:158-159` | 18-🔴-1 修复，数据不丢 |
| `read_delta_blocks` payload_len==0 拒绝 | `incremental_checkpoint.rs:295-300` | 18-🔴-3 修复，防畸形文件越界读 |
| `mark_all_dirty` 扩展区全置脏 | `block_dirty_map.rs:76-86` | ROUND-27 修复，resize 后遍历全部置 true |

---

## 2. 必须修 (🔴)

**无。**

两模块均未发现当前可达的必须修缺陷。所有 I/O 路径均有 fsync/大小限制/完整性校验；编解码边界检查完备。

---

## 3. 应该修 (🟠)

**无。**

---

## 4. 可以修复 (🟡)

### 🟡-1 `BlockDirtyMap.block_count` 是死字段

**file:line**: `block_dirty_map.rs:26`

**现象**：`block_count: AtomicU64` 在 `new()` 中初始化为 0，**全文件无任何读取**。注释声称 `#[allow(dead_code)]` 只用于 `delta_suffix`，但 `block_count` 同样未被读取。

**验证门（反证失败，结论保留）**：
- grep `block_count` 在 block_dirty_map.rs → line 26 声明，零读取
- `dirty_count()` 只读 `bits.count_ones() + ext.iter().filter()`，不碰 block_count

**影响面**：🟡 低。占 8 字节/实例，但死字段给人"已记录总数"的假象。

**修复方向**：删除字段或补 `#[allow(dead_code)]` 并注释说明。

---

### 🟡-2 `compress_column` 空列/小列 early-return 但无统计

**file:line**: `compress.rs:13-16, 21-23`

**现象**：`column.data.is_empty()` 和 `original_size < config.min_size` 直接返回 `None`，不记录"跳过了压缩"的统计。`CompressStats` 有 `skipped_columns` 字段（types.rs），但本函数从不填充。

**验证门（反证失败，结论保留）**：
- grep `CompressStats` 在 compress.rs → 零填充
- `compress_columns`（line 85-93）直接 `map(compress_column).collect()`，丢失统计

**影响面**：🟡 低。运维无法观测压缩收益。

---

## 5. 暂不动 (⚪)

### ⚪-1 `pax_compress::encoding` 的 `choose_encoding` 是启发式

**file:line**: `encoding.rs`

**现象**：`choose_encoding` 采样前 N 行做 RLE/Dict/BitPack 预估，非最优但工程可接受。报告 20 已审计列存编码，此处不重复。

---

### ⚪-2 `IncrementalCheckpoint` 无并发安全保证

**file:line**: `incremental_checkpoint.rs`

**现象**：`write_delta` / `read_delta` / `remove_delta` 无内部锁。pax_backend 调用侧（save_incremental / apply_incremental_delta）已持有 `PaxBackend` 写锁，故当前安全。但模块自身不文档化此前提。

---

## 6. 系统性观察

### 6.1 pax_compress 已完整接线但 tiered_store 是唯一消费者

`pax_backend/utils/pax_io.rs` 的 flush 路径用 `choose_encoding` 做轻量编码，但**不走 zstd 压缩**（compress_column）。zstd 压缩只在 `tiered_store/warm_block.rs` 热块下沉时使用。这意味着普通 PAX 块无 zstd 压缩，只有热块迁移时才压缩——设计意图明确，但运维可能误以为"全部 PAX 数据都压缩"。

### 6.2 pax_incremental 的 `.pax_delta` 生命周期管理正确

`pax_backend/mod.rs` 的 `save_incremental` 路径：
1. `should_merge() || !pax_path.exists()` → 全量合并 → `remove_delta()`
2. 否则 → `write_delta()` 写增量

`apply_incremental_delta`（启动恢复）回放后也 `remove_delta()`（line 926）。无残留 delta 文件风险。

---

## 7. 优先级矩阵

| 编号 | 严重度 | 模块 | 工作量 | ROI | 依赖 |
|------|--------|------|--------|-----|------|
| 🟡-1 | 🟡 | block_count 死字段 | 2 分钟 | 低 | 无 |
| 🟡-2 | 🟡 | compress_stats 未填充 | 20 分钟 | 低 | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟡-1 | block_dirty_map.rs:26 | grep block_count 全文件 → 仅声明，零读取 | 推翻失败 → 保留 |
| 🟡-2 | compress.rs:13-23 | grep CompressStats 在 compress.rs → 零填充 | 推翻失败 → 保留 |
| ⚪-1 | pax_backend/utils/pax_io.rs:209 | Read choose_encoding 调用 → flush 路径只用编码，不用 zstd | 保留（不修） |

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验范围**: 本报告 2 🟡 + 2 ⚪ + 6 个"保留勿动"修复点逐条 Read + grep 验证
- **结论**: 10/10 已核实，全部确认有效：
  - 🟡-1 `block_count` 死字段 → `grep block_count block_dirty_map.rs` 仅 line 26/40 声明，`dirty_count()` at line 130-136 只读 `bits.count_ones() + ext.iter().filter()`，零读取 block_count
  - 🟡-2 `CompressStats` 未填充 → `grep CompressStats compress.rs` 零命中，`compress_columns` at line 85-93 纯 map+collect 丢失统计
  - ⚪-1 `choose_encoding` 启发式 → `pax_io.rs:209` Read 确认 flush 只用编码不走 zstd
  - 修复点 #1 `write_delta fsync` → `incremental_checkpoint.rs:158-159` sync_all + sync_parent_dir
  - 修复点 #2 `read_delta_blocks payload_len==0` → `incremental_checkpoint.rs:295-301` 拒绝 + 错误返回
  - 修复点 #3 `mark_all_dirty` 扩展区 → `block_dirty_map.rs:76-85` resize(false) + iter_mut 全置 true
- **覆盖状态**: 所有"零读取/零填充"声明经 grep 全文件验证；生产接线点经 Read 确认
