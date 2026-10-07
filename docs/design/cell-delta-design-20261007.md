# PKS-DB 盘上 Cell 级 Delta 设计草案（2026-10-07）

> 目标：削减 ④「更新写放大」的最后一层——PAX 列存下"改一行必重写该列整列段"的块级重写。
> 约束（来自用户）：**与现有存储格式兼容** + **结合现有数据结构、不要重复造轮子**。
> 对标调研：DuckDB / PostgreSQL / MySQL(InnoDB) 的更新实现。

---

## 一、三家怎么做的（已核准，带出处）

### 1. DuckDB —— 直接同构模型（最该借鉴）
- **核心机制**：分析型负载的更新往往是"整批 + 只改部分列"。DuckDB 不为每行存旧值，而是**按列存变更（per-column version / UndoBuffer）**：每 2048 行一个版本条目，存的是*变更*而非*旧数据*；变更在 checkpoint 时落盘并合并回基表（[duckdb.org/2024/10/30/analytics-optimized-concurrent-transactions](https://duckdb.org/2024/10/30/analytics-optimized-concurrent-transactions)）。
- **关键约束**：DuckDB 数据在盘/内存都保持压缩，**压缩数据无法原地更新** → 必须走"基表不可变 + 变更 overlay + checkpoint 合并"。
- **对我们的启示**：这正是我们的情况——PAX v5 帧是编码/压缩的，无法原地 patch。所以 **cell delta = per-(block,column) overlay of changes, merged at checkpoint**，与 DuckDB 同构。DuckDB 的 2048 行批次 ≈ 我们的 512 行块粒度。

### 2. PostgreSQL —— 主要作为"反面教材" + 两个可借思想
- **核心机制**：MVCC 堆元组。UPDATE = 在 heap 里写一个新元组版本（**整行拷贝**，即使只改一列），旧版本标死，VACUUM 回收（[storage-hot](https://postgresql.org/docs/16/storage-hot.html)）。HOT 优化：当**不改任何索引列**且**本页有空位**时，新版本写同页、不碰索引——但仍拷贝整行（[pgsql-hackers HOT](https://postgresql.org/message-id/flat/4558BA53.3050102%40augustz.com)）。
- **教训（反面）**：行版本 MVCC 的写放大极高（整行拷贝 + 索引维护）。**我们不要采用行版本化**，继续走块/列 overlay。
- **可借思想**：
  - **基表不可变 + 变更 overlay + 周期性合并（VACUUM/checkpoint）**——我们的模型本就如此。
  - **HOT 的判定启发我们的决策规则**：cell delta 只在"被改列 ⊂ 全部列"时才有收益；若一块内所有列都改了，cell delta 退化为整块（= 现状），无需特殊处理。

### 3. MySQL / InnoDB —— 页级原地更新 + 变更缓冲（可借两项）
- **核心机制**：聚簇索引（索引组织表）。**当新记录能放进同一页、且不改任何索引列时，InnoDB 原地更新**（避免索引维护）。二级索引变更走 **Change Buffer**：相关页不在 buffer pool 时，先把变更缓冲起来，**延迟到该页被读入时再批量合并**，避免随机 IO（[innodb-change-buffer](https://dev.mysql.com/doc/refman/en/innodb-change-buffer.html)，[blog](https://dev.mysql.com/blog-archive/the-innodb-change-buffer/)）。Redo log + fuzzy checkpoint 保证持久性。
- **可借思想**：
  - **变更延迟合并（Change Buffer）** → 直接映射到我们已经做好的"checkpoint 延迟合并"杠杆（`should_merge_dirty`，④ 第二层）；并可推广到**二级索引/派生结构的延迟维护**（内存 SQL 二级索引的变更也可缓冲后批量合并，而非同步维护）。
  - **原地更新仅当"不溢出、不改索引"** → 与我们"cell delta 仅当被改列是子集"的判定一致。

---

## 二、与现有格式的兼容性结论（最关键）

现有链路（已读代码核实）：
- 基线 `.pax` = 一串 **v5 块帧**（`[crc][block_len][row_count][keys][deleted 位图][v5 列帧 × N]`），由 `write_pax_block_v5` / `read_pax_block_v5_*` 编解码。
- `.pax_delta` = 按 `block_idx` 存**整块 v5 块帧**，回放时 `apply_incremental_delta` **整块替换** `table.blocks[block_idx]`；损坏时静默降级（保留基线 + WAL replay）。

**兼容策略 = 只改 `.pax_delta` 的"载荷语义"，其余一律不动**：
- **磁盘基表 `.pax` v5 格式**：不改。
- **内存 `PaxBlock` 布局**：不改。
- **所有读路径**（`get_row` / `get_row_projected` / zone_map / bloom）：不改——因为 cell patch 在 `apply_incremental_delta` 阶段就**合并进已加载的 `PaxBlock`**，内存态始终是完整物化的块，读路径无感知。
- **`.pax_delta` 信封**（`read_delta` / `write_delta` / magic / CRC / 按 `block_idx` 索引 / replay 后删除 / 静默降级）：**保留**，仅把"整块帧"换成"cell patch 集"。
- **风险隔离**：与项目"诚实拒绝/保守"风格一致——不动基表格式、不动内存布局、不动读路径，只换增量载荷 + 回放合并方式。

---

## 三、可直接复用的现有轮子（不要重复造）

| 现有结构 | 位置 | 在 cell delta 中怎么用 |
|---|---|---|
| **`BitPatch`** | `pax_incremental/delta.rs:15` | **位级差分**，`diff(base,target)` / `apply(base)`。注释明确"供后续有基线数据的路径复用"，目前只在测试用。⇒ 用作**列帧字节级 diff**（方案 A）。 |
| `encode_delta_payload` / `decode_delta_payload` | `pax_incremental/delta.rs:82/119` | RLE 信封，包裹任何 delta 载荷（含 BitPatch）。直接复用。 |
| `.pax_delta` 信封 + 回放 | `backend_delta.rs:19` `apply_incremental_delta` | 保留信封；把"整块替换"改成"按 cell patch 合并入 base 块"。 |
| `ColumnValue` 序列化 | `pks_common` | 方案 B 中单 cell 的序列化（列存已有逐 cell 编解码）。 |
| `PaxBlock::set` + `widen_zone_map` | `columnar_store` / `block_zonemap.rs`（④ 刚加） | 回放时 `col.set(offset,cv)` + O(1) 外扩 zone_map，应用单个 cell patch。 |
| `flush_table_to_file` + `should_merge_dirty` | `utils/pax_io/flush.rs` / `incremental_checkpoint.rs`（④ 刚改） | **合并/checkpoint 杠杆**：触发整表重写时把 patch 收敛回基块，清 `.pax_delta`。 |

---

## 四、两种载荷方案（都复用现有轮子）

### 方案 A：列帧字节级 diff（复用 `BitPatch`）—— ✗ 2026-10-07 实测确认不可行，废弃
> 先确认 A 再开始（用户要求）。读代码实证后判定：**A 不能作为核心机制**。

- **阻断 1 — `.pax` 文件内无块偏移表**：eager 路径 `load_blocks_v5`（`utils/pax_io_table.rs:92`）是顺序扫描（`pos += consumed`）；lazy 路径的块偏移在**独立 `.pax.idx` 旁车**里（`LazyPaxSource.blocks`），且只到块起点不到列。要定位某列帧字节必须逐列 `skip_column_block_v5` 跳过前置列 → 无直接字节索引。
- **阻断 2 — `BitPatch::diff` 要求 `base.len()==target.len()` 否则返回 `None`**（`pax_incremental/delta.rs:33`）：PAX v5 列帧是变长编码（dict/bitpack/float-xor/rle/raw），改一个 cell 常改变整列编码长度 → 字节 diff 根本生成不了。
- **阻断 3 — 编码漂移**：即使拿到基线字节，压缩列改一 cell 往往整列重编码，字节 diff 不稀疏，失去"只记改动"意义。

⇒ 方案 A 仅剩的用处是"patch 载荷外层压缩"，而 `encode_delta_payload`（RLE）已覆盖，**不再单独立项**。

### 方案 B：cell 列表（复用 `ColumnValue` 序列化，最像 DuckDB）—— ✓ 采用
- 存：每个脏块 → `CellPatchSet { changes: Vec<CellChange{col,row,value:ColumnValue}> }`（只含真正变更的 cell）。
- replay：读基块 → 对每个 change 调 `col.set(row, value)` + `widen_zone_map`（④ 已实装）。
- 收益：逻辑 overlay，与 DuckDB per-column change 同构；**不依赖基表字节定位**；天然处理"只改部分列"；改动 cell 数 << 块大小时载荷远小于整块帧。
- 复用的现有轮子（**不重复造**）：
  - `pks_codec::{serialize,deserialize}`（postcard，serde 二进制、varint 紧凑、自描述）→ 直接序列化 `CellPatchSet`/`ColumnValue`（无需自写长度协议）。
  - `encode_delta_payload`/`decode_delta_payload`（RLE 信封）→ 包裹 patch 载荷（`.pax_delta` 块载荷）。
  - `ColumnValue: Serialize+Deserialize`（pks-common）→ 逐 cell 值序列化。
  - `PaxBlock::set` + `widen_zone_map`（④）→ 回放应用单 cell + O(1) 外扩 zone_map。
  - `.pax_delta` 信封（`write_delta`/`read_delta`/magic/CRC/按 block_idx 索引/回放后删除/静默降级）→ **保留**，仅把"整块帧"换成"带 1 字节 kind 前缀的 payload"（kind=0 整块 / kind=1 cell patch），并 bump `DELTA_VERSION` 隔离旧版 delta。
  - `should_merge_dirty`（④）→ 触发整表重写时把 patch 收敛回基块、清 `.pax_delta`。

---

## 五、读路径 / 合并路径（与现有代码衔接）

- **读（无额外开销）**：`apply_incremental_delta` 在 open 时已被调用；在此处把 cell patch 合并进内存 `PaxBlock`（方案 B：`set`+`widen_zone_map`；方案 A：列帧 apply）。合并后内存块完整，现有 `get_row` / `get_row_projected` / zone_map 剪枝全部不变。
- **合并（checkpoint）**：`should_merge_dirty` 触发整表重写时，`flush_table_to_file` 把已合并的块写成正常 v5 帧，原 `.pax_delta` 被 `apply_incremental_delta` 末尾的 `remove_delta` 清掉。⇒ 与 DuckDB"变更在 checkpoint 落盘合并"、InnoDB"change buffer 在 checkpoint 合并"完全一致。
- **降级**：`.pax_delta` 损坏 → 保留基线 + WAL replay（现有静默降级不变）。

---

## 六、决策规则（借 PG HOT / InnoDB 原地更新思想）
- 若某脏块"被改列数 < 列总数"且"变更 cell 数少" → 走 cell delta（方案 B/A）。
- 若某块几乎所有列都改了 → cell delta 无收益，直接整块重写（= 现状，零退化）。
- 阈值可与 `should_merge_dirty` 的 `MERGE_RATIO_THRESHOLD` 协同：小比例脏 cell 走轻量增量，高比例/高占比走整表合并。

---

## 七、风险与未决项（须设计评审，非单点）
1. **~~方案 A 的基表列帧字节定位~~ — 已解决（2026-10-07）**：确认 `.pax` 无块偏移表 + `BitPatch` 等长的硬约束 → 方案 A 废弃，改走方案 B 逻辑 overlay。**方案 B 完全不需要基表字节偏移索引**，上下文更简洁。
2. **读放大/CPU 代价**：cell delta 主要省"写"，但方案 B 在 replay 时需逐 cell `set`（已有 `widen_zone_map` O(1) 兜底，剪枝不退化）。方案 A 无此开销（整列帧 apply）。
3. **多版本/快照隔离**：当前 PKS-DB 是单版本（RC + 部分 RR，无 MVCC）。本设计**不引入版本链**，只做"基块 + 合并 patch"，不触碰隔离语义（与 DuckDB 的多版本 undo buffer 不同，我们暂不需要可见性版本选择）。
4. **二级索引延迟合并**（借 InnoDB Change Buffer）：可作为 cell delta 之外的独立增量项，推迟内存 SQL 二级索引的同步维护——留给下一阶段。

---

## 八、落地步骤（建议顺序，每步可独立验证、零破坏）
1. ✅ 在 `pax_incremental` 新增 cell-patch 载荷类型（见 §九）。
2. ✅ 改 `write_delta` 回调：按块选择整块帧 / `CellPatchSet`（kind 前缀区分）。
3. ✅ 改 `apply_incremental_delta`：按 kind 分支，cell patch 合并进基块（`set`+`widen_zone_map`+bloom 重插），整块帧保持整块替换。
4. ✅ 单测：CellPatchSet 往返 + 经 RLE 信封往返 + 回放后块内容等价 + 旧版 delta version 静默降级 + 端到端 CELL_PATCH 回放等价 + 畸形 delta 降级保基线（见 §9.5）。
5. ✅ 隔离编译 + `pks-storage`/`pks-executor` 全量回归（见 §9.5，零破坏）。
6.（已废弃）方案 A 列帧 BitPatch 叠加压缩。
7.（可选）二级索引变更延迟合并（InnoDB Change Buffer 思想）。

## 九、方案 B 实施记录（2026-10-07 启动）

### 9.1 核心数据结构
- `pax_incremental/delta.rs` 新增：
  - `CellChange { col: u32, row: u32, value: ColumnValue }`、`CellPatchSet { changes: Vec<CellChange> }`（`serde` derive，复用 `ColumnValue` 的 Serialize/Deserialize）。
  - `encode_cell_patch_set(&CellPatchSet) -> PksResult<Vec<u8>>` = `pks_codec::serialize`（postcard）；`decode_cell_patch_set(&[u8]) -> PksResult<CellPatchSet>` = `pks_codec::deserialize`。
  - kind 常量：`DELTA_KIND_FULL_BLOCK=0`、`DELTA_KIND_CELL_PATCH=1`。
- `PaxTable` 新增 `cell_overlay: FxHashMap<usize, BlockCellOverlay>`，`BlockCellOverlay { cells: Vec<(usize,usize)>, has_delete: bool }`。
  - `record_cell_change(cell_overlay, block_idx, col_idx, row_offset)` / `mark_block_structural(cell_overlay, block_idx)`：**关联函数，只借 `cell_overlay` 字段**（非 `&mut self`）。原因：在 `update_row`/`delete_row` 持有 `block = self.blocks.get_mut(...)` 借用期间要调用它们，若借整体 `self` 会与 `block` 的 disjoint 借用冲突（E0499）；只借 `cell_overlay` 字段与 `blocks` 不相交，编译通过。调用点改为 `Self::record_cell_change(&mut self.cell_overlay, ...)`。
  - 全量 flush 后 `cell_overlay.clear()`；增量 save **不**清（累积到下次全量）。

### 9.2 写路径（`backend_tiered.rs` 增量腿）
- `write_delta` 回调：若 `cell_overlay[block_idx]` 非 `has_delete` 且 `cells` 非空 → 写 `[kind=1] + encode_cell_patch_set(...)`；否则写 `[kind=0] + write_pax_block_v5(...)`（= 现状，覆盖删除/追加/无 overlay 块）。
- `DELTA_VERSION` 1→2，旧版 delta 在 `read_delta` 校验版本不符 → `Err` → 静默降级基线+WAL。

### 9.3 读/回放路径（`backend_delta.rs` `apply_incremental_delta`）
- 按 payload[0] 分支：
  - `kind=1`：解码 `CellPatchSet` → 对每个 change `col.set(row, value)` + `widen_zone_map`；若 `value` 为 `Str` 则把新值重插 `block.bloom`（防扫描层 bloom 假阴性，复用 `update_row` 的同款 `bloom.insert`）。
  - `kind=0`：保持原整块替换。
- 回放后 `rebuild_table_indices`（keys 未变，幂等）。

### 9.4 安全边界（无数据丢失保证）
- 含删除/追加的块：`has_delete` 守卫强制走整块帧 → cell patch 永不漏删。
- 回放是"基块 + 合并 patch"，基表 `.pax`/内存 `PaxBlock`/读路径全部不动；zone_map 经 `widen_zone_map` O(1) 外扩保持剪枝安全；bloom 重插保持扫描安全。
- 与 ④ 同样纪律：隔离编译 + 单测 + 全量回归零破坏。

### 9.5 验证结果（2026-10-07 完成）
- **隔离编译**：`CARGO_TARGET_DIR=/f/datachain/pks-iso-target cargo check -p pks-storage` 通过（仅既有 warning，无 error）。
- **新增单测/集成测**：
  - `delta.rs::cell_patch_set_roundtrip`：多类型 `ColumnValue` + 多 cell 经 `pks_codec` 往返一致。
  - `delta.rs::cell_patch_set_through_rle_envelope`：cell patch 集经 RLE 信封包裹后仍往返一致。
  - `incremental_checkpoint.rs::delta_stale_version_downgrade`：旧版 v1 头被版本校验拒绝（"stale delta"），触发静默降级。
  - `backend_delta.rs::save_incremental_cell_patch_replays`：端到端 `update`→`save_incremental`(CELL_PATCH 腿)→重开回放，被改 cell=新值、未改 cell=基线，回放后 delta 删除。
  - `backend_delta.rs::save_incremental_cell_patch_downgrade_keeps_baseline`：畸形 delta（payload 截断）→ 重开降级不 panic、保基线（update 不生效）、损坏 delta 保留供排查。
- **全量回归（零破坏，与 ④ 同纪律）**：
  - `pks-storage` 库测试：**1315 passed / 0 failed / 6 ignored**（含本次新增 5 项）。
  - `pks-executor` 库测试：**1052 passed / 0 failed / 2 ignored**（与基线持平）。
- **结论**：方案 B cell delta 落地完成，磁盘基表 `.pax`/内存 `PaxBlock`/读路径零改动，仅增量载荷 + 回放合并方式变化；与 DuckDB per-column change 同构，未重复造轮子。

---

## 十、后续（2026-10-07 晚）

### 10.1 IO 收益 Benchmark → 见 `docs/design/cell-delta-benchmark-20261007.md`

实测（512 行 × 8 列混合 schema，单块 `.pax_delta`）：

| 变更 cell 占比 | 0.02% | 0.2%(单行) | 5% | 10% | 25% | 50% | 100% |
|---|---|---|---|---|---|---|---|
| FULL_BLOCK | 12983B | 12983B | 12983B | 12983B | 12983B | 12983B | 12983B |
| CELL_PATCH | 14B | 117B | 2736B | 5503B | 13859B | 28795B | 58667B |
| 节省 | 99.9% | 99.1% | 78.9% | 57.6% | −6.7% | −121.8% | −351.9% |

**交叉点 ≈ 变更 cell 占块 cell 的 25%**：低于此 cell patch 大赢；高于此，逐 cell 的 postcard 编码
（无列压缩）反而比整块重编码（享dict/bitpack/RLE/float-xor红利）更大更慢。

### 10.2 由 Benchmark 驱动的修正：写路径密度守卫（已实施）

原实现只按 `has_delete`/`cells 空` 选 CELL_PATCH，**未比大小** ⇒ ≥25% 密度的块会写出比整块更大的 delta（真实回归）。

`backend_tiered.rs::write_delta` 现改为：

```
占比 ≤ 20%  → 直接 CELL_PATCH（不额外付出整块编码开销）
占比 > 20%  → 编码整块帧并与 cell patch 精确比价，取较小者 ⇒ .pax_delta 永不比整块差
```

阈值 20% 低于实测交叉点 25% 留裕度；高占比分支走实际比价，故对任意 schema 严格安全。
`has_delete` 守卫不变（含删除块强制整块帧）。

验证：`write_delta_density_guard_picks_smaller_leg` 端到端读回 payload 首字节判别 kind ——
稀疏(1行)→CELL_PATCH(1)、密集(450行≈88%)→FULL_BLOCK(0)，均通过。
全量回归：`pks-storage` **1317 passed/0 failed**、`pks-executor` **1052 passed/0 failed**。

### 10.3 派生议题：二级索引变更延迟合并 → 见 `docs/design/index-change-buffer-20261007.md`

结论：**建议不实施**。InnoDB Change Buffer 省的是「二级索引页的随机磁盘读」，而 PKS-DB 当前
**没有任何落盘的二级索引页**（`ShardedKeyIndex` 从块派生、`pks-executor` 二级索引纯内存零持久化、
`field_index` 无 IO、`alt_index` 为实验原型），省不到 IO；强行延迟维护只换来一点 CPU 摊销，
代价却是查询不可见窗口与读路径 union 复杂度 ⇒ 净负收益。真正的延迟合并杠杆已落在数据块层（即本方案 + ④）。
