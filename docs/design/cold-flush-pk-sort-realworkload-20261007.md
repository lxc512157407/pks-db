# 冷区主键升序：默认开 + 跨批次全局有序压实（2026-10-07）

> 接续 `cold-flush-pk-sort-20261007.md`。本文件记录两件事：
> ① 把 `sort_cold_flush_by_pk` 的**默认值从关翻到开**；
> ② 实装**跨批次全局有序**的压实路径 `recluster_table_by_pk`，并用真实负载对照验证。

## 1. 默认翻到开（production 行为变化）

`pax_backend/mod.rs::cold_flush_pk_sort_default()`：环境变量判定从
`unwrap_or(false)` 改为 `unwrap_or(true)`。即：

- **默认开**：冷区下刷（rotate / bulk）默认按主键升序，换取 zone_map 跨块剪枝
  + 未来块内二分。
- 回退开关：`PKS_PAX_COLD_FLUSH_SORT_PK=0|false|off` ⇒ 退回「到达序」布局。
- 运行期仍可由 `set_sort_cold_flush_by_pk(on/off)` 按实例调整。

配套文档更新：`PaxTable::sort_flush_by_pk` 字段注释、设计文档 §1「默认关」→「默认开」。

### 为什么可以默认开
代价测过（`bulk-cluster-sort-cost-20261007.md`）：同一笔排序绝对成本 34.5 ns/行，
在 bulk 路径（基线 ~5.6 ns/行）看似 +616%，但在 rotate 路径（基线 ~517 ns/行）
只占 +7%——而 rotate 是同步主路径。本对照（§2）进一步显示：在含 WAL 的 bulk
真实路径上，排序只让 ns/行 从 880 → 935（+6.2%）。**代价可忽略，收益（剪枝）确定。**

## 2. 真实负载对照（多批次重叠键区间）

模型：N=32768 行（32 块×1024），分成 K=4 批，**每批是 `[0,N)` 的随机子集
（散布全区间 ⇒ 批间键区间互相重叠）**，逐批 bulk 落盘（≥8192 走
`bulk_insert_columnar`，直写列存、块数干净）。比较三种布局的范围查询
**触碰块数** 与写入成本（窗口 [16384,16639]，256 宽）：

| 模式 | 块数 | 窗口触碰块数 | 写入(ns) | ns/行 |
|---|---|---|---|---|
| OFF（默认关） | 32 | **32** | 28.9M | 880 |
| ON（默认开） | 32 | **4** | 30.7M | 935 |
| ON+压实(R) | 32 | **1** | 33.4M | 1018 |

- **OFF → ON = ×8**（32 → 4）：默认开只解决「批内有序」——每批内部按主键排序，
  块内非降 + 批内块间不重叠，但**批间仍重叠** ⇒ 每批仍各有 1 块落入窗口。
- **ON → R = 再 ×8**（4 → 1）：`recluster_table_by_pk` 把多批 sorted run 归并成
  全局一个 ⇒ 窗口只触碰 1 块。

### ★ 关键结论（诚实边界）
**默认开（ON）并不等于全局有序。** 它保证「每个块自身是 sorted run、块内可二分」，
但不同批次各自排序、块间仍重叠。跨批次全局有序的唯一手段是**压实**：
- 显式 `recluster_table_by_pk`（本文件实装，按主键全表重排）；
- 未来 LSM compaction（多 sorted run 归并）。

⇒ 默认开是「零成本拿批内收益」；要拿跨批次全局收益，需周期性压实（可在低峰/后台触发）。

## 3. 跨批次全局有序：recluster_table_by_pk

### 实现
- `PaxTable::recluster_sorted_by_pk(&mut self) -> usize`（`pax_table_write/write_buffer.rs`）：
  与既有 `recluster_sorted`（按命名列聚类）对称，但排序键是**行主键 (i64)** 本身——
  无需 DDL、无需 `cluster_by` 列声明，对所有表天然可用。逻辑：收集所有块/buffer 的
  (主键, 全列值) → 按主键 `sort_by_key` → 受界重建（复用 `recluster_rebuild` 的两遍
  内存受界 gather，deleted 行物理清除 = 压实）。
- `PaxBackend::recluster_table_by_pk(&self, table)`（`backend_helpers/recluster.rs`）：
  强制旋转热区（全量行并入冷区）→ 拒绝活跃事务（409 语义）→ 持表锁调
  `recluster_sorted_by_pk`。返回存活行数。

### 重构（不重复造轮子）
`recluster_sorted` / `recluster_sorted_by_pk` 共用新抽取的
`recluster_rebuild`（`ReclusterLoc` 行定位 + 受界重建），与按列聚类逻辑完全一致，
只是排序键不同。

### 正确性
- 语义不变：行集合 / 点查值不变（测试 `real_workload_cross_batch_compare` 锁死
  存活行数守恒 N、范围查询值一致）。
- 全局有序：压实后串联严格递增（块内可二分 + zone_map 跨块剪枝彻底生效）。

## 4. 验证

- 新增 `cold_flush_sort_tests.rs::real_workload_cross_batch_compare`
  （对照 + 布局硬断言：total 三模式一致、on<off、r≤2、r≤on）。
- 既有 6 开关测试随默认翻开同步修正：
  - `switch_defaults_off_and_is_toggleable` 改断言**默认开**、仍可显式关；
  - `switch_off_random_arrival_stays_unordered` 与 `random_arrival_layout_switch_off_vs_on`
    的 off 组显式 `set_sort_cold_flush_by_pk(false)`（不再依赖默认关）。
- 全量回归：pks-storage / pks-executor 见各自 baseline 登记（默认翻开的破坏由
  本任务修复/登记）。

## 5. 待办 / 边界
- 压实触发策略未定：何时调 `recluster_table_by_pk`（低峰定时 / 写放大阈值 / 用户 DDL）。
- 单行走廊默认开时**类型正确行**只 upsert bitcask、由 rotate 重建有序块（见前设计文档 §3.3），
  与压实路径无冲突。
- ★ **写路径硬约束（默认 ON 外溢触发后补记）**：bitcask V3 编码按值运行时类型写裸字节、
  解码按 schema `FieldType` 直读（`fast_scan_values_v3`），二者布局须逐字节一致——
  类型不配对的值（如 String→I64 列）进 V3 会字节错位、读出垃圾、`as_str()` 返 None =
  **静默丢值**。`insert_with_txn__shell` 的 `route_bitcask = sort_on && values_v3_layout_compatible(...)`：
  类型不配对行**回落 pax `insert_row` 原样保留**（与 OFF 分支同源），类型正确行仍走 bitcask；
  rotate 仍从 pax+bitcask 并集重建全局有序块，正确性不受影响。
  这条约束是 V3「typeless 字节 + typed 解码」对类型不配对值的**固有失配**，翻面前该降级路径
  （String→I64 被 `persist_insert_batch` 降级到 `insert_many_with_txn` → `insert_with_txn`）
  走 pax `insert_row`（JSON 原样保留）故不暴露，默认 ON 外溢后才触发。已坐实 executor
  `dual_channel_alternating_writes_no_overwrite` 的真实数据丢失 bug（原 1 failed 已消）。
  注意：重定向只在单行走廊写入口做；WAL replay / 复制流 / `insert_binary` 等任何直接写
  bitcask V3 的路径仍须自行保证值类型与 schema 布局配对。
- i64 主键 → f64 排序的精度边界（≥2^53 主键理论上受影响；现有 `recluster_sorted`
  列路径同此约束，保持一致；本项目主键为 seq i64 远低于该阈值）。
