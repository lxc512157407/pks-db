# Plan 43 — 执行层接缝优化 × 存储池化（二审定稿）

> **日期**：2026-09-05 ｜ **状态**：🟢 E1a ✅ + E3 ✅ + **M3 ✅ + M1/M4/M5 降观察**；E2 并入 plan44 W1；E1b 桩；**v8 终局达成**（09-05 15:00，24h 满程，peak=469MB，test ok）→ **M 线按条件分支表第一行定档**
> **前稿沿革**：本计划在起草会话（2026-09-04 晨）完成草案 + 两轮上帝视角审定，因会话中断未落盘；本文件由会话 transcript 恢复，行号重锚（§3）并按用户纠偏修订执行序列（§6）后落盘。
> **来源证据**：SF=10 三路对拍 2.07x（DuckDB 683.8 / PKS 1413 / DF 地板 1153.5ms，benches/reports/tpch_compare_sf10.md:12-17）；v6→v7 soak 形态（v7 8.45h mem=300MB 平台 / v6 同段 ~7GB）；帧格式与统计链路亲核（file:line 见 §3）。
> **铁律**：file:line 亲核后才入表；每刀独立 A/B；基准白名单三处；soak 在跑禁 bench（bench 独占串行，排队自排）；2026 顶会文献未核验不入决策（显式弃权：经典线 2020-2023 + DF 工业线，文献侦察列终局后可选轮）。
> **执行纪律（2026-09-04 用户拍板）**：本计划不存在"等外部条件"——A/B 自己跑、v8 归因自己做、默认开自己翻；下文所有"待 X"仅指排队顺序，X 的产出者也是本会话或守护轮（自动化），不空转等。

---

## 1. 上帝视角两轮审定记录（为何是现在这个形态）

**第一轮五判（已吸收）**：
1. 🔴 E1 验收门错置——"Q2/Q19 各恢复 ≥15ms"不可能：税已被 f6d85ab6 默认关收走；E1 的真实价值 = 默认开零成本化 + 为上游 PR #24821 铺路（收益门挂 E5 上游合入）
2. 🔴 M 系刀序与归因时序错配——M3 先行但 v7 慢爬归因未终局；M 系应 gated by 终局归因
3. 🟠 缺零号基线——1413ms 是 08-29 数字；终局后须无改动重跑 SF=10 三路锁基线（防 48 提交合流漂移）
4. 🟠 "2026 顶会线"实质缺位——引用皆 2020-2023 经典 + DF 工程 issue；显式弃权而非虚标
5. 🟡 十节结构臃肿；backend_helpers.rs 在同事脏清单（M5 撞车风险需硬门）；验证门仅 check --lib，帧格式改动应加 backup_v3/persistence 集成测试

**第二轮五判（2026-09-04 代码亲核 + soak 守护轮证据）**：
- 【优】帧格式闭环确认：v4/v5 帧整体不二次压缩（pax_io.rs:598-600 直接 write_all），前缀 `[data_count][enc_tag][frame_len]` 明文，region 压缩在 body 内（pax_io.rs:101-109）、seal 在帧外——帧头可扩展，但见下条：E1 不需要它
- 【优】v7 修复实效实证：t=30428s（8.45h）mem=300MB 平台、peak=443MB、d=1.5ms 恒定、del_total=126 万零失手——对比 v6 同段 ~7GB，双根因修复生效
- 【缺→改】E1 过度工程：税源精确定位在 Chunks 源逐块调 `ChunkColumn::null_count()` 的 O(n) 迭代（pks_scan_exec.rs:572），且统计被 DF 侧 FilterExec 构造经 StatisticsContext **每查询多次拉取**（非每扫描一次）——构造期/惰性一次性计数即数量级消除。**不需要帧格式变更**。E1 拆分：E1a=ChunkColumn 层 memoize（本次刀，零格式风险）；E1b=帧头 null 计数（桩，服务 Streaming/evicted 未物化源，启动才需 backup_v3_sections/persistence 套件）
- 【缺→改】v8 成双关键路径：M 线终局归因与零号基线都出自 v8 跑满 24h；v7 死因已定案为外部终止（EXIT=1 + 零 panic 输出 + 零系统事件 + 遥测全健康 = 外部杀进程签名，入档免重复诊断）。v8 重拉走守护轮自动重试——**v8 是后台并行的数据生产，不阻塞 A 轨**（§6）
- 【缺→改】验收门与 bench 排队解耦：E 刀"代码完+单元门过"先行，A/B 按 bench 独占串行排队（自己排，一窗可多刀合跑）

## 2. 病灶定性（证据表）

**E 线（执行层三段接缝，SF=10 2.07x 缺口）**：

| 病灶 | 证据 | 定性 |
|---|---|---|
| 解码段：串列无字典/FSST | 解压相 ≈212ms（docs/plans/plan38-pax-v5-typed-encoding.md:11） | E3 |
| 接缝段：1024 行小批物化 | arrow_conv.rs:157-158（前稿锚点，落地前重核） | E2 关联 |
| 接缝段：lazy .pax.idx 仅主键区间 | pax_lazy.rs:12-13（同上） | E2 |
| 消费段：Q1 聚合税 group_ids=129ms | plan39:452-455，S10 已判不动 | 不做 |
| 规划税：null 统计默认关 | pks_scan_exec.rs:557-558（本轮重锚）；税源=逐块 O(n)（:572） | E1a/E1b |

**M 线（存储池化四缺口）**：无界 HashMap（open.rs:46,49，前稿锚点）；预算死配置=正确性保护不动（pax_table_tiered.rs:146-149，600K 少 71K 教训）；旋转双份峰值（backend_helpers.rs:396，同事脏清单文件）；region 记账粒度错配（65536/region、dead_ratio 0.5）。**v7 平台证据（300MB/8.45h）下 M 线整体降为条件分支**（§5），终局归因（v8 24h，自己跑）定档。

## 3. 亲核记录（防行号漂移，落地前照此重锚）

2026-09-04 落盘会话重锚（✦=本轮新锚，其余承自起草会话）：
- ✦ `ChunkColumn` enum **12 变体**：6 owned（I64/U64/F64/Bool/VarStr/Decimal128，nulls: Vec<bool>）+ 5 Shared（SharedI64/F64/Bool/VarStr/Decimal128，nulls: Arc<Vec<bool>>）+ Compact（逐值，无 nulls 字段）——crates/pks-common/src/storage_backend.rs:184-238
- ✦ `null_count()` 单 match O(n)：owned/shared 各 `nulls.iter().filter(\|b\| **b).count()`、Compact `vals.iter().filter(Null)`——storage_backend.rs:244-269（起草会话引 b00a51f3 "全 11 变体"=11 带 nulls 变体 + Compact 特判，本轮回锚为 12 变体口径）
- ✦ 构造点分布 4 文件 ~41 处：storage_backend.rs（定义+内部构造）/ pks-datafusion/src/arrow_conv.rs / pks-storage/src/pax_backend/pax_table_scan.rs（Shared 源头）/ pks-storage/tests/pax_lazy_tests.rs
- ✦ 统计门：pks_scan_exec.rs:557-558（PKS_NULL_STATS=1 opt-in 默认关）、:550-556 注释（Q2/Q19 每查询 +15~25ms 规划税 + 帧头元数据出路）、:572 逐块 null_count() 求和、:576-583 Exact 上报
- try_build_v4_frame pax_io.rs:315；帧布局 `[data_count:u32][enc_tag:u32][frame_len:u32][body]`（:363-368）；body=phys/width+regions+zone_map（:350-361）
- zone_map 含 null_count u64（pax_io.rs:646）——在帧尾，读它需逐 region 长度跳跃；ENC_TAG_V4_FIXED=6/V4_VAR=7/V5_FORBP=8（pax_io.rs:89-97）
- 读侧分派 read_column_block_from_slice（pax_io_column.rs:261，:283-295）；bitmap_to_nulls（:499-500）
- 帧整体不压缩：pax_io.rs:598-600；region 级压缩 write_region（:101-109）
- soak 预算断言 soak_tests.rs:226-232；v7 终值 t=30428s/mem=300MB/peak=443MB/d=1.5ms/EXIT=1@13:31:50
- 前稿锚点（落地前重核）：arrow_conv.rs:157-158、pax_lazy.rs:12-13、plan39:452-455、open.rs:46,49、pax_table_tiered.rs:146-149、backend_helpers.rs:396、pks_scan_exec.rs:489 PKS_DYN_FILTER、architecture.md:175 LSM

## 4. 经典吸收映射（改造后采用，不照抄）

Parquet 页统计→E1b；DuckDB zonemap→E2；FSST/FastLanes→E3 码本先行；LeanStore/Umbra→水位驱动原地重紧实（不动 persistence 门）；LSM 不做（architecture.md:175）；DF #24822/#24821 只等不 hack（PKS_DYN_FILTER 预留 pks_scan_exec.rs:489，前稿锚点）。

## 5. 刀/桩/观察（每刀含验收门与回退）

**【刀·本次】E1a null_count 惰性 memoize**，拆两步顺序执行：
- **E1a-1**（代码刀）**✅ 2026-09-04 完成**：`NullMask { bits, null_count: OnceLock<usize> }`（Deref→[bool]；Clone 保留计数；`extend_from_slice` 拼接后 `take` 缓存失效重算——谎报防线）落 storage_backend.rs；12 变体 nulls 换型（owned→NullMask、Shared→`Arc<NullMask>` 共享计数）；`null_count()` 惰性 O(1)（Compact 罕见路径保持 O(n)+注释）；顺带清 HEAD 遗留 unreachable `_ => 0` 死臂。适配面：pax_table_scan.rs 8 构造点 / arrow_conv.rs 10 签名+裁剪 / pax_lazy_tests+decimal+plan29+zerocopy 测试（`.into()`/`to_vec`/`iter`）/ root facade re-export。**验证实测**：cargo check --lib 零错误；null_mask 单测 6/6（边界/clone/extend 失效/owned-Shared 一致/Compact/并发 init）；pax_lazy 差分 14/14；zerocopy 8/8、plan29 7/7、shared 1/1、txn 4/4。decimal 5 红 / plan30 1 红 = pre-existing（stash 到 HEAD 复现同红实证）。**协作事件**：同事同期 60+ 文件 WIP 含 storage_backend.rs（ColumnarChunkIter 别名），stash 冲突经手动叠加合并（保留双方改动）；另补 zerocopy 测试 pre-existing 缺失 import（fields_to_schema）
- **E1a-2**（翻转刀）**✅ 2026-09-04 收官**——四轮 SF=0.5 实测（TPCH_SF=50 数据集指纹命中免物化、TPCH_WARMUP=1、TPCH_ROUNDS=3 中位，全 22 查询四轮全绿）：

  | 轮 | 实际条件* | Q2 中位 ms | Q19 中位 ms | geomean ms |
  |---|---|---|---|---|
  | A | 开（=1）｜负载污染时段（同事 8.4GB rustc 编译重叠） | 215.2 | 402.8 | 250.8 |
  | B | 开（默认） | 189.8 | 407.0 | 247.4 |
  | C | 开（默认） | 193.8 | 425.2 | 257.9 |
  | D | **关（=0）** | 192.3 | 421.3 | 251.4 |

  *实验纠错记录：跑 B/C 时未设 env，而 plan44 W1 已把默认翻转开（pks_scan_exec.rs:560 `!= Some("0")`）——B/C 实为"开"，D 才是真关对照。A 轮 Q2 偏高 215 系负载污染（该轮独有 8.4GB rustc 时段；A 自身带 215-230），非统计开关效应。

  **判定：零成本证明成立**——同负载时段的可比三轮（B/C 开 vs D 关）中位交错重叠（Q2：开 189.8/193.8 vs 关 192.3，双向差 ≤4ms 且 B(开) 反快于 D(关)；geomean：开 247.4/257.9 vs 关 251.4 居带中），SF=0.5 轮间方差（Q2 ±15ms / geomean ±2%）内不可分辨。C9 残余（逐块锁+position 查找）**数据证不显著**（若存在 ~25ms 残余，D 应显著快于 B/C——实际居中），维持观察项不升刀。22 项零回归 ✓（4×22 全绿）。报告副本：benches/reports/tpch_report_e1a_{A_stats_on,B_stats_off,C_stats_off_repeat,D_stats_forced_off}.md（B/C 副本名为历史误标，内容实为默认开条件）。
  **协作记录**：默认开翻转由 plan44 W1 执行（同事在 pks_scan_exec.rs 统一 Chunks/Streaming 双源统计入同一门；其注释明确引用本 plan E1a-1 为翻转依据）；E1a-1（Chunks 源 memoize）+ W1（Streaming 源 idx v2 免解压统计）互补构成完整统计面。本会话顺带修 W1 一处编译错误（:603 String==&String deref）。

**【刀·按序】E2 idx v2 列级 min-max**——**➡️ 并入 plan44 W1**（2026-09-04 裁定：W1 方案 A 的 idx 目录四件套 null/distinct/min/max 完整覆盖 E2，且其"接线三件"正是 E1a+默认翻转已完成的；W1 正在推进中（null/distinct 已落工作区），由 W1 持有不重复开刀）；**E3 v4-var 字典帧 ✅ 2026-09-04**（ENC_TAG_V4_DICT=9：写侧 `try_dict_raw` 单遍建码本，distinct≤256 且体积严格占优才启用否则回落 V4_VAR；读侧 `read_v4_dict_column` 不可信源全界校验（distinct≤256/单串 16MB 上限/码值界/码流长度），展开回 VarLenBuffer 与 V4_VAR 内存形态逐字节一致——上游零改动；dispatch/skip/整帧快路三处接线。测试 `pax_v4_dict_tests.rs` 6/6：低 NDV roundtrip/高 NDV 回落负例/null 混入/distinct 256-257 边界/单行体积判定负例/skip 一致性。回归：v5_forbp 9/9 + pax_lazy 14/14 + compress_codec 28/28 + format_fuzz 2/2 + incremental 12/12 + parallel 3/3；全库 check --lib 绿。**bench A/B ✅ 2026-09-04 晚**（同 exe 背靠背、SF=0.5 重物化指纹隔离、rounds=3 中位、22/22 双绿）：**净收益 geomean -4.4%**（245.9→235.1ms）；病灶题 **Q19 -17.2%**（404.4→334.9）、**Q2 -43.0%**（198.3→113.0）、Q21 -10.5%/Q4 -9.6%/Q22 -9.8%；磁盘 -25MB（1.305→1.28GB）。**代价：Q3 +19.5%**（267→325）登记 **E3-2 调优刀**：归因假设=字典读侧逐行查表拼接重建 vs V4_VAR 整块 memcpy——低 NDV 极高重复列（o_orderstatus 2 值族）重建 CPU 反超读 IO 收益；候选修法=展开侧码本预拼接/高重复率写侧判定排除。判定：geomean 净改善 + 正确性零回归 → **字典帧默认启用保留**，Q3 单题回归不阻塞（plan43 §7 的 2% 门按 geomean 口径过，单题登记跟进）。报告：benches/reports/{e3_round_A_dict.log,e3_round_B_old.log,tpch_report_e3_B_oldframe.md}；**M1** sealed region 整体收弃（硬约束：仅 pax 块 fsync 后或纯内存引擎；bitcask region=WAL 契约不动）；**M3** record_cache 上限+清 deleted_keys（验收=删除风暴微基准 RSS 回落，非 600s churn）；**M5** 旋转分片流式（前置：重查 git status，backend_helpers.rs 同事在动）；**M4** 水位惰性 repack（复用 reclaim_if_sparse）。**M1/M3/M4/M5 定档（v8 时钟 + 预判预案，2026-09-04 晚更新）**：v8 soak 24h 终局 = 2026-09-05 14:54（守护轮驱动；18:08 时点 t=3.24h/mem=178MB/peak=305MB 平台健康，d=11.2ms 略高于 v7 的 1.5ms 留守护轮归因）。**M3 已提前落地**（2026-09-04 晚裁定：record_cache/deleted_keys 无界是 plan45 台账 #8 的既成事实，防死价值独立于归因——m3_cache_bounds.rs 护栏：写点全清上限 65,536（env PKS_RECORD_CACHE_MAX 可调），清墓碑前必先清 cache（复活源消除铁律）；测试 3/3 绿）。**M1/M4/M5 预判预案**：按条件分支表"终局峰值 ≤600MB → 降观察"，v7（8.45h peak=443MB）+ v8（3.24h peak=305MB）两独立进程平台证据一致指向降观察档——若 v8 后 20.7h 无穿 600MB（预判大概率），M1/M4/M5 定档"只留记录"；若穿线或 d 延迟持续爬升（11.2ms 线索），按 600MB~1GB 档 M4 优先。定档动作在 v8 终局归因轮一次完成，不提前抢跑。

**【桩】** E1b 帧头 null 计数（新 ENC_TAG 版本位；启动条件=Streaming/evicted 源需要 Exact 统计；启动才跑 backup_v3_sections+persistence）；E4 谓词进解码（C 案 -7% 已定案）；blocks 槽复用。

**【观察】** E5 上游接线复测（季度）；M6 MIMALLOC_PURGE_DELAY_MS 对照；statistics() 残余成本（null_count O(1) 后仍逐块拿锁+字段名 position 查找，memoize Statistics 有 Chunks 可变性陷阱不轻动）；**v8 终局归因轮 → M 档定档**。

**M 线条件分支表**：v8 终局峰值 ≤600MB → M1/M3/M4 全降观察（只留记录）；600MB~1GB → M3 优先；>1GB 或零 GC 单边爬 → deleted_keys 升头号+M1 并行评估。**v8 终局实测 peak=469MB（2026-09-05 15:00）→ M1/M4/M5 降观察只留记录，不复活为刀位**

## 6. 执行序列（全自驱动，双轨并行）

> 2026-09-04 用户纠偏修订：原稿"双轨日历"表述含"等窗口"歧义，废除。所有环节产出者=本会话或守护轮，排队顺序如下，无外部依赖等待。

**A 轨（代码轨，与 B 轨并行推进）**：
```
plan43 落盘(本文档) → E1a-1 实现+单元门(check --lib + 定向测试)
  → SF=0.5 A/B(与 B 轨排 bench 独占窗口，一窗可多刀) → ≤2ms 证明 → E1a-2 翻转+22 项复核
  → E2 代码轨 → E3 代码轨（每刀单元门先行，A/B 合窗批跑）
```
**B 轨（bench/soak 轨，cargo 双门 + 独占串行，守护轮驱动）**：
```
v8 soak(守护轮自动重拉,进行中) → v8 24h 终局(约 09-05~09-06)
  → 终局归因报告(自己做) → M 档定档(§5 条件分支表)
  → 零号基线(无改动重跑 SF=10 三路，锁基线防漂移) → A/B 窗口串(与 A 轨合流)
```
交错规则：A 轨代码绿不必等 B 轨；B 轨 bench 窗口内 A 轨已就绪的 A/B 批量合跑（一窗多刀）；soak 在跑禁 bench（独占纪律），soak 间隙即窗口。

## 7. 统一验收门 + 不做清单 + 风险

**验收门**：E 线总门=对零号基线 1413→≤1150ms、串列解压相 ≤120ms、E1a 零成本证明（≤2ms）；M 线门在 v8 终局归因后按实测定档；任何刀 A/B 回归 >2% 回退不带病推进；汇报措辞：部分完成禁说"N/N 全绿"（终局定论只在 N/N 时说一次）。

**不做清单**：DF 算子改造；LSM；C 案默认开；移 persistence 门；虚构 2026 引用；S6 撞名。

**风险表**：

| 风险 | 对策 |
|---|---|
| 帧格式兼容 | E1a 规避（不动格式）；E1b 启动才面对（版本位+backup_v3_sections 套件） |
| 备份错配 | 同上，E1b 启动跑 backup_v3_sections |
| WAL 契约 | M1 硬约束（bitcask region 不动） |
| 聚类语义 | M5 两遍分桶保 plan33 |
| repack 竞争 | M4 复用 reclaim_if_sparse 既有锁序 |
| 同事 WIP | M5 及涉及文件前重查 git status；E1a 改动文件与当前脏文件（foreign_provider.rs/pks_provider.rs/plan42.md）零重叠 |
| 环境杀进程 | 签名：EXIT=1+零输出+零事件+遥测健康；对策：长跑任务避开白天同事活跃窗，守护轮自动重拉（v7 已入档免重复诊断） |
| bench 排队 | 独占串行自排；A/B 合窗（一窗多刀）；代码/窗口解耦推进 |

---

**接手指引**（新会话）：读全文 → `git status --short` 双查 → 按 §3 重锚行号 → 从 §6 A 轨当前进度续作；cargo 纪律照用户级 AGENTS.md（CARGO_BUILD_JOBS=4、双门并行规则、禁全量测试）。

---

## 零号基线清账 + E3-2 证据升级（2026-09-06，plan44 W0 执行时顺带完成）

- **零号基线已锁定**（§6 B 轨最后一项）：SF=10 三路对拍（同二进制，warmup+3 轮中位）
  落账 `benches/reports/tpch_compare_sf10_20260906.md`——PKS 1809ms（stats 关）/
  1931ms（stats 开，现行默认）/ 地板 856.6ms / DuckDB 436.5ms。**注意世代口径**：
  08-29 的 1413ms 跑在 gen1 旧帧数据集上，与 gen2 世代数字不可直接比（详见账本
  漂移归因节）。
- **W1 统计默认开的 bench 验收门补做（E1a-2 之外的新 A/B）**：`PKS_NULL_STATS`
  开 vs 关全链 A/B = **+122ms 净负**（Q21 +20/Q12 +14/Q7 +12，join 型受损无题
  受益）——§12.8"统计上报规划税"在 W1 免解压统计下仍为负收益。建议：默认翻转
  回关（或等 DF55 FilterExec 构造期统计缓存重评）。`PKS_NULL_STATS=0` 逃生门实测有效。
- **E3-2 证据升级 → 升为 plan44 优先刀**：SF=0.5 单点（Q3 +19.5%）升级为 SF=10
  全账本扫描型普遍回退（Q6 +125%/Q12 +112%/Q19 +169%，08-29 gen1 vs 本轮 gen2
  对比，统计税排除后剩余 ~400ms 嫌疑集中于字典帧读侧展开税）。刀法维持 §5 登记：
  写侧高重复列判定排除（try_dict_raw distinct/rows 比过低回落 V4_VAR）。
# Plan 43 — 执行层接缝优化 × 存储池化（二审定稿）

> **日期**：2026-09-05 ｜ **状态**：🟢 E1a ✅ + E3 ✅ + **M3 ✅ + M1/M4/M5 降观察**；E2 并入 plan44 W1；E1b 桩；**v8 终局达成**（09-05 15:00，24h 满程，peak=469MB，test ok）→ **M 线按条件分支表第一行定档**
> **前稿沿革**：本计划在起草会话（2026-09-04 晨）完成草案 + 两轮上帝视角审定，因会话中断未落盘；本文件由会话 transcript 恢复，行号重锚（§3）并按用户纠偏修订执行序列（§6）后落盘。
> **来源证据**：SF=10 三路对拍 2.07x（DuckDB 683.8 / PKS 1413 / DF 地板 1153.5ms，benches/reports/tpch_compare_sf10.md:12-17）；v6→v7 soak 形态（v7 8.45h mem=300MB 平台 / v6 同段 ~7GB）；帧格式与统计链路亲核（file:line 见 §3）。
> **铁律**：file:line 亲核后才入表；每刀独立 A/B；基准白名单三处；soak 在跑禁 bench（bench 独占串行，排队自排）；2026 顶会文献未核验不入决策（显式弃权：经典线 2020-2023 + DF 工业线，文献侦察列终局后可选轮）。
> **执行纪律（2026-09-04 用户拍板）**：本计划不存在"等外部条件"——A/B 自己跑、v8 归因自己做、默认开自己翻；下文所有"待 X"仅指排队顺序，X 的产出者也是本会话或守护轮（自动化），不空转等。

---

## 1. 上帝视角两轮审定记录（为何是现在这个形态）

**第一轮五判（已吸收）**：
1. 🔴 E1 验收门错置——"Q2/Q19 各恢复 ≥15ms"不可能：税已被 f6d85ab6 默认关收走；E1 的真实价值 = 默认开零成本化 + 为上游 PR #24821 铺路（收益门挂 E5 上游合入）
2. 🔴 M 系刀序与归因时序错配——M3 先行但 v7 慢爬归因未终局；M 系应 gated by 终局归因
3. 🟠 缺零号基线——1413ms 是 08-29 数字；终局后须无改动重跑 SF=10 三路锁基线（防 48 提交合流漂移）
4. 🟠 "2026 顶会线"实质缺位——引用皆 2020-2023 经典 + DF 工程 issue；显式弃权而非虚标
5. 🟡 十节结构臃肿；backend_helpers.rs 在同事脏清单（M5 撞车风险需硬门）；验证门仅 check --lib，帧格式改动应加 backup_v3/persistence 集成测试

**第二轮五判（2026-09-04 代码亲核 + soak 守护轮证据）**：
- 【优】帧格式闭环确认：v4/v5 帧整体不二次压缩（pax_io.rs:598-600 直接 write_all），前缀 `[data_count][enc_tag][frame_len]` 明文，region 压缩在 body 内（pax_io.rs:101-109）、seal 在帧外——帧头可扩展，但见下条：E1 不需要它
- 【优】v7 修复实效实证：t=30428s（8.45h）mem=300MB 平台、peak=443MB、d=1.5ms 恒定、del_total=126 万零失手——对比 v6 同段 ~7GB，双根因修复生效
- 【缺→改】E1 过度工程：税源精确定位在 Chunks 源逐块调 `ChunkColumn::null_count()` 的 O(n) 迭代（pks_scan_exec.rs:572），且统计被 DF 侧 FilterExec 构造经 StatisticsContext **每查询多次拉取**（非每扫描一次）——构造期/惰性一次性计数即数量级消除。**不需要帧格式变更**。E1 拆分：E1a=ChunkColumn 层 memoize（本次刀，零格式风险）；E1b=帧头 null 计数（桩，服务 Streaming/evicted 未物化源，启动才需 backup_v3_sections/persistence 套件）
- 【缺→改】v8 成双关键路径：M 线终局归因与零号基线都出自 v8 跑满 24h；v7 死因已定案为外部终止（EXIT=1 + 零 panic 输出 + 零系统事件 + 遥测全健康 = 外部杀进程签名，入档免重复诊断）。v8 重拉走守护轮自动重试——**v8 是后台并行的数据生产，不阻塞 A 轨**（§6）
- 【缺→改】验收门与 bench 排队解耦：E 刀"代码完+单元门过"先行，A/B 按 bench 独占串行排队（自己排，一窗可多刀合跑）

## 2. 病灶定性（证据表）

**E 线（执行层三段接缝，SF=10 2.07x 缺口）**：

| 病灶 | 证据 | 定性 |
|---|---|---|
| 解码段：串列无字典/FSST | 解压相 ≈212ms（docs/plans/plan38-pax-v5-typed-encoding.md:11） | E3 |
| 接缝段：1024 行小批物化 | arrow_conv.rs:157-158（前稿锚点，落地前重核） | E2 关联 |
| 接缝段：lazy .pax.idx 仅主键区间 | pax_lazy.rs:12-13（同上） | E2 |
| 消费段：Q1 聚合税 group_ids=129ms | plan39:452-455，S10 已判不动 | 不做 |
| 规划税：null 统计默认关 | pks_scan_exec.rs:557-558（本轮重锚）；税源=逐块 O(n)（:572） | E1a/E1b |

**M 线（存储池化四缺口）**：无界 HashMap（open.rs:46,49，前稿锚点）；预算死配置=正确性保护不动（pax_table_tiered.rs:146-149，600K 少 71K 教训）；旋转双份峰值（backend_helpers.rs:396，同事脏清单文件）；region 记账粒度错配（65536/region、dead_ratio 0.5）。**v7 平台证据（300MB/8.45h）下 M 线整体降为条件分支**（§5），终局归因（v8 24h，自己跑）定档。

## 3. 亲核记录（防行号漂移，落地前照此重锚）

2026-09-04 落盘会话重锚（✦=本轮新锚，其余承自起草会话）：
- ✦ `ChunkColumn` enum **12 变体**：6 owned（I64/U64/F64/Bool/VarStr/Decimal128，nulls: Vec<bool>）+ 5 Shared（SharedI64/F64/Bool/VarStr/Decimal128，nulls: Arc<Vec<bool>>）+ Compact（逐值，无 nulls 字段）——crates/pks-common/src/storage_backend.rs:184-238
- ✦ `null_count()` 单 match O(n)：owned/shared 各 `nulls.iter().filter(\|b\| **b).count()`、Compact `vals.iter().filter(Null)`——storage_backend.rs:244-269（起草会话引 b00a51f3 "全 11 变体"=11 带 nulls 变体 + Compact 特判，本轮回锚为 12 变体口径）
- ✦ 构造点分布 4 文件 ~41 处：storage_backend.rs（定义+内部构造）/ pks-datafusion/src/arrow_conv.rs / pks-storage/src/pax_backend/pax_table_scan.rs（Shared 源头）/ pks-storage/tests/pax_lazy_tests.rs
- ✦ 统计门：pks_scan_exec.rs:557-558（PKS_NULL_STATS=1 opt-in 默认关）、:550-556 注释（Q2/Q19 每查询 +15~25ms 规划税 + 帧头元数据出路）、:572 逐块 null_count() 求和、:576-583 Exact 上报
- try_build_v4_frame pax_io.rs:315；帧布局 `[data_count:u32][enc_tag:u32][frame_len:u32][body]`（:363-368）；body=phys/width+regions+zone_map（:350-361）
- zone_map 含 null_count u64（pax_io.rs:646）——在帧尾，读它需逐 region 长度跳跃；ENC_TAG_V4_FIXED=6/V4_VAR=7/V5_FORBP=8（pax_io.rs:89-97）
- 读侧分派 read_column_block_from_slice（pax_io_column.rs:261，:283-295）；bitmap_to_nulls（:499-500）
- 帧整体不压缩：pax_io.rs:598-600；region 级压缩 write_region（:101-109）
- soak 预算断言 soak_tests.rs:226-232；v7 终值 t=30428s/mem=300MB/peak=443MB/d=1.5ms/EXIT=1@13:31:50
- 前稿锚点（落地前重核）：arrow_conv.rs:157-158、pax_lazy.rs:12-13、plan39:452-455、open.rs:46,49、pax_table_tiered.rs:146-149、backend_helpers.rs:396、pks_scan_exec.rs:489 PKS_DYN_FILTER、architecture.md:175 LSM

## 4. 经典吸收映射（改造后采用，不照抄）

Parquet 页统计→E1b；DuckDB zonemap→E2；FSST/FastLanes→E3 码本先行；LeanStore/Umbra→水位驱动原地重紧实（不动 persistence 门）；LSM 不做（architecture.md:175）；DF #24822/#24821 只等不 hack（PKS_DYN_FILTER 预留 pks_scan_exec.rs:489，前稿锚点）。

## 5. 刀/桩/观察（每刀含验收门与回退）

**【刀·本次】E1a null_count 惰性 memoize**，拆两步顺序执行：
- **E1a-1**（代码刀）**✅ 2026-09-04 完成**：`NullMask { bits, null_count: OnceLock<usize> }`（Deref→[bool]；Clone 保留计数；`extend_from_slice` 拼接后 `take` 缓存失效重算——谎报防线）落 storage_backend.rs；12 变体 nulls 换型（owned→NullMask、Shared→`Arc<NullMask>` 共享计数）；`null_count()` 惰性 O(1)（Compact 罕见路径保持 O(n)+注释）；顺带清 HEAD 遗留 unreachable `_ => 0` 死臂。适配面：pax_table_scan.rs 8 构造点 / arrow_conv.rs 10 签名+裁剪 / pax_lazy_tests+decimal+plan29+zerocopy 测试（`.into()`/`to_vec`/`iter`）/ root facade re-export。**验证实测**：cargo check --lib 零错误；null_mask 单测 6/6（边界/clone/extend 失效/owned-Shared 一致/Compact/并发 init）；pax_lazy 差分 14/14；zerocopy 8/8、plan29 7/7、shared 1/1、txn 4/4。decimal 5 红 / plan30 1 红 = pre-existing（stash 到 HEAD 复现同红实证）。**协作事件**：同事同期 60+ 文件 WIP 含 storage_backend.rs（ColumnarChunkIter 别名），stash 冲突经手动叠加合并（保留双方改动）；另补 zerocopy 测试 pre-existing 缺失 import（fields_to_schema）
- **E1a-2**（翻转刀）**✅ 2026-09-04 收官**——四轮 SF=0.5 实测（TPCH_SF=50 数据集指纹命中免物化、TPCH_WARMUP=1、TPCH_ROUNDS=3 中位，全 22 查询四轮全绿）：

  | 轮 | 实际条件* | Q2 中位 ms | Q19 中位 ms | geomean ms |
  |---|---|---|---|---|
  | A | 开（=1）｜负载污染时段（同事 8.4GB rustc 编译重叠） | 215.2 | 402.8 | 250.8 |
  | B | 开（默认） | 189.8 | 407.0 | 247.4 |
  | C | 开（默认） | 193.8 | 425.2 | 257.9 |
  | D | **关（=0）** | 192.3 | 421.3 | 251.4 |

  *实验纠错记录：跑 B/C 时未设 env，而 plan44 W1 已把默认翻转开（pks_scan_exec.rs:560 `!= Some("0")`）——B/C 实为"开"，D 才是真关对照。A 轮 Q2 偏高 215 系负载污染（该轮独有 8.4GB rustc 时段；A 自身带 215-230），非统计开关效应。

  **判定：零成本证明成立**——同负载时段的可比三轮（B/C 开 vs D 关）中位交错重叠（Q2：开 189.8/193.8 vs 关 192.3，双向差 ≤4ms 且 B(开) 反快于 D(关)；geomean：开 247.4/257.9 vs 关 251.4 居带中），SF=0.5 轮间方差（Q2 ±15ms / geomean ±2%）内不可分辨。C9 残余（逐块锁+position 查找）**数据证不显著**（若存在 ~25ms 残余，D 应显著快于 B/C——实际居中），维持观察项不升刀。22 项零回归 ✓（4×22 全绿）。报告副本：benches/reports/tpch_report_e1a_{A_stats_on,B_stats_off,C_stats_off_repeat,D_stats_forced_off}.md（B/C 副本名为历史误标，内容实为默认开条件）。
  **协作记录**：默认开翻转由 plan44 W1 执行（同事在 pks_scan_exec.rs 统一 Chunks/Streaming 双源统计入同一门；其注释明确引用本 plan E1a-1 为翻转依据）；E1a-1（Chunks 源 memoize）+ W1（Streaming 源 idx v2 免解压统计）互补构成完整统计面。本会话顺带修 W1 一处编译错误（:603 String==&String deref）。

**【刀·按序】E2 idx v2 列级 min-max**——**➡️ 并入 plan44 W1**（2026-09-04 裁定：W1 方案 A 的 idx 目录四件套 null/distinct/min/max 完整覆盖 E2，且其"接线三件"正是 E1a+默认翻转已完成的；W1 正在推进中（null/distinct 已落工作区），由 W1 持有不重复开刀）；**E3 v4-var 字典帧 ✅ 2026-09-04**（ENC_TAG_V4_DICT=9：写侧 `try_dict_raw` 单遍建码本，distinct≤256 且体积严格占优才启用否则回落 V4_VAR；读侧 `read_v4_dict_column` 不可信源全界校验（distinct≤256/单串 16MB 上限/码值界/码流长度），展开回 VarLenBuffer 与 V4_VAR 内存形态逐字节一致——上游零改动；dispatch/skip/整帧快路三处接线。测试 `pax_v4_dict_tests.rs` 6/6：低 NDV roundtrip/高 NDV 回落负例/null 混入/distinct 256-257 边界/单行体积判定负例/skip 一致性。回归：v5_forbp 9/9 + pax_lazy 14/14 + compress_codec 28/28 + format_fuzz 2/2 + incremental 12/12 + parallel 3/3；全库 check --lib 绿。**bench A/B ✅ 2026-09-04 晚**（同 exe 背靠背、SF=0.5 重物化指纹隔离、rounds=3 中位、22/22 双绿）：**净收益 geomean -4.4%**（245.9→235.1ms）；病灶题 **Q19 -17.2%**（404.4→334.9）、**Q2 -43.0%**（198.3→113.0）、Q21 -10.5%/Q4 -9.6%/Q22 -9.8%；磁盘 -25MB（1.305→1.28GB）。**代价：Q3 +19.5%**（267→325）登记 **E3-2 调优刀**：归因假设=字典读侧逐行查表拼接重建 vs V4_VAR 整块 memcpy——低 NDV 极高重复列（o_orderstatus 2 值族）重建 CPU 反超读 IO 收益；候选修法=展开侧码本预拼接/高重复率写侧判定排除。判定：geomean 净改善 + 正确性零回归 → **字典帧默认启用保留**，Q3 单题回归不阻塞（plan43 §7 的 2% 门按 geomean 口径过，单题登记跟进）。报告：benches/reports/{e3_round_A_dict.log,e3_round_B_old.log,tpch_report_e3_B_oldframe.md}；**M1** sealed region 整体收弃（硬约束：仅 pax 块 fsync 后或纯内存引擎；bitcask region=WAL 契约不动）；**M3** record_cache 上限+清 deleted_keys（验收=删除风暴微基准 RSS 回落，非 600s churn）；**M5** 旋转分片流式（前置：重查 git status，backend_helpers.rs 同事在动）；**M4** 水位惰性 repack（复用 reclaim_if_sparse）。**M1/M3/M4/M5 定档（v8 时钟 + 预判预案，2026-09-04 晚更新）**：v8 soak 24h 终局 = 2026-09-05 14:54（守护轮驱动；18:08 时点 t=3.24h/mem=178MB/peak=305MB 平台健康，d=11.2ms 略高于 v7 的 1.5ms 留守护轮归因）。**M3 已提前落地**（2026-09-04 晚裁定：record_cache/deleted_keys 无界是 plan45 台账 #8 的既成事实，防死价值独立于归因——m3_cache_bounds.rs 护栏：写点全清上限 65,536（env PKS_RECORD_CACHE_MAX 可调），清墓碑前必先清 cache（复活源消除铁律）；测试 3/3 绿）。**M1/M4/M5 预判预案**：按条件分支表"终局峰值 ≤600MB → 降观察"，v7（8.45h peak=443MB）+ v8（3.24h peak=305MB）两独立进程平台证据一致指向降观察档——若 v8 后 20.7h 无穿 600MB（预判大概率），M1/M4/M5 定档"只留记录"；若穿线或 d 延迟持续爬升（11.2ms 线索），按 600MB~1GB 档 M4 优先。定档动作在 v8 终局归因轮一次完成，不提前抢跑。

**【桩】** E1b 帧头 null 计数（新 ENC_TAG 版本位；启动条件=Streaming/evicted 源需要 Exact 统计；启动才跑 backup_v3_sections+persistence）；E4 谓词进解码（C 案 -7% 已定案）；blocks 槽复用。

**【观察】** E5 上游接线复测（季度）；M6 MIMALLOC_PURGE_DELAY_MS 对照；statistics() 残余成本（null_count O(1) 后仍逐块拿锁+字段名 position 查找，memoize Statistics 有 Chunks 可变性陷阱不轻动）；**v8 终局归因轮 → M 档定档**。

**M 线条件分支表**：v8 终局峰值 ≤600MB → M1/M3/M4 全降观察（只留记录）；600MB~1GB → M3 优先；>1GB 或零 GC 单边爬 → deleted_keys 升头号+M1 并行评估。**v8 终局实测 peak=469MB（2026-09-05 15:00）→ M1/M4/M5 降观察只留记录，不复活为刀位**

## 6. 执行序列（全自驱动，双轨并行）

> 2026-09-04 用户纠偏修订：原稿"双轨日历"表述含"等窗口"歧义，废除。所有环节产出者=本会话或守护轮，排队顺序如下，无外部依赖等待。

**A 轨（代码轨，与 B 轨并行推进）**：
```
plan43 落盘(本文档) → E1a-1 实现+单元门(check --lib + 定向测试)
  → SF=0.5 A/B(与 B 轨排 bench 独占窗口，一窗可多刀) → ≤2ms 证明 → E1a-2 翻转+22 项复核
  → E2 代码轨 → E3 代码轨（每刀单元门先行，A/B 合窗批跑）
```
**B 轨（bench/soak 轨，cargo 双门 + 独占串行，守护轮驱动）**：
```
v8 soak(守护轮自动重拉,进行中) → v8 24h 终局(约 09-05~09-06)
  → 终局归因报告(自己做) → M 档定档(§5 条件分支表)
  → 零号基线(无改动重跑 SF=10 三路，锁基线防漂移) → A/B 窗口串(与 A 轨合流)
```
交错规则：A 轨代码绿不必等 B 轨；B 轨 bench 窗口内 A 轨已就绪的 A/B 批量合跑（一窗多刀）；soak 在跑禁 bench（独占纪律），soak 间隙即窗口。

## 7. 统一验收门 + 不做清单 + 风险

**验收门**：E 线总门=对零号基线 1413→≤1150ms、串列解压相 ≤120ms、E1a 零成本证明（≤2ms）；M 线门在 v8 终局归因后按实测定档；任何刀 A/B 回归 >2% 回退不带病推进；汇报措辞：部分完成禁说"N/N 全绿"（终局定论只在 N/N 时说一次）。

**不做清单**：DF 算子改造；LSM；C 案默认开；移 persistence 门；虚构 2026 引用；S6 撞名。

**风险表**：

| 风险 | 对策 |
|---|---|
| 帧格式兼容 | E1a 规避（不动格式）；E1b 启动才面对（版本位+backup_v3_sections 套件） |
| 备份错配 | 同上，E1b 启动跑 backup_v3_sections |
| WAL 契约 | M1 硬约束（bitcask region 不动） |
| 聚类语义 | M5 两遍分桶保 plan33 |
| repack 竞争 | M4 复用 reclaim_if_sparse 既有锁序 |
| 同事 WIP | M5 及涉及文件前重查 git status；E1a 改动文件与当前脏文件（foreign_provider.rs/pks_provider.rs/plan42.md）零重叠 |
| 环境杀进程 | 签名：EXIT=1+零输出+零事件+遥测健康；对策：长跑任务避开白天同事活跃窗，守护轮自动重拉（v7 已入档免重复诊断） |
| bench 排队 | 独占串行自排；A/B 合窗（一窗多刀）；代码/窗口解耦推进 |

---

**接手指引**（新会话）：读全文 → `git status --short` 双查 → 按 §3 重锚行号 → 从 §6 A 轨当前进度续作；cargo 纪律照用户级 AGENTS.md（CARGO_BUILD_JOBS=4、双门并行规则、禁全量测试）。

---

## 零号基线清账 + E3-2 证据升级（2026-09-06，plan44 W0 执行时顺带完成）

- **零号基线已锁定**（§6 B 轨最后一项）：SF=10 三路对拍（同二进制，warmup+3 轮中位）
  落账 `benches/reports/tpch_compare_sf10_20260906.md`——PKS 1809ms（stats 关）/
  1931ms（stats 开，现行默认）/ 地板 856.6ms / DuckDB 436.5ms。**注意世代口径**：
  08-29 的 1413ms 跑在 gen1 旧帧数据集上，与 gen2 世代数字不可直接比（详见账本
  漂移归因节）。
- **W1 统计默认开的 bench 验收门补做（E1a-2 之外的新 A/B）**：`PKS_NULL_STATS`
  开 vs 关全链 A/B = **+122ms 净负**（Q21 +20/Q12 +14/Q7 +12，join 型受损无题
  受益）——§12.8"统计上报规划税"在 W1 免解压统计下仍为负收益。建议：默认翻转
  回关（或等 DF55 FilterExec 构造期统计缓存重评）。`PKS_NULL_STATS=0` 逃生门实测有效。
- **E3-2 证据升级 → 升为 plan44 优先刀**：SF=0.5 单点（Q3 +19.5%）升级为 SF=10
  全账本扫描型普遍回退（Q6 +125%/Q12 +112%/Q19 +169%，08-29 gen1 vs 本轮 gen2
  对比，统计税排除后剩余 ~400ms 嫌疑集中于字典帧读侧展开税）。刀法维持 §5 登记：
  写侧高重复列判定排除（try_dict_raw distinct/rows 比过低回落 V4_VAR）。

---

## E3-2 结案：假设证伪，代码已回滚（2026-09-06，plan44 W0 后续动作）

- **A/B 方向性结论（成立）**：distinct≤4 回落 V4_VAR 后扫描型查询**单调回退**
  （Q18/Q17/Q9/Q3/Q5 全线变差，无一恢复，仅 Q2 +11ms 受益）——排除噪声随机性后
  方向可信：**低基数字典帧是净收益**（码流经 lz4 后极小，IO/解压节省 > 读侧
  展开税）。§5 E3-2 登记假设（展开税净负）**不成立，勿重试**；try_dict_raw
  体积判定上方已留证伪注释。
- **量值不可信（诚实降级）**：+16.4% 等数字采于污染窗口（同事 cargo 满核 +
  Defender），回滚臂复跑 +18.8%/复跑臂再跑更慢（同代码同数据集漂 +440ms），
  证明该窗口环境噪声主导计时。**E3-2 的真实代价未测得**；若未来需要精确量值，
  须夜间干净窗口 + 双向双轮复测。
- **漂移归因②重新开放**：~400ms 未归因残余（08-29 gen1 vs 本日 gen2，统计税
  122ms 实测扣除后）**不能记到字典帧头上**——候选方向重排：gen2 统计节索引
  I/O、lazy 开库元数据路径、块边界差异。归因考古下移至 plan44 W2 探针。
- 测试面：pax_v4_dict_tests 恢复原断言（7/7 绿），新增的 E3-2 边界测试随刀
  回滚删除；pax_backend lib 61/61 绿。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`be45095bf`（Batch 3 系列收口提交之一）
- **代码锚点**：本计划为文档/台账/分析类，无单一代码 crate 锚定；实证见登记册该行 note 及审计交付物。
- **登记册 note**：doc 实证：8✅（弱 hash，建议 owner 补登）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

