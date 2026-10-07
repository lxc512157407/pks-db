# 冷区下刷「主键升序」开关（`sort_cold_flush_by_pk`）

> 2026-10-07 · 落地于 `crates/pks-storage` · 默认关，生产行为零变化

## 1. 为什么需要这个开关

`orderliness-audit-20261007.md` 的四组巡检证明：**冷区有序性只是「写入到达序」的副产品，不是架构保证**。

| 到达序 | 块内 | 块间 | zone_map 剪枝 | 块内二分 |
|---|---|---|---|---|
| 单调递增 | ✅ 非降 | 不重叠 | ✅ 46.7% | ✅ |
| 单调递减 | ✅ 非降(逆) | 不重叠 | ✅ 46.7% | ❌（逆序不可二分） |
| 随机 | ❌ | 重叠 | ❌ 0.0% | ❌ |

主键不是按到达序单调分配（回填历史 / 多源并行导入 / 乱序到达 / 非自增业务主键）时，冷区布局退化成随机，范围查询被迫全扫。开关的作用 = **显式买**一份全局有序，换取 zone_map 跨块剪枝 + 未来块内二分。

## 2. 设计判据（不能只做块内排序）

巡检里「能剪 ≠ 能二分」「剪枝率 ≠ 有序性」的结论直接决定了实现方式：

- **块内排序（每 1024 行窗口各自排）** 只能保证每个块自身有序，但**块与块之间仍互相重叠** ⇒ 任何范围窗口都与所有块相交 ⇒ zone_map 跨块剪枝**毫无收益**。
- 真正生效必须 **全局有序**（整批排序后切块，块区间不重叠）。

因此开关只对「**整批**排序」有意义；单行走廊若只排 `flush_buffer` 的 1024 行窗口，是无效实现。

## 3. 三条冷区路径的实现

### 3.1 rotate 路径（`backend_helpers/rotate.rs`）
`rotate_hot_to_cold_inner` 在 `scan_raw_fmt_bitcask_with_ptr` 之后、V2/V3 分离之前，对**整条** `raw_rows` 按主键升序排序（`sort_cold_flush_by_pk()` 为真时）。排序只搬 `(i64,u8,Vec<u8>)` 元组本身，不碰 payload 堆内存。排好序后 `split_raw_rows_by_fmt` 保持次序，`register_binary_blocks` 顺序切块 ⇒ 块内非降 + 块间不重叠。

开关打开时**主动丢弃**投机列拼装块（`speculative_columns.take` 后不消费）——投机块由 DashMap 迭代序攒成，块间/块内都无法保证全局升序，照收会打乱刚排好的布局。

### 3.2 bulk 直写路径（`backend_helpers/recluster.rs` `bulk_insert_columnar`）
`≥ BULK_THRESHOLD(8192)` 行且非事务时，先把整批 `(i64,&[CompactValue])` 按主键升序排序再 `par_chunks` 切块。只拷 24B/行的胖指针元组，堆内存不搬。

### 3.3 单行走廊（关键修正）
`insert_with_txn__shell`（`backend_impl/write.rs`）原本会**同时**写入 bitcask 热区 **和** `PaxTable::insert_row → flush_buffer`（`flush_buffer` 每满 `BLOCK_SIZE=1024` 行立即落一块）。块由到达序的 1024 行窗口拼成——即便在其中排 buffer，也只能是块内有序、块间重叠（§2 已证无效）。

**故开关打开时**：单行走廊改为 **只 upsert 到 bitcask 热区、不直写 pax**，由 `rotate_hot_to_cold`（整批排序后切块）重建全局有序 pax 块。这正是「行累积 → 旋转」模型。

- 新行 / 已存在行的更新都走热区 upsert（`StorageBackend::insert_with_txn(&self.bitcask, …)`），rotate 时全局排序后切块；旧 pax 同键行在 rotate 的 `drop_duplicate_rows_in_blocks` 去重阶段软删让位，**LWW 不破**。
- 开关关闭（默认）：维持既有双通道混写（pax 直写 + 热区同步），行为完全不变。

## 4. flag 传播

- `PaxBackend::sort_cold_flush_by_pk: AtomicBool`（默认 `cold_flush_pk_sort_default() = false`）。
- `PaxTable::sort_flush_by_pk: bool` 副本：服务 `flush_buffer` / `flush_buffer_compact` / `insert_compact_batch` 这些**直接**落 pax 块的路径（不经 bitcask+rotate 的场景）。
- `create_pax_table` 建表时按当时档位初始化副本。
- `set_sort_cold_flush_by_pk(on)`：**遍历所有已加载表**并 `t.sort_flush_by_pk = on`——因为单行走廊读的是各表副本而非原子开关，运行期切换必须显式下发。

## 5. 约束与边界

- 只对**主键（i64）** 升序；非主键列 + 全表压实请用 `recluster_table(Some(col))`（plan33 W2）。
- 开关只保证**每个块内部** + **同批次块间**有序；**跨批次**仍可能重叠 ⇒ 全局有序的唯一彻底手段是压实（LSM compaction / `recluster_sorted`）。
- 语义不变：同样的行集合、同样的查询结果，只是物理顺序不同（已测试证伪）。
- 写入成本：rotate/bulk 路径排序绝对成本见 `bulk-cluster-sort-cost-20261007.md`（约 34.5 ns/行，按对应基线评估）；单行走廊开关打开后写路径改走 bitcask+rotate，写入延迟略升、换取全局有序读。

## 6. 测试（`cold_flush_sort_tests.rs`，6 个，全过）

1. `switch_defaults_off_and_is_toggleable` — 默认必须关，可切换。
2. `switch_off_random_arrival_stays_unordered` — 证伪组：关 + 随机到达 ⇒ 布局确实失序（否则开关无意义）。
3. `switch_on_rotate_produces_pk_ascending_layout` — 开 + rotate ⇒ 块内非降 + **串联严格递增**（全局有序）。
4. `switch_on_keeps_row_semantics_intact` — 开 ⇒ 行集合 / 点查值不变（重排不得串列）。
5. `switch_on_orders_bulk_direct_columnar_write` — 开 + bulk 直写 ⇒ 块内非降 + 串联严格递增 + 行数守恒。
6. `random_arrival_layout_switch_off_vs_on` — 同一随机序列对照：窗口触碰块数 `on < off`。

布局指标（块内单调 / 串联升序 / 区间重叠）每实例独立、确定性，作硬断言；剪枝率只写报告（`PKS_COLD_FLUSH_SORT_REPORT`）不断言（进程级全局计数器并行会污染）。
