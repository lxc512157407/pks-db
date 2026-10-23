# Plan 38 蓝图：盘格式 v5 定宽列编码--解压税的釜底抽薪（v2 定稿）

> 状态：v2 定稿（2026-08-27，经上帝视角代码级审计后重写）→ **终验回填（2026-09-24）：S1 已落地**（见 §9 追记：FORBP 写/读全链 + 双测试门在库 `pax_io_v5.rs`、SF=300 e2e 22✓、SF=1000 物化 6 亿行）；后续格式演进由 plan46 冻结口径接管（该文件头注释现为 plan46 §4.1-4.3 口径），本头部状态行此前未随 §9 落账更新。
> v1 的三处硬伤已在 §1 修正，本版所有收益数字按**压缩态字节占比**重算。
> 前置实测锚点见 `plan29-streaming-execution.md` §9。

## 1. v1 硬伤修正记录（审计结论，防复踩）

| # | v1 断言 | 代码审计结果 | 修正 |
|:---|:---|:---|:---|
| 1 | "S1 字典编码串列 -> Q1 降到 3000ms" | **收益高估 ~10x**：l_returnflag/l_linestatus 原始只 1B/值，zstd 后占压缩态仅 ~5%（1B 列压无可压）；3985ms 解压相里串列份额 ≈ 212ms | S1 主靶改为 **Decimal 定宽列**（占解压成本 84%），串列字典降级为顺带 |
| 2 | "判定信号用 zone_map.distinct_count" | **恒 0**：PAX 写路径 `pax_table_write.rs:523` 明注"延迟计算（PAX 路径不依赖 distinct_count）"；只有 columnar_store 兼容路径的 `zone_map.rs:74` 会算 | 判定改**列级一遍 min/max/distinct 扫描**（写块时本来就在遍历值） |
| 3 | "pax_stream.rs 不存在需另寻物化 writer" | 实存于 `utils/pax_stream.rs`（`PaxStreamTableWriter::push_row` 攒块 -> `write_pax_block_with` -> `try_build_v4_frame`） | 写路径盘点已补（§4） |

**修正后的靶心认知**：Q1 投影 7 列里 4 个 `Decimal(15,2)` 列占解压成本 **84%**--
i128 16 字节存一个 2 位小数的 `l_discount(0.00~0.10)`，14 字节是纯零。
这不是"压缩器选型"问题，是**表示宽度**问题。FOR+bitpack 直接把 16B -> 4~6bit。

## 2. 病灶定性（实测证据链，不变）

| 实测 | 数字 | 出处 |
|:---|:---|:---|
| Q1 分相 | 解压 3985ms(80%) / 转换 769ms(15%) / Arrow 239ms(5%) | q1_q6_phase_timing（SF=50 v4d，缓存关） |
| 块内列级 rayon | 3985->5653ms 证伪回滚 | plan29 §9.3 |
| 批内块级并行 | 单消费者 3967ms 恢复 | plan29 §9.2 |
| zstd 有效带宽 | Q1 投影 ~0.17GB/s（含展开） | 1.13GB×60% / 3985ms 推算 |

## 3. 顶论弹药（不变，出处已核验）

BtrBlocks(SIGMOD'23 级联选型) / ALP(SIGMOD'24 Best Artifact，浮点切整数部)
/ CIM-CDD+FastLanes(VLDB'24，编码域直接算) / DuckDB 1.2+（zstd 降级为长串兜底）。
共同主线：**逐列轻量编码全家桶替代单一 zstd；zstd 只留长尾。**

我们与顶论的特殊差异：TPC-H 的 numeric 全是 `Decimal(15,2)`（i128），
**比 ALP 的 F64 场景更简单**--本来就是定点整数 ×10²，直接 FOR+bitpack 即可，
无需 ALP 的自适应切分。ALP 留给真正的 F64 列（S3 可选）。

## 4. 真实写/读路径盘点（代码级，改动面锚定）

```
写：PaxStreamTableWriter::push_row (utils/pax_stream.rs)
      -> chunk.flush_buffer() 攒 1024 行块
      -> write_pax_block_with (pax_io.rs:442)
           -> try_build_v4_frame(col)              ← 唯一改造点 A
                -> typed_fixed_raw: TypedColumn -> (phys, width, 裸LE字节)
                -> write_region × N                ← 每个 region zstd L3（≥1KB 才压）
                -> 帧尾 zone_map
读：read_pax_block_parallel (pax_io_column.rs:104)
      -> enc_tag == 6/7 -> read_column_block_from_slice
           -> read_v4_fixed_column: read_region×3 + fixed_raw_to_typed  ← 改造点 B
      -> gather_typed_column / shared_chunk_column (pax_table_scan.rs)   ← 无需动
```

关键结构事实：
- **phys 是 u8 变体号**（pax_io.rs 常量区），新编码 = 新 phys 值，老文件照读、
  新文件老二进制报"unknown phys"（显式错误优于静默错读）；
- **v4 帧内 region 是通用容器**（`[is_comp][raw_len][comp_len][payload]`），
  bitpacked 数据可以**不压缩直存**（is_comp=0, memcpy 级读）或按需 zstd--
  即：**新编码与 region 压缩正交，零冲突**；
- `typed_fixed_raw` 输入是 `TypedColumn`（I64/F64/Decimal128(Arc<Vec<i128>>)...），
  FOR+bitpack 在此处对 i128/i64 做一遍 min/max/位宽计算即可，**无需碰 ColumnBlock
  内部表示**（盘上编码与内存 TypedColumn 解耦）；
- 旧 tag 流路径（enc_tag 0~5）已带 `Encoding::{BitPacked,RLE,Dictionary}` 枚举但
  **读写两侧都未真实现**（写侧 `col.get(i)` 逐值写、读侧 `parse_uncompressed`
  逐值读，encoding 只是元数据摆设）--不修旧路，新编码只做 v4 phys。

## 5. 两阶段路线（v2 修正版）

### S1 主刀（1-2 天）：`PHYS_DEC128` 定宽列的 FOR+bitpack 编码

**新 phys：`PHYS_V5_FORBP`**（值域 `[base:i128][bit_width:u8][bitpacked 码流]`，
bit_width=0 表示 RLE 全同值）：

- 覆盖 `TypedColumn::Decimal128 / I64 / Timestamp / Date`（同为定宽整数族）；
- 写侧（改造点 A）：`typed_fixed_raw` 分支内先扫一遍 min/max/null 计算位宽
  （值域 ≤6bit 就 bitpack，>56bit 保留原 PHYS_DEC128 16B 直存走老路）；
- 读侧（改造点 B）：`fixed_raw_to_typed` 加 `PHYS_V5_FORBP` 分支，SIMD 移位
  展开（`u128 >> (shift*i) & mask`，或按 64bit 车道展开）；
- null 语义不变（帧头 validity region 照旧）；
- **TPC-H 直接受益列**：l_quantity(6bit)/l_discount(4bit)/l_tax(4bit)/
  l_extendedprice(20bit)/l_shipdate 若存 I64(8bit 日期差)。
- **顺带**（半行代码）：Str 列 distinct ≤255 时字典化（u8 码 + 帧尾字典 region），
  串列本就只占 5%，收益小但白拿。

**判定逻辑（修正版）**：写块时对定宽列**单遍 min/max 扫描**（值已在手上，
一遍 `iter().min_max()`），位宽 < 原宽×8×0.6 即启用；不用 distinct_count（恒 0）。

验收（量化门，过不了即回退）：
- `pax_v2_v4_diff` 扩展 v5 帧值级对拍（新增 phys 的 roundtrip fuzz ≥ 1000 case）；
- SF=50 重物化后：`q1_q6_phase_timing` Q1 投影**解压相 3985ms -> ≤1200ms**；
- Q1 端到端（q1_breakdown）**5000ms -> ≤2500ms**；
- 体积：4 个 dec 列 16B->2~3B 均值，lineitem.pax 预计 1.13GB -> ~0.5GB（缩小，
  不只是持平）；
- 22 查询 e2e（夜间 SF=0.5 爬梯）几何平均对比存档。

### S2 收尾（+2-3 天）：残量列与兜底规则

- `l_shipdate` 若为 VarStr 存储则先做 str->date 编码转换（写侧 FieldType 感知，
  Date 列不落 VarStr）；日期域 FOR(1992-1998, ~2200 天 -> 12bit)；
- 串列高基数（comment）**保留 zstd**（DuckDB 同款兜底规则：长尾列不值得编码）；
- `PHYS_V5_RLE`：全同值/低波动列（linestatus 2 值的整块同值情况）；
- marker codec 版本位 +1 驱动夜间重物化（`benches/tpch_dataset.rs:38` 的
  `codec: String` 字段现成，改 "v5forbp"）。

### S3 远期（立桩不做）：编码域计算 + ALP + FastLanes

触发条件：S2 落地后分相复测解压相仍 > 500ms 且有明确单列热点。
候选：F64 列 ALP（Rust crate）/ CIM-CDD 式码上等值过滤/聚合下推。

## 6. 回退开关与风险清单

| 风险 | 缓解 |
|:---|:---|
| 新 phys 写坏值 | 值级对拍（v2_v4_diff 扩展）+ fuzz 1000 case 门禁；失败即回滚 phys 分支 |
| 老二进制读新文件 | "unknown phys" 显式报错（现状即如此），重物化 marker 切换全库一致性 |
| 写侧 min/max 扫描增加物化耗时 | 单遍 O(n) 与既有 zstd 压缩同量级，实测 <5% 影响；夜间物化窗口无感 |
| bitpacked 展开慢于预期 | SIMD 64bit 车道实现 + 对拍解压微基准（pax_transcode 工具改造复用） |
| 同事 WIP 冲突（pax_io*.rs 热区） | 动前双查（git status + tasklist 查空两次）；pax_io_column.rs 本 session 已改过无冲突 |

**总回退策略**：新 phys 全部失败 = 物化 marker 版本位退回 = 数据集自动用旧
编码重物化，**引擎代码零残留**（读侧 unknown phys 分支保留即天然后退门）。

## 7. 预期收益汇总（v2 修正口径，SF=50 Q1）

| 阶段 | 解压相 | Q1 端到端 | 对 MemTable 地板 86ms |
|:---|:---|:---|:---|
| 现状 | 3985ms | ~5000ms | 58x |
| S1（4 dec 列 FOR/bitpack + 串字典） | ~640ms | **~1650ms** | ~19x |
| S2（+shipdate FOR/RLE） | ~200ms | **~1200ms** | ~14x |
| S3（编码域计算，远期） | ~0 | <600ms | 个位数 |

> 数字是分相占比的工程推演（假设：bitpack 展开 memcpy/SIMD 级、转换/Arrow 相
> 不变），落地后以 q1_q6_phase_timing 实测为准修正。**与 v1 的差异**：v1 把
> 串列字典当主刀（收益虚高 10x）；v2 主刀是 Decimal 定宽列（占 84% 成本），
> 这是审计后按字节占比算出来的真靶心。

## 8. 边界声明

- 执行层/DataFusion 零改动（ChunkColumn 接口不变）；
- plan27/32 零拷贝共享不受影响（内存 TypedColumn 表示与盘上编码正交）；
- plan36 marker 复用机制直接受益（codec 版本位驱动重物化）；
- plan29 §9.4 的"LZ4 A/B"被本计划取代（FOR/bitpack 在数值列上严格优于换 LZ4）。

## 9. S1 落地状态（2026-08-28 更新）

- **已入库**（22bd43f4 读路径簇）：v5 FORBP 写/读全链（`try_build_v4_frame`
  优先 FORBP → `read_v5_forbp_column`），PHYS_I64/I32/U64/U32/Date/Time/
  Timestamp/Decimal128 全变体覆盖。
- **双测试门**：`pax_v5_forbp_tests` 9 项块级 roundtrip（null/bw=0/跨零/
  跨字节边界/Decimal Q1 场景/宽域回落负例）+ `pax_lazy_tests` 流式 writer→
  lazy 扫描 e2e 差分（盘上 enc_tag 字节审计 + 逐值对拍 + eager 对拍）。
- **生产验证**：GEN_VERSION v2 后 SF=3/100/300/1000 四档数据集全量 v5 帧
  （Date32 列走 PHYS_DATE 定宽 4B），SF=300 e2e 22✓、SF=1000 物化 6 亿行
  2.46h。
- **§11.7 险笔**：SF=100 首轮 18✗ 一度疑似 v5 帧缺陷——盘上字节级审计
  （scripts/verify_forbp.py）+ 旧格式数据集决定性实验洗清；真凶是 lazy 流
  TLS 混流（plan29 §9.5）+ $eq 过滤器静默丢失（plan36 §11.7）。
- **待测**：S1 的量化验收（Q1 解压相 ≤1200ms）尚未跑 q1_q6_phase_timing
  实测——归 plan39 S0 分相重测一并执行。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-storage/examples/decode_lane_probe.rs:1`
  - `crates/pks-storage/tests/pax_v5_forbp_tests.rs:1`
  - `crates/pks-storage/src/pax_backend/utils/pax_io/encoders.rs:1`
- **登记册 note**：S1落地(终验回填);S2/S3延后
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

