# Plan 61：通用数据库最终残缺补充（测量门已过版）

> 日期：2026-10-07 定稿；**2026-10-08 P0 全批次收口**（见 §一各项 ✅ 终态）；**2026-10-11 §四.3 向量×OLTP 写放大实测销账**（dim=1536 吞吐 0.29x/瓶颈=字节量非架构税，dim=64 无损 0.97x——首份卖点数字，报告 benches/reports/vector_oltp_write_amp_20261011.md）。
> 前置核验：本清单逐条经 git + 源码接线点实证（非转引文档），已剔除全部"已完成"项与"有意不做"项。
> 标尺（2026-11-06 按现行定位重写）：通用 OLTP × 强多模态组合，**两类能力必须在同一个库内都成立**；传统 OLTP 侧的现存差距是待补齐缺口，不是设计边界。实现路线上不逐项追平 PG L3 / PAX v6 / SSI / 行级 MVCC 版本链（走 OCC + RR + 2PL 等价覆盖），但这**不等于传统库能力可以不做**。
>
> ⚠️ **2026-11-06 口径更正（此条为现行依据）**：原标尺行含「非 PG/MySQL 平替 / 替代存量 MySQL 主库不做」，把"承载业务主数据"当**永久边界**的部分已作废并重写。按 [通用 OLTP 路线决策评估](../design/oltp-track-decision-20261002.md) §一 结论 1 复议修正与 §四 组合路线，通用 OLTP 必须补到能承载业务主数据的水位；"业务主数据放别的库"是**待补齐缺口**，不是设计边界。PG L3 / PAX v6 / SSI 仍是实现路线上的有意取舍（不逐项追平），但**不等于传统库能力可以不做**。本文其余内容为 2026-10-07 时点记录，按快照保留不改。

## 〇、两道测量门的结果（2026-10-07 实测，决定优先级）

| 门 | 门槛 | 实测 | 判定 |
|---|---|---|---|
| ① 同表写串行持锁占比 | <15% ⇒ Item1 降级 | **47.4%**（8线程 0.97M vs 单线程 1.53M，净亏 37%） | **门槛未过，Item1 维持 P0**。报告：`benches/reports/table_write_lock_gate_20261007.md`，测试：`crates/pks-storage/tests/table_write_lock_serialization_bench.rs` |
| ② UUID/字符串主键占比 | >30% ⇒ Item2 升级 | **仓内实体 2.3%**（I64 303 / String 6 / Bytes 1）；SQL 语料 0.23%（紧邻匹配 17/7241） | **门槛未过，Item2 不升级**（代理主键收尾即可，勿扩 trait） |

口径注：门① 是"每行一锁"的最悲观口径（上界）；门② 语料侧计数受行内噪音影响取紧邻匹配。

## 一、P0（"通用"二字成立的前提）—— 2026-10-08 全部收口

1. **权威持久化二级索引**（B+tree 或等价物；等价物=LSM/排序串方向，storage-form-selection §四 已否决 B+tree 原地更新：写放大）。【✅已收口】三层：①语义层权威化（`PaxBackend::index_recovery_keys` + `correct_loaded_cache_from_recovery` 恢复键集点查对账，写后重启不再全表重建，loaded_from_disk 钝器已删）；②增量持久化（`.idxcache` 快照 + `.idxdelta` JSONL 追加，写路径 O(本轮条目) 替代全量重落盘，超帽 4096 收敛、撕裂尾截断、recovery 对账兜底）；③sql_index 33 项测试。成本账 `benches/reports/sql_index_persist_cost_20261007_v3.md`；Change Buffer 永久不做。
2. **Item2 收尾（代理主键）**。【✅已收口】无 PK 建表注入可见 `_pks_seq` 列（db_ddl.cpp）+ INSERT nopk 高水位分配键同步回填列值（insert_main.rs）；trait 未扩。nopk_proxy_pk_regression 2 项绿。
3. **Item1 收尾**。【✅已收口】①compaction 触发：`pk_overlap_ratio` **全对**块重叠率（相邻对判据漏检非相邻交叠 → before=0 假阴性的修复）+ 后台调度器 `start_pk_compactor` + `OPTIMIZE TABLE` DDL 通道（sqlparser OptimizeTable → PksDb::optimize_table）；连带修复 recluster_sorted_by_pk 同键多行不去重真 bug（LWW：跨批覆盖写 10240 vs 8192 行）。②块内二分：`PaxBlock::sorted_by_pk`（排序下刷置位 + register 兜底检测 + 盘载 O(n) 恢复，v5 格式零变更）+ `pk_row_range_of` partition_point 块内行区间（scan_columns_impl/scan_keys_pruned 双路，区间模式禁整列共享保语义）。③免 SortExec：`PksScanExec::with_pk_ordering`（add_orderings）+ provider `is_globally_pk_sorted` 判定——有序表 0 SortExec/乱序表保留（pk_ordering_tests 2 项）。
4. **写并发缓解**。【✅已收口】方案 B（ZSet 快照 MVCC）按 10-08 用户裁决撤销：解读写互斥由冷热区分离承担（默认 ON 后单行走廊只 upsert bitcask 热区不取 pax 表锁、读 bitcask 优先、rotate 批量收敛）；门① 47.4% 是人造锁口径非产品路径。F9 案③（读读 journal）阻塞于同事 journal WIP。验收：读写混合真实路径 bench 报 `benches/reports/rw_mix_real_path_20261008.md`（6读2写保持率 25.5%/对半 50.6%≥20% 校准判据，下降归因 CPU/fsync 争抢非锁互斥）。

## 二、P1（接近生产必需）

1. **隔离级可声明化 + 死锁检测**。【✅已收口 2026-10-08，commit ac5ed419】①SET TRANSACTION ISOLATION LEVEL 从 no-op 升级为落态（`IsolationLevel` 枚举 + route `Set::SetTransaction` modes 解析 + executor 会话默认态 + begin 回显；READ UNCOMMITTED/SNAPSHOT 诚实拒绝——引擎无脏读实现）；commit 分级（RC 跳 OCC first-committer-wins / RR·SR 执行；默认 RR 保持历史校验语义无倒退）。②wait-for 死锁检测（`wait_for` 边表 + `check_wait_cycle` holder 链走环）：交叉持锁**立即**返回 Deadlock 错误，不等 5s 超时；虚阴防护测试锚定（holder 不在等待=排队非死锁）。12 项测试（common 3 解析/默认/分级 + executor 4 落态/回显/分级/事务内SET + route 3 端到端 + 死锁并发 2）；executor 1070 / storage 1336 / common 802 全绿。
2. **SQL 兼容长尾**。【✅归类已收口 2026-10-08】长尾 5648 全量归类完成（`scripts/slt_err_tail_classify.py` + 登记册 `docs/design/sql-compat-longtail-registry-20261008.md`）：三分 = A 可收编 3262（65%：未点名 Invalid function 1580 / sqltorel-ast 507 / 位运算 246 / string_agg 229 / 日期函数 89 等，收编样板=math_functions 16 处批量模式）/ B 合理拒绝 1211（24%：EXPLAIN 形态 468 / 锁服务 243 / 字符串 PK 79 / 正则方言 78 等）/ C 语料摩擦 553（11%：perf_schema 277 / CALL 浅层 80 / runner 事务 ~180）。与 Top30 归并：合理拒绝+摩擦过半，75.9%=诚实基线。点名小项转 §六 待办：INSERT RETURNING（A 小件）、ALTER COLUMN TYPE 真实变更（A 中件，G-02 钩子）、create.slt root-cause（C 但阻塞全量完整性）。
3. **plan53 super-MVCC**：三项正解（OCC 乐观验证 / key 级写写验证 / 文件快照 AS OF）已定未施，排期在 plan46 batch-1 后。

## 三、P2（规模化与生态）

1. 【✅ 2026-10-12 销账】用户可见**兼容性矩阵页**——`docs/compatibility-matrix.md`：按 crate 聚合源码 `实现成熟度` 文件级标记（62 Full + 126 Partial + 1 Phase，grep 实测可复核），三态语义表（含 `[Stub]` 全仓 0 的实证）+ SLT 双口径（标准语料 99.9599% plan60 §9.3.16 / 长尾 5648 三分 75.9% 诚实基线）+ 明确不做清单 + 复核命令。数字漂移防线：页首声明"快照不是承诺"+ §六 给出复扫命令对拍口径。
2. 【◐ 2026-10-12 部分销账】生态四空白：语言 SDK（仅 118 行 Python ctypes）、原生 JDBC/ODBC 仍空白（人周级另案）；**定时备份调度器落地**——`[backup]` 段从死配置激活（pks-config BackupConfig 五键 + builder `start_auto_backup_if_enabled` 后台线程：每 interval_hours 调 `executor.execute(Backup)` 落 `backup_dir/<unix_secs>/`，retention 超龄目录清理只删数字名防误删用户件；默认关 opt-in，模板 true 为生产推荐档）；**告警**归因修正：`alert_*` env 钩子装配早已接通（db_drop.rs AlertWebhookHook），模板 `[monitoring]` 四水位键新增 MonitoringConfig 解析面（pks-obs 水位采集器另账）。测试：config 205/205（含模板键↔解析面对拍 2 项防死配置复发）+ engine builder 16/16。
3. 工程化：真实引擎挂上 pks-deterministic-sim（现仅参考模型）、跨进程混沌注入、plan45 S4a `memory_arbiter.rs` 接线或删。

## 四、护城河侧（多模态）

1. 【✅ 2026-10-12 销账】limit-aware 预算分配——差异化三件套收口（RRF 融合、pre/post-filter 选择器此前已在生产路径）。`per_way_budgets(k)`（executor/hybrid_search.rs 权威 + bm25/hybrid.rs 同步副本，铁律 22 锚定测试防漂移）：小 k≤32 稠密 4x/稀疏 6x（保双路命中）、中 k≤256 双 3x（旧基线）、大 k>256 稀疏 2x/稠密 k+512（绝对增量防倍数浪费——k=1000 档 1512 vs 旧 3000 反而更省）。接线：execute_hybrid_search 生产路径 + HybridSearcher 备用实现（filtered 外层扩池保持 3x 饱和乘，语义注记）。测试：executor hybrid_search_tests 6/6 + vector budget_rule_matches_executor 锚定 1/1（8 档位全对拍）。
2. HNSW 批量构建 + 100 万向量验收（plan49 Task 3）；Flat 索引本体（现映射回 HNSW）。
3. 【✅ 2026-10-11 销账】向量×OLTP 同表写放大实测——`benches/reports/vector_oltp_write_amp_20261011.md` + `crates/pks-storage/tests/vector_oltp_write_amplification.rs`（PKS_VEC_AMP_BENCH=1 门控）：同表三臂 PaxBackend::insert 产品路径——**dim=1536 吞吐 0.29x（净荷 6KB/行，瓶颈是字节量非架构税）、dim=64 无损 0.97x**（小向量列近零代价 = "业务表直接带向量列"卖点直接证据）；批量 insert 与含 HNSW 端到端另账（plan59 Task 1 / plan49 Task 3）。
4. 【✅ 2026-10-12 销账】`hybrid_search.rs` 收敛——归因修正：§四.4 所指"双实现"实为死 API 与真实路径并存（RRF 本体无重复：唯一实现在 pks-fulltext/bm25/rrf.rs，executor 经 `crate::storage::bm25` re-export、pks-vector 经同源依赖共享）。已删死 API（fuse_rrf/HybridSearchParams/oversample_count/limit_aware_oversample，生产消费者=0 实证）及配套死测试、`#![allow(dead_code)]` 掩护；模块收敛为 `per_way_budgets(k)` 预算规则权威定义（生产路径 text_hybrid_ops 直调），头注释重写实况（原注释引用的两个不存在测试文件一并清除）。验证：check 零 error、hybrid_search 无任何警告、测试 2/2 绿。

## 五、明确不做（勿再入清单）

> ⚠️ **2026-11-06 口径更正（原文按时点快照保留）**：本行中「PG L3（追平 PG 通用 OLTP 水位）」与「替代存量 MySQL 主库」**不再作为定位边界**，见文首更正条与 [通用 OLTP 路线决策评估](../design/oltp-track-decision-20261002.md) §一/§四：通用 OLTP 必须补到能承载业务主数据的水位，这是**待补齐缺口**。PAX v6 / SSI / 行级 MVCC 版本链仍属实现路线上的有意取舍（不逐项追平），但**不等于传统库能力可以不做**。现行排产以 [兼容性矩阵](../compatibility-matrix.md) §五 为准。

PG L3（追平 PG 通用 OLTP 水位）/ PAX v6 / SSI（省 2 人月）/ 替代存量 MySQL 主库 / 行级 MVCC（架构有意拒绝，OCC+RR+2PL 等价覆盖）。

## 六、执行顺序

~~测量门（已完成）→ P0.1 持久化索引 → P0.4 写并发缓解评估 → P0.3 Item1 收尾三件 → P0.2 Item2 收尾 → P1.1 隔离可声明化 → 其余按梯队。~~
**2026-10-08 状态：P0 全批次 + P1.1 + P1.2 归类收口**（§一四项 ✅ + §二.1 ✅ + §二.2 ✅）。
P0 剩余仅 F9 案③（读读 journal 串行，阻塞于同事 journal WIP 脏面，不可预先做）。
**§六 点名小项进度**：✅①INSERT RETURNING（fa6b2efa，plugin 路径回读式：显式 PK 逐行 / 自增水位线 scan 侧求 max——聚合在 DSQP-only 不可用的坑已修）；
✅②ALTER COLUMN TYPE 真实变更（f9c82077，G-02 storage 钩子：schema 驱动整块重建 + 兼容矩阵 + 热区残留清理；修掉 ColumnBlock::push 的 detect_target_type 数字 sniff 坑）。
下一顺位：③P1.3 plan53 super-MVCC 三正解（排期 plan46 batch-1 后）；
④create.slt root-cause（跨文件 catalog 泄漏，独立议题，阻塞全量跑批完整性）。
P2/P3 梯队见下。

## 七、执行日志（滚动追加）

- 2026-10-07 深夜：P0.1 权威化对账收口。工作树实现（含同事 WIP 合流）：`index_recovery_keys`（backend_wal.rs）+ `correct_loaded_cache_from_recovery`（sql_index.rs）。修复三处：测试脚手架 schema 重放、row_count delta 虚增（重发键）、CAP 前置（超帽免白付反序列化）。4 恢复测试全绿 + 模块 30/30 零回归。bench 三版演进（v1→v3）落 `benches/reports/sql_index_persist_cost_20261007*.md`。**P0.1 剩余本体 = 增量持久化格式**（C1/C2 写路径 270-415ms 仍受全量 JSON 重落盘支配）。真实稳态（热区有界、键集百级）加载收益量化挂账。
- 2026-10-08 凌晨：**P0.1 收口提交 42db6393**（对账 + row_count delta 修复 + CAP 前置 + persist 去抖；sql_index 31/31 绿；bench v4：C1 闭窗 608→0.4ms、C2 稳态 260→0.15ms）。**P0.2 收口提交 c0cf065c**（无 PK 表注入 _pks_seq + nopk 回填可见化；回归 2/2 + insert 102/0）。剩余：P0.3 Item1 收尾三件（compaction 触发策略 / 块内二分接线 / 免 SortExec）。

## 八、装配缺口：背景任务全局零接线（2026-10-08 新增，待用户拍板）

P0.3 压实调度器实现完整但**全局零调用方**——同样问题也影响 TTL scanner
（`start_ttl_scanner` 全仓无生产调用）。两个调度器自述"由 server 装配层显式
调用"，但装配层从未接线。这意味着：

- 冷区块间重叠（PROBE 实测 0.1176 / 17 块）永不自动收敛——
  `sort_cold_flush_by_pk` 只排批内，跨批全局有序唯一手段 = 压实，而压实无人触发；
- TTL 淘汰同理（依赖 TTL 过期删行的手表永不启动）。

**装配方案（三案，成本递增）**：
1. builder 默认装配（改 builder_build.rs `is_persistent_build` 分支：compactor
   interval=5min/threshold=0.1 + TTL scanner interval 可配）——一行区改动，
   但"默认自动后台线程"是产品语义决策（多写环境是否想要 5 分钟一次压实？），
   需拍板；
2. 配置门控（pks.toml `[storage] auto_compaction = true` + interval/threshold 字段，
   builder 读配置装配）——标准做法，~1 小时（config schema + builder + 文档）；
3. 维持现状（DDL 显式 `OPTIMIZE` 触发，db_ddl:335 已有直通面），把"后台自动压实"
   移出 plan61 声明为有意边界——零成本，但乱序表永久依赖用户手动 OPTIMIZE。

倾向：**方案 2**（配置门控 + 默认开 5min/0.1），与 TTL scanner 同一装配点统一处理；
若你倾向保守可退方案 3。P0.3 测试件（compactor 双测 608/0 回归）已提交 87a00522，
装配决策前 compactor 逻辑本身已有回归保护。
- 2026-10-08 02:00 终态：P0.1 增量持久化格式落库 0fce622e（delta 追加 + 超帽全量收敛 + torn-tail 纪律，取代去抖方案；bench C2 稳态 260ms→0.14ms）。P0.3 compactor 测试 87a00522（端到端收敛 3s + 弱引用退出，论域踩坑：单行走廊不触发 rotate，批量路径才转块）。**plan61 P0 批 4 提交全部落库**：42db6393/c0cf065c/87a00522/0fce622e。遗留：①装配缺口三案待拍板（plan61 §八）②P0.3-②块内二分接线（照抄 bitcask SortedFieldIndex）③P0.4 方案B（ZSet快照MVCC）+F9案③（阻塞同事 journal WIP）。
- 2026-10-08 03:00 **装配缺口已按方案②落地（9e8b964d）**：`[storage.auto_compaction]`（enabled 默认关 / interval_secs=300 / threshold=0.1），builder persistent build 末尾条件装配（非 Pax 引擎跳过），pks 模板默认关 + production 模板开。start_pk_compactor 签名对齐 start_cold_gc（&self + storage 弧，装配层可调）。TTL scanner 装配保持现状（其触发依赖 TTL 列语义，另立小项）。
- 2026-10-08 04:00 P0.3-② 收益量化完成（bdbd2928）：同事已完整实现块内二分（pk_row_range_of partition_point 两级收窄 + 块自证 sorted_by_pk + 扫描路径接入），我补端到端墙钟量化——PK 窗口扫描 **19.8x**（8192 行/3.125% 窗口/20 轮中位），补上 §3.5 只有逻辑访问量的缺口。乱序组 8192 键多扫 = 设计行为（keys 面无 values 复滤，权威在 FilterExec）。
- 2026-10-23 **P0.1 稳态加载收益量化挂账清偿**（HANDOFF-2026-10-23 §二-A；关闭 §七 2026-10-07 条挂账）：新 bench `crates/pks-executor/tests/sql_index_load_steady_state_bench.rs`。为什么独立测试文件而非现有 bench 第二个 `#[test]`：`PKS_INDEX_CACHE_DIR` 是进程级 env，现有 `sql_index_persist_cost_bench.rs` 头注释声明「本文件仅此一个 #[test]，set_var 安全」；集成测试每文件独立进程 ⇒ env 天然隔离。形态：10 批×20,000 行 `insert_many_binary`（≥8192 ⇒ bulk 直列写，不经热区不写 WAL）+ 100 行小写落热区（热区+WAL）+ `save()` 两次收缩 `.wal.old` ⇒ **恢复键集实测 0 行**（CAP=8192，加载分支生效；交接预估「百级」，实际收缩更彻底）。结果（两次独立复跑同向）：冷重建 478.6 / 501.7ms vs 盘加载 166.4 / 181.9ms，**提速 2.76~2.88x**，快照 19.54MB。**mtime 硬证据**：恢复键集 0 ⇒ 对账不动键（corrected=false）⇒ 加载分支不重写快照，而重建分支必 persist 重写快照 ⇒ 口径 B 首探快照 mtime 不变 = 真走加载、非四重校验静默回退。交叉验证修正两处交接细节：①delta 追加层（c42eef455，§一.1 已载）已落库，冷重建口径须同时清 `.idxdelta`（交接 §二-A 只提快照）；②`status=1` 单键探针不走复合索引（`probe_projected` 的 usable 判定要求全部键列命中），语义等价改用 ts=100（直列行）与 ts=N+50（热区行）双全键探针。报告 `benches/reports/sql_index_load_steady_state_20261023.md`。判据：≥2x 满足「增量持久化格式」立项线，而该格式已于 2026-10-08 落库（c42eef455）⇒ 本数据转为格式收益的事后验证，该挂账关闭（plan61 其余遗留不变：P0.4 方案B 已撤销、F9 案③ 仍阻塞同事 journal WIP）。
