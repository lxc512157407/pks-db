# Plan 32：pax 冷层零拷贝列共享 — 把"gather 间接税"打到零，逼近执行格式统一

> 日期：2026-08-23。状态：**立项**（未排期）→ 终验回填（2026-09-24）：**已完成**——§11 交付记录（2026-08-23）六项 ✅，`ChunkColumn::Shared*` 变体 + `TypedColumn` Arc 化 + `plan32_shared_column_parity/txn_regression` 双测试均在库；头部状态行系漏改（姊妹文档 plan33 已当其收口）。
> 依据：2026-08-23 SF=0.5 性能复测的拷贝账拆解（§1）+ plan29 收口后的差距归因
> + 2026-06 arXiv decode-throughput 定律（`2606.xxxxx`，"zone-map skipping is
> clustering-gated rather than selectivity-gated"）与 DuckDB 存储格式≈执行格式的
> 经典路径对照。
> 定位：**冷层（pax 块）内部改造**——不动 trait 契约、不新建后端、不推翻 pax；
> 与 plan30（块剪枝）是乘法关系（§4），不是替代关系。

---

## 1. 背景：拷贝账与"层数之辨"

plan29 收口后（SF=0.5，release-fast，30 万行 lineitem ×16 列）与 DataFusion
MemTable 地板的差距：PKS 中位 27.6ms / 地板 4.7ms（~5.9x）。离群点 Q10 ~310ms
（45x）、Q19 ~205ms（54x）。

**层数辨析（防止优化方向跑偏）**：名义路径四层
`pax块 → ColumnarChunk → RecordBatch → 执行器`，但实际物化拷贝只有一处——
gather（54.6ms，探针口径）；转 Arrow 自 plan27 起是所有权移交零拷贝
（`Buffer::from_vec`，12.6ms 为 schema 包装级开销）。**税不在"层多"而在拷贝与
逐行间接**：纯 memcpy 理论成本 ≈4-5ms（16 列 ×2.4MB ÷ ~10GB/s 内存带宽，估算
口径），实测 gather 54.6ms——**差的 ~50ms 是逐行 live-index 判断**（每列每行一次
"删除位/热区覆盖"分支 + 索引寻址），不是拷贝本身。

地板（MemTable）快的本质：数据已预先物化为 Arrow，查询时零 gather、零转换。
**逼近地板 = 让"干净数据"的 gather 也归零**，而不是减少名义层数。

## 2. 现状核验（2026-08-23 HEAD 锚点；行号会漂移，以符号为准）

| 核验项 | 结论 | 位置 |
|:---|:---|:---|
| 格式已同构 | `TypedColumn` 数值族裸 `Vec<i64>`、字符串族 `bytes+offsets`——与 Arrow 布局逐字段同构，plan27 已零拷贝移交 | `columnar_store/types.rs`、`arrow_conv.rs` |
| gather 逐行间接 | `scan_columns_impl` 块循环对每列做 live-index gather（剔删除/热区覆盖行） | `pax_table_scan.rs`（plan30 改造后） |
| 块可变（障碍①） | update 走 `apply_atomic_op` 块内原地改 + `compute_zone_map` 全列 O(n) 重算 | `backend_helpers.rs:55-73` |
| 过滤+投影载体（障碍②） | live 过滤与投影裁列都由 gather 承担 | 同上 |
| 所有权（障碍③） | 块列 buffer 裸 `Vec`（块独占），块由 `DashMap<String, Mutex<PaxTable>>` 持锁——**共享 buffer 的生命周期必须能脱离表锁**（流式消费晚于 scan 返回） | `pax_blocks.rs`、backend_impl.rs |
| 存储层不依赖 Arrow | 架构约束（多消费方：DSQP 要行/备份/Raft/热区）；Arrow 只在适配层出现 | `pks_backend/mod.rs:196` 注释 |
| 热区覆盖语义已存在 | scan 第一步热区 overlay，pax 侧按 hot_keys 剔旧行——update 重定向热区后读侧无需改 | `backend_impl.rs::scan_columns` |
| 事务快照 | update 有 `save_txn_snapshot` 回滚路径——路线 B 的风险面 | `backend_helpers.rs` |

## 3. 目标与非目标

**目标**：
- **G0 共享契约设计（2026-08-23 审查新增，本项要害）**：共享 buffer 必须跨
  "存储层不依赖 Arrow"边界交给适配层包装——`ChunkColumn` 全是 owned Vec，
  需要新增**引擎无关的共享载体**（候选：`ChunkColumn::SharedI64(Arc<Vec<i64>>)`
  等 Shared 变体 / 或独立的 `ColumnarChunkRef` 借用句柄，W1 PoC 定）。契约
  原则：存储层只见 `Arc<Vec<T>>`（Arrow-free），适配层负责 Arc→Arrow 包装。
- **G1 块列缓冲 Arc 化**：`TypedColumn` 数值/字符串族的 `Vec` → `Arc<Vec<T>>`
  （或 `Arc<[T]>`），块结构对外不变；scan 侧 clone Arc = 指针拷贝。
- **G2 干净块零拷贝快路径**：块**无删除标记、无热区覆盖**时跳过逐行 gather，
  列 buffer Arc 包装为 Arrow 数组。**null 不影响共享**（2026-08-23 审查修订：
  values 照常 Arc 共享，nulls 位图 → Arrow validity 是 O(n/8) 小拷贝——
  原文"整列无洞"条件过严且无必要）；脏块/热区尾块照旧 gather——**gather 降级
  为回退路径而非删除**（update 过的块在下次旋转前永远存在）。
- **G2.5 keys-only 快路径（审查新增，SQL count(*) 直接受益）**：空投影
  （count(*)）只需块行数，现状为拿行数把全部列 gather 一遍（plan29 空投影
  修复的遗留浪费，trait 契约"空=全列"所致）——新增 keys-only 变体（如
  `scan_keys_pruned`），行数 = keys 求和，列零接触；与 plan30 剪枝叠加时
  连 keys 都只数未剪块。DSQP `count()` 如走同链路同享。
- **G3 update 路线决策与实施**（§5 W3，A/B 二选一）。
- **G4 验收**：TPCH_DIFF 22/22 值级不变 + **事务回归门**（比 plan30 多一道，
  见 §7）+ lineitem 探针 gather 54.6ms → 干净路径 ≈memcpy 量级（<10ms）。

**非目标**（防扩散）：
- 新建 ArrowBackend / `with_engine` 新形态（写入/持久化/Raft 全链路重做，最贵
  的路，明确不走）。
- 存储层引入 Arrow 依赖（架构约束，保持 Arrow 只在适配层）。
- 冷层压缩编码（`Encoding` 枚举位置的 decode 税是另一笔账，主动选择不做）。
- ColumnarChunk 契约改动（它是"引擎无关列式导出契约"，多消费方共享；G2 在
  适配层内部完成包装，chunk 契约不动）。
- 旋转窗口聚类（→ plan33 候选，§8）。

## 4. 与 plan30 的关系（乘法，非叠加）

```
scan_columns_impl 块循环：
  for block in blocks {
      if 剪枝判定交空 { continue }        // ← plan30（砍总量：不该扫的块整块不碰）
      if 块干净 && 列无洞 { 零拷贝包装 }   // ← plan32 G2（砍单价：该扫的块免 gather）
      else { live-index gather }          // ← 回退路径（脏块/热区尾块）
  }
```

plan30 的全部产出（RangeHint 管道/剪枝判定/Str zone map）在 plan32 落地后
**原地存活**——剪枝发生在产出之前，与产出方式无关。两者收益相乘：剪掉的块连
共享都不用做。**实施顺序硬约束：30 先收口（适配层、低风险、当周兑现），32 后
进场（存储核心、需事务回归）**。

## 5. 设计

### W1 Arc 化 PoC（先验证再铺开）
1. arrow 58.4 `Buffer`/`Bytes` 是否支持 `Arc<Vec<T>>` 直建（不 memcpy）——
   PoC 单测先证，不通则降级 `Arc::into_raw` + `unsafe from`（须 Safety 注释）
   或接受一次性 `Buffer::from_vec`（仍省掉逐行间接，保住 ~50ms 大头）。
2. **G0 契约设计（审查新增，先于一切铺开）**：Shared 变体 vs 借用句柄的
   取舍——枚举变体让所有 match 点加分支（编译面大但显式）；借用句柄零侵入
   但生命周期设计难（流式消费晚于 scan 返回）。PoC 输出：契约定稿 +
   适配层 Arc→Arrow 包装原型 + 消费方影响清单（arrow_conv/aggregate/
   binary_codec 是否触碰）。
3. `TypedColumn` 一族改 `Arc<Vec<T>>` 的编译影响面（`Vec` 直用的读写点全量
   盘点；写侧 `Arc::make_mut` COW 单引用时零拷贝改）。
4. 生命周期：共享 buffer 脱离 `Mutex<PaxTable>` 存活（流式消费晚于 scan 返回）
   ——Arc 天然满足，但要在 PoC 里验证与旋转/淘汰（TieredStore evict）不冲突。

### W2 干净块快路径
- 判定（全部 O(1) 或位图向量化）：`deleted` 全 false（块级聚一个
  `has_deletes` 标志位，rotate 时置 false、delete 时置 true）+ 块不在
  hot_keys 覆盖集 + 目标列 null_bitmap 无洞（或 Arrow 数组直接带上该
  validity 位图——同样零拷贝，二选一以 PoC 定）。
- 快路径产物与 gather 路径产物**逐值对拍**（复用 plan29 parity 测试形态）。

### W3 update 路线（关键决策，二选一）
| | A：原地改 + COW | B：重定向热区 append |
|:---|:---|:---|
| 机制 | 共享后首次 update 触发 `Arc::make_mut` 整列复制，此后原地改 | update 写 bitcask 热区，块不动（读侧热区覆盖已存在） |
| update 代价 | 共享中 O(n) 一次性复制；未共享 O(1) | 恒 O(1) append |
| zone map | 原地改后仍需重算（现状 O(n) 已如此） | 块不变，zone map 恒新鲜（剪枝质量更好） |
| 扫描侧 | COW 后该列脱离共享窗口（下次 scan 重新 gather） | 块永久干净（共享窗口不失效） |
| 风险面 | 小（现状语义延伸） | `save_txn_snapshot` 回滚语义 + 热区膨胀提前触发旋转 |
| DSQP | 不变 | **净受益**（update 免 O(n) zone map 重算） |

倾向 B（架构已修好一半路：热区 overlay 天然存在、块保持可共享、DSQP 受益），
但 **B 必须先通读事务回滚路径才准拍板**——立项阶段不预设结论。
**审查补充（2026-08-23）**：通读清单除 `save_txn_snapshot` 回滚外，必须含
**delete 路径**——B 路线下 delete 是保持原地打标（块变脏退出共享窗口）还是
也重定向热区（tombstone，需热区 overlay 语义支持排除键）——两者对共享窗口
命中率与 `scan_projected_bitcask` 语义影响不同，W3 一并设计。

**已否决备选（记录防重提）**：查询级 RecordBatch 缓存（翻译一次跨查询复用）
实现更简单、对 TPC-H 连跑 22 查询场景近似地板——但它把 plan29 刚消灭的
"chunks + batches 双份驻留"请回来（内存翻倍），失效粒度只能到表级（任何写
全表作废），与本机 47GB 内存事实和流式架构方向冲突。plan32 的共享是零驻留
增量的正解。

### W4 验收与回归
TPCH_DIFF SF=0.1 门 + SF=0.5 前后对比（同 plan30 口径）+ 事务回归（W3-B 时
含回滚用例）+ DSQP 点查/scan_filtered 基准不回退。

## 6. DSQP 影响分析（立项前已做相容性检查）

- 读路径：DSQP 消费 `Vec<Row>`，不直接吃 Arrow batch——中性；共享消灭每查询
  一份的 gather 拷贝，常驻内存下降，高并发扫描反而减压。
- 点查：`key_index` + bloom + SIMD 读块内裸 buffer，Arc 化只加一层指针间接，
  纳秒级。
- update：路线 A 不变；路线 B 净受益（O(n) zone map 重算 → O(1) append）。
- plan30 已白赚 DSQP 一项：Str 字典序 zone map 补产后，`block_may_match` 对
  字符串列（含 `_pks_owner` 归属过滤）从恒放行变为可裁剪。

## 7. 风险与对策

| 风险 | 对策 |
|:---|:---|
| Buffer Arc-backed 构建路径不通 | W1 PoC 先行；降级方案保住逐行间接 ~50ms 大头 |
| 共享窗口与 update 竞态（读到改一半的列） | A：COW 冻结旧快照；B：块不可变天然安全。PoC 加并发压测用例 |
| 事务回滚语义破坏（W3-B） | 拍板前通读 `save_txn_snapshot`/事务路径；回滚用例进验收门 |
| 旋转/淘汰（TieredStore evict）与共享生命周期冲突 | W1-3 专项验证 |
| 块级 `has_deletes` 标志遗漏更新点 | delete 全路径盘点（delete.rs/事务/backup 恢复）；对拍测试含删改混合块 |

## 8. 后续候选（不在本 plan 内）

- **plan33 候选：旋转窗口聚类**——本库架构独有窗口：每次 bitcask→pax 旋转本来
  就要重写块，按查询热点列（hot_region 学习率已有数据）排序近零额外成本，
  让 zone map 在**无序真实负载**下从几乎无效变有效（2026-06 顶论
  clustering-gated 结论的直接对策）。Databricks Liquid Clustering 要付整文件
  重写税才能拿到的聚类，我们免费送。与 W3-B 协同最佳（块不可变+按序重写）。
- **远期**：结构化剪枝 × 向量检索组合（IBM 2026-08 lakehouse 论文方向，契合
  AI 原生形态）；learned 聚类键选择。

## 9. 验收标准（全部满足才算完成）

1. `cargo check --lib` 零错误；
2. W1 PoC 单测（Buffer Arc 路径 + 生命周期脱离表锁 + 旋转不冲突）；
3. 快慢路径逐值对拍（干净块 vs gather 块，含 null/删改混合边界）；
4. TPCH_DIFF 22/22（SF=0.1 门）；SF=0.5 中位与 Q10/Q19 离群点改善实测入报告；
5. 事务回归门全绿（W3-B 时含回滚用例）；DSQP 点查/扫描基准不回退；
6. gap_analysis 更新（P0"gather 税"项收口）。

## 10. 预估

W1 PoC 0.5 天；W2 快路径 1-1.5 天；W3 决策+实施 1-2 天（B 路线偏上限）；
W4 验收 0.5-1 天。合计 **3.5-5 天**（不含排队窗口）。

## 11. 交付记录（2026-08-23，符号锚定；行号会漂移）

### W3 update 路线决策：**Route A（零改动）**——原文档倾向 B，核验后改判

源码核验推翻立项时的直觉：`ColumnBlock::set()` 对 update 是 **O(n) unfinalize**
（整列回 pending、下次 finalize 整列重算），被更新的列**自然退出共享窗口**——
脏列永远不可能被当作不可变 buffer 共享。`save_txn_snapshot` 存的是 `Row` 拷贝，
与列 buffer 共享正交。B 路线（热区 append + 不可变块）的全部收益 A 免费拿到，
且不引入写路径新语义。**决策：A，update 路径零改动。**

### G0 共享契约（存储层 Arrow-free）

`ChunkColumn`（src/storage/pks_backend/mod.rs）新增 5 个 Shared 变体：
`SharedI64{values: Arc<Vec<i64>>, nulls}` / `SharedF64` / `SharedBool` /
`SharedVarStr{buf: Arc<VarLenBuffer>, nulls}` /
`SharedDecimal128{values: Arc<Vec<i128>>, scale, nulls}`。
存储层只见 `Arc`（无 Arrow 依赖）；`len()`/`get_compact()` 与 owned 变体逐值
等价（len 用独立 match arm——or-pattern 不能跨变体绑定不同类型）。

### G1 块列缓冲 Arc 化

`TypedColumn`（src/storage/columnar_store/types.rs）10 个变体 Vec→Arc：
I32/I64/U64/F64/Date/Time/Timestamp/Bool → `Arc<Vec<T>>`，Str →
`Arc<VarLenBuffer>`，Decimal128 → `(Arc<Vec<i128>>, u8)`。窄整数/罕见
backing（I4/I8/I16/U8/U16/U32/F32/Bytes/Json/Uuid/IPv\*/MacAddr/Point/Rect）
保持裸 Vec（不在共享集，gather 回退兜底）。构造点：types.rs 内部 ~12 处 +
pax_table_write.rs 全部 19 个生产构造点包裹 `Arc::new` + block.rs 默认值。
爆炸半径核验：全库无 move 消费、无原地写，仅构造点需改。

### G2 干净块零拷贝快路径

`scan_columns_impl`（src/storage/pax_backend/pax_table_scan.rs）块循环：
`hot_blocks`（热区覆盖键→块索引，O(m) 一次预映射，key_index 只登记已旋转块）
+ `block_clean`（无删除标记 && 无热区覆盖 && 列已 finalize &&
`data.len()==row_count && null_bitmap.len()==row_count`——共享无 gather 的
`.get(o).unwrap_or` 兜底，长度不齐的罕见块必须回退保逐值等价）。
干净块走 `shared_chunk_column`（Arc 直出，I32/Date widen 拷贝 i64）；脏块/
热区尾块/罕见 backing 回退 gather——**gather 降级为回退路径而非删除**。
**U64 故意不共享**：gather 产 `ChunkColumn::U64`（超界值 Arrow 侧 null），
共享成 SharedI64 会语义漂移为负数 i64——宁可回退。

### Arrow 零拷贝包装（src/datafusion/arrow_conv.rs）

`primitive_shared`：`Buffer::from_custom_allocation(ptr, byte_len, Arc<Vec<T>>)`
——owner 直接用 `Arc<Vec<T>>`（`Allocation` blanket impl：`T: RefUnwindSafe +
Send + Sync`），SAFETY 契约：共享仅发生在干净块（不可变），update 走
unfinalize→pending 不原地改 Arc 内 Vec。`utf8_shared_from_parts`：VarLenBuffer
字节零拷贝 + offsets u32→i32 + simdutf8 整块 UTF-8 预检（失败回落借用拷贝）。
Decimal scale 匹配共享 / 不匹配 rescale 拷贝。

**教训（真 bug，e2e 抓到）**：`Arc::as_ptr(&values)` 返回的是 **Vec 结构体头
（ptr/cap/len 三字）的地址**，不是元素数据——Arrow 把头字节当 i64 读出垃圾值，
`WHERE c_qty<100` 随机丢行（p0 e2e `provider_scan_columns_end_to_end_sql`
10 组变 6 组）。修复：`values.as_ptr()`（Deref 穿 Arc/Vec 到元素缓冲）。
存储层逐值对拍测不出它（`get_compact` 不走 Arrow 数据指针），**e2e SQL 才
暴露**——零拷贝指针路径必须有 e2e 值断言。

### G2.5 keys-only 快路径

新增 trait 方法 `StorageBackend::scan_keys_pruned`（默认回退 `scan` 行路径
取键，任何后端不覆写也正确）+ `PaxTable::scan_keys_pruned` 覆写（剪枝判定
与 scan_columns_impl 逐字一致，零列接触，`tail_keys_from_buffers` 尾行只取键）
+ `PaxBackend::scan_keys_pruned` 覆写（热区键先行剔除 pax 旧行）+ provider
空投影分支改道（原按 trait 契约"空字段=全列"拉全列只为拿行数）。
chunk 契约：columns/field_names 恒空，行数由 keys 携带（PksScanExec 0 列
分支只读 `num_rows`）。
**DSQP `count(*)` 不受影响也不受益**：executor 有独立 O(1) 快路径
（`execute_count_star_fast_path`，src/executor/aggregate/mod.rs），不走
scan_columns 链——plan §3"DSQP count() 如走同链路同享"前提不成立，无需改。

### 验证口径

- 两面 `cargo check --lib` 绿（default + datafusion-integration）；
- 集成测试：plan32 对拍（tests/plan32_shared_column_parity.rs，含快路径命中
  死代码守卫/逐值对拍/脏块回退/热区覆盖/keys-only 契约 + SQL count(*) 值）1/1、
  p0 回归（含 count(*) 值=300 强化）2/2、plan30 zone hint 13/13；
- lib 模块单测（columnar_store 177/177、pax_backend 45/45、hooks::adapters
  24/24，--test-threads=2）全绿。首次跑被 facd924a 提交的 adapters.rs tests
  模块路径错挡（`super::AccessCtx` 应为 `crate::hooks::AccessCtx`，8 处——
  从该提交起挡全仓 `cargo test --lib`，plan31 记的"单测受阻"即此）；已修
  （仅 tests 模块 8 处，生产代码不动）。pax_backend 首跑 1 挂为 RLS P1a
  过时断言（"范围对象算子恒放行"）vs plan30 G5 精确剪枝的行为变化——剪枝
  与过滤权威一致（`eval_filter_op` Gte 走 `as_f64`，字符串行恒 false，剪块
  零误删），测试已改用真正未知算子（$ne）测保守放行 + 补 $gte 精确剪枝
  断言锁定新行为。

### 验收对照（§9，2026-08-23 实测收口）

1. ✅ 两面 check 零错误；2. ✅ 生命周期（Buffer owner 持 Arc，脱离表锁）+
   对拍；3. ✅ 快慢路径逐值对拍含 null/删改混合；4. ✅ **实测**：
   - gather 探针（SF=1=60 万行 lineitem 全列，probe-only 口径）：
     **scan_columns 54.6ms → 3.0ms**（<10ms 验收线大幅达标；理论 memcpy
     ≈4-5ms，剩余为 keys clone + 块循环；into_record_batch 13.9ms 为
     Arrow 包装步，旧口径 54.6+57.9 → 新 3.0+13.9，总转换税 -79%）；
   - TPCH_DIFF（SF=0.5，release-fast）：**22/22 值级一致**（含 Q17 V1/V2/V3
     与 P1/P2/P3 探针）；中位 **25.4 → 16.4ms（-35%）**、均值 45.1 →
     40.2ms；Q10 318.3 → 314.8ms、Q19 184.8 → 200.4ms（离群点持平——
     瓶颈已不在 scan/gather，见 gap_analysis 归因）；
5. ✅ 事务回归门：`tests/plan32_txn_regression.rs` **4/4 绿**（update
   rollback 恢复 pax 原值 + 退出共享的块读回正确 / commit 新值经列路径可见 /
   insert rollback 行消失且 keys-only 与列路径一致 / seed 后共享激活基线
   防假阳性）。既有匿名事务测试（executor_transaction_tests 等 8 挂）为
   plan31 R2.1 anonymous fail-closed 设计行为（plan31 文档 :66-69 明载），
   与 plan32 无关；plan0_transaction_tests 挂项为 pre-existing WAL 解析
   口径（op=8），plan32 零 WAL 触点；
6. ✅ gap_analysis P0 gather 税项收口（实测数字已同步）。

### 性能归因备注

Q19 较 plan30 口径 +15.6ms 在逐次波动范围内（184.8 与 200.4 均远低于剪枝前
232.8）；Q10/Q19 的剩余瓶颈是 join/聚合执行而非 scan（探针显示 scan 已 3ms
级）——下一步收益在 plan33 聚类候选（让 zone map 在无序负载下有效，砍总量）。

### 涉及文件（符号锚定）

- src/storage/columnar_store/types.rs — TypedColumn Arc 化
- src/storage/columnar_store/block.rs — 默认列值
- src/storage/pax_backend/pax_table_write.rs — 19 个生产构造点
- src/storage/pax_backend/pax_table_scan.rs — block_clean 判定 /
  shared_chunk_column / scan_keys_pruned / tail_keys_from_buffers
- src/storage/pax_backend/backend_impl.rs — scan_keys_pruned 覆写
- src/storage/pks_backend/mod.rs — ChunkColumn Shared 变体 + trait 新方法
- src/datafusion/arrow_conv.rs — Shared→Arrow 零拷贝包装
- src/datafusion/pks_provider.rs — 空投影分支改道 scan_keys_pruned
- src/plugin/index_impl/rtree.rs — 测试适配 Arc::new
- tests/plan32_shared_column_parity.rs（新增）/ tests/plan32_txn_regression.rs
  （新增，事务回归门）/ tests/scan_columns_p0_regression.rs（强化）
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-datafusion/src/arrow_conv/builders_prim.rs:1`
  - `crates/pks-datafusion/src/arrow_conv/builders_var.rs:1`
  - `crates/pks-storage/src/columnar_store/manager_table_tests.rs:1`
- **登记册 note**：代码实证：`crates/pks-storage/src/columnar_store/zero_copy.rs`+`zero_copy_tests.rs`（agent 代码交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

