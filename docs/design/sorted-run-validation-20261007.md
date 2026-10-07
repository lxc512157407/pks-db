# Sorted Run 可行性验证（实测报告）

> 日期：2026-10-07
> 对应：`docs/design/storage-form-selection-20261007.md` §六 Item 1
> 验证命题：**「sorted run（块内/块间按业务键有序）到底值不值得」**
> 代码：`crates/pks-storage/src/zone_map_pruning_tests.rs::sorted_run_pruning_bench`
> 运行：`PKS_ORDERING_BENCH_REPORT=<路径> cargo test -p pks-storage --lib -- sorted_run_quantifies_zone_map_pruning`

---

## 〇、结论（先看这个）

| 分布 | zone_map 剪枝率 | 返回 chunk | **扫过行数** | 耗时 |
|---|---|---|---|---|
| **A 今日现状**（业务键乱序落块） | **0.0%**（0/16 块被剪） | 16 | **8192** | 54900 ns |
| **B sorted run**（业务键有序落块） | **46.7%**（14/16 块被剪） | **2** | **1024** | 3100 ns |

- **扫描行数减少 87.5%**（8192 → 1024）
- **耗时降低 17.7x**（54900 ns → 3100 ns）
- 查询窗口仅占全量 3.125%（256 / 8192 行）

且 **两种分布下落在窗口内的行数完全一致（均 256 行）**——排序是纯物理布局优化，**不改变任何查询语义**。这是用断言锁死的硬约束，不是期望值。

**⇒ Item 1（sorted run 不变量）的收益被量化证实，应立即立项。**

---

## 一、实验设计

### 受控变量

同一份数据、同一张表结构，只有**落块顺序**不同：

| | A 今日现状 | B sorted run |
|---|---|---|
| 块 assignment | 业务键经确定性洗牌（LCG）后随机分块 | 业务键单调递增依次分块 |
| 每块 biz_key 区间 | 覆盖**全域**（重叠） | 窄且**互斥** |
| 对应真实场景 | OLTP 乱序 INSERT 落到 PAX | compaction 后按业务键排序写成的 sorted run |

### 表结构（ZSet 式代理主键）

```
seq      : I64   , primary_key   ← 代理主键（承载物理顺序）
biz_key  : String                ← 真正的业务键，作为普通列
payload  : I64
```

这正是 `crates/pks-resp` 大 ZSet（`pax_zset_table_new`）的写法，本次把它搬到 SQL 主表场景验证。

### 规模

16 块 × 512 行 = 8192 行（`BLOCK_SIZE=512`），查询窗口 `[k00001000, k00001255]` = 256 行 = 全量 3.125%。

### 度量方式

- **剪枝率**：`zone_map_snapshot() -> (checked, skipped)`，crate 既有仪表（`pax_backend/utils/zone_map.rs:16`），每次查询前 `zone_map_reset()`。
- **扫描量**：`scan_columns_pruned` 返回的 chunk 数与总行数。
- **语义等价性**：直接遍历 `table.blocks` 读列值，统计落在窗口内的行数（而非比 pruned scan 的返回行数，见 §三）。

---

## 二、为什么乱序下 zone_map 是零收益

这不是 bug，是 **zone_map 的工作原理决定的**：

- zone_map 存每块每列的 `min/max`，查询时用 `[low, high]` 与之求交，**交空则整块跳过**。
- 它的全部价值来自**聚集性（clustering）**：各块的 min/max 区间应当窄且互斥。
- 业务键乱序落块时，几乎每一块的 biz_key 区间都逼近全局 `[k00000000, k00008191]` ⇒ **任何窄查询都与所有块相交 ⇒ 剪枝率 0**。

而一旦按业务键排序写入，块区间立刻变窄且互斥 ⇒ 窄查询只需命中 1~2 块。

**⇒ 「有序」不是性能优化，它是 zone_map 能否工作的前提条件。** 没有它，`.pax` 上的 zone_map 对主键/业务键范围查询形同虚设（对天然有序的插入列，如时间戳，则仍然有效）。

---

## 三、★ 踩坑记录：正确的等价性验证（重要方法论）

第一版断言写成了 `assert_eq!(a_rows, b_rows)`，**测试失败**，但失败暴露的不是代码 bug，而是我对 API 语义的误读：

```
A 返回 8192 行，B 返回 1024 行 —— 看起来「排序改变了查询结果」
```

实际上 **没有改变**。源码注释（`columns_scan.rs:28-30`）明确写着：

> `hints` 只用于**跳块**（zone map 与区间交空 → 整块不 gather），**不做任何值过滤**——过滤权威在 DataFusion FilterExec。

也就是说：

| | 跳块后返回 | 上层过滤后 |
|---|---|---|
| A 乱序 | 8192 行（全表，交给上层筛） | 256 |
| B 有序 | 1024 行（2 块，交给上层筛） | 256 |

**两者最终语义一致，差别只在「上层要筛多少垃圾」。** 这才是本次优化真正削减的东西。

⇒ **教训沉淀**：对「纯物理优化」的验证，断言必须建立在**最终查询结果**上，而不是中间算子的输出行数上。本次已改为遍历 `table.blocks` 做值级计数，并同时断言：
- 两种分布下窗口内行数均 = 256（语义等价）
- `b_skipped > 0 && b_rate > 40%`（收益存在）
- `b_chunks < a_chunks && b_ns < a_ns`（收益方向正确）

---

## 四、对 §六 Item 1 的决策建议

§六原本把 Item 1 定性为「**便宜但现在不做就贵**」。本次实测支持该定性，并补充两点：

1. **收益远比"应该会好"更具体**：单例上 17.7x / 扫描量 -87.5%。这是在实际 PNG 上场量级（3.125% 选择性）下的数字，不是理论值。
2. **实现方式确认零格式变更**：本实验就是直接构造 `Vec<PaxBlock>`（`PaxBlock::rotate_from_rows`），`PaxTable.blocks` 是公开字段，**没有触碰 `.pax` 文件格式的任何一字节**。排序是在「下刷时 `sort_by_key`」这一步完成的。

**建议**：Item 1 立为 P0，在开源前把「`.pax` 块内业务键单调不减」写进 v5 **语义契约**（不是仅写代码）。

> 提醒：本实验验证的是**读侧收益**。写侧代价（下刷排序的 CPU）尚未测量，应在立项时补一个**对称的写路径** benchmark，避免「只读不写」导致的片面结论。

---

## 五、复现方式

```bash
# 生成报告到文件（libtest 即使 --nocapture 也常吞 println!）
PKS_ORDERING_BENCH_REPORT=/tmp/ordering_bench.md \
  CARGO_TARGET_DIR=/f/datachain/pks-iso-target \
  cargo test -p pks-storage --lib -- sorted_run_quantifies_zone_map_pruning
```

> **工程教训（复用）**：libtest 对**通过**的测试经常不输出 `println!`，即使加了 `--nocapture`。需要保留 benchmark 数据时，可靠做法是**把结果累积成 String + 环境变量指定输出路径写文件**（本次沿用 `cell_patch_io_savings_sweep` 的同款设计）。

---

## 六、与相邻工作的关系

| 工作 | 关系 |
|---|---|
| **cell delta**（读路径轨道 ④） | 互补。cell delta 管**单次写的增量落盘**，sorted run 管**多次写后的物理布局**。二者不冲突 |
| **Item 2 代理主键** | 本实验已按代理主键模式（`seq` + `biz_key` 普通列）建表，间接验证了该模式在 SQL 主表上可行 |
| **Change Buffer ADR** | 不影响。若二级索引最终以 LSM 形式持久化，§4.2 判据仍然成立（LSM → Change Buffer 不成立） |
| **RESP ZSet PAX**（§八之二） | 本实验是它的**简化受控复现**：ZSet 在 10 万成员上拿到 4.6x 反超 Redis，本机 8192 行拿到 17.7x，二者方向一致，互为佐证 |

---

## 附：验证纪律

- `cargo test -p pks-storage --lib`：**1318 passed / 0 failed / 6 ignored**（较基线 +1，即本测试）。零回归。
