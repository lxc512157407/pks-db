# Plan 0 / S0.7 数据正确性（Engine 数据路径）功能点清单

## 原始文件基准

- 基准来源：`baseline/original/deleted/src/storage/pks_backend/*.rs`（engine 数据路径原始实现）
- 重点原始文件：
  - `open.rs` / `insert.rs` / `get.rs` / `update.rs` / `delete.rs`（CRUD 入口，与 `crud.md` 共享基准）
  - `bitcask/engine.rs`（原始 Bitcask 引擎）
  - `pks_backend.rs`（原始 PksBackend 聚合层）
- 当前代码位置：
  - `src/storage/pax_backend.rs`（PAX 引擎，OLAP）
  - `src/storage/bitcask_backend.rs`（Bitcask 引擎，OLTP）
  - `src/storage/pks_backend/`（聚合层 trait `StorageBackend`）
  - `src/storage/columnar_store.rs`（列存数据结构）
- 测试位置：`tests/data_correctness_tests.rs`（5 个测试，Plan 3 数据正确性回归）
- 声明：本清单基于 `baseline/original/` 原始文件盘点，非基于当前改造后代码。
- 引用：CRUD 入口公共 API 与 `docs/feature-inventory/crud.md` 重叠，本文件聚焦**数据路径正确性**（PAX 未旋转读取、buffer 优先级、空更新跳过、ZoneMap 统计）。

## 功能点盘点

| # | 功能点 | 类型 | 原始文件位置 | 当前代码状态 | 测试覆盖 | 处置 |
|---|---|---|---|---|---|---|
| DC-01 | PAX `insert_binary` 后未旋转前 `get()` 可读到 buffer_compact 数据（点查穿透 buffer） | 数据路径/行为 | original: `pks_backend/get.rs` + PAX 引擎 | ✅ 保留 | ✅ `data_correctness_tests.rs:45 pax_get_returns_buffer_compact_before_rotation` | 保留 |
| DC-02 | PAX 未旋转状态下多次 insert_binary 仍可点查（buffer 累积不丢失） | 数据路径/行为 | original: `pks_backend/get.rs` | ✅ 保留 | ✅ `data_correctness_tests.rs:70-85`（循环插入 key=2..10 后查 key=5） | 保留 |
| DC-03 | PAX `get()` 同 key 同时存在于 JSON buffer 与 buffer_compact 时，优先返回 buffer_compact 最新值 | 数据路径/优先级 | original: `pks_backend/get.rs` | ✅ 保留 | ✅ `data_correctness_tests.rs:90 pax_get_prefers_binary_buffer_over_json` | 保留 |
| DC-04 | Bitcask `update_binary` 写入与旧值完全相同时，跳过空 WAL 写入（数据未丢失 + count 不变） | 数据路径/优化 | original: `bitcask/engine.rs` | ✅ 保留 | ✅ `data_correctness_tests.rs:125 bitcask_update_binary_skips_identical_value` | 保留 |
| DC-05 | Bitcask 空更新后真实更新仍生效（DC-04 的对照组） | 数据路径/回归 | original: `bitcask/engine.rs` | ✅ 保留 | ✅ `data_correctness_tests.rs:152-167`（更新为 bob 后读到新值） | 保留 |
| DC-06 | `compute_zone_map(data)` 正确计算 min/max/null_count/distinct_count（Int64 列） | 数据路径/统计 | original: PAX zone map 计算 | ✅ 保留 | ✅ `data_correctness_tests.rs:172 zonemap_compute_records_correct_min_max` | 保留 |
| DC-07 | ZoneMap 含 null / 重复值 / 极值的精确统计（null_count=1, distinct_count=4） | 数据路径/边界 | original: PAX zone map | ✅ 保留 | ✅ `data_correctness_tests.rs:174-190`（精确数值断言） | 保留 |
| DC-08 | Bitcask `noop_skip_count()` 计数器精确递增（5 次空更新 +5） | 数据路径/可观测 | original: `bitcask/engine.rs`（Plan 3 新增计数器） | ✅ 保留 | ✅ `data_correctness_tests.rs:198 bitcask_update_binary_noop_increments_skip_counter` | 保留 |
| DC-09 | 真实更新后 DirectIndex 刷新到新 offset，后续空更新仍跳过（Plan 3 幂等性修复回归） | 数据路径/回归 | original: `bitcask/engine.rs` | ✅ 保留 | ✅ `data_correctness_tests.rs:256-265`（真实更新后空更新计数器 +1） | 保留 |
| DC-10 | 见 crud.md CRUD-04/05/08/10/13/15：二进制 API 数据路径（insert_binary/get_raw/update_binary/delete_binary/scan_raw） | 数据路径/public API | original: `pks_backend/*.rs` | ⚠️ 同 crud.md（待等价验证） | ⚠️ 见 crud.md | 引用 crud.md |

## 功能保全状态

- 原始功能点总数：9（DC-10 引用 crud.md，不重复计数）
- 当前明确保留：9 / 9（**100% 保留**）
- 明确丢失：0
- Plan 3 修复点：3（DC-04 空更新跳过 / DC-08 计数器 / DC-09 幂等性回归）
- 测试覆盖：9/9 全部覆盖（5 个测试，部分测试覆盖多分支）

## 覆盖率门禁状态

- 原始功能点总数：9
- 当前明确保留：9
- 明确丢失：0
- 测试覆盖：5 个测试覆盖 9 个功能点（DC-02/05/07 为同一测试内的子断言）
- 当前门禁：⚠️ 行为覆盖已达标，但未通过。
  1. 未提供基于原始源码的代码覆盖率报告；
  2. **核心模块（engine 数据路径）覆盖率门禁 ≥99%**（铁律 23 决策 4）；
  3. 须补 `cargo tarpaulin` / `cargo llvm-cov` 报告。

## 审核者补充场景（待补测）

> 审核者基于存储引擎/列存/崩溃恢复经验补充，执行者须返补。engine 数据路径是数据库正确性的生命线。

### PAX 引擎数据路径

1. **PAX buffer 旋转触发**：DC-01/02 测"未旋转"，须补"达到阈值触发旋转后"点查仍正确（buffer → ColumnBlock → 旋转回 Row）。
2. **PAX 旋转边界**：buffer 容量 = N 时，插入 N-1 / N / N+1 行的旋转行为精确测试。
3. **PAX 列式 ZoneMap 剪枝**：DC-06/07 测统计正确性，须补"扫描时利用 ZoneMap 跳过不可能命中的数据块"（Aeris Filter 优化）。
4. **PAX 不同列类型 ZoneMap**：DC-06 只测 Int64，须补 String / Float / Bool / Null 列的 zone map。
5. **PAX 列式投影扫描正确性**：只读部分列时，行重建的 key 对应关系正确（不串列）。
6. **PAX buffer 与 ColumnBlock 混合扫描**：部分数据在 buffer、部分已旋转，scan 应合并两者不丢不重。
7. **PAX 删除后 buffer 一致性**：删除 buffer_compact 中的 key 后，get 返回 None，scan 不含该行。

### Bitcask 引擎数据路径

8. **Bitcask update_binary 部分字段相同**：values 中某字段相同、某字段不同，应只写变化字段（或整体重写，须明确语义）。
9. **Bitcask 空更新计数器溢出**：noop_skip_count 累积到 u64::MAX 后的行为（回绕或饱和）。
10. **Bitcask DirectIndex 一致性**：DC-09 测真实更新后刷新，须补"多次真实更新交替空更新"的计数器精确序列。
11. **Bitcask 崩溃恢复**：写入后未 flush 直接 drop，重新 open_path 后数据完整性（WAL 恢复）。
12. **Bitcask region merge**：region 满触发 merge 后，历史 key 仍可查（DC 系列未测 merge 路径）。
13. **Bitcask GC 后数据可见性**：GC 清理过期数据后，活 key 不被误删。

### 双引擎协同

14. **PAX ↔ Bitcask 数据等价**：同一份数据经 Bitcask（行式）与 PAX（列式）写入，读取结果完全一致（行式 vs 列式等价）。
15. **写入路径旋转不变性**：Row → Buffer → ColumnBlock 旋转过程中，任意时刻点查结果一致（旋转原子性）。
16. **并发写入数据正确性**：多线程并发 insert_binary 不同 key，全部可见且无交叉污染。
17. **并发读写一致性**：写入过程中并发 get，应读到一致快照（不读到半写行）。

### 类型边界

18. **CompactValue 极值**：I64::MAX / I64::MIN / 空 String / 超长 String / NaN Float 的二进制路径往返。
19. **key 边界**：key = 0 / key = i64::MAX / 负 key 的点查。
20. **null 值列式统计**：全 null 列的 zone map（min/max 为 null，null_count = N，distinct_count = 0）。

### 引用 crud.md 的等价验证

21. **DC-10 全量回归**：crud.md 中 CRUD-04/05/08/10/13/15 六个二进制 API 的等价验证，须在数据正确性层面补"二进制路径 vs JSON 路径结果一致"的对照测试。
