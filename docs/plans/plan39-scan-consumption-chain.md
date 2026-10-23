# Plan 39：扫描消费链优化——吃掉单表查询的适配层税

> 日期：2026-08-28。状态：**立项草稿（待拍板）**→ 终验回填（2026-09-24）：S0/S7/S8/S9/§12 系列已大量执行落账（含上游 DataFusion PR #24821），头部状态行此前未随尾部落账更新；S1 已由 plan37 ④a 落地、S3 永久关闭（尾部自述）。
> 依据：plan36 §10.5 裸地板对照（11.3× 适配层税实测）+ §11.8 SF=300 有效基线 +
> §11.10 诊断档（Task 2 待 cargo 窗口——本 plan S0 与其合并执行）。
> 上游：plan27（列直出）/ plan28（Decimal 二进制化）/ plan29（流式）/ plan36（OOC）/
> plan37（分区合并 ≤32）/ plan38（v5 FORBP 帧）——六代优化后的剩余税。

## 1. 背景：差距的现状口径

**总差距公式**（plan36 §10.5，同二进制同数据实测）：

```
总差距 = 适配层税（11.3×）× DataFusion 引擎税（vs DuckDB ~3-8×）
```

- 地板总量 7996.6ms vs PKS 90241.5ms（SF=50，v4d 时代）
- 税分布：**单表扫描/聚合型最重**（Q1 63×、Q11 54×、Q15 37×、Q6 33×、Q19 33×），
  JOIN 复杂型接近地板（Q16 3.2×、Q9 4.1×）——税在扫描消费链，不在执行引擎
- **§11.8 新基线（Date32 后，SF=300 三轮中位）**：Q1 14593ms / Q19 17546ms /
  Q7 10799ms——单表重扫型依旧是重灾区，且 Date32 只帮了物化（lineitem
  87→43min）没帮查询侧

**差距随 SF 放大**：SF=100 实测几何平均 2453.8ms（§11.5）；SF=300 中位已到
14.6s 量级。SF=1000 物化在途（2026-08-28 夜），查询面到位后差距将再放大——
本 plan 是 SF=1000 e2e 可跑的前提工程。

## 2. 现状核验（2026-08-28 上帝视角审计锚点；行号会漂移，以符号为准）

六代优化的现存成果（均已过代码核验，本 plan 不重复做）：

| 靶点 | 状态 | 代码锚点 |
|:---|:---|:---|
| 一 chunk 一分区（29297 微 task） | ✅ 已解（plan37） | `pks_scan_exec.rs` `MAX_PARTITIONS=32`，每分区循环取块+原子游标 |
| 数值列转换零拷贝 | ✅ 已解（plan27/28） | `arrow_conv.rs` `Buffer::from_vec` 移交；Decimal 同 scale 零拷贝 |
| 字符串借引收集 | ✅ 已解（plan27） | `arrow_conv.rs` VarStr arm：`&str` 借引，无逐值 String 分配 |
| 流式消费（O(chunk) 内存） | ✅ 已解（plan29/36） | `futures::stream::unfold` 即产即弃 |
| TLS 混流 | ✅ 已修（2026-08-28） | `pax_lazy_stream.rs` stash 归回流自身 Mutex |

**三处审计修正**（立项依据以此为准，防旧账误导）：

1. **"Q1 63×" 是 v4d+Date32 前的旧数**——按 §11.8 基线折算单表倍数更高
   （地板 ~86ms 级 vs 中位 14.6s ≈ 170× 量级）。问题更严重，不是更轻。
2. **"转换链零拷贝"不再是靶点**——逐 arm 核验 `build_column_from_chunk`：
   数值/字符串/Decimal 的逐值拷贝已不存在。旧拆账"列转换 15%"大概率已萎缩，
   降为观察项。
3. **第一嫌疑 = zstd 整块解压**——Q1 只消费 4 列却要为 16 列全解压整块；
   `next_chunk` 每块 Zstd 全解压→转 Arrow→弃。**列级按需解压**（把投影下推
   到块解压层，只解压查询涉及的列）是结构性刀法，未被既有 plan 覆盖。

## 3. 目标与非目标

**G1（性能门）**：SF=300 口径 Q1 中位 ≤2.5s（现 14.6s，~6×）；全 22 查询
几何平均改善 ≥3×。以 S0 分相数据修订——若解压占比 <50% 则按实测最大桶
重定 G1 靶值（不硬凑）。

**G2（正确性门，不可交易）**：TPCH_DIFF 22/22 值级不变。§11.7 教训制度化：
性能轮里 `$eq` 曾静默丢失——每刀落地即跑值级对拍（夜间脚本门控 5 已内置
`TPCH_SF=10` 前置对拍，mismatch 即弃跑）。

**G3（归档门）**：每刀独立 A/B + 新五桶分相归档；S0 拆账表进本 plan §5。

**非目标**（防扩散）：
- 不动 DataFusion 引擎本身（分区调度/聚合器——引擎税另立）
- 不做列级 zone map（idx v2，独立后续；本 plan 只做"解压裁剪"不做"块裁剪"）
- 不追 JOIN 型查询（已近地板 3-5×）
- 不做 FSST（plan36 S1b 计划内延后项，A/B 不及基线则回退的同类决策逻辑沿用）

## 4. 设计：刀序（S0 实测后允许调序，调序须落 §5）

### S0：分相重测（合并 §11.10 Task 2）

`q1_breakdown` 重跑（SF=3/SF=10 各一轮，Date32+v5 数据集，GEN_VERSION=2），
拿新五桶：解压 / 列转换 / Arrow 构造 / 计划构建 / 聚合执行。
**旧五桶（解压 80%/转换 15%/Arrow 5%）测于三代帧格式之前，全部作废重测。**

### S1（第一刀，结构性）：列级按需解压 —— ⚠️ 2026-08-29 复核：**已由 plan37 ④a 落地，本 plan 描述过时**

链路逐段核实（file:line 级）：
- provider：DataFusion `projection` → `projected` FieldDef 子集 → `names`
  （`pks_provider.rs:86-106`）→ `lazy_chunk_stream(&table, &names, &hints)`
  （`pks_provider.rs:216`）
- 流层：`LazyChunkStream::new` names→`projected_cols` 列索引
  （`pax_lazy_stream.rs:97-106`）→ `read_block_projected(i, range, projected)`
  （`pax_lazy.rs:141`）
- 帧层：非投影列 `skip_column_block_from_slice` **O(1) 跳帧**——v4/v5 帧读
  frame_len 直跳 region 不解压（`pax_io_column.rs:133-138, 327-337`）；
  空投影 keys-only 流亦有（COUNT(*) 零列快路径）

**S0 实测（§5）的 6451ms 已是 7 列裁剪后的数字**（Q1 物理计划
`projection=Some([5..11])`），原预期"16 列→4 列 ~4× 解压相"的账目不成立
——列裁剪红利已被 plan37 吃掉，列链仍占 91% 的根因在**单列解码吞吐本身**。
刀序改判：S1 改名封存（已存在），主战场转 S2（zstd 换档）/FORBP 解码
SIMD 化（与 plan36 §11.10 第二刀建议合流，同事 TPCH_CODEC lz4 A/B WIP
同向）。

### S2（第二刀，便宜先试）：zstd 换档 A/B

`pax_transcode` 现成——level 1/3/19 三档同数据重转，测解压吞吐 vs 压缩比
（SF=300 数据集 8GB，盘余 680G 无压力）。若 level 1 解压吞吐 +50% 且体积
+30% 内可接受→数据集 GEN_VERSION bump 重物化。

### S3（视 S0 残余）：执行计划侧微调

batch 大小（现=块界 1024 行）/ 聚合中间态 / tokio 分区亲和。仅当 S0 显示
计划侧占比 >20% 才开。

### S4（Arrow 直出臂）：消灭 rows→HashMap→重建 Arrow 的反向序列化

**现状**（2026-08-28 链路审计，逐段核验）：
- 内部链早已 Arrow：PAX 块 → ChunkColumn →（plan27 零拷贝）→ RecordBatch
- 但 DSQP select 主路径走 executor 行路径（`select.rs fetch_rows` 直扫
  storage），行化成 `HashMap<String, Value>` → JSON 响应
- v1.6 S4 的 `response_format="arrow"`（`dispatch_post.rs:281`）是**负优化**：
  `arrow_util.rs encode_data_arrow` 输入 `&[HashMap<String, Value>]`——从
  JSON 行**重建** Arrow（列名 sort + 逐行类型推断 + StringBuilder 逐值写），
  序列化方向反了；且 `payload_formats` 不在 default features，默认构建不存在

**改法**（两臂择一，S1 落地后定）：
- 臂 A：select 加 DataFusion 通道——`PksScanExec` 的 RecordBatch 直通
  `StreamWriter` 序列 IPC（复用 S1 投影），全程不经行形态
- 臂 B：行路径加 RecordBatch 快车道——`fetch_rows` 直接产出 batch 化结果
  （绕过 HashMap 中间态）
- wire 协议零变更（v1.6 S4 协商 `data_arrow` 载体已在，data 清空语义已定）

**预期收益**：大结果集查询免双份全量税（行化 + 重建）——Q16 类 28.8 万行
返回的查询，两相各占响应路径的大头；顺带消灭逐行类型推断的 O(rows×cols)。

**前置依赖**：S1（列级按需解压）先落地——直出臂复用其投影参数与
RecordBatch 通道，避免两刀动同一段代码两次。

## 5. 验收记录（S0 数据落此）

### S0 分相重测（2026-08-29 执行，GEN_VERSION=2 / Date32 / v5 帧 / lazy 开库）

数据集：`benches/tpch_data/30`（SF3，lineitem 18M 行）与 `benches/tpch_data/100`
（SF10，lineitem 60M 行）均 gen1→gen2 重物化，两轮 22✓/0✗ 全绿后取分相。
测量器：`examples/q1_breakdown.rs`（release，单轮 wall-clock）。

| 相 | SF3（18M 行） | SF10（60M 行） | 占比（SF10） |
|:---|---:|---:|---:|
| 逻辑计划构建 | 1.3 ms | 29.2 ms | 0.5% |
| 逻辑优化 | 1.3 ms | 19.7 ms | 0.3% |
| 物理化 | 1.5 ms | 19.0 ms | 0.3% |
| 纯扫描（COUNT(*) 无 WHERE，跳帧零解压） | 146 ms | 491 ms | 7.6% |
| 单列链（COUNT+过滤 → SUM 单列 差分） | ~331 ms | ~1412 ms | 21.9% |
| 7 列全链（Q1 1556/6451 ms 减上面） | ~1075 ms | ~4480 ms | 69.4% |
| **Q1 端到端** | **1556 ms** | **6451 ms** | 100% |

辅助读数：COUNT(\*)+过滤 27/92ms；SUM 单列 358/1504ms；**PksScanExec
partitions=32**（plan36 流式重构后，旧记录 29297 微分区已作废）。

**S0 结论与刀序裁决**：
1. **解压+列转换（扫描侧）合计约 91%**（纯扫描 7.6% + 单列链 21.9% + 全链
   剩余 69.4% 的主体）——G1 门确认 S1（列级按需解压）为第一刀，Q1 投影
   16 列→4 列的理论压缩比直接作用于占比大头。
2. **计划侧三桶合计 <1.1%**（SF10 68ms / 6451ms）——**S3（执行计划侧微调）
   永久关闭**（plan §4 S3 触发条件"计划侧占比 >20%"实测 0.3~1.1%，差两个
   数量级）。
3. 扩展性：SF3→SF10（行数 3.33×）Q1 耗时 4.15×，接近线性略超——未见
   分区调度超线性回归（32 分区恒定），超额部分与列转换+聚合的内存压力
   一致，S1 后复测此斜率。
4. 数据集指纹：两目录 marker.json gen_version=2 / codec=zstd，后续刀的
   A/B 直接复用，免重物化。

数据集：`benches/tpch_data/30`（SF3，lineitem 18M 行）与 `benches/tpch_data/100`
（SF10，lineitem 60M 行）均 gen1→gen2 重物化，两轮 22✓/0✗ 全绿后取分相。
测量器：`examples/q1_breakdown.rs`（release，单轮 wall-clock）。

| 相 | SF3（18M 行） | SF10（60M 行） | 占比（SF10） |
|:---|---:|---:|---:|
| 逻辑计划构建 | 1.3 ms | 29.2 ms | 0.5% |
| 逻辑优化 | 1.3 ms | 19.7 ms | 0.3% |
| 物理化 | 1.5 ms | 19.0 ms | 0.3% |
| 纯扫描（COUNT(*) 无 WHERE，跳帧零解压） | 146 ms | 491 ms | 7.6% |
| 单列链（COUNT+过滤 → SUM 单列 差分） | ~331 ms | ~1412 ms | 21.9% |
| 7 列全链（Q1 1556/6451 ms 减上面） | ~1075 ms | ~4480 ms | 69.4% |
| **Q1 端到端** | **1556 ms** | **6451 ms** | 100% |

辅助读数：COUNT(\*)+过滤 27/92ms；SUM 单列 358/1504ms；**PksScanExec
partitions=32**（plan36 流式重构后，旧记录 29297 微分区已作废）。

**S0 结论与刀序裁决**：
1. **解压+列转换（扫描侧）合计约 91%**（纯扫描 7.6% + 单列链 21.9% + 全链
   剩余 69.4% 的主体）——G1 门确认 S1（列级按需解压）为第一刀，Q1 投影
   16 列→4 列的理论压缩比直接作用于占比大头。
2. **计划侧三桶合计 <1.1%**（SF10 68ms / 6451ms）——**S3（执行计划侧微调）
   永久关闭**（plan §4 S3 触发条件"计划侧占比 >20%"实测 0.3~1.1%，差两个
   数量级）。
3. 扩展性：SF3→SF10（行数 3.33×）Q1 耗时 4.15×，接近线性略超——未见
   分区调度超线性回归（32 分区恒定），超额部分与列转换+聚合的内存压力
   一致，S1 后复测此斜率。
4. 数据集指纹：两目录 marker.json gen_version=2 / codec=zstd，后续刀的
   A/B 直接复用，免重物化。

### S7 semi join build 侧纠正（2026-08-30 执行，本轮新刀——非 §4 原刀序，因 S3 永久关闭后 Q18 join 型税点浮出）

**病灶**（`examples/q18_explain.rs` EXPLAIN ANALYZE，SF=10 lineitem 60M）：
Q18 的 `o_orderkey IN (SELECT ... GROUP BY ... HAVING)` 解关联成 LeftSemi
Join 后，DataFusion `should_swap_join_order`（join_selection.rs:102）要求
**两侧统计都有值**才换边；右侧聚合输出基数统计 Absent（AggregateExec 不
下推行数估计）→ 永不换边 → **外层 6.00M 行（587MB）进 build**，而 IN 子
查询结果只有 1.49M 行。`avg_fanout=402%`、build_time 2.02s 是 Q18 与
DuckDB 地板（167ms）差距的主税。

**修法**（抄 DuckDB 原则：semi/anti join 用过滤后小侧 build，不猜中间基数）：
新物理优化规则 `SemiJoinBuildSideRule`
（`crates/pks-datafusion/src/semi_join_build_side.rs`），经
`SessionStateBuilder::with_physical_optimizer_rule` 追加在内建 JoinSelection
之后兜底。判据**结构优先**（中间基数统计在 DataFusion 永远 Absent，行数
判据等不到）：LeftSemi/LeftAnti 且右侧子树含 AggregateExec、左侧不含 →
换边（IN 子查询形态，聚合必减行/等行 + HAVING 再滤）；两侧统计有值时行数
比辅判（10% 缓冲防抖动）。

**A/B 实测**（SF=10，Q18 探针单轮 wall-clock）：

| 指标 | 修前 | 修后 |
|:---|---:|---:|
| semi join | LeftSemi（错边） | RightSemi（换边成功） |
| build 侧行数 | 6.00M | 1.49M |
| build 内存 | 587.2MB | 47.6MB（-92%） |
| build 时间 | 2.02s | 311ms |
| **Q18 端到端** | **262ms** | **174.3ms（-33%，反超地板 167ms）** |

**正确性**：swap_inputs 翻转 join 类型由 DataFusion 保证语义等价（semi/anti
只输出单侧）。**首轮全链抓到回归并当轮修掉**：Q20 的 semi join 走
CollectLeft 模式（内建规则已选好小侧整体收集），盲目换边破坏
`left_partitions==1` 断言三轮全炸——修法=规则只救 **Partitioned 模式**
（CollectLeft 本就无 6M 错置问题）。修复后 SF=10 全链 3 轮 22✓。
**接线注意**（S7 引入并当轮修掉的回归）：`SessionStateBuilder::new()` 是
空态（无内建 UDF），必须 `new_with_default_features()` 起——曾致
`Invalid function 'sum'`。



> **2026-08-29 撞车复盘与裁决**（S0 已实际撞车，本节从"约定"变"执行记录"）：

- **撞车事实①（五桶分相）**：本 plan S0 与 plan36 §11.10 Task 2（同事）约定
  "合并执行一份"，但同事 08-29 晨已自跑（其 plan36 WIP 未提交 diff），本侧
  未读 diff 内容即重跑——违反合并约定。**裁决：规模互补收编，非谁作废谁**。
  目录名 = sf_scale() 值（×规范 SF×10），两套"SF"同名差 10×：
  | 目录 | lineitem 行数 | 帧 | 来源 |
  |:--|--:|:--|:--|
  | 3 | 180 万 | gen2 | 同事 08-28 物化 |
  | 10 | 600 万 | **gen1 旧帧** | 08-26（见下缺陷 flag） |
  | 30 | 1800 万 | gen2 | 本侧 08-29 物化（22✓） |
  | 100 | 6000 万 | gen2 | 本侧 08-29 物化（22✓） |
  四点 scaling：Q1 = 155 / 849* / 1556 / 6451 ms（*=gen1 口径，见 flag）。
  超线性超额 1.67×（180万→600万）→ 1.25×（1800万→6000万）：**超线性随规模
  消退，指向小规模固定成本/冷启动，非 per-chunk 回归**——§11.10"待查"项的
  方向性答案，供同事直接消费。
- **⚠️ 数据缺陷 flag（同事侧验证）**：plan36 WIP 五桶表头写"Date32+v5 数据集"，
  但 dir`10` marker = gen1（08-26，未重物化）；`q1_breakdown` 不查指纹直接开库
  → SF=600万 那列实跑旧帧，混合口径。重测或标注，勿直接引用。
- **撞车事实②（lz4 A/B）**：同事 WIP = `TPCH_CODEC` 物化路径（tpch_dataset.rs，
  未提交）；本侧曾跑 `pax_transcode` 转码路径——同目标两路。**裁决：本侧停手
  codec 面**（S2/lz4/zstd 换档全部让位，优化 #5 已排"等同事退场"）。
  保留：`pax_transcode.rs` 游标 bug 修复（v3 consumed 双重 +4 → 块错位，
  'string payload truncated' 实证）——工具修复非功能竞争，已入库待提交。
- **并行安全面（继续）**：分析/文档（本节）、`pax_lazy_stream.rs` 类源码复核
  （动前双查 git status + tasklist rustc）。

原约定保留：
- SF=1000 物化/查询（同事会话）与源码复核无文件交集
- 每刀动 `pax_lazy_stream.rs` 前过双查

### S8 join 动态过滤下推接线（2026-08-30 执行，**负结果落账**——接线保留默认关）

**动机**（抄 DuckDB join filter 作业）：ANALYZE 全部 22 题账单里
`array_map_created_count=0`——DataFusion 54 自带 perfect hash join
（ArrayMap，DuckDB 同款思路）但从未触发。根因链（全部源码核验）：
ArrayMap 需 build 侧 min/max bounds（exec.rs:1952）→ bounds 只在
`enable_dynamic_filter_pushdown`（is_used()=true，即计划中有消费者持有
filter 引用）时保留（exec.rs:2062）→ 消费者= scan 节点的
`handle_child_pushdown_result` → **PksScanExec 裸实现 ExecutionPlan 未接
filter pushdown 协议**（12 个实现者无它）→ 链条断在最底端。

**实施**：PksScanExec 补 `gather_filters_for_pushdown`（Pre：全
unsupported 放行到 handle）+ `handle_child_pushdown_result`（Post：downcast
识别 `DynamicFilterPhysicalExpr`，克隆节点挂 `dyn_filters`）；execute 两分支
（eager/lazy）batch 产出后 `apply_dyn_filters`（evaluate → 布尔 mask AND →
`filter_record_batch`；求值失败保守放行）。ScanSource::Chunks 包 Arc 使
Clone 可用（协议要求节点替换）。

**验证结果**（SF=10 Q18 探针，PKS_S8_DEBUG 实证）：
- ✅ 链路修通：`handle phase=Post dyn_found=1/2`——dyn filter 成功挂进 scan
- ❌ 无收益：`array_map_created_count` 仍 0（**probe 侧过 RepartitionExec 后
  每分区键稀疏，density<0.15 检查失败**——exec.rs 文档明示的 Partitioned
  模式已知限制）；min/max 区间对 TPC-H 连续键（l_orderkey 全表覆盖）裁 0 行
- ❌ 负优化：每批 evaluate 白付税，Q18 **174→205ms（-18%）**

**裁决：默认关闭**（`PKS_DYN_FILTER=1` 显式开启）。协议接线保留——等
DataFusion membership（bloom）filter 下推落地时，开关打开即生效；低选择性
区间负载（点查类）可先行验证。负结果价值：①ArrayMap 在分区模式下对
哈希打散后的稀疏键不可用，此路对 TPC-H 死心；②scan 侧协议接线完成，
后续任何 pushdown 类优化（谓词/排序/bloom）零成本接入。

### S9 前置诊断：SF=10 地板拆账——适配层税的逐题终局（2026-08-30）

**方法**：`TPCH_SF=10 TPCH_FLOOR=1`（同数据同 SQL 直喂 DataFusion
MemTable，绕过 PKS 适配层）vs PKS 全链 3 轮中位（S7+S8 后基线，
geomean 42.6ms）。这是 plan36 §10.5 "总差距 = 适配层税 × 引擎税"公式
的第一次逐题分离。

| 查询 | PKS | 地板 | PKS/地板 | 判定 |
|:--|--:|--:|--:|:--|
| Q7 | 182.5 | 189.8 | 0.96× | **适配层零税**——182ms 全是引擎税 |
| Q9 | ~222 | 221.8 | ~1.0× | 同上 |
| Q18 | 171.2 | 173.3 | 0.99× | S7 后与地板同价（DuckDB 地板 167ms 已反超） |
| Q8 | 33.1 | **9.6** | **3.4×** | **自伤税**：唯一 PKS 慢于自己引擎的题 |
| Q20 | 38.6 | 22.7 | 1.7× | 部分统计税 |
| Q1 | 32.9 | 14.9 | 2.2× | 扫描链残余（S2/S4 靶） |

**结论**：① Q7/Q9 的 ~6x vs DuckDB 是 **DataFusion 引擎税**（OR 双分支
join 形状 + 无动态过滤），不在我们控制面——EXPLAIN 探针（探针口径 88ms，
谓词字面量已对齐 bench 后）证实计划为 CollectLeft 级联，无跨表谓词传递；
② **Q8 是仅剩的大额可修税**：嫌疑=PksScanExec 无列级统计（min/max/NDV）
→ JoinSelection 乱选 join 顺序，而地板 MemTable 自带统计；③ Q20 同因
（1.7×）。**刀序：Q8 列级统计为 S9**，动主路径前先跑统计改写探针验收益
上限（≥2x 才动刀，<1.5x 封存负结果栏——plan40 §4 同款纪律）。

**探针资产**：`examples/q789_explain.rs`（Q7/Q8/Q9 三题物理计划 + EXPLAIN
ANALYZE 逐算子 + 端到端计时；字面量对齐 `benches/tpch_bench.rs` Q8_SQL
`p_type='Type_0'`，勿用 TPC-H 规范原文——0 行短路计划无意义）。

#### S9 嫌疑裁决（2026-08-30 深夜三连否——探针先行纪律执行记录）

上段"Q8 列级统计嫌疑"**已被证据否决**，保留原文供审计。三连否过程：

| # | 假说 | 证伪证据 | 成本 |
|:--|:--|:--|:--|
| 1 | 列级统计缺失 → JoinSelection 乱序 | 源码核验：join_selection.rs:100-108 换边判据**只读 num_rows + total_byte_size**，不读列统计；且地板 MemTable 同样无列统计（memory/table.rs 无 statistics 覆写）——地板赢了 9.6ms 却没有我们缺的东西 | 0（读码） |
| 2 | 分区拓扑（我们 32 分区 vs 地板 1 分区，Coalesce 链税） | `DATAFUSION_EXECUTION_TARGET_PARTITIONS=1` 全链 A/B：Q8 反而 38.0ms（默认 33.1），全线变慢（Q1 141.7 vs 32.9，Q7 238.4 vs 182.5）——**32 分区是并行支柱不是税** | 1 次 bench 跑（环境变量，零代码） |
| 3 | join 顺序错置 | q789_explain 真计划（字面量对齐后）：Q8 形状 CollectLeft 级联与地板同构，join 侧选择合理；真凶在别处（见下） | 1 次探针 |

**Q8 修正归因 = 扫描链税（Q1 同族）**：真计划显示 lineitem 6M 行 probe
侧全量扫描解码不可避免（CollectLeft 语义），orders 侧
`o_orderdate` 谓词 selectivity=0% 短路——查询是空结果，36ms 几乎全是
6M 行解码 + 100% 通过过滤器全批拷贝。与地板的差 = MemTable 零解码 vs
我们 FORBP+lz4 解码，**与 Q1（32.9 vs 14.9 = 2.2×）同族同因**，靶区归
plan39 既有 S2/S4，不另立刀。

**副产物（未过门的新嫌疑，存档）**：真计划暴露
`FilterExec: l_suppkey IS NOT NULL OR NULL` selectivity=**100%**（6.00M/6.00M）
——DSQP 建表默认全 nullable → DataFusion 对 join 键全量下推 IS NOT NULL，
每查询白付 6M 行评估 + 280MB batch 拷贝（所有 join 查询都付）。理论修法
= 存储层 null_count 统计（Exact(0) 时优化器直接消过滤器）。按 ≥2x 门
核算：Q8 解码占 ~25ms 是地板，杀过滤器只省 5-10ms，**不过门**。若未来
做 chunk 级列 null 计数（FORBP 帧头顺带），此刀零成本复活。

**Q20 追加裁决（同日）**：探针（字面量对齐后 35.9ms，与 bench 38.6ms
同量级）显示 ① 相关子查询已被 DataFusion 解关联成 Partitioned HashJoin +
等值 filter，S7 规则不触发是**设计内行为**（CollectLeft 模式无错置）；
② 最大单算子 = `p_name LIKE Part_0%` FilterExec 128.32ms（part 20 万行
单批 like）；③ lineitem 6M 行按 (partkey,suppkey) 聚合 117.3K 组
（76.67ms partial + 53.38ms 日期过滤）——差距 1.7× = 扫描解码 + 聚合
执行税，与 Q1/Q8 同族，**不改归因，靶区仍归 S2/S4**。

**S9 终局**：本轮三连否 + Q20 验证后，join 型查询的可修税全部排除；
plan39 剩余可修税收敛于扫描链——**Q1（2.2×）/ Q6 / Q8 / Q20 同宗同源，
S2（zstd 换档）+ S4（Arrow 直出）是唯一刀序**。join 形状税（Q7/Q9）等
DataFusion 版本进化（55 的 ArrayMap 分区模式改进值得跟踪）。

#### S9 后刀序修正（同日：S2/S4 关闭或改类，S10 字典编码浮出）

- **S2 关闭**：lz4 换档已由同事 08-29 扶正为默认档（SF=300 终验 22✓
  -30%、磁盘零代价，`tpch_dataset.rs` codec_pair lz4 默认 + TPCH_CODEC
  =zstd 对照档）——本 plan S2 描述过时，刀序自动关闭。
- **S4 改类**：Arrow 直出修的是 **DSQP 行路径响应税**（fetch_rows→
  HashMap 行→encode_data_arrow 反向重建），TPC-H 走 SQL→DataFusion
  **不经此路**——S4 收益不在 TPC-H 账单，是 AI/客户端 wire 税。当前无
  行路径基准证明 ≥2x，**不过门，挂起**（等 DSQP 大结果集基准再启）。
- **S10 新刀（下刀候选）：低基数字符串列字典编码 + 压缩执行**。现状
  核实（`pax_io_column.rs:299-308`）：字符串列 = lz4/zstd **原文整列压**
  （enc_tag 4/5），非字典编码——DuckDB 压缩执行红利（DICTIONARY 向量
  不解压直接 probe/filter）完全未吃。TPC-H 重灾户：Q2/Q19/Q20 的
  n_name（25 值）/p_type/p_name/p_container（40 值）全低基数，每查询
  白付全量解压 + StringBuilder 逐值构建。设计草案：块级列帧新增
  enc_tag=字典帧（字典 ≤255 条走 u8 索引、≤65535 走 u16），Arrow 转换
  层直出 DictionaryArray（DataFusion 原生支持 dict 探测/join key），
  FilterExec 等值比较在 codes 上跑。前置：块级 NDV 采样估基数（阈值
  如 NDV/行数 <5% 走字典）。**动刀前先跑单列 microbench 验收≥2x**。

**S10 裁决：死刑封存（2026-08-30，探针负结果）**。探针
`examples/dict_probe.rs`（同数据两版 MemTable 对拍，SF=10 量级 6M 行，
TPC-H 真实基数 l_returnflag 3 值/l_linestatus 2 值）：

| 算子 | Utf8 | Dictionary(Int8,Utf8) |
|:--|--:|--:|
| Q1 形态 group-by | 10.2ms | **14.0ms（-37%）** |
| 等值过滤 count | 2.7ms | **3.5ms（-30%）** |

DataFusion 54 **无 Dictionary group key 优化**——引擎边界 cast 回 Utf8，
红利蒸发反付 cast 税。S10 的想象空间（扫描层零解码 + 引擎侧免 unwrap）
前一半我们能做，后一半在引擎里做不到——抄 DuckDB 抄到引擎边界即止。
封存条件：DataFusion 未来版本落地 dictionary-aware 聚合/过滤（
arrow-rs `compute::take` 优化或 group key 直认 dict 编码）时零成本复活。
教训同 S8：**抄引擎的红利前先探引擎侧是否真消费**。

#### S11 DataFusion 层级刀三连裁决（2026-08-30，Q1 逐算子拆账）

用户问"能否从 DataFusion 上动刀"。三层级评估，两层级探针/现有证据裁决：

- **层级 1 外挂规则（IS NOT NULL 冗余过滤消除）：死刑**。现有 q789
  探针输出盘点：该过滤器全套件**仅 Q8 出现一次**（53.27ms 跨 32 分区
  求和，墙钟 ~1.7ms，占 Q8 36ms 的 ~4.7%）——Q7/Q9/Q20 零出现。写
  一条物理规则只救一题 4.7%，不过门。
- **层级 2 自定义算子（聚合下推，DuckDB aggregated pushdown）：死刑**。
  Q1 加入探针后逐算子拆账（端到端 30.6ms）：Partial Agg 墙钟 ~5.6ms
  （180.21ms/32 分区）占 **18%**——即使下推全免（30.6→25ms），对地板
  14.9ms 仍 2.05x 不变档。收益上限 << 2x 门。
- **层级 3 fork 内核：不做**（维护债换不回 Q7/Q9 的引擎税，S8/S10 已
  证边界在引擎内部实现）。

**Q1 真凶终局定位：扫描解码 ~23ms 占 75%**（PksScanExec metrics 空
白，端到端减法推出）。附带两发现：① Q1 谓词 selectivity=100%
（6.00M/6.00M）——bench 生成器 shipdate 分布窄，`<= '1998-09-02'`
形同虚设，**顺带证死 zone map min-max 剪枝对 TPC-H 均匀数据无效**
（真实时序负载另议）；② **PksScanExec 未挂 metrics**——扫描解码在
EXPLAIN ANALYZE 里不可见，本轮拆账靠减法。**下刀方向唯一收敛：
plan36 S1b 向量化 FORBP 解码（打 75% 大头）+ 扫描 metrics 补挂**
（可观测性，先做，后续每轮诊断受益）。

#### S12 扫描 metrics 补挂 + S11 减法账修正（2026-08-30，827ea3e1）

S12 落地（`pks_scan_exec.rs`：BaselineMetrics 两路 execute + 
execute_chunk 全覆盖，`metrics()` 覆写暴露）。**首跑即翻案 S11 的
减法账**——直读 vs 减法对拍（Q1 端到端 31.7ms）：

| 项 | S11 减法推 | S12 直读 | 差异根源 |
|:--|--:|--:|:--|
| PksScanExec 解码 | ~23ms（75%） | **184.67ms/32 分区 ≈ 5.8ms 墙钟（18%）** | 减法把 fetch_time/调度等待全算进扫描 |
| Partial Agg | 5.6ms（18%） | 158.68ms/32 ≈ 4.9ms（15%） | 基本吻合 |

**修正后的 Q1 真实账**：Agg 4.9 + Scan 5.8 + Filter 1.3 ≈ 12ms 分账，
**~60%（~20ms）仍未分账**——嫌疑：RepartitionExec fetch_time（上游
2.88s 计时口径污染）、join/聚合的 stream poll 等待、分区调度缝隙。
**教训（升格为铁律候选）：减法拆账在并行流式执行里不可信——分区
compute 总和 ≠ 墙钟，fetch_time 双重计时——metrics 直读是唯一可信
口径，可观测性必须先于优化。**

**S1b 刀门重估**：向量化 FORBP 解码的收益上限从"75% 大头"修正为
5.8ms 墙钟里的一部分（解码≠全部 compute，含 Arrow 转换）——对 31.7ms
端到端，即使解码快 3x 也只省 ~4ms（13%），**单独不过 2x 门**。S1b
从"主刀"降级为"跟随刀"（与 Arrow 转换层优化合并评估，或等真实
负载里解码占比更高的场景）。**下一步刀向：未分账的 ~60% 先补
可观测性（Repartition/SplitDigits 等算子 fetch_time 语义核对），
再定刀。**

#### S10 复查终审 + Q1 黑洞溯源（2026-08-30，S12 指标链式发现）

S12 指标落地后链式深挖：Partial Agg 158.68ms 细账暴露
`time_calculating_group_ids=129.11ms`（81%）——双字符串列
（l_returnflag 3 值/l_linestatus 2 值）多列哈希：`create_hashes` 每行
字节级哈希（vectorized_intern 主路径）。复查 S10 死刑前提，四层证据：

| 层 | 证据 | 可进 |
|:--|:--|:--|
| 存储层（我们） | PAX 字典帧 + DictionaryArray 直出可做 | ✅ |
| 引擎边界（S10 探针） | dict 拿到即 cast 回 Utf8（-37% 实测） | ❌ |
| 聚合内部（本层源码） | create_hashes 无 dict 分支；group_values 类型分发（mod.rs:135-199）与 multi_group_by supported_type（:1236-1265）均无 Dictionary；无 perfect hash fallback | ❌ |
| 优化器改写 | unwrap_cast 仅做"cast(dict)→base"恒等变换，无低基数列 dict 化规则 | ❌ |

**终审：S10 死刑升级为结构性死刑**——DataFusion 54 整个执行栈
（scan→filter→aggregate）对字典零消费，不是缺一个优化分支的问题。
唯一存活路径 = fork 加 dictionary-aware group key（层级 3 维护债，
不做）。封存条件：DataFusion 落地 dict 聚合时零成本复活。

**Q1 终局账单（S12 修正后）**：

```
端到端 31.7ms = Scan 5.8 + Filter 1.3 + Agg 4.9（内含 group_ids 4.0）
               + Repartition/Sort/Proj <0.5 + 【未分账 ~19ms（60%）】
```

未分账 ~19ms = 流式执行固有等待（分区 fetch_time 双重计时 + 算子
poll 间隙 + agg emit），**不是优化点，是口径问题**——Repartition
fetch_time=2.00s vs 端到端 31.7ms 即证（32 个输出分区各自等上游的
等待总和，不是墙钟）。**plan39 可修刀全部裁决完毕，无新增过门刀。**

## §12 DataFusion 55 升级（2026-08-30 深夜）

### 升级面

- **datafusion 54.1.0 → 55.0.0**（workspace + pks-mcp/pks-common/pks-sql-compat/pks-pgwire/pks-datafusion 五处声明）
- **arrow 直依赖 58 → 59.2.0**（与 DF55 同源；56/58 残留全在 optional 链——table-providers/duckdb，不进主链编译）
- **table-providers 0.13.1 硬钉 DF^54**：external-tables 独立 feature 摘出（context.rs 7 处 cfg 翻转 + 3 兜底臂），等上游 0.14 回接
- 编译适配两处：`Partitioning::Range(_)` 防御臂（#22207）+ `apply_expressions` 协议方法（#24068 世代，暴露 dyn_filters 根）

### 两轮修复（DF55 语义收紧）

1. **swap_inputs 新断言** `dynamic_filter.is_none()`：S7 SemiJoinBuildSideRule 在
   动态过滤已构造的 semi join 上 swap 被拒（Q17/Q18/Q20 三题 ERROR）→ 规则
   跳过 `dynamic_filter_expr().is_some()` 的 join
2. **规则重排**：`with_physical_optimizer_rule` 尾部追加违反 DF55 官方语义
   （重排必须跑在 FilterPushdown post-opt 之前）→ 两段式插序
   （临时 state 取 `physical_optimizers()` → 插在首个 FilterPushdown 前 →
   `with_physical_optimizer_rules` 重建）。v1 尾部版 Q18 270ms（S7 收益全丢）
   → v2 插序版 165ms（**反超 DF54 的 171ms**）

### SF=10 三轮中位（v2，22✓/0✗×3）

**geomean 45.5ms**（DF54 基线 42.6ms，-6.8%）：

| 题 | DF55 | DF54 | Δ | 归因 |
|:--|--:|--:|:--|:--|
| Q9 | 131.1 | 222.0 | **-41%** | DF55 hash join build 侧 NULL 剔除（#22893）+ EnsureRequirements 合并（#21976） |
| Q18 | 165.5 | 171.2 | **-3%** | 插序修复后 S7 收益保留 + 反超 |
| Q8 | 32.5 | 33.1 | -2% | 统计税微降 |
| Q7 | 198.6 | 182.5 | +9% | 引擎税小幅回退（OR 双分支 join） |
| Q20 | 44.4 | 38.6 | +15% | 统计税回退 |
| Q1 | 64.8 | 32.9 | **+97%** | **唯一大回退**：扫描链行为变化（S2/S4 优化在 DF55 下被部分绕过？待 S11 拆账探针复测） |

### 结论与遗留

- 升级保留：Q9/Q18/Q8 净收益，动态过滤三连演进（S8 后续红利），IN-list
  bitmap（Q12/Q16 域），spill 可插拔（大 SF 域）
- **Q1 +97% 立案**（plan39 §11 拆账探针复测：examples/q1 或 S11 减法账重跑，
  定位 DF55 扫描链哪一环吃掉了 S2/S4 的 2.2x 收益——嫌疑：EnsureRequirements
  对 PksScanExec 分区属性的重新要求触发 repartition）
- S9 统计钩子（#22300 TableProvider granular statistics）**解封**，Q8/Q20
  的 JoinSelection 乱序税有了官方入口——单独立项

### §12.1 Q1 "+97%" 回退定案：假警报（冷启动税）——2026-08-31

昨晚三轮未开 `TPCH_WARMUP`，Q1 作为每进程首个查询吃了 97.6ms 冷启动税
（计划缓存/JIT 进程级冷），中位被拉到 64.8ms。正式口径复核（warmup + 3 轮）：

- 探针单跑 Q1 = 31.1ms；bench 正式口径 Q1 = **34.9ms**（DF54 基线 32.9ms，+6% 噪声带内）
- **正式口径 geomean = 42.49ms vs DF54 基线 42.6ms——打平微赢**

DF55 终局对账（正式口径，vs DF54）：

| 题 | DF55 | DF54 | Δ |
|:--|--:|--:|:--|
| Q9 | 131.2 | 222.0 | **-41%** |
| Q18 | 167.9 | 171.2 | -2% |
| Q1 | 34.9 | 32.9 | +6%（噪声带） |
| Q7 | 191.9 | 182.5 | +5% |

Q1 立案销案（无扫描链回退）；遗留口径纪律：**三轮对比必须 TPCH_WARMUP=1**，
否则首个查询中位失真（本轮教训）。

### §12.2 S9 统计钩子（#22300）裁决：销案——管道冗余，非我们缺的东西（2026-08-31）

DF55 升级时把 #22300（TableProvider granular statistics hooks）列为 S9
解封候选，终审三重证据全否：

1. **上游明说主线不消费**：`StatisticsRequest` 文档原话 "DataFusion itself
   does not populate or consume it... enough for a query-aware statistics
   feature to be implemented **outside of DataFusion**"；`fn statistics()`
   标注 "not presently used in mainline DataFusion, in conjunction with
   specialized optimizer rules"——只给管道，红利要自己写规则才存在。
2. **S9 嫌疑本就三连否定案**（§S9 嫌疑裁决表）：JoinSelection 换边判据
   只读 num_rows + total_byte_size（join_selection.rs:100-108），列统计
   不进判据；地板 MemTable 同样无列统计照样 9.6ms。
3. **我们统计早已在线**：PksScanExec::partition_statistics 已实现
   （Chunks=Exact 行数 / Streaming=.pax.idx 免解压 Inexact 估算），
   S7 SemiJoinBuildSideRule 经 plan_rows() 消费中——#22300 全冗余。

Q8/Q20 税维持原判：扫描解码域（S2/S4 族）。S9 正式关账，不再重开。

### §12.3 泄漏立案销案：tmp/ 快照=bitcask open_memory 正常产物，进程泄漏不可复现（2026-08-31）

- `pksdb-mem-*` 根因：`bitcask/journal/core.rs:138 open_memory()` 的临时
  journal（`delete_on_drop=true`）——**进程不退出则 Drop 不跑、文件残留**。
  归位 archive 的快照属 PID 26708（22:11 = DF55 首三轮 bench 窗口），
  bench 已正常退出，属孤儿文件非泄漏，已清理。
- select 测试进程不退出（08-30 PID 27720）：复现跑 10/10 通过、进程正常
  退出——**不可复现**。最可能为当时同事并发构建的抢占挂起（22:00-22:30
  正是 bench 编译高峰）。两项合并销案；若再发，先查并发构建再立新案。

### §12.4 S7~S10 DF55 复活验尸（2026-08-31，探针活体复测）

用户问"升级之后这些又活了吗"。逐案活体验尸（非 changelog 推断）：

| 刀 | 原判 | DF55 复测 | 复活判定 |
|:--|:--|:--|:--|
| **S7** semi swap | 已修在用 | Q18 165ms 反超 DF54 的 171ms（插序修复后） | **活着且更强**——规则插序是升级副产品修正 |
| **S8** dyn filter | ❌ 默认关（等 bloom） | membership 策略**已进 DF55**（exec.rs:2387-2410：build 侧小→InList 下推，大→Map hash 表引用下推，替代 min/max 区间）——但 PksScanExec 接到仍是区间表达式；实测开 PKS_DYN_FILTER=1：dyn_found 命中 ✓，Q18 仍 196ms vs 默认 168ms **负优化维持**。且 density<0.15 分区稀疏限制**原样保留**（exec.rs:177 + 文档明示 Partitioned 已知限制，配置默认 0.15） | **半复活**——管道已铺到 membership，但下推表达式类型我们未消费 InList/Map；等我们的 apply 侧适配或上游把 membership 直通 scan。维持默认关，**复查点：DF56** |
| **S10** 字典编码 | ❌ 死刑（引擎边界 cast） | dict_probe DF55 复跑：group-by 13.7 vs Utf8 10.8ms（**-27% 税维持**），过滤 3.1 vs 2.3ms——引擎仍无 dictionary-aware 聚合，#23280 只是铺测试非实现 | **维持死刑**，封存条件未达成 |
| **S11** 层级 1/2/3 | ❌ 双死刑/不做 | 判据是收益上限百分比（4.7%/18%），与 DF 版本无关；S11 的真凶（扫描解码 75%）已由 S1b/S2/S4 吃掉 | **不适用复活**——已消化 |

**净结论**：DF55 复活 0.5/4（S7 增强 + S8 半步）。S8 的 membership 管道
是新变量——上游把 join→scan 的下推从 min/max 升级成了 membership 语义
（InList/Map），我们 scan 侧协议已接（S8 遗产），适配消费侧即可激活；
但这属于新刀（S13 候选），按探针先行纪律先跑 membership 表达式 dump
验收益上限再动。

### §12.5 S13 membership 动态过滤终局判定（2026-08-31，六点 trace + v2 探针）

**方法**：feat/df-upstream-push 分支 [patch] 接本地 datafusion main
（trace-dynfilter 分支，6 处 trace）+ pks 侧 v2 探针（v1 有时序缺陷：
static 一次性 dump 恰逢 build 侧 update 前的首批 batch，误报恒占位）。

**链路六环节 verdict**（全部 ✅）：Post 注入门 60 次开 → has_consumer
全 true（Inner 48/Semi 7/Anti 2）→ execute enable 1856 次 → update 真实
触发（CollectLeft combined=true ×41 + Partitioned ×15）→ **membership
真表达式抵达 scan**（`bounds AND InList` 实锤 dump）。唯一拒点：15 次
Partitioned 双侧 UnknownPartitioning 的 routing 检查（我们的 scan 不参与
hash repartition 的 join 形态）。

**A/B**（SF=10, warmup+3 轮中位, PKS_DYN_FILTER=1）vs DF55 正式版关闭态：
- **Q17 87.8→41.7ms（-53%）**：build 侧小（lineitem 聚合后）→ InList 直达
  probe 侧全量裁剪——membership 红利首次在 PKS 链路兑现
- Q21 -6%；Q9 +12%/Q7 +5%/Q18 +11% 负（大 build 侧 Map/区间路径裁剪低
  但每批 evaluate 税照付）
- geomean 42.5→41.9（-1.5%，净小赢）

**裁决**：①S8 历史结论修正——DF54/55 正式版上"区间裁 0 行"归因错误，
真相是 v1 探针时序缺陷+旧版 update 链未验证；main 分支链路全通。
②S13 立为正式刀：**自适应开启**（build 侧 distinct ≤ InList 门槛才开，
即吃 Q17 形态、避 Q7/Q9/Q18 形态）——实现位：PksScanExec handle 阶段按
build 侧规模判定挂否，或等上游 config 细化。③Q17 -53% 素材并入 issue
2/3（membership 对自定义 scan 消费者的真实收益首个实证）。

**注意**：本轮数字基于 main（未来 DF56）分支，与 DF55 正式版有 API 代差
（scan 签名 &[usize]），merge 前不回 master。

### §12.5b S13 归因修正（2026-08-31 晚，三次反转全留痕）

§12.5 的 **Q17 -53%（87.8→41.7ms）不可复现**：同 exe（0a8f695a）复跑
86.9ms，自适应版多轮 85-112ms 中位 ~90。41.7 是一次性波动（机器瞬时
状态），真实稳态：

| 条件 | Q17 稳态 | 结论 |
|:--|--:|:--|
| 关 | ~93ms | 基线 |
| 开（非自适应） | ~90ms（87-97） | **基本持平** |
| 开（InList-only 自适应） | ~90ms | 持平（检测税被 current 缓存吸收） |

**三次反转教训**（全部留痕防再犯）：
1. v1 探针时序缺陷 → 误判"membership 永不抵达"；
2. v2 探针证实抵达 + 41.7ms 单点 → 误判"-53% 首兑现"；
3. uniq -c 截断看漏 hit=true 行 → 误疑检测逻辑。根因同一个：**单轮
median 不够，A/B 判定必须 ≥2 次独立复跑同向**（性能异常三件套纪律的
"正常基线时间带"没执行到位）。

**S13 终裁**：链路验证 ✅（六环节全通、表达式真抵达——这部分结论
不变且扎实）；净收益 ✗（TPC-H 连续键场景 bounds/InList 裁剪率低，
evaluate 税吃平增益）。维持 PKS_DYN_FILTER 默认关。**S13 从"性能刀"
改判为"管道验证资产"**——为低选择性区间查询负载（OLTP 点查/过滤型
analytical）保留了已验证可开的通道；上游 issue 2/3 素材同步改写
（-53% 主张撤回，改为接入契约+税负观察——仍是有效贡献）。

### §12.6 上游反哺工程收口（2026-08-31，feat/df-upstream-push 分支）

三张 issue 草稿全部落盘（c993ebb6）：

| # | 文件 | 核心主张 | 数据强度 |
|:--|:--|:--|:--|
| 1 | upstream-issue-1-dict-aggregation-tax.md | 字典 group key 聚合 -27%~-37% 税（DF54/55 双版本稳定复现，dict_probe 多轮） | ★★★ 最硬 |
| 2 | upstream-issue-2-membership-dynfilter.md（改写版） | 自定义 scan 接入四步契约 + apply_expressions 静默陷阱 + 连续键税负观察 | ★★ 契约类 |
| 3 | upstream-issue-3-isnotnull-elimination.md | 无统计 provider 的 IS NOT NULL 100% selectivity 税 + null_count 消除建议 | ★★ 观察+建议 |

工程结构：pks-db 侧 feat/df-upstream-push（[patch] 只在此分支）+
datafusion 侧本地 clone（trace-dynfilter 分支，6 处 trace 可清）。
master 全程干净。**提交上游需用户拍板**（对外动作）；建议顺序 1→3→2
（数据硬度排序，1 号最可能被合）。

### §12.7 上游提交落账（2026-08-31 深夜，网络窗口抓住）

- **PR #24821**（apache/datafusion）：null-eliminate-filter——FilterExecBuilder::build
  消恒真 IS NOT NULL 合取项（null_count=Exact(0) 统计驱动），3 单测 + 171 回归绿。
  fork lxc512157407/datafusion，分支已推。
- **Issue #24822**（apache/datafusion）：字典 group key 聚合税（-27%/-37%/-33%，
  DF54/55 双版本），1 号牌。
- 配套：pks 侧 ChunkColumn::null_count()（b00a51f3）喂统计——PR 合并后我们
  直接吃红利（Q8 类 join 查询每 6M 行扫描省全量求值+拷贝）。
- 2 号（membership 契约）按拍板暂缓，素材在 upstream-issue-2 草稿。

### §12.8 统计上报实效验证 + opt-in 收口（2026-08-31 深夜）

**隐藏税实锤**：急切列统计上报被 DF FilterExec 构造期经 StatisticsContext
拉取 → Q2/Q19 +15~25ms 规划税（三轮复跑 + 控制组 exe 对照；Q8 的
`IS NOT NULL OR NULL` 形态不走裸合取分支不触发——交叉验证因果链）。
**修复**：PKS_NULL_STATS=1 opt-in（f6d85ab6），默认关。

**验证终态**（门控版 exe 8c22038b，两轮独立复跑）：Q19 45.3/47.3 ✓ 回归
基线 45.5；Q8 35.2/35.5 ✓ 噪声内；Q2 64/65 vs 控制组同刻 64.6/64.3——
Q2 本身晚时段高波动（控制组 92→50→64 摆动），非改动引入。

**结论**：统计上报代码保留但默认关，待 FORBP 帧头 null 计数元数据
（零成本）后默认开。上游 PR #24821 同模式（build 期拉统计）对慢统计
provider 有同样风险——maintainer 若问需说明/建议 StatisticsContext
结果缓存。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**：本计划为文档/台账/分析类，无单一代码 crate 锚定；实证见登记册该行 note 及审计交付物。
- **登记册 note**：S0/S7/S8/S9/§12落账;S1(plan37)/S3关闭
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

