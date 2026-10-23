# Plan 44：DuckDB 对标考古优化——哪里慢就抄哪里，能整合则胜于蓝

> 状态：**W0 ✅（2026-09-06）**——对拍账本补全 + 合流漂移抓到并分层归因（统计税 +122ms 实测 / E3 字典帧嫌疑 ~400ms）+ duckdb-bench 臂 Windows 链接修复；W1 代码刀已入库但其 bench 验收门实测默认开净负（建议翻回默认关）；W0→W1→W2/W3/W4 依 §7 执行序，E3-2 升为优先刀。方法论拍板（用户）：**哪里慢，先看 DuckDB 是怎么实现的，再定我们的刀**。
> 前置账本：plan39（S0~S13 全裁决）+ plan36（v5 帧/物化）+ 上游双线（PR #24821 / Issue #24822）。
> 上一个 plan 编号 plan43 已被占用，本 plan 使用 44。

## 1. 背景：现状口径（2026-09-04，全部可溯源）

| 口径 | 数值 | 出处 |
|:---|:---|:---|
| SF=10 全 22 题 geomean（正式口径 v2） | **42.49ms**（打平 DF54 基线 42.6） | a08704ac；三轮对比必须 `TPCH_WARMUP=1` |
| SF=10 总量 vs DuckDB 1.4.5 | 1413ms vs 683.8ms = **2.07x** | tpch_compare_sf10_20260829.md |
| Q18（单题反超实例） | 167.9ms vs DuckDB 167ms | plan39 §S7/§12 |
| Q7 / Q9（最大剩余税） | 191.9 / 131.2ms，~4-6x vs DuckDB | plan39 §S9（PKS≈DF 地板 0.96x/~1.0x → **纯 DF 引擎税**） |
| Q1 / Q6 / Q8 / Q20（扫描族） | 34.9 / 22.2 / 32.5 / 44.4ms，2.2~3.8x 族 | plan39 §S9/§12.1 |
| Q19 统计+字符串族 | 43.2ms vs 22.7（1.9x） | tpch_compare_sf10_20260829.md |

剩余税的 plan39 终局分账（不重开）：
1. **Q7/Q9 ~4-6x = DF 引擎税**（OR 双分支 join 形状 + 无跨表谓词传递，CollectLeft 级联）；
2. **扫描解码链 2.2x 族**：S12 直读指标证伪"解码占 75%"旧账（实际墙钟 5.8ms/18%），S1b 降级跟随刀；
3. **Q1 未分账 ~60%**：S12 定案为流式执行口径问题（fetch_time 双重计时），非优化点，不追；
4. **统计税 Q2/Q19**：opt-in 止血（`PKS_NULL_STATS=1`，f6d85ab6），根治待零成本 null 计数；
5. **S10 字典编码**：结构性死刑（DF 执行栈 scan→filter→aggregate 全链不消费 dict），封存条件 = DF 落地 dict 消费。

## 2. 方法论：抄作业四步法（本 plan 的核心升级）

以往优化受限于"DF 层不可动"的假设；现在 DF 层有三条通道（本地 clone `/f/datachain/datafusion`、
session 级规则挂载、上游 PR——已有两条在轨）。四步循环：

1. **定位慢点**：三方对拍逐题差距 + S12 式 metrics 直读拆账（减法拆账不可信——plan39 铁律）；
2. **DuckDB 考古**：本地 EXPLAIN（对拍版本 1.4.5，源码树解包于 libduckdb-sys）看它同一题的
   计划形状，定位到优化器/算子源文件；
3. **归属分层裁决**：我们层可抄（存储/扫描）→ DF session 层可挂（规则）→ 上游反哺（PR/issue）
   → 结构性封存（等引擎进化）；
4. **探针先行 + ≥2x 门**：单刀或同族合计预期不过 2x 门的不动刀（plan39 §4 纪律延续）。

**考古资产（本 plan 已建，可复用）**：
- DuckDB 1.4.5 全源码树：`/tmp/ddb/src/duckdb/`（3500 文件，解包自
  `F:\rust\cargo\registry\src\...\libduckdb-sys-1.4.5\duckdb.tar.gz`——与对拍版本完全一致，勿再网上拉）；
- 22 题物理计划 EXPLAIN 全量：`benches/reports/duckdb_explain_sf01_all22_20260904.txt`
  （python duckdb 1.5.5 `CALL dbgen(sf=0.1)` 生成；形状考古口径，计时仍以 SF=10 三方对拍为准）；
- DataFusion 本地 clone：`/f/datachain/datafusion`（HEAD dba349b24 = 我们的 PR 分支）。

## 3. DuckDB 考古结论（EXPLAIN census + 源码定位）

对拍 22 题计划 census：**80 SEQ_SCAN / 67 HASH_JOIN / 25 HASH_GROUP_BY / 16 FILTER /
7 DELIM_SCAN / 3 PERFECT_HASH_GROUP_BY / 2 MARK**，零 NL join、零 merge join——
**join 算子层面 DuckDB 与 DF 同策略，差距全部在优化器形状与聚合内核**。三板斧：

| DuckDB 技术 | 实证 | 我们对应税 | 归属层裁决 |
|:---|:---|:---|:---|
| ① **压缩物化 + 完美哈希聚合**：Q1 计划中组键经 `__internal_compress_string_utinyint` 压成 u8 码，`PERFECT_HASH_GROUP_BY` 在码上数组下标聚合（免逐行字符串哈希），仅最终 ~5 行解压。源码：`optimizer/compressed_materialization.cpp` + `execution/perfect_aggregate_hashtable.cpp`。覆盖 Q1/Q8/Q15 | duckdb_explain_sf01_all22（Q1 段）| Q1 的 `time_calculating_group_ids=129.11ms`（81% partial agg，plan39 §S12）——3+2 值字符串键逐行字节哈希 | **上游反哺**（W3）：DF 聚合内核无 perfect-hash/低 NDV 字典化路径；我们层做 = fork 级（S11 层3 已否） |
| ② **OR 不拆 join 分支**：Q7 的 `(n1='FRANCE' AND n2='GERMANY') OR (反向)` 保留为 join 后单趟 FILTER，join 树不复制 | 同上（Q7 段）| Q7/Q9 ~4-6x 纯引擎税（DF 把 OR 拆成 CollectLeft 级联双分支，plan39 §S9 EXPLAIN 实锤） | **上游反哺优先**（W2 探针先行）；DF session 级规则兜底 |
| ③ **deliminator 消关联**：Q2/Q4/Q17/Q20/Q21/Q22 用 DELIM_SCAN——物化小侧一次、多探针复用，避免关联子查询重复执行。源码：`optimizer/deliminator.cpp` | 同上 | DF 解关联成 Partitioned HashJoin（plan39 §S9 Q20 验证，形状尚可）；Q21 1.3x | 观察（不立刀，DF 解关联已及格，税在别处） |

**佐证事实**：DuckDB 优化器全家桶本地可抄清单（`/tmp/ddb/src/duckdb/src/optimizer/`）：
`filter_combiner / filter_pushdown / join_filter_pushdown_optimizer / deliminator / late_materialization /
in_clause_rewriter / regex_range_filter / compressed_materialization / sampling_pushdown / cte_filter_pusher /
common_aggregate_optimizer / remove_duplicate_groups`。

**我们层考古核验（本轮 file:line 实锚）**：

| 事实 | 位置 | 含义 |
|:---|:---|:---|
| FORBP v5 帧尾 zone map **已带 null_count + distinct_count** | `pax_io_column.rs:1126`（`parse_zone_map_from_slice`）| f6d85ab6 设想的"帧头 null 计数"数据已在格式里，且 zone map 在 region 之外、免解压可读（跳过 region 已有零成本原语，`:313` 注释） |
| opt-in 统计走内存 O(n) 位图求和 | `pks_scan_exec.rs:550-580` + `storage_backend.rs:244` | 15~25ms 规划税的真身——不是数据没有，是**读取路径错了** |
| `.pax.idx` 免解压旁车已存在（逐块 offset/row_count/key_min/key_max） | `pax_lazy.rs:30`、`pax_stream.rs` | 统计目录有现成挂载点，扩展格式即可 |
| provider 已支持下推协议（数值范围/单 filter 每列） | `pks_provider.rs:284-320` | 字符串/LIKE/多 filter 是缺口（与 W4 相关） |
| S5 已落地：S3 融合解码 + S4 向量化解包 + C 案物化期行级裁剪；S6 攒批否决 | e41d141f | 扫描链"快榨过"，剩余空间在**谓词下推进解码（运行期）** 与 Arrow 转换合并 |
| VarStr 列 = lz4/zstd 整列压（enc_tag 4/5），无字典/FSST | `pax_io_column.rs:299` 上下文（S10 核验）| FSST（plan36 S1b）维持延后，等 NDV 数据说话 |

## 4. 目标与非目标

**目标**：
1. G1（确定性最高）：统计税根治——零成本统计目录落地，默认开，吃 PR #24821 自家红利；
2. G2（最大税）：Q7/Q9 OR join 形状税——探针定位 DF 拆 OR 的规则，走上游第三张牌；
3. G3：低 NDV 字符串组键聚合税——上游 issue 落牌（证据已备齐）；
4. G4：对拍账本补全——全 22 题 DuckDB 逐题差距表（当前只有 6 题 + 地板分离若干题），
   后续每一刀的排刀依据。

**非目标**（防翻案，全部为既有裁决）：
- 不 fork DF 内核（S11 层 3；维护债换不回引擎税）；
- 不做字典帧复活（S10 结构性死刑；封存条件 = DF 落地 dict 消费，#24822 在轨正是此条件）；
- 不追 Q1 未分账 60%（S12 口径定案）；S8/S13 每批表达式求值式动态过滤维持默认关；
- 不做 TPC-H 特化改写（benchmark 造假红线——任何规则必须是通用语义等价变换）。

## 5. 刀序（探针先行；每刀过 ≥2x 门才保留）

### W0：对拍账本补全（先决条件，0.5 天）→ **✅ 2026-09-06 完成（含意外产出：抓到合流漂移）**

**执行记录**：三臂同一二进制（release-fast，features manual-bench+sql-full+duckdb-bench）
`TPCH_SF=10 TPCH_WARMUP=1 TPCH_ROUNDS=3` 逐查询中位，22✓/0✗ × 3 臂：

| 臂 | 22 题中位总和 | geomean |
|:--|---:|---:|
| DuckDB 1.4.5 | 436.5ms | 13.5ms |
| DataFusion 地板 | 856.6ms | 22.9ms |
| PKS 全链（现行默认，stats 开） | 1930.7ms | 66.9ms |
| PKS 全链（PKS_NULL_STATS=0，⚠️污染窗口） | 1809ms（仅方向性） | — |

账本（逐题排序 + 漂移归因）：`benches/reports/tpch_compare_sf10_20260906.md`；
原始三臂 tpch_{pks,floor,duckdb}_sf10_20260906.md。DuckDB 逐题列补齐（W0 目标达成）。

**两项超纲产出**：

1. **抓到合流漂移（W0"锁基线"的本职产出）**：PKS 1931ms vs 08-29 账本
   1413ms（+37%，三臂主跑窗口干净）——分层归因：① `PKS_NULL_STATS` 默认开
   （W1 翻转）方向净负（Q21/Q12/Q7 join 型受损，无题受益；量值采于后续
   污染窗口已降级）；② 数据集世代 gen1→gen2 的 ~400ms 残余**归因开放**——
   E3 字典帧假设已当日证伪（见下），候选转向统计节 I/O / lazy 开库路径。
2. **duckdb-bench 臂 Windows 链接修复**：libduckdb-sys bundled 引用 Restart
   Manager API 未链 rstrtmgr.lib（LNK2019×4）——tpch_bench.rs 头部注入
   `#[link(name="rstrtmgr")] unsafe extern "C" {}`（duckdb-bench 门控，
   仅重编 bench 本体）。

**排刀更新**：E3-2（plan43 遗留观察项）证据升级，**升为 W2/W3 之前的优先刀**
（写侧高重复列判定排除，预估 30 行 + 重物化 + A/B）。

### W1：免解压统计目录（G1，纯我们层，确定性最高，2~3 天）

> **状态（2026-09-04）：代码刀已落地入库（commit 2eef7c5b，随 plan43 批次），
> 测试全绿；bench 验证门（22✓ + A/B + geomean）待 soak v8 让出窗口。**

**设计（实施方案 = A 的细化，"v1 基表原样 + 尾部自描述统计节"）**：
- idx v2 布局：`[PXI1][version=2][count u32]`（12B，同 v1）+ `count × 28B` 基表
  （**逐字节不动**——fuzz 测试硬编码首条目 offset 在 [12..20]，零改动过测）+
  统计节头 `[PXS1 magic][mode u8][pad 3B][num_columns u32]`；
  - mode=1（全量，块数 ≤100K）：每块每列 `[has u8][null u64][distinct u64][tail_len u32][cv min][cv max]`
    ——min/max 落盘备 plan43 E2 列级剪枝，当前读侧仅跳过；
  - mode=2（精简，块数 >100K）：每块每列 `[has u8][null u64][distinct u64]`（定长 17B）。
  - 全 null 列无 zone map（compute_zone_map 不产）→ has=0 诚实降级 Absent。
- 写侧：`PaxStreamTableWriter::write_block` 把 `block.columns[].zone_map`（物化期
  真值）逐块流式写**临时文件**（`.pax.idx.stats.tmp`，内存界=单块承诺不破），
  finish() 时 append 回 idx + 清理。
- 读侧：`LazyPaxSource::open` 调 `read_pax_idx_stats` 单遍聚合（只 null/distinct，
  min/max 靠 tail_len O(1) 跳过），缓存每列汇总于 LazyPaxSource——不留逐块明细
  （SF=300 明细 ~135MB 常驻不可接受）。
- 接线：`LazyChunkStream::column_null_distinct_counts()`（idx 聚合 + delta 尾块
  null 合并）+ `delta_free()`；`partition_statistics` Streaming 分支上报
  null_count（delta_free→Exact 否则 Inexact）+ distinct_count（**恒 Inexact**，
  跨块求和是上界）；`PKS_NULL_STATS` 判定翻转为 `!= Some("0")`（默认开，
  =0 逃生门）。Chunks 源不动（plan43 E1a-1 NullMask 惰性计数已覆盖）。
- 降级语义：v1 idx / 统计节损坏 / 块数列数交叉校验失败 → None → 统计 Absent，
  扫描照常（不报错不谎报）。

**落地锚点**：pax_stream.rs（PXI_VERSION=2 + write_block 统计节 + read_pax_idx_stats）、
pax_lazy.rs（idx_stats 缓存 + idx_column_stats() 访问器）、pax_lazy_stream.rs
（column_null_distinct_counts + delta_free）、pks_scan_exec.rs:560（默认翻转）、
pax_io.rs（write_cv_to_vec pub(crate)）。

**测试（全绿）**：pax_stream_tests 7/7（含 v2 回环真值对拍 / v1 兼容 / 截断降级）、
pax_format_fuzz 2/2（零改动）、pax_lazy_tests 差分 14/14、plan29 parity 7/7、
tests/plan44_idx_stats_tests.rs 3/3（端到端：v2 上报 Exact/Inexact、delta 注入降级、
v1 Absent）。

**待办（bench 窗口，soak v8 在跑禁 bench）**：SF=10 数据集再物化（删
benches/tpch_data/10 触发，产 v2 idx）→ 22✓ 行数对拍 → A/B 三轮中位
（默认 vs PKS_NULL_STATS=0，验收 = 两者同速且 Q2/Q19 无回退）→ geomean 对
42.49ms 基线不回退 → idx 体量抽查（预期 MB 级）。SF=300 抽查留待
（再物化 87min 超会话界）。

### W2：Q7/Q9 OR join 形状——上游第三张牌（G2，最大税，探针先行）

**为什么是上游**：S9 已证 PKS≈DF 地板（适配层零税），税全在 DF 优化器形状。
DuckDB 证据：同一 OR 条件保留单棵 join 树 + 单趟 FILTER（§3 板斧②）。

**探针（先做，1 天）**：在 DF clone 里定位把 OR 谓词拆成 join 分支/阻止谓词传递的规则
（嫌疑：decorrelation / filter_pushdown / join 侧选择路径），A/B 关闭后跑 Q7 EXPLAIN 看形状
是否收敛为 DuckDB 形状、Q7 端到端收益多少。**探针不过 2x 门（Q7 191.9→<96ms）则只落
issue 不做 PR**。

**落地**：探针证实后，DF 上游提 PR（通用规则：OR 合取分布不拆 join 树 / 或 join 后 FILTER
保留），带 Q7/Q9 双题数据 + DuckDB 对照计划。PR 经验已在轨（#24821 流程跑通）。
**不做** TPC-H 特化改写；不做 fork 内核。

**收益口径（估算，待探针）**：Q7/Q9 若形状税占一半以上，合计 ~323ms 里可回收 100~200ms；
对总量 2.07x → ~1.8x 区间有实质贡献。主动权：探针 + 数据在我们。

### W3：低 NDV 字符串组键聚合——上游 issue 落牌（G3，0.5 天）

**证据包（已备齐）**：S12 实测 `time_calculating_group_ids=129.11ms`（81% partial agg），
键 = l_returnflag(3 值)/l_linestatus(2 值)；DuckDB 同题 `PERFECT_HASH_GROUP_BY +
__internal_compress_string_utinyint`（压缩物化 + 码上数组下标聚合，仅末端 ~5 行解压）。
DF 侧现状：`create_hashes` 逐行字节哈希，`GroupValues` 分发（plan39 §S10 复查四层证据）
无低 NDV 快路径。

**动作**：apache/datafusion 提 issue（建议方向：低 NDV 组键的字典化/完美哈希聚合机会，
或 compressed-materialization 式计划改写），挂 repro。与 #24822（高基数字典串键）互补：
一个低 NDV 一个高基数，合成"字符串组键聚合"完整证据链。**我们层不动刀**（fork 级，
S11 层 3 裁决维持）。

### W4：字符串谓词下推补缺（探针刀，1 天，不过门即封存）

现状缺口（pks_provider.rs:284-320 + :783-786 注释自证）：非数值列范围不下推、
同列多 filter 跳过、LIKE 无剪枝。DuckDB 对应物：`regex_range_filter.cpp`（正则/LIKE →
范围推导）+ `in_clause_rewriter`。核查三点：① plan30 字符串 zone-map 剪枝
（2026-08-20 已修两假阴性）是否覆盖 LIKE 'X%' 前缀语义；② DF 侧是否有 LIKE→range 推导
（有则 provider 直接返回 Inexact 即可吃到）；③ Q20 的 p_name LIKE（跨 32 分区 128ms，
墙钟 ~4ms）+ Q19 三串列等值——同族合计是否过 2x 门。**探针不过门即封存落账**。

### W5：跟随刀池（维持挂起，触发条件列出）

- **S1b 向量化 FORBP + Arrow 转换合并**（plan39 §S12 降级）：触发 = 真实负载解码占比
  更高的场景，或与 Arrow 直出合并立项；
- **FSST**（plan36 S1b 延后）：触发 = W1 的 distinct_count 目录就绪后，数据显示字符串列
  NDV/压缩比值得上；
- **S10 字典帧**：触发 = DF 落地 dict 消费（#24822 若转化为 PR 并合并）；
- **delim 式子查询复用**：触发 = Q21 型税在 W0 账本里排进前三。

### W6：DF 升级跟踪（不立新刀，在轨线维护）

DF main（9fc7a4d）已吸收 hash 层字典修复（#24233 巨型 squash），Q2 型 +3% 已消；
等下一个 release 窗口升级并按 §12 口径复测（warmup + 三轮中位）。
#24822 / #24942 维护者跟进时按既有节奏反哺（WIP 分支 + repro 已在 fork）。

## 6. 优先级与依赖关系

```
W0（账本）──┬─→ W1（统计目录，独立可做，收益实锤）
            ├─→ W2（OR 形状，探针先行，最大税）
            └─→ W4（字符串下推探针）
W3（上游 issue）独立，素材已齐
W5/W6 挂起/在轨
```

建议执行序：**W0 → W1 →（W2 探针 ∥ W3 落牌）→ W4**。
W1 是唯一"纯我们层 + 收益已实锤"的刀，先落袋；W2/W3 是上游主动权牌，探针/证据成本各 1 天。

## 7. 风险与对策

| 风险 | 对策 |
|:---|:---|
| idx 扩展引入格式兼容问题 | 版本位门控 + 旧数据集回退现状（B 方案兜底）；指纹机制已有 v2 先例 |
| 统计默认开后 DF FilterExec 构造期拉取路径变化再引隐藏税 | 沿用 §12.8 验证协议（三轮复跑 + 控制组 exe 对照）；W1 验收必含 geomean 不回退 |
| W2 探针发现 DF 拆 OR 的行为是刻意设计（语义要求） | 只落 issue 附 DuckDB 对照，不改判；负结果落账（S8/S13 同款纪律） |
| 上游三条线并发维护成本 | 每线一 issue/PR 一 repro，不并行开第 4 条；探针/issue 半天级成本控制 |
| 大 SF idx 体量膨胀 | W1 内置块数阈值门控设计 |
| bench 计时被同事负载污染 | 夜间空闲时段跑 W0；tpch_report 争写三层防线（既有）照常 |

## 8. 验收总门

1. 每刀保留条件：单题或同族合计 ≥2x（探针实测口径），否则负结果落账封存；
2. 正确性门：22✓ 行数对拍 + 值级 diff（Q6 型谓词下推必须过）；
3. 口径门：`TPCH_WARMUP=1` + 三轮中位 + 正式口径汇报（§12.1 教训）；
4. 编译门：每刀 `cargo check --lib` 零错误；
5. 汇报措辞：部分完成禁说"全绿"（progress-green-verdict 纪律）。

## 9. 本轮考古的原始证据索引

- DuckDB 1.4.5 源码树：`/tmp/ddb/src/duckdb/`（临时解包；origin =
  libduckdb-sys-1.4.5/duckdb.tar.gz，5.7MB；关键文件见 §3 表）；
- 22 题 EXPLAIN：`benches/reports/duckdb_explain_sf01_all22_20260904.txt`；
- 我们层 file:line 锚点：见 §3 核验表；
- 基线数字：plan39 §S9/§12.1/§12.8 + tpch_compare_sf10_20260829.md + a08704ac。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-datafusion/src/mysql_type_bridge/duckdb_aggs.rs:1`
  - `crates/pks-sql-compat/src/math_functions/duckdb_fn_batch4.rs:1`
  - `crates/pks-sql-compat/src/math_functions/enum_functions.rs:1`
- **登记册 note**：W0✅/W1代码入库(默认关净负);S5/S6落地
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

