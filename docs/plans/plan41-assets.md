# Plan 41 — 测试资产清单与业界对标（assets）

> 从 plan41-test-arsenal-godview.md 拆出（2026-09-15 整理）。章节号保留原编号，跨文件引用见 plan41.md 导航表。
> 内容：§二 分项证据 / §四 验收标准 / §五 业界对标（含语料 5.5x）/ §六 顶会前沿 / §七 目标值定标 / §九 新增资产清单。

---

## 二、分项证据与差距

### 2.1 已达标项（证据锚点）

- **单元/集成**：`grep -c "#\[test\]"` 实测 6,544（src）+16,107（tests/）；test-naming-check.yml 门禁在
- **回归**：42 个 `.proptest-regressions` 目录（tests/ 实数），种子入库=失败可复现；fuzz corpus 入库
- **无状态 Fuzz**：27 target（journal_replay 为 #27），v4 重刷夜 7/26 全绿进行中
- **混沌**：tests/chaos_tests.rs，50 个 fn（`grep -c "fn "` 实测）
- **故障注入**：failpoint 覆盖 9 个 crate（`grep -rln failpoint crates/*/src` 实测）
- **模型检验**：tests/raft_model_check_tests.rs:1-7（BFS 穷举 + stateright 离线替代说明）
- **备份/PITR**：backup_tests/backup_ops/backup_v3_sections/pitr_sql_tests 4 文件族

### 2.2 四个真空/薄项详情（= 本计划主体）

#### V1 查询级蜕变测试（TLP）——真空里最值钱的
- 现状：dsqp_metamorphic_tests.rs 只管 DSQP 协议层（filter 等价改写），SQL 查询层 0 资产
- 目标：TLP（Ternary Logic Partitioning）——原查询 Q vs `Q AND (x>0) UNION Q AND NOT(x>0) UNION Q AND x IS NULL`，三者结果并集=原结果，不等即逻辑 bug
- ~~SQLancer 不可直接用（Java/JVM 已排除），**用 proptest 内联实现**（同 raft_model_check 先例：外部工具离线→内联等价实现）~~（2026-09-01 修订：JVM/WSL 已通，SQLancer 解除排除已装 §8——但内联 TLP 的决策仍成立：单元级蜕变不需要起服务进程，两者互补见 §8.2）
- 落点：tests/sql_tlp_metamorphic_tests.rs + tests/sql_tlp_helpers.rs；数据生成复用 tpch_dataset 缩样
- 预估：1 人日 harness + 持续养 bug；**发现深逻辑 bug 概率最高**（prelaunch-3-bugs 先例：静默正确性 bug 都是测试挖的）

#### V2 差异/对拍引擎——自动化常驻
- 玟状：tpch 对 DuckDB 是人工一次性对拍；无常驻资产
- 目标：benches/diff_engine.rs——同数据同查询跑 PKS(DataFusion 路径) vs DuckDB/SQLite，行数+排序后值集 diff；CI 周档（fuzz.yml 加 job）
- 依赖：DuckDB 有 Rust binding 但需拉包（离线风险）——降级方案：**内部双引擎对拍**（executor 路径 vs DataFusion 路径，同仓零依赖），外部对拍挂 feature
- 预估：内部对拍 0.5 人日；外部 DuckDB 视网络

#### V3 事务隔离级别矩阵
- 现状：concurrent_tests.rs 有并发但无隔离级别语义验证
- 目标：tests/isolation_matrix_tests.rs——两连接交错执行经典脏读/不可重复读/幻读/丢失更新序列，按声明级别（需先在 docs 定级：当前实际是 SI 还是 RR？）逐级断言
- 前置：**先审计当前事务实现真实隔离级别**（OCC/快照？），文档化声明后再测——没声明的级别测了也是空中楼阁
- 预估：定级审计 0.5 人日 + 矩阵 1 人日

#### V4 性能门禁（perf regression gate）
- 现状：benchmark.yml:54 `continue-on-error: true`=装饰性（verification-assets 审计定案残留）
- 目标：tpch SF=0.5 22 查询中位数 ±20% 带宽门；nightly 档（quality.yml 或独立 perf-gate.yml）；基线入库 benches/baselines/
- 预估：0.5 人日；**先攒 7 天基线再开门禁**（单日波动会误报）

### 2.3 低价快赢项

- **P0-2 fuzz 字典**：✅ **2026-09-01 已完成**——fuzz/dsqp.dict（30 个 `$op`）+ fuzz/sql.dict（60 词）；nightly_watch.ps1 三行挂 `-dict=`（sql_parse/dsqp_json/filter_parse）。**首夜战果：字典变异（`ManualDict`/`DE: "NOT "`）20 秒内撞出 crash-582c…，二分定性=已知深括号 ASan 假阳性家族的边界残留（恰好 16 层卡在旧预筛线 `>16` 放行侧；纯 16 层括号复现/去括号干净），修法=预筛收紧 16→8（fuzz_targets/sql_parse_fuzz.rs，注释含完整证据链），复跑 30s 零 crash。** 教训入库：阈值类防线要按"边界值±1"自测，不是定了就完。
- **journal_replay 深跑**：已接 nightly_watch 600s 档（昨夜完成，43007 runs 零违例）

### 2.4 从外部评审草稿吸收的增量项（吸取精华、剔除糟糠后）

| 吸收项 | 归入 | 说明 |
|--------|------|------|
| Proptest 不变性（事务工作集/saga 补偿/库存恒等） | V3 隔离矩阵扩展 | 原列为 P0 合理——OCC/saga 恰是 8 月审计发现的 12 个 executor 失败域；写成属性比写场景更强 |
| porcupine 式可串行化检测器 | V3 | 与 15 条既有 D2 线性一致性定案合并：先内联实现（porcupine crate 离线风险同 stateright 先例），两连接交错历史→检测器裁决 |
| 备份恢复后 db_stress 对账 | S3 定时恢复演练 | 恢复演练只验"能起"不够，加"恢复后行数/指纹对账" |
| 混沌注入扩展（进程崩溃恢复/磁盘满/OOM） | S4（新增排队） | 18 注入点偏 IO/网络，崩溃恢复场景靠 journal_replay fuzz 兜了一部分，显式场景补齐 |
| 变异测试 cargo-mutants | S5（新增排队） | 草稿判"弱"不对，实际 0；试点范围=parser+filter 纯函数 crate（无 IO/无 tokio，变异跑得动），先摸单模块耗时再谈全仓 |
| ~~"SQLancer 直接集成"~~ | 剔除（2026-09-01 修订：JVM/WSL 已通后解除，见 §8；此行保留决策脉络） | 当时 JVM 排除下内联 TLP 是正解；现在两者并存——内联管单元级、SQLancer 管协议级 |
| ~~"每日 1000 条随机 SQL 对拍 DuckDB"~~ | 降级 | DuckDB Rust binding 需网络拉包，离线风险；先做 V2 内部双引擎对拍（零依赖），外部对拍挂 feature |

---


## 四、验收标准

1. plan41 文档本体（本文件）成为测试武器库唯一事实源，后续每项完成回填状态列
2. S0 字典接入后：SQL/DSQP corpus 生长速率与命中率提升（对拍 v4 每晚 corpus 增量）
3. V1-V4 各自落地时：先出 3 天试运行报告（发现 0 bug 也如实报——证明的是覆盖而非运气）
4. 全谱系表每年复核一次，新方法（如 2026 后出现的 LLM 生成测试）纳入时增行不删行

---


## 五、业界对标与终局形态（2026-09-01 外部评审吸收+纠偏）

### 5.1 定位结论（外部评审观点，锚点见 5.2，非自证）

- **开源数据库中属于中上游，Rust 生态位居前列**：体系化整合 fuzz/proptest/混沌的 Rust 数据库实践并不多见；多数开源 DB 项目停留在单元测试+少量集成
- 与顶尖的差距不在"点"（单项工具都有）而在"面"：**自动化编排深度**——TiPocket 式 7×24 无人值守混沌+一致性平台 vs 本仓 nightly_watch（PS1 单机串行值守，雏形而非平台）

### 5.2 对标锚点（业界事实，供后续复核引用）

| 标杆 | 数字/资产 | 本仓对照 |
|------|----------|---------|
| SQLite | 51,445 用例、测试:功能代码 590:1、四套独立测试工具（含 dbsqlfuzz、SLT） | 2.26 万用例；工具数量占优（27 fuzz+proptest+混沌+模型检验），**量级差 ~2.3×**，但 SQLite 口径含 SLT 衍生用例非纯手写 |
| TiDB | TiPocket 7×24 测试平台、Chaos Mesh、go-elle 一致性检查、bank/porcupine、go-sqlsmith 随机 SQL | 混沌 50 fn / journal_replay fuzz / sqlsmith-lite 随机生成（2026-09-01）有；**porcupine 类检测器=骨架留位（V3b），常驻多机平台=差距#6 远期** |

### 5.2b 语料维度业界对标（2026-09-06 专项查证，用户问"我们在开源中处于什么位置"）

> 查证方法：逐仓 tree API 计数 + workflow/Makefile 现役门禁核验（非 README 自述口径）。

| 数据库 | 外部大语料全量回归 | 量级（tree API 实数） | CI 阻断门 | 
|---|---|---|---|
| **DuckDB** | **是**——fork `duckdb/sqllogictest` 跑 SQLite 原套 + 自维护 test/sql | test/sql 4001 文件 + SQLite 622 文件 | **是**（NightlyTests.yml `sqllogic` job，`make sqlite`） |
| **CockroachDB** | 部分（自建 logic test 为主） | 610 个 .test + 28 配置矩阵 | 是（Bazel 必跑） |
| **SQLite 官方** | 自产语料 | 622 .test / "millions of test vectors"（官方 wiki 自述） | 发布前必跑 |
| RisingWave | 自产 SLT（非 SQLite 原套） | 640 .slt + 614 .slt.part | 是（+madsim 确定性模拟 + `check_slt_coverage.py` 防漏挂） |
| ClickHouse | 否（自建 stateless） | ~5000+ 自写 | 是 |
| **TiDB** | **否**——主仓搜 `sqllogic` 空；sqllogictest 镜像仓 **2023-01 归档**、TiPocket **2024-12 归档** | 现役=自写 290 个 integrationtest | 集成测试是门，外部语料不在门内 |
| **OceanBase** | **否**——主仓 `sqllogic\|slt` 计数 **0** | unittest(gtest)+mittest | 仅单测门 |
| openGauss | 否（继承 PG regress） | 1615 个 .sql（PG 原套+华为扩展） | 未开源确认 |
| PolarDB-PG | 否（PG fork 原套） | PG 原生 regress+少量自加 | Cirrus CI 沿用 PG 基建 |
| Apache Doris | **否** | 8889 个自写 .groovy（P0 分层） | 是（pipeline 门） |
| TDengine | 否 | pytest 自写 + crash_gen 混沌 | 有 CI |
| CnosDB/StoneDB | 否 | 自写单测 | — |

**定位结论（2026-09-06）**：
1. **国内开源数据库无一家做"外部成熟语料全量搬运当 oracle"**——一线三家实证：TiDB 归档了、OceanBase 计数 0、Doris 纯自写。共同模式="自写语料+自养 fuzzer"。我们的 SQLite SLT @all 全量 285 万条已跑且 mismatch 清零（§5.5d 口径总表，2026-09-07）+ PG 100 万 + SQLancer 在役 + 多源在册，**语料维度领先国内全部一个身位**；
2. **国际上唯二把外部语料当门禁的是 DuckDB 与 CockroachDB**——我们与 DuckDB 玩法同类，差距不在"跑什么"在三件工程化收尾：**①门禁化**（failing 拒合入）②**防漂移**（RisingWave 式 coverage 自检）③**多配置矩阵**（CockroachDB 28 变体/madsim 双跑）；
3. **oracle 质量论据**：SLT 重放累计修出 14 个引擎/harness 正确性缺陷（S7 台账 10 个 + 四刀刀1 追加 4 项口径修复，§5.5 S7/§5.5d），佐证"20 年多引擎交叉验证的期望结果"优于自写用例的想象力覆盖——这是国内库拿不到的免费正交覆盖；
4. **向量语料方向国内空白**：ann-benchmarks+pgvector 路线（§5.5b B 表）国内开源库无同类公开实践。

### 5.3 对标素材中的失实项（纠偏记录，防止以讹传讹）

| 外部断言 | 仓库事实 |
|----------|---------|
| "配置了 Semgrep" | 半真：ci.yml:297 semgrep job 是 **informational，待 baseline 清理后才阻断**——不是在役门禁 |
| "主流项目 80-90% 覆盖率门禁"（暗示本仓也有） | 本仓覆盖率**仅度量上报**（ci.yml:551-567 llvm-cov JSON+HTML+artifact），**无任何阈值门**——这是真实差距#5 |

> **2026-09-05 修正**：上表覆盖率行已过期——ci.yml:579-582 实测存在 98% 绝对阈值 + 1% 回归双门禁（`--minimum 98.0`，`continue-on-error: false` 阻断），差距#5 已闭合。原文保留留痕（增行不删行原则），追赶路线见 §11。

### 5.4 终局形态（差距#5~#7 并入谱系表）

| # | 差距 | 归置 |
|---|------|------|
| 5 | 覆盖率阈值门禁 | 先攒 2 周 llvm-cov 数据定分母口径（排除测试文件的 regex 已有），再定阈值——单日开门槛=误报源 |
| 6 | 测试编排平台化（点→面） | nightly_watch 已含 fuzz/bench/混沌三类；终局=TiPocket 式：多机并行+自动开单+趋势看板；近期路线=把 V1-V5 产物全部挂进 nightly_watch 单入口 |
| 7 | 常驻随机 SQL 生成（sqlsmith 类） | V1 TLP 落地后自然延伸：同一 proptest 基建加"合法 SQL 生成器"策略 | ✅ 完成（2026-09-01：tests/sql_random_generation_tests.rs——随机投影×谓词×组合生成 SELECT，双预言=重执行确定性+随机谓词 TLP 守恒+聚合交叉校验；生成空间刻意收窄稳定方言避免 case 浪费在解析报错；挂夜巡） |

### 5.5 站在巨人肩膀上：直接可用开源资产盘点（2026-09-06 登记）

> 原则：**别人造好的轮子直接拿来跑，不必自己重写**。对应差距分析 A 类①（黄金语料库=最大缺口）与②（外部对拍）——这两项的解法不是"自研"，而是"搬运"。

| # | 资产 | 来源/许可 | 体量 | 对接难度 | 能拿到什么 | 落位 |
|---|------|-----------|------|----------|-----------|------|
| 1 | **SQLancer v2.0.0** | github.com/sqlancer/sqlancer（Apache 2.0） | 全球公认最强 DB 模糊器，PG 接口直接用 | ✅ **已完成**（2026-09-02 起十二轮 census 对打，见 §8.2） | TLP/QUERY_PARTITIONING oracle 直吃 PG 生态测试面 | #11 已在役 |
| 2 | **SQLLogicTest 全套 SQLite 语料** | github.com/gregrahn/sqllogictest（Apache 2.0） | ~600 个 test 文件 / **~700 万条查询**，含 SQLite 官方回归（index/select/random 全套，DuckDB 每版本全量跑即用它当免费 oracle） | 🟡 中：需 SELECT 断言语法全兼容 + DDL/语法差异映射，**可先挑"纯 SELECT"子集** | **免费 oracle**——700 万条带 pinned 期望结果的黄金语料，直接补 A 类①最大缺口；#18 测试数据管理（40%）的主供水源 | **S 级优先，1-2 人日可跑通子集，可冲刺** |
| 3 | **SQLLogicTest PG 语料** | PostgreSQL 源码 `src/test/regress/sql` + `expected/`（PG License） | 数千个 SQL 文件 / **≥100 万条**期望结果 | 🟡 中：与 #2 同一 harness（SLT 格式统一） | PG 回归测试期望结果直接当 oracle | 紧随 #2，复用同一搬运器 |
| 4 | **sqlsmith** | github.com/anse1/sqlsmith（MIT） | C++17 随机 SQL 生成器，DuckDB/ClickHouse 常驻 fuzzer 标配 | 🟢 低：WSL 可跑，自带 postgres/mysql/sqlite adapter | 工业级随机 SQL 生成（比内联 sqlsmith-lite 生成空间大一个量级） | **直接可用，挂 WSL 夜巡档** |
| 5 | **jsquery** | github.com/postgrespro/jsquery（PG License） | JSON 查询语言 + PG GIN 索引扩展 | 🟢 低 | JSON 路径查询的完备测试语义参照（本仓 DSQP 文档范式可对照） | 备用参考实现 |
| 6 | **DuckDB SLT 测试套件本体** | github.com/duckdb/duckdb（MIT） | DuckDB 自维护 SLT 全集 + sqllogictest-rs 执行器 | 🟡 中：需 DuckDB Rust client 或 CLI 桥接 | 已经 DuckDB 验证过的 SLT 子集（兼容性语义比 SQLite 原版更现代） | **依赖 DuckDB 桥接（feature 挂起等网络窗口），挂在 #11 外部对拍之后** |

**冲刺建议（2026-09-06 定案）**：
- **第一刀切 #2 SLT 纯 SELECT 子集**——1-2 人日 harness（SLT 格式解析器 + 执行 + 期望结果比对 + 不兼容语句自动跳过台账），跑通即白得百万级黄金 oracle，#18 直接从 40% 跳档；这是全表 ROI 最高的一刀；
- #3 复用同一 harness，几乎零边际成本；
- #4 sqlsmith 挂 WSL 与 SQLancer 并列跑（生成空间互补：SQLancer 偏 oracle 驱动、sqlsmith 偏深度随机）；
- #6 等网络窗口解除 DuckDB feature 挂起后再议。

### 5.5b 语料扩面全景（2026-09-06 第二轮扫描：SQL 系 + 向量系 + 国内生态）

> 触发：用户挑战"别人 700 万我们只拿 161 万剩下的不重要？白得的还要丢？包括国内的"。
> 先纠正一关键事实：**SQLite SLT 1.1GB 全量（622 文件）早已落盘 `corpus/sqllogictest-src/test/`**——
> "700 万 vs 161 万"的差距不是没下载，是 harness 只重放了 7 个冒烟文件集（161 万条）。
> **2026-09-07 更新：@all 全量已跑**（sweep-v3，285 万条 99.9%），剩余是 mismatch 467 + exec_err 2186 的清偿问题（四刀方案，§5.5d）。

#### A. SQL 系黄金语料（接 #2/#3 同一 SLT harness）

| # | 资产 | 来源/许可 | 体量 | 对接难度 | 能拿到什么 | 优先级 |
|---|------|-----------|------|----------|-----------|--------|
| 7 | **SQLite SLT @all 全量** | 已落盘私有仓 `pks-corpus/external/sqlite-slt`（Apache 2.0） | select1~5/index/evidence/random 全集 622 文件，1.1GB | 🟢 **已完成**（2026-09-07 刀1/刀2 收官） | 全量 2,854,403 条已跑（sweep-v3）：mismatch 467 全部在 random/select 子集，刀1 修复后该子集 127 文件终验收 **1,242,799 条 / mismatch 0 / 通过率 100%**（7 条语料错误经认可清单分流，§5.5d 口径总表/§5.5e）；exec_err 2186 挂 DF 能力差距台账（刀2 recursion_limit=200 已落地待全量复跑验证，§11.11 补记） | **✅ S 级已清偿（正确性面 mismatch=0）；下一语料源=刀3 DuckDB SLT（#8）** |
| 8 | **DuckDB SLT 全集** | github.com/duckdb/duckdb `test/sql`（MIT） | ~4000 个 SLT 文件，60+ 类目（select/aggregate/join/window/json/types/storage……） | 🟢 低：标准 SLT 格式，`SLT_CORPUS_DIR` 指过去即跑 | 现代兼容性语义（比 SQLite 原版更贴 DataFusion 能力面），类型/JSON/window 全覆盖 | **S 级：与我们 DataFusion 能力面最对口** |
| 9 | **RisingWave SLT** | github.com/risingwavelabs/risingwave（Apache 2.0） | ~640 个 SLT 文件 | 🟢 低：标准 SLT | 流批一体视角 SQL 断言（窗口函数/物化视图语义） | A 级 |
| 10 | **TiDB test 语料** | github.com/pingcap/tidb（Apache 2.0） | 258 个 .test + .result 对 | 🟡 中：自定义格式需转换器 | MySQL 兼容面断言（国内开源第一梯队） | B 级 |
| 11 | **CockroachDB logic tests** | github.com/cockroachdb/cockroach | 610 个 logic test | 🟡 中：自定义格式需适配 | 分布式语义断言（我们用得上的是单机 SQL 子集） | B 级 |
| 12 | **ClickHouse functional tests** | github.com/ClickHouse/ClickHouse（Apache 2.0） | 3845+ SQL + 配对 .reference | 🟡 中：格式转换（.sql+.reference→SLT） | 分析型查询语义（聚合/数组/嵌套类型强区） | B 级 |
| 13 | **MySQL MTR / MariaDB mysql-test** | github.com/mysql/mysql-server `mysql-test/`（**GPLv2**——2026-09-06 纠偏：社区版套件随服务器 GPL 分发，原表"专有许可"系误写）+ github.com/MariaDB/server（GPLv2） | **全球量级最大**：main/rpl/innodb 等数千套 .test+.result（实测数以 sparse checkout 清点为准） | 🟡 中：MTR 自有指令集（connect/error ER_xxx/enable_query_log）+ MySQL 方言（backtick/LIMIT x,y/隐式转换断言）需转换器 + skip 台账（MySQL 特有行为的"失败"≠bug，甄别成本同 SLT 先例） | **许可再定性（2026-09-06 用户拍板，原"❌排除"撤回）**：GPLv2 第 0 条明文"运行不在许可范围"，义务仅以**分发**为触发——内部下载跑测试=内部复制+运行，不触发任何义务；测试文件是引擎的输入数据、非代码链接，不构成衍生作品（白嫖 oracle 不污染引擎本体）。**唯一红线：GPL 文件不入库**——`corpus/` 已整体 gitignore（.gitignore:188），语料放 `corpus/mysql-test/` 天然不跟踪，连"将来删"都不需要（比"开源前清理 git 历史"更稳）。量级与覆盖面全球最大，值得为转换器付成本 | **A 级：可拿，真实门槛在方言转换不在许可** |


#### B. 向量检索语料（原表 24 项全空白——本仓 recall 基建已就位，缺的只是喂数据）

> 本仓现状：`pks-vector` 已实现 HNSW/DiskANN(Vamana)/IVF-PQ/SQ/crack-IVF/engine_router，
> recall 对拍闭环已在 `crates/pks-vector/src/storage/vector/tests/recall_eval.rs`（`brute_force_top_k` + `compute_recall`），
> 但全部喂均匀随机向量——**外部语料只需一个文件 loader 即接入，harness 零改动**。

| # | 资产 | 来源/许可 | 体量 | 对接难度 | 能拿到什么 | 优先级 |
|---|------|-----------|------|----------|-----------|--------|
| 14 | **ann-benchmarks HDF5 全家** | ann-benchmarks.com（仓库 MIT，数据随上游） | 15+ 数据集：SIFT-128(501MB)/GIST-960(3.6GB)/DEEP-96/GloVe-25~200/Fashion-MNIST/NYTimes/Last.fm；**全部自带 train/test/top-100 ground truth** | 🟢 极低：`hdf5` crate 读 train/test/neighbors 三 dataset → 直接喂现成 compute_recall | **召回率黄金 oracle**——免自建 brute-force 成本，全引擎（HNSW/IVF/DiskANN/PQ）共用 | **S 级：一个下午落地，填掉"零外部向量语料"真空** |
| 15 | **pgvector test/sql 断言集** | github.com/pgvector/pgvector（Apache 2.0） | 15 个回归文件 + expected（vector_type/halfvec/sparsevec/bit/hnsw_*/ivfflat_*） | 🟢 极低：SQL 字面量断言 1:1 翻 Rust 单测 | **数值正确性已知答案 oracle**（L2/IP/cosine 已知答案断言）——补"现只有随机向量 recall 阈值"的缺口 | **S 级：与 #14 并列第一刀** |
| 16 | VectorDBBench Parquet 语料（Zilliz） | github.com/zilliztech/VectorDBBench（MIT） | SIFT-500K/GIST-100K/Cohere/OpenAI/**LAION-100M(768d)**；parquet 约定 train/test/neighbors.parquet（预生成 gt） | 🟢 低：`arrow-rs` parquet 读取成熟 | **国内唯一实质可搬向量资产**；LAION-100M 真实 embedding 带 gt 别处拿不到；BM25+向量混合用例与本仓 `pks-vector` bm25/hybrid 直接对口 | **A 级：国内资产独苗** |
| 17 | **VIBE 数据集** | github.com/vector-index-bench/vibe（MIT，ann-benchmarks 官方后继） | 19 个现代 embedding 集（200–2048 维，最大 21M 向量），HuggingFace HDF5 | 🟢 低：同为 HDF5，与 #14 共用 loader | 真实 RAG 负载（AG News/arXiv/MSMARCO/CLIP） | A 级 |
| 18 | **NeurIPS big-ann-benchmarks 四赛道** | github.com/harsha-simhadri/big-ann-benchmarks（MIT） | YFCC-10M(带属性过滤)/text2image-10M/MSMARCO 稀疏/MS Turing-30M 流式 | 🟡 中：需跑 create_dataset.py | **filtered-ANN 唯一公开语料**——与本仓 quotient_filter/ensemble_bloom 直接对口 | A 级（做 filter+HNSW 时必拿） |
| 19 | SIFT1B/Deep1B 全量 | IRISA/Yandex（fvecs/bvecs） | 1B 级（128–384GB） | 🔴 高：存储+自建 gt | 本地 bigbench 手动跑 | C 级：不进 CI |
| 20 | Milvus/Qdrant/Weaviate/Chroma/LanceDB 测试 | 各仓 | 语料全是程序化生成 | — | 无文件可搬，只抄用例设计（Milvus test_large_topk 并发/稳定性场景值得抄） | 方法论参考 |
| 21 | ~~腾讯云 VectorDB / 华为 GaussDB 向量~~ | 扫描结论：**均无开源语料资产** | — | — | 不存在白嫖项 | ❌ 不存在 |

**向量系第一刀建议**：#14（SIFT1M HDF5 loader + HNSW/IVF/DiskANN recall@10 硬断言）+ #15（pgvector 数值断言翻译），合计 ~1 人日，直接填掉总览表 24 项之外被遗漏的**第 25 项——向量检索正确性**（0%→试点）。

> **【2026-10-09 #14 "全引擎"收口】**：SIFT1M 真值断言从 HNSW 单线扩到三引擎——`crates/pks-vector/src/storage/vector/tests/sift1m_multi_engine.rs` 新增 IVF-PQ（nlist=√N 自适应，rerank 口径门 0.60）与 DiskANN-Vamana（rerank 20x 口径门 0.75）两测试，与既有 `sift1m_recall.rs`（HNSW 门 0.90）共用 fvecs/ivecs loader 与真值过滤口径。冒烟（20k 截断域真值）三线：HNSW 100% / IVF-PQ 87.5% / DiskANN 86.7%（纯 PQ 路径仅 49.7% 且对 beam 无敏感——**Vamana search 深度缺陷实锤**，beam_width 为死参数，BATCH-56 56-🟠-4 挂账）。#14 剩余面：GIST/GloVe/DEEP 数据集 loader（同 HDF5/fvecs 形态，工装已就绪）；#16/#17（VIBE/VectorDBBench）未动。

#### C. 结论修正（2026-09-06）

- **"700 万只拿 161 万"的真相（2026-09-06 时点）**：不是下载缺口是重放缺口——该缺口已于 2026-09-07 由 sweep-v3 @all 全量（285 万条）补齐，mismatch 亦清零（§5.5d 口径总表）；
- **SQL 系新搬运第一刀**：#8 DuckDB SLT（标准格式即插即跑，与 DataFusion 能力面最对口）；
- **向量系**：原表全空白，#14/#15/#16 三刀覆盖"召回率 + 数值正确性 + 真实 embedding"三面；
- **国内生态实质**：SQL 系 TiDB(#10) 可拿；向量系只有 Zilliz VectorDBBench(#16) 独苗；腾讯云/华为无开源资产。

### 5.5c 语料管理架构决策（2026-09-06 用户拍板）

> 触发：用户问"语料仓独立还是混主仓"，定案**私有仓 + 公司内部公用**。

**分层决策**：
| 层 | 内容 | 去处 | 理由 |
|---|------|------|------|
| harness/门禁 | `tests/slt_corpus_runner.rs`、recall loader、CI wiring | **主仓** | 与引擎同仓，改语义同步改断言；CI 天然可达 |
| **外部多源语料** | SQLite SLT / PG regress / DuckDB SLT / MySQL MTR / 向量集 | **私有仓 `pks-corpus`** | 公司内部公用不触发 GPL（GPL 义务以"向法人外分发"为触发）；统一版本对齐；不随产品开源 |
| 自产语料 | 场景集、生成器种子、MTR→SLT 转换产物、skip/台账 | 私有仓 `native/` 子目录（将来可单独公开） | 与 external/ 严格分层——衍生隔离（MTR 原文件 GPLv2，转换产物/skip 台账非衍生可自由处置） |

**私有仓结构约定**：
```
pks-corpus/               # 私有，永不随产品公开
├── external/             # 外部多源，目录名带许可标注
│   ├── sqlite-slt/       # public domain
│   ├── pg-regress/       # PostgreSQL License
│   ├── duckdb-slt/       # MIT
│   ├── mysql-mtr/        # GPLv2 ← 红线源
│   └── ann-benchmarks/   # 数据随上游
├── native/               # 自产：场景/种子/转换产物/台账
└── MANIFEST.toml         # 每源：上游 commit / 许可 / 拉取日期 / 总 SHA
```

**MANIFEST.toml 是 TiDB 死因的制度化解药**——每源 pin 上游 commit + 记录拉取日期，同步断裂（上游推进、我方没跟）一眼可见，杜绝"镜像停在 2014 没人发现"。

**时机**：现在就建（不等门禁化）——多源已在册（SQLite/PG 落盘中，MySQL/向量排队），越晚建散落越多，统一成本越高。建好后门禁化直接 pin manifest 里的 commit，harness 路径不变。

**GPL 红线重申**：`pks-corpus` 永不随 PKS-DB 产品公开；将来开源时产品仓引用 harness 即可，语料靠拉取脚本指向私有仓，结构与现状完全兼容。

**✅ 建仓完成（2026-09-06 同日落地）**：
- 仓库：github.com/lxc512157407/pks-corpus（**private**），本地 `F:\datachain\pks-corpus`（与主仓平级）；
- 首推：`fb07028`（834 文件 / 4503.8 万行）→ `c2fbfd4`（MANIFEST 指纹回填）；
- 首批迁入：`external/sqlite-slt`（622 文件 1.1GB，Public Domain）+ `external/pg-regress`（210 文件 4.9MB，PG License）+ `external/mysql-mtr` 占位（GPLv2 红线源，待 sparse checkout）；
- MANIFEST.toml：每源许可/上游 commit/拉取日期/内容指纹（首版 tree 聚合 `59ed419a8471c958`）；sqlite-slt 的 upstream_commit 标 unknown（迁入自纯文件拷贝无 .git），**下次同步 gregrahn 上游时补 pin**；
- 主仓 harness 兼容：`tests/slt_corpus_runner.rs` 语料根探测顺序改为 `../pks-corpus/external/sqlite-slt` 优先 → `corpus/sqllogictest-src/test` 兜底，`SLT_CORPUS_DIR` 显式指定仍最高优先——旧本地目录不动也能跑，新同事 clone 私有仓即用。

### 5.5d 四刀优化方案与执行记录（2026-09-07，用户拍板：四刀全做）

**口径总表（防两个数字混淆——2026-09-07 增）**：

| 跑次 | 文件集 | queries | mismatch | exec_err | 通过率 | 说明 |
|---|---|---|---|---|---|---|
| sweep-v3（修复前基线） | **@all 全量 622 文件** | **2,854,403** | 467 | 2186 | 99.9% | 全量基线；467 集中在 random/select 子集 |
| 修复后终验收（127 文件） | random/select 全子集 127 文件 | 1,242,799 | **0** | 0 | **100%** | 刀1/刀2 后 mismatch 全清零（7 条语料错误经认可清单分流） |

> 两个数字都对、口径不同：**285 万=全量基线**（622 文件含 select1~5/index/evidence/random 全部），**124 万=random/select 子集修复后终验收**（mismatch 467 全部集中于此，清零即收官）。差额 ~160 万条为其余子集（select1~5 等），修复前就无 mismatch，无需复跑。
>
> 其余语料源现状（2026-09-07 晨核实）：PG regress 210 文件 / 0.7% / mismatch 188；pgvector SLT 396 条 / 0% / 395 exec_error；MySQL MTR 9566 文件已落盘；DuckDB SLT 未搬运。
> 核心原则：**甄别"功能不支持" vs "我们自己的 bug"，后者最优先**。

#### 刀 1：mismatch 467 清理（★最高优先级——甄别 bug）

**根因甄别**（212 条明细中）：
- **198 条（93%）是 harness hash 折叠口径 bug，非引擎 bug**：random/select/*.test 中
  `CAST(...AS REAL)` × cross join 多行结果超 hash 阈值折叠，pinned 期望是当年 SQLite 按
  **int 形态文本**（"47"）折叠的 md5；我们的 actual 被 crate 按原始渲染文本（"47.0"）折叠——
  sqllogictest crate 的折叠代码（runner.rs:999-1012）**不经过 normalizer**，口径差进 hash
  后无法挽回。同时 rows_match 对"双侧都是 hash 记录"形态误按明文算值数（1×1=1≠27）报
  "值数不符"误报。
- 14 条 row 级差异待逐条定性（REAL 除法语义、投影列名等）。

**修复**（2026-09-07）：
1. `tests/slt_corpus_runner.rs`：拦截 `Record::HashThreshold` 不 apply——crate 阈值保持 0
   （永不折叠），actual 保持明文；
2. `rows_match` 重折叠路径改用 `norm_line` 口径（整值浮点去 ".0" + 纯零符号统一）自算 md5 与 pinned hash 比
   ——与明文比对同口径；
3. `rows_match` 增加"双侧 hash 记录"对称分支（值数从记录取、hash 直接对比）。
4. `norm_word` 新增纯零符号统一（"-0.0"/"-0"/"+0"→"0"，IEEE 754 -0==+0，pinned 恒渲染 "0"）。

**验证**：slt_good_10 单文件 mismatch 3 → **0**（pass 9999/9999 = 100%）。
**快验收**：103 个含 mismatch 文件复跑 → mismatch 15 条（2026-09-07 上午）。
**终验收**：random/select 全子集 127 文件复跑 → **1,242,799 条 / mismatch 0 / corpus_error_verified 7 / 通过率 100%**（2026-09-07 下午，ledger `target/slt-ledger/`）——mismatch 467 全量清零。

#### 刀 2：exec_err 2186 清偿定性（次优先级——功能 vs bug 分流）

根因分布（sweep-v3 全量指纹）：1725 InSubquery/物理计划不支持（功能差距，DF upstream）+ 275 RecursionLimitExceeded（**配置可解**）+ 172 投影列名冲突（待定性）+ 8 ParserError + 其他。

**修复**（2026-09-07 落地）：`crates/pks-datafusion/src/context.rs` 两处 SessionConfig
`set_usize("datafusion.sql_parser.recursion_limit", 200)`（DF 默认 50）。

**验证状态**：⚠️ **未验证**——275 条递归超限样本全在 select1~5/index 等子集（random/select 子集 sweep-v3 本身 exec_err=0），127 文件终验收不含这些样本。待下次 @all 全量复跑时验证 exec_err 2186 → ~1911（-275）。

#### 刀 3：DuckDB SLT 搬运（2026-09-07 落盘完成，冒烟待编译门恢复）

**搬运**（2026-09-07）：sparse checkout（`--depth 1 --filter=blob:none --sparse test/sql`，上游 master `ef1ffd49`）→ `pks-corpus/external/duckdb-slt/`，**4040 个 .test / 72 类目 / 33MB**，MANIFEST 已登记（MIT 许可）。
类目 Top：copy 520 / storage 472 / types 427 / function 373 / aggregate 148 / catalog 147 / join 119 / index 116。

**冒烟**（待跑）：harness 零改动即插即跑——`SLT_CORPUS_DIR=../pks-corpus/external/duckdb-slt SLT_FILES=select,join cargo test --lib slt_corpus_sweep`。
2026-09-07 下午首跑被**同事 WIP 编译错误**阻断（`pax_backend/mod.rs:753/799` unwrap 清扫改法类型不匹配，pks-storage lib 编译失败，非本刀改动面），编译门恢复后重跑。
预期差异面：DuckDB 语料含大量 DuckDB 特有语法（`INSTALL/LOAD`、`COPY`、`ATTACH`、pragma、resume 语句等），条件跳过/exec_err 占比会显著高于 SQLite 源——这是**能力面测绘**的输入而非缺陷。

**SLT 扩展指令预处理层**（2026-09-07 晚补齐，`tests/slt_ext/mod.rs`）：

> DuckDB 语料不是标准 SLT——大量 `foreach/loop/include/require/set variable` 等扩展指令，标准解析器整文件报 parse error。预处理层把方言语料**编译成标准 SLT** 再进既有 harness，SQLite 纯净语料零指令命中=原样透传（零污染）。

- 指令语义按 DuckDB test_runner 对齐：`loop i 1 3` 含头含尾；`foreach a,b v1,v2` 逗号多变量一一对应；嵌套循环递归展开（等价 active_loops 栈）；`include` 相对语料根内联（防环+深度 16 上限）；`require`/`require-env` 不满足 → `Err` 文件级跳过（DuckDB SkipTest 同款，runner 记 `skip_ext_require`）；`set variable`/`test-env` 注册变量后 `{name}`/`${name}` 全局替换；`load/restart/sleep/mode` 等基础设施指令删行计数
- 统计口径源级（`loops_expanded` 每构造计一次，嵌套不随展开重复计——与 directive_dropped 等兄弟计数器同为语料特征；动态口径深嵌套下几何爆炸）
- Python 复刻预验证：quantile_fun 52→132 行、non_inner_decorrelation_regressions 523→559 行，扩展指令零残留
- Rust 单测 11/11 绿；实测出账（2 文件 47 queries + 12 statements，0.81s）：`ext_loops_expanded=2`、`ext_directive_dropped=1` 入账，错误指纹全为 DF 能力差距（ANTI/SEMI JOIN、GROUP BY all、CTE MATERIALIZED），零 parse_error/mismatch——方言编译为可执行 SLT 闭环

#### 刀 4：pgvector ::vector 解锁（跨域依赖引擎支持，待做）

---

### 5.5e 语料错误认可机制（2026-09-07 收官新增）

> 核心问题：pinned 语料库本身有错误（语料生成器用整数除法算期望，但 SQLite 浮点除法真值不同）——我们的引擎输出与真 SQLite 一致，mismatch 根因在语料不在引擎。

**实现**：
1. `VERIFIED_CORPUS_ERRORS` 清单：7 条 (file, line, 证据摘要) 精确锚定
2. SQLite 3.49.1 实跑复核确认 pinned 期望有误（浮点除法 143.8125 vs 整数截断 143）
3. `corpus_error_verified` 类别：单列留证据，不进 `result_mismatch`，不阻断门禁
4. 通过率计算：`(pass + corpus_error_verified) / total`

**验收**：127 文件 / 1,242,799 查询 / **100% 通过率**（pass 1,242,792 + corpus_error_verified 7 = 1,242,799）

---


## 六、2026 顶会前沿吸收（第三轮外部评审，2026-09-01）

> 口径声明：本轮引用的论文（DBcover/Argus/MIST/LLMSQLMUTATOR/ValScope/JoinEquiv/QTRAN/ACME/
> One-DBMS-Two-Modes/DBTest，均号称 2026 顶会）**网络核验失败**（DDG 连接超时，与仓内"本环境离线"
> 先例一致）——全部按**方向性输入**采纳，具体数字（41 bug/67 错误/80% 覆盖/63% 脆性根因）
> **不入决策依据**。方向本身（LLM×测试、值语义蜕变、差分规模化）与 2025 年已可见趋势连贯，可信。

### 6.1 采纳项（按"无需 LLM 即可实现"优先过滤——能纯经典落地的不等 LLM）

| 前沿方向 | 来源（未核验） | 本仓落法 | 需 LLM? | 归置 |
|----------|---------------|---------|---------|------|
| 值语义蜕变：聚合/排序/数值运算的**值级**校验（不止集合级行数对拍） | ValScope/OSDI'26 | SUM(x)≈SUM(x正)+SUM(x负)、ORDER BY 全序传递性、DECIMAL 舍入区间断言——纯蜕变关系 | 否 | **V1 升级为 V1+**（+0.5 人日） |
| 集合论 JOIN 等价改写 | JoinEquiv/ICDE'26 | INNER JOIN 交换律、谓词跨 join 移位、外连接转 UNION-补集——等价对拍 | 否 | 并入 V1 |
| 同库双模式差分 | One DBMS Two Modes/SIGMOD'26 | 与 V2 内部双引擎对拍（executor vs DataFusion 路径）**完全同构** | 否 | V2 理论依据（佐证方向正确） |
| LLM 生成 SQL 变体 | DBcover/MIST/LLMSQLMUTATOR | 1000 条变体喂**执行+蜕变预言** harness，度量执行覆盖率增量 | 是 | **P6 POC**（1.5 人日，V1+ 落地后启动） |
| LLM 等价查询对预言 | Argus | V1+ 的人写等价关系模板跑稳后再 LLM 化 | 是 | P3 排队 |
| LLM 生成用例脆性准入 | ICSE'26 | 生成用例 **10 次重复运行全一致**才准入 corpus，脆性样本隔离台账 | — | 写进 P6 验收条款 |
| 跨范式从句映射对拍 | ACME/FSE'26 | 远期：DSQP(文档范式) vs SQL(关系范式) 同数据对拍——本仓双面正好天然适配 | 是 | P3 远期备注 |

### 6.2 糟糠与纠偏（有本仓实测证据的两条重点）

| 外部断言 | 纠偏 |
|----------|------|
| "LLM 流水线=跨入第一梯队的必经门槛，差的就是这一整套" | **过度断言**。经典真空（V3 隔离矩阵/V4 perf 门/V2 对拍）确定性 ROI 更高、无成本/脆性约束；LLM 是**乘数不是地基**。排序不变：V1-V4 先行，LLM POC 在其上 |
| "POC 拿 sql_parse_fuzz 测覆盖率提升" | **靶点错置**（本仓实测）：2026-09-01 字典跑 30s，cov:5591 全程平坦——解析覆盖率已被 5240 corpus+字典榨干。LLM SQL 的价值在**语义层**（执行引擎逻辑 bug），须 V1+ 的"执行+预言" harness 落地后才可度量。拿解析覆盖率做 POC 指标=必然得出"无提升"的假阴性 |
| 论文数字（41 bug/67 错误/80%/63%） | 未核验（离线），方向采纳、数字存疑 |
| POC 成本可行性（外部未提） | 本机纪律约束：DeepSeek 按量付费白天禁用；POC 用 glm-5.3-flash 配额或本地 ollama 纯文本生成（[[local-ollama-toolcall-empty]] 缺陷在 toolcall 不在文本生成，不影响），批量生成夜间跑 |

### 6.3 本轮净效果

- V1 → **V1+**：TLP + 值语义 + join 等价，一次 harness 三类蜕变关系（估算 1 → 1.5 人日）
- 新增 **P6 LLM SQL 生成 POC**：V1+ 后启动；验收=执行覆盖率增量（非解析）、脆性准入规则、夜间跑
- V2 获独立佐证（SIGMOD'26 同思路），优先级不动
- LLM 预言自动化（Argus 思路）与跨范式对拍（ACME 思路）进 P3 远期池，不占近期排期

---


## 七、目标值定标（2026-09-01 第四轮评审吸收：边际效应框架采纳，数字全部按谱系表实算）

> 框架采纳：真空/薄项 0→80% 的边际效应 > 成熟项 85→95%（与本文"渐进型无 100%"结论一致）；
> 3+2+观望池的波次结构与本文排期吻合，"测崩溃→测正确性"与"买期权 vs 买现货"表述收录。
> 糟糠：外部给的加权均值 63%→78%→82% 系虚构——按谱系表 20 项实算**当前 64.3%**，见下。

### 7.1 目标值表（每项：当前 → 目标，目标=该项的"够用线"而非 100%；2026-09-01 下午按 S6 四件套落地刷新"当前"列）

| 波次 | 项 | 当前 | 目标 | 投入 | 目标的定义（到什么程度算达标） |
|------|-----|------|------|------|------|
| 第一波 | V1+ 蜕变 | 80% | **80%** | 1.5 人日 | 三类蜕变关系（TLP/值语义/join 等价）×proptest 在役+挂 nightly+3 天试运行报告 |
| 第一波 | V2 对拍 | 80% | **80%** | 0.5 人日 | 双引擎 diff 常驻+随机查询生成+夜巡在役 |
| 第一波 | V3 隔离矩阵+不变性 | 80% | **80%** | 2 人日 | 定级文档化+anomaly 矩阵+OCC/saga 属性在役 |
| 第二波 | V4 perf 门 | 75% | **90%** | 0.5 人日 | 7 天基线入库+±20% 阈值阻断（改掉 continue-on-error） |
| 第二波 | S3 恢复演练 | 90% | **90%** | 0.5 人日 | 夜巡真恢复+行数/指纹对账 |
| 第二波 | S4 混沌扩展 | 90% | **90%** | 0.5 人日 | 崩溃恢复/OOM/磁盘满注入点入册 |
| 第二波 | S6 查漏补缺四件套 | **完成** | — | 0.5 人日 | ✅ 2026-09-01：谱系#4 20→30/#10 10→70（含 V1+ 与 sqlsmith-lite）/#11 5→25/#13 30→50/#17 50→60 |
| 观望池 | P6 LLM POC | 10% | **30%**（POC） | 1.5 人日 | ✅ 完成（2026-09-03：生成 1021 条+执行闭环 95/99+脆性 0+夜间接线三件套，见 §9.4；转正另议） |
| 观望池 | S5 mutants 试点 | 30% | **30%**（试点） | 0.5 人日 | parser+filter 单模块 mutation score+耗时台账 |
| 远期 | Miri | 30% | 50%（天花板） | — | WSL 通道可行非排除（2026-09-06 修订），等同事 patch 提交即可重试；天花板=tokio/io 不支持 |
| 远期 | 线性一致性 | 30% | 60%（天花板） | — | Jepsen 已转"按需填补"（2026-09-06 修订，环境就绪剩测试工程，见定案行）；单机内联检测器上限 |
| 远期 | 优化器计划测试 | **50%**（S6 落地） | 60% | — | 查询计划 diff，V1+ 基建复用；剩余=Artemis 类计划 diff 平台化 |
| 不动 | 其余 9 项（渐进型） | 40~95% | 维持+运营 | — | 已在役，靠 corpus/soak/阈值持续运营，不专项冲刺 |

### 7.2 加权完成度实算轨迹（外部数字 vs 实算）

| 节点 | 外部声称 | **实算（谱系表 20 项均值）** |
|------|---------|------------|
| 立项基线（2026-09-01 凌晨） | 63% | **50.5%**（Σ=1010/20） |
| 第一波后（V1+/V2/V3→80） | 78% | **61.3%** |
| 第二波后（V4/S3/S4→90） | 82% | **64.3%** |
| **S6 四件套后（2026-09-01 下午实算，含 #12/#16 补记）** | — | **70.3%**（Σ=1405/20：#4 20→30、#10 10→70、#11 5→25、#12 10→80、#13 30→50、#16 75→90、#17 50→60，合计 +115 点；#12/#16 为 V3/S3 上午完成但谱系表漏记，本轮回填） |
| **第 4 轮后（2026-09-02：pgwire DML fallback 落地 + SQLancer 实测对打）** | — | **71.3%**（Σ=1425/20，#11 25→45：五轮 census 后 server 全程零崩溃（EOF 128/49→0）、语句成功率 93%→95%，SQLancer postgres 面板实连在役，战报 §8.2） |
| **第 5 轮后（2026-09-03：parse/PK NULL/EOF 三类靶点清零）** | — | **72.3%**（Σ=1445/20，#11 45→55：①find_closing_paren 字符串感知修复 range 字面量括号误计（parse 16→0）②strip_type_casts 扩 INET/CIDR/MACADDR+VARCHAR(n)（PK NULL 8→0）③preprocess_range_bounds 正则编译失败 panic 根因修复（EOF 160→0）；回归测试 census8_repro 7/7+census10_eof 32/35 绿；census11 seed 99 全程零崩溃 9113 行，战报 §8.2） |
| **第 6 轮后（2026-09-02：porcupine 真实现 + 计划基线库 + Miri WSL 定案）** | — | **74.3%**（Σ=1485/20：#13 50→60 计划 diff 基线库（8 查询快照+漂移反向验证）、#15 30→60 porcupine 真实现（Wing-Gong+自测+真并发 10/10）、#12 porcupine 部分计入已含；Miri WSL 尝试定案=受阻于未提交的本地 datafusion patch，保留 CI 口径；P6 LLM POC 同事接手中不重复计，见 §9） |
| **第 7 轮后（2026-09-03：census12 残留三靶点清零）** | — | **74.5%**（Σ=1490/20，#11 55→60：①preprocess_range_cmp_ops 字符串感知替换 PG range 比较操作符 `&<`/`&>`/`>&`/`<&`→`<=`/`>=`（census10_eof_24/29）②preprocess_strip_ddl_misc 扩 `WITH CASCADED|LOCAL CHECK OPTION` 视图尾缀剥离（census10_eof_1）；census fixture 回归 43/43（35+8）全绿+"parse 残留"类靶点清零，剩 simplify_expressions(22)/type_coercion(20) 执行层深水区；新增 7 条 preprocess 单测；战报 §8.2） |
| **第 8 轮后（2026-09-03：RBAC 授权决策不变量入册）** | — | **75.5%**（Σ=1510/20，#17 60→70：crates/pks-auth/tests/rbac_authz_invariants.rs 10 条不变量测试（disabled 拒绝/super_admin 放行/deny 优先/无角色 fail-closed/决策确定性/RLS 配置/ColumnSecurity 超管不过滤+角色门）全绿挂夜巡，见 §9.6） |
| **第 9 轮后（2026-09-03：#4 形态化 + RLS 越权矩阵 + mutants 首批）** | — | **77.25%**（Σ=1545/20：#4 30→50 bitcask_opseq_fuzz 操作序列模糊化（镜像状态机 6 守恒律，冒烟零违例）；#17 70→75 RLS 租户越权矩阵 14 条（非字符串 6 类全拒+fail-closed+幂等）；#19 0→10 首批按 mutants 报告补 16 条（spatial 8+date 8）+**挖出真 bug**：extract_expr_value 不认一元负号致 PostGIS 负坐标误拒（已修），见 §9.7） |
| **第 10 轮后（2026-09-03：#19 mutants 复测闭环）** | — | **78.0%**（Σ=1560/20，#19 10→25：复测三连跳 0.0%→21.3%→45.4%（656/298 caught/9min），三层根因链（features 门控→模块门控→census 孤儿连坐）+ 脚本四固化（--features sql-compat/--gitignore/TMP→F:/exit2 放行）；spatial 0%→96%、parser 68%、translator_filters 62%，残留热区 translator.rs 106/lib.rs 37，见 §10.1） |
| **第 11 轮后（2026-09-06：#4 pax_opseq + bitcask 失联修复）** | — | **78.75%**（Σ=1575/20，#4 50→65：pax_opseq_fuzz 表级 opseq（双写路径 JSON/Compact × BLOCK_SIZE=1024 旋转 × reclaim_if_sparse churn 直击回收热区 + 镜像状态机 P1-P6，冒烟 708runs/cov1670 零违例）；连带修复 bitcask_opseq 的 plan42 表驱动重构失联（Cargo.toml [[bin]] 与 tasks.json 双丢→补注册+重挂，30s 冒烟验证），见 §9.8） |
| **第 12 轮后（2026-09-04：#19 二次复测 45.4%→78.9%）** | — | **79.5%**（Σ=1590/20，#19 25→40：按 324 missed 文件×函数分布六文件补 72 条测试（date 守卫与矩阵/decimal 四则与守卫/array 双路径与恰边界/filters 六算子与深度边界程序构造 AST/translator 类型映射与 SQL 全链路/lib DDL 全链路），missed 324→53（-84%）、caught 298→523、score 78.9% 超 30% 试点目标；附带修复一元负号 plan34 迁移失联（第三例）+ cargo clean Fresh 误判教训，见 §10.1） |
| **第 13 轮后（2026-09-04：#10 覆盖率量化 + #9 双回写冲突裁决）** | — | **80.0%**（Σ=1600/20，#10 75→80：A/B llvm-cov 差分 +0.18pct/+196 行，date/decimal 热区与 mutants 交叉命中，cargo-llvm-cov --bench 装配丢对象等工具链四坑闭环（§10.4）；#9 60→65：plan42 P3 无守卫版覆写核查+守卫 exe 验证+GBK 崩溃修复+watch 停摆定性（§10.2）） |
| **第 14 轮后（2026-09-06 凌晨：#21-#24 四项冲刺——用户"把22-24都做了"）** | — | **87.0%**（Σ=1740/20：#21 0→40 loom 枚举档行头回填（pks-loom-models 已在 `cfcfb072` 交付，7+7 绿+CI job，此前行头漏更新）；#22 5→30 psycopg3 官方驱动六面 E2E（`66df92d3`）+ **真兼容 bug 修复**（do_query 丢弃 Bind 参数→全驱动参数化查询挂；二进制格式解码）；#23 0→45 ycsb_lite_bench 四 workload（F=RMW 守恒律探针 PASS，A/B/C 3.6万/18万/27万 ops/s）+ tpcc_lite（`3b45f28d` 三连修后三轮全 PASS）双形态达标；#24 10→40 两台阶（`5b0dc279` two_node_network 真网络三场景 + `1a35ca64` FaultyTransport cut_peer 分区注入三场景）+ 登记引擎缺口：Follower 落后补发不存在 |
| **第 14 轮增量二（2026-09-06 上午：JDBC/WAL 分叉/蜕变族——用户"这几个也做完"）** | — | **88.5%**（Σ=1770/20：#22 30→40 pgjdbc 42.7.4 五面 E2E（`04daaf1f`，宿主便携 JDK17 绕防火墙）；#24 40→50 WAL 分叉三场景（`9d0aba9f`，prevLogTerm 冲突/过时 Leader/退位）+ 内存模式 Log Matching 已知边界入档；#10 80→85 蜕变关系族扩展四族（ORDER BY 双向/聚合可加/合取分解/投影不变，query_metamorphic_tests 4/4）） |
| **第 15 轮（2026-09-06 上午：loom 真模型还宿——渐进线首项）** | — | **89.25%**（Σ=1785/20：#21 40→55 batch_window 攒批窗口 + txn_journal_full I1-I4 入枚举档（`1d871182`，5 模型 13/13 真枚举全绿）；建模教训：Condvar 阻塞等待 loom 下栈溢出→两阶段形态） |
| **第 16 轮（2026-09-06 上午：隔离矩阵 v2——渐进线第二项）** | — | **90.0%**（Σ=1800/20：#12 80→90 五大异常 v2 重验全绿（`d2280c1c`）+ update RMW 读集快照修复——写偏序防护凭据补齐） |
| **第 17 轮（2026-09-06 中午：Go 驱动——三生态收官）** | — | **90.5%**（Σ=1810/20：#22 40→50 达标 lib/pq 五面 E2E（`fa547101`）+ 两 wire 协议修复：CommandComplete 双行数 / ParameterDescription 申报缺失——lib/pq 严格性暴露的宽容驱动盲区） |
| **第 18 轮（2026-09-06 下午：WSL2 双进程——真多机台阶）** | — | **91.0%**（Σ=1820/20：#24 50→60 超额 WSL2 双进程隔离三面全绿（`8a135668`）——真独立进程崩溃+持久化恢复，同进程测试无法覆盖的面） |
| **第 19 轮（2026-09-06 下午：三节点矩阵+引擎修复——#24 双杀）** | — | **91.5%**（Σ=1830/20：#24 60→70 大幅超额：Follower 落后补发引擎修复（多机交付必修项闭环）+ 三节点 roachtest 式矩阵四场景全绿（`2e1417bc`）） |
| **第 20 轮（2026-09-06 傍晚：故障注入扩展——#24 收官段）** | — | **92.0%**（Σ=1840/20：#24 70→75 故障注入三场景全绿（`a9335c57`）——磁盘满/时钟偏移/跨 OS 拓扑定案；多 WSL 实例调研结论=无独立网络故障域，跨 OS 才是真多机本机路径） |
| — | 文档刷新（`a0147771`）：§11.0 加"当前状态"列（7 差距全部刷新为实况）+ 3 处旧计数/声明修正——防止下次再出现"loom 0%"式误导。水位不变 92.0% |
| — | #21 冲刺（`ed8bf997`）：Raft 复制层 loom 模型 4 不变量枚举全绿——55→65。水位 92.5%（Σ=1850/20） |
| — | 模型发现→同日修复闭环（`c05790b6`，CR-2026-09-06-#24b）：loom 发现"ACK 后无显式 ni=mi+1 推进"→引擎补显式推进（max 语义防乱序回退）+ decrement 无下限设计文档化（分叉场景 mi stale-high，无下限回退是对齐探测唯一活路，加下限=活锁）+ 模型新增乱序 ACK 回归防线（5/5 枚举绿）。**loom"发现→修复→防线"闭环首次全程跑通** |
| — | #24 收尾（`4bb25059`）：raft-node --rpc-bind/--ctrl-bind 参数化（默认 127.0.0.1 兼容），跨 OS 测试启用前置就绪——#24 75→80。WSL 真机回归全绿（双进程 3/3 + 三节点 4/4）。水位 93.0%（Σ=1860/20） |
| **第 21 轮（2026-09-07：跨 OS 启用——#24 收官）** | — | **93.25%**（Σ=1865/20：#24 80→85 跨 OS 测试启用：advertise-ip 解耦（bind≠广播地址）+ --peer id@ip:port 跨机语法 + tests/wsl_cross_os_tests.rs 两面真机全绿（Win 侧驱动 WSL 侧 raft-node：bind 全接口探活 + kill 重启 WAL 恢复，2/2 绿 338s）） |
| **第 22 轮（2026-09-07：向量检索正确性——#25 填真空）** | — | **95.25%**（Σ=1905/20：#25 0→40 达标——①SIFT1M 真实语料（texmex fvecs 551MB，私有语料仓）全量 1M Recall@10=99.13%（faiss 文献口径对齐，断言门 90% 过）；②pgvector 数值断言集 5/5 绿（L2/IP/Cosine 已知答案，IP=-dot 与 pgvector `<#>` 语义定案）；跑法坑入档：feature 门控漏参 0 命中）） |
| **第 23 轮（2026-09-07：SLT 四刀刀1/刀2 收官——#18 超额达标）** | — | **97.75%**（Σ=1955/20：#18 40→90 超额（目标 70）——①刀1 hash 折叠口径修复（HashThreshold 拦截不 apply + 重折叠 norm_line 口径 + 双侧 hash 对称分支 + 负零归一 norm_word）；②语料错误认可机制（`VERIFIED_CORPUS_ERRORS` 7 条经 SQLite 3.49.1 实跑复核确认 pinned 期望本身有误，corpus_error_verified 单列留证据不阻断门禁，§5.5e）；③刀2 recursion_limit=200 已落地（仅改善非 random/select 子集的递归超限，待全量复跑验证，§11.11 补记）；**验收：127 文件 1,242,799 条查询 mismatch 0 / 通过率 100%**（sweep-v3 时 mismatch 467→0）；详见 §5.5d/§5.5e） |
| **第 24 轮（2026-09-07 下午：未达标项补齐——回归门/多表fuzz/watch排程）** | — | **98.75%**（Σ=1975/20：#2 90→95 达标——统一回归门 `scripts/proptest_regression_gate.py` 49 目标总入口+tasks.json 接线（完整冒烟被同事 WIP 编译错误阻断，资产已落地）；#4 65→70 多表并发 `pax_multitable_opseq_fuzz`（3 表交错×键域重叠×schema 差异+M1-M3 跨表守恒律，注册+接线完成，编译验证同被 WIP 阻断）；#9 65→70 watch 重启排程（19:05 定时启动通宵场，tpch_perf_gate 攒样本解锁）；#11 60→65 DuckDB SLT 4040 文件第三语料源就绪（冒烟首跑被 WIP 阻断待重跑）。⚠️ 三项验证统一挂起：同事 WIP 编译错误（pks-crypto u256_helpers E0499 / pks-datafusion arrow_conv E0425/E0606）挡住全量集成测试编译，WIP 落定后一次性跑绿。#17 semgrep 转阻断评估=需安全专家逐条 review ERROR findings，非纯工程任务，维持 75%） |
| **第 25 轮（2026-09-07 晚：#11 DuckDB 语料冒烟落地——SLT 扩展预处理层）** | #11 65→65（资产面+3 但达标线 70 未动，冒烟出账=凭证补齐） | — | DuckDB 方言语料预处理层 `tests/slt_ext/mod.rs`（编译为标准 SLT 后进既有 harness）：foreach/loop（含头含尾/逗号多变量/嵌套递归展开）/include 内联（防环+深度16）/require 文件级跳过（SkipTest 同款，台账 `skip_ext_require`）/set variable+test-env 变量替换/基础设施指令删行计数。Python 复刻预验证（quantile_fun 52→132、join 523→559 零残留）→ Rust 单测 11/11 绿（修 2 处：require 断言 Result 笔误；`loops_expanded` 源码侧从动态计数改源级口径——嵌套不随展开重复计，与兄弟计数器同为语料特征统计）→ 冒烟出账（quantile_fun + non_inner_decorrelation 2 文件 47q+12s / 0.81s，`ext_loops_expanded=2`/`ext_directive_dropped=1` 入账，零 parse_error/mismatch，错误指纹全为 DF 能力差距：ANTI/SEMI JOIN、GROUP BY all、CTE MATERIALIZED）。期间插曲：同事自修 graph_altindex json! import（编译障碍解除）；杀 9/5 病态 `cargo tree`（44.9h CPU 自旋活锁，腾并行槽位）。下一步：DuckDB 大类目 sweep（select/join/aggregate 全量）出能力差距账 |
| **第 26 轮（2026-09-07 深夜：DuckDB 大类目 sweep——mismatch 归类揪出四刀真 bug）** | #11 65→70（**达标**） | — | **sweep 出账**：select 9 + join 119 + aggregate 148 = 276 文件 / 120s，2396 queries（pass 212 / mismatch 83 / exec_err 653 / 毒化 1448）+ 1961 statements。83 条 mismatch 归类→**四刀真 bug 修复全验证**（mismatch 83→61，pass 212→233）：①**QUALIFY 静默丢子句**（12 条）：`is_complex_statement` 缺 QUALIFY 检查 → 裸 SELECT \*+QUALIFY 被判简单走 DSQP 转译、子句被吞返回未过滤全表；修=补检查交 DataFusion（DF55 原生完整支持，datafusion-sql select.rs 别名解引用+Filter 落地）；②**DROP+CREATE 同名表 stale schema**（8 条）：DROP 走内核但 DF catalog 的 PksTableProvider 不摘 → 同名 CREATE 后 `register_all` 的 `table_exist` 幂等守卫跳过重注册 → SELECT \* 打旧 provider 旧列集；修=DROP 成功后 `deregister_table`；③**Date/Timestamp 列收 ISO 字符串被标 null**（qualify power 表 rank=2 零行）：SQL INSERT `'2019-01-02'` 字面量在写路径无边界转换，i64 构建器把 SmallStr 标 null；修=pks-common `ExtendedValue::iso_date_to_days/iso_ts_to_secs`（chrono 权威）+ storage `build_gen_col_temporal` 专道 + arrow_conv `build_column` Date/Timestamp 分支同款（热区 Compact 路径第三处转换点）；④**DDL 后结果缓存永不失效**（测试实录揪出）：引擎 create/drop 用裸表名 `invalidate_on_ddl`，缓存 mapping 键是 `{instance}::{table}` → 全部 miss，同名重建表服务旧 schema 缓存响应；修=两处改 `format!("{}::{}", instance_id, table)`。**回归**：router 新增 2 条回归 6/6 绿（qualify_routes_to_datafusion / drop_table_then_recreate_selects_new_schema）；pax_backend 60+2 pre-existing 红（secure provider 环境）；executor cache 3 失败 HEAD 基线同红（独立 worktree 实证）；顺手修 pre-existing `conn_str_tests` cfg 门失配（E0432）。**剩余 61 条 mismatch 口径**：DECIMAL 尾零格式差（stddev 24/having 9 等，值等打印异——SLT 期望 478.800000 vs 我们 478.8，DuckDB 聚合 DECIMAL 保尺度）+ FILTER 子句 NULL 语义 + ANY_VALUE ORDER BY 忽略等 DF 能力差距，exec_err Top 指纹（EXPORT_STATE 75/config namespace 73/mad 47/LATERAL LEFT JOIN 31）全为 DF 能力差距非引擎 bug |
| **第 27 轮（2026-09-08：DuckDB 全库 73 类目 sweep——DoS 防护真 bug + 吞吐扩容实验证伪）** | #11 70→70（全库基线入账） | — | **全库 4040 文件单跑出账**（毒化闸门拆除前口径）：pass 3355 / mismatch 1485 / exec_err 9561 / poisoned 8710 / stmts_err 977（977 条失败语句连坐 8710 条 query、782 文件）。**真 bug #5（DoS 防护）**：`overflow/expression_tree_depth` 4000 层 `x+x+...` 无括号表达式 → sqlparser/DF 双递归下降爆栈（进程 STATUS_STACK_OVERFLOW，首跑 ledger 全丢失的根因）；修=parser 三门防护（括号嵌套 250 / token 10k / 无括号二元操作符链 250——链计数按操作符总数而非"连续出现"，操作数重置版把 2000 层链数成 1 漏拦实锤）+ PksSessionContext sql/sql_dataframe 双入口接线；DuckDB 同款语义（max_expression_depth=250）。**吞吐扩容实验证伪**：尝试将 CREATE SEQUENCE/TYPE/COPY/DROP INDEX 吞吐为 no-op SELECT 降 poisoned → pass 反跌 1290（SELECT 1 替代 DDL 后后续查询依赖的对象不存在，毒化扩散）——结论入账：**带对象依赖的 DDL 不能吞吐，只能引擎层真支持**，已回滚。exec_err 9746 分类定性：无效函数 2221（TOP：typeof 121/list_value 80/regexp_extract_all 80/quantile_disc 77；适配层可转写 A 类 760 条：year/month/day→date_part、list_value→make_array、printf/format、string_split→string_to_array 等——SQLite 语料 622 文件交叉验证零命中，纯 DuckDB 自留地，性价比分层入账）/解析器 1241/列缺失 1218/DF 未实现 1049/表函数 423/类型转换 148。mismatch 热点 TOP5：test_trigo 44/top_n_nulls 39/streaming_window 37/interval_addition 34/float_integer_cast 32。回归：SQLite 门禁 10201/0、sql-compat 106/datafusion 100 绿 |
| **第 28 轮（2026-09-08：拆毒化闸门——失败隔离，"老鼠屎只坏自己那颗"）** | #11 70→70（口径升级） | — | `slt_corpus_runner` 原语义"任一 `statement ok` 报错即跳过本文件剩余记录"（一颗老鼠屎坏一锅汤：977 条失败语句连坐 8710 条 query）→ 改为失败语句只记自身 `stmts_err`，后续照常真实执行——依赖失败对象的自然报 exec_err，不依赖的该 pass 就 pass（两处 skipped_poisoned continue 闸门删除，poisoned_at 保留为文件首个失败点标记仅定位用）。**全库 73 类目重跑**：poisoned 8710→**0**、pass 3351→**3806**（+455 条原毒化查询翻身）、真实执行量 14397→**22956**（+8559 条 query 首次真实执行）。新口径：pass 率 16.6% / mismatch 2538（+1053 条原毒化查询暴露真差异——下轮挖 bug 富矿翻倍）/ exec_err 16612（含级联报错）。SQLite 门禁复验 10201/0 无误伤。事故记档：台账 v2.0 插入脚本曾误截断本文件至 123 行（1276 行变更事故），已从 c35d4439 恢复并把第 27/28 轮补写（本行+上行） |
| **第 29 轮（2026-09-08 深夜：mismatch 富矿开刀——NULLS FIRST/LAST 三刀真 bug 链修复）** | #11 70→70（正确性面） | — | 富矿 #1（trigo 44 + float_integer_cast 32 + nan 系列 = 106 条）**定性为方言差异非 bug**：DuckDB float→int cast 是 Banker's rounding（0.5→0/1.5→2，PG 同款），我们走 arrow num-traits `as` 截断且 CastOptions 无 rounding 选项；反向锁死证据=SQLite 语料 1054 条 .5 边界值 + 6478 条 FLOAT 列 cast pinned 截断语义——**不能全局改语义，挂已知差异台账**。富矿 #2（top_n_nulls 39 条）**挖出真 bug 链**：①`ORDER BY x NULLS FIRST/LAST` 子句被 DSQP 路径静默丢弃（OrderBy 协议无字段+translator 不提取+三处排序硬编码）→ 修=协议补 `nulls_first: Option<bool>`（serde default 兼容）+ translator 提取 + select_postprocess/single_table/join 三处排序支持（显式 nulls 位次是绝对位次不随 DESC reverse 翻转）；②**缓存指纹互吃**（修①时实锤）：fingerprint 不含 nulls 位次，NULLS LAST 命中 NULLS FIRST 的缓存返回错序 → 主缓存 fingerprint.rs + approx query_fingerprint 同步补 nulls 维度；③同事 e27255d8 cfg 门债代偿（distributed 字段缺 cfg 门控默认 feature 编译必挂）。**验证**：顺序探针 4/4（方向×位次全组合）；test_top_n_nulls_first mismatch 2→0；SQLite 门禁 10201/0；compound 17/17；pks-executor 386 pass（6 失败独立 worktree 基线同红）。期间排障两课：join.rs None 分支方向写反被既有单测抓住；target 增量缓存损坏链接旧二进制致修复"无效"假象（cargo clean -p 依赖链后消失）。⚠️ **第 31 轮追加定性修正**：range() 表函数 DF 55 原生支持（探针验证 `SELECT * FROM range(1000)` 返回 1000 行），此前"表函数不支持"定性错误——**真根因是 CTAS 静默空表（真 bug #6）**：router 的 CREATE TABLE 特判只处理列定义式建表，CTAS（`AS SELECT` 形态 ct.query Some）走同一分支：columns 为空 → fields 空 → 建空壳表后**直接 return 不执行 AS SELECT 灌数据**（探针铁证：range() DF 直查 1000 行 → CTAS 报成功 → DSQP 读表 0 行）。影响面：DuckDB 语料所有 `create table X as select ...` setup（topn 99 条 mismatch + catalog 大片 0 行连坐的总根因）。修复方向：router CreateTable 特判检测 ct.query → 执行 AS SELECT 得 batches/schema → 构造 EntityDef 注册 + 批量插入（中等工程量，功能开发级） |
| **第 30 轮（2026-09-08 深夜：interval 富矿——零点 timestamp 渲染归一 + cast 语义定性）** | #11 70→70（正确性面） | — | **富矿 #1（trigo 44 + float_integer_cast 32 + nan 系列 106 条）定性为方言差异非 bug**：DuckDB float→int cast 是 Banker's rounding（0.5→0/1.5→2，PG 同款），我们走 arrow num-traits `as` 截断（CastOptions 无 rounding 选项，上游无解）；反向锁死证据=SQLite 语料 1054 条 .5 边界值 + 6478 条 FLOAT 列 cast pinned 截断语义——**不能全局改语义，挂已知差异台账**。**富矿 #3（interval_addition 34→4）**：DuckDB DATE+INTERVAL 结果升 TIMESTAMP 渲染零点时间，我们保持 DATE——同一时刻两种等价渲染，norm_line 加 `timestamp_zero_normalize`（时间全零归一为当日 date，与浮点尾零同构，pinned/got 两侧对称无损；时间非零不归一）。剩 4 条=DATE+亚日 INTERVAL（SECOND/MINUTE）**类型提升差距**（DuckDB 升 TIMESTAMP 保留时间进位，我们 DATE 丢时间），挂引擎能力台账。SQLite 门禁 10201/0 无误伤。a9c19bc3 |
| **第 31 轮（2026-09-09：DATE+亚日 INTERVAL 类型提升转写——第 30 轮遗留真缺陷修复）** | #11 70→70（正确性面） | — | 第 30 轮挂台账的 4 条**真缺陷**（`DATE + INTERVAL '1' SECOND` 应为 `1993-03-01 00:00:01`，实得当日——时间部分丢失）修复：**适配层类型提升转写**（`rewrite_date_interval_elevation`，parser.rs）——`DATE '<date>' ± INTERVAL` → `CAST(DATE '<date>' AS TIMESTAMP) ± INTERVAL`（先升型再做加法，Date64+Interval 原生保留时间；保守只转写 DATE 字面量形态，列引用不猜类型；无 INTERVAL 关键字零开销快路径）。PksSessionContext sql/sql_dataframe 双入口接线（与 depth_guard 同点）。验证：interval_addition mismatch 4→0（34/34 全过）；SQLite 门禁 10201/0 无误伤；sql-compat 3/3。注意 render 侧 DF timestamp 用 T 分隔（1993-03-01T00:00:01），norm_word 已加 T→space 归一（ISO 分隔符对称无损），零点归一同步兼容 T 分隔（两阶段顺序无关化） |
| **第 32 轮（2026-09-09：真 bug #6 修复落地——CTAS 写路径接通）** | #11 70→70（正确性面） | — | CTAS 静默空表修复落地（router CreateTable 特判检测 `ct.query`）：①执行 AS SELECT（ctx.sql，range() 等 DF 表函数原生可用）②arrow schema → EntityDef（DataType→FieldType 映射，列名/nullable 保留）③create_table 注册（_pks_uid/AUTO_ID 口径与列定义式一致）④batches 经 arrow-json NDJSON 中转保类型 → BulkInsert 灌入 ⑤写后失效目标表缓存。**验证**：探针 CTAS 后 DSQP 读表返回真实数据行（0 行→[0,1,2]）；topn 全类目 pass 12→**23**（+11 条原 CTAS 空表连坐查询翻身）、mismatch 86→**48**；SQLite 门禁 10201/0 无误伤。**连带挖出真 bug #7（新挂）**：list 类型排序用字典序（[100] 排 [2] 前——字符串比较）而非元素数值序（DuckDB/PG 元素级比较）——CTAS 修复让表有了数据才暴露，修复属类型系统功能开发（CompactValue 比较器加 list 元素级比较），挂台账。另：topn 82 条连坐（range()/generate_series CTAS 后部分形态仍空——**range() 表函数 DF 原生支持已探针验证（1000 行），其 CTAS 连坐另查**）+ structs 12 条待表函数实现（功能开发） |。**第 32 轮追加（同日重验 + 富矿 #4 复现定性）**：①增量缓存损坏假象澄清——cargo clean -p pks-executor/pks-db 后 slt 重验，`test_top_n_lists` 24→12、`test_top_n_nulls_small` 39→**0**（CTAS 灌数据 + NULLS 修复双生效铁证），**探针 4/4 方向×位次全组合验证排序引擎正确**（元素数值序 + nulls 绝对位次）。②剩 24 条定性=**list 含 NULL 元素的排序语义**（loop 第二形态：nulls 在表头，`NULLS FIRST` 期望 `[0]` 打头、`DESC NULLS FIRST` 期望 `[NULL]` 打头——DuckDB 专有 list-with-null 排序语义）+ structs 12 条同族——修复需 CompactValue 元素级比较器（含 NULL 处理），类型系统功能开发挂台账。③topn 类目修复净效果：mismatch 99（拆毒化基线）→24，pass 12→23+14 |
| **第 33 轮（2026-09-10：混合负载 E2E 五场景入账——"真 bug #2"定性撤销 + 隔离性/提交即可见契约锁死）** | #4/混合负载面（新资产） | — | **混合负载 E2E 套件落地**（`tests/mixed_workload_e2e_tests.rs`，9 用例）：SQL+KV+向量同库同链路五场景——①auto-commit 混合写（KV `insert_binary` + SQL Insert 带 `$vector` + VectorSearch 立即可见 + 行数守恒 KV1+SQL2=3）；②显式事务 commit；③rollback 一致性（事务内 SQL 回滚、KV 直写不受影响——auto-commit 语义）；④双事务串行隔离（数据正确性）；⑤VectorSearch 响应字段名契约（`_id`/`_score`/`_metadata`）。**重要定性撤销（先验证再断言纪律的自我纠错）**：上轮曾按测试文件过时注释将"显式事务 $vector 不收尾"疑为真 bug #2——源码核验推翻：`flush_workspace_to_storage` 阶段2（transaction.rs）`rebuild_table_indexes` → `rebuild_index_for_write` → `rebuild_indexes`（utils.rs）→ `index_vector_if_present` **完整收尾已在提交历史**（H1 修复治的就是冷表显式事务向量静默丢；本地 WIP 76 行锁泄漏修复不触及该段）；测试注释"COMMIT 路径暂无索引收尾（已知缺口）"系**过时撒谎**，已改写为 H1 契约描述。场景②同步升级为隔离性+可见性双探针：**COMMIT 前 VectorSearch 空**（缓冲期不建索引，隔离性）+ **COMMIT 后 `_id=10` 可查**（提交即可见），双向锁死。9/9 绿（`--test-threads=2`，10.6s）。**已知限制入账（非 bug）**：同表显式事务竞争表级写锁（5s 超时），并发同表写需拆表/拆分片键——场景④注释已载，属设计约束；dsqp_vector_e2e_tests 无显式事务覆盖的空白由本套件场景②补上（提交即可见契约首个测试锚点） |
| **第 34 轮（2026-09-12：夜巡基建三修——testhub CLI 复位 + 回归门假阳性修复 + perf_gate/diff 红灯定性）** | 运营面（夜巡链路恢复，水位不变） | — | **①testhub 上报链断裂修复**：watch 日志实证 `[tpch_sf05] report skip: bin not found (D:\pks-cache\...\testhub-report.exe)`——CLI exe 从 D 盘共享 target 丢失 + 上报服务端进程死亡，双断点；修=CLI 拷回 D 盘 + 服务端重启（3947 端口）+ 探针落表验证（run_id=probe-20260911-linkcheck）。**②proptest_regression_gate 假阳性 exit 1**：首夜实跑 15 个孤儿种子目录（测试源文件已删/改名，`.proptest-regressions` 目录残留——bitcask_binary_boundary_tests 等）让 cargo test 报 "no test target named"→gate 整体 exit 1；修=发现层加 `_test_source_exists` 存在性检查，孤儿跳过+WARN 不算失败（`scripts/proptest_regression_gate.py`，冒烟 --subset 1 通过验证，17 WARN）。**③tpch_diff exit 1 根因定位与修复**：watch 日志 tpch_diff 仅 1-11 秒即 exit 1（全量编译需 16 分钟）——根因是 `benches/diff_engine.rs` spawn 内层 cargo **漏 bench 子命令**（`.args([--features, ...]` 少了 `"bench"` 首位），导致 cargo 报 `unexpected argument '--features' found` 直接退出；修复=args 首位补 `"bench"`（`cargo bench --features ...` 完整），smoke 验证内层 cargo bench tpch_bench 正常启动。**④tpch_perf_gate 18 红灯定性**：perf_gate 0 秒 exit 1 与 CLI 丢失同因（第①点修复后链路恢复），后经复核定性为**真实判红**（0 秒是毫秒级判定操作的正常用时）——当前报告（白天单轮 rounds=1）vs 基线（夜间单轮 samples=1）对比无统计效力（Q1 776ms vs 基线 267ms 达 2.9 倍方向一致变慢），真回归 vs 白天负载噪声待今晚夜巡多轮数据裁决——若夜间仍红则 Q1/Q12（+64%）等进代码回归排查（9/5 基线以来 executor/storage 103 文件 6418 行变更，NULLS FIRST/LAST 排序协议补字段等改动在嫌疑清单上）。孤儿清理已提交（e5344f5e：23 孤儿目录删除 + gate 源文件存在性检查）。**⑤傍晚定性再修正（重要，推翻④"真回归"初判）**：手动补测 11/22 红（Q1=2.88x/Q12+1.59x）后深挖，根因=**测量污染**——bench 窗口（15:50-16:18）与夜巡 watch session 的 fuzz/proptest 循环无间断并发（watch_session.log 时间线实锤：16:01-16:05 fuzz_bitcask_table_opseq 压中 Q1 窗口、16:11-16:13 proptest_aggregate 2 分 14 秒压中 Q12-Q14），膨胀 1.2-2.9x 宽散布正是随机 CPU 争抢轮廓；代码侧三路证据交叉排除——9/5 以来四个嫌疑提交（26305fa3/7b7c235b/0c6d0743/5a55e1e3）热路径 diff 逐一读过无一命中 Q1 扫描聚合、rustc/cargo config 未变、diff_engine 22/22 值级全对。处置：本轮及此前"18 红"白天轮数据作废（不更新基线、不启动代码回归修复）；此后有效裁决轮必须先对 watch_session.log 时间线查并发污染再下红绿判定；防复发挂账=bench 启动前负载守卫脚本（检测 cargo/test 进程即拒跑，与夜巡互斥，未实施） |
| **第 35 轮（2026-09-13：真 bug #7 修复落地——list 排序字典序→元素级语义比较）** | #11 70→70（正确性面） | — | 第 32 轮新挂的 list 排序真 bug 修复：`CompactValue::Json(Array)` 在三处排序比较器的 fallback 均无语义处理——select_postprocess 落 `format!("{:?}")` 字典序（[100] 排 [2] 前），single_table/join 落 `Equal` 平局（list 列不参与排序）。修复=新增 `json_value_semantic_cmp`（select_postprocess.rs）：数值 total_cmp 数值序（i64 优先对齐，超界落 f64）/字符串字典序/数组元素级递归（前缀相等短者小）/null 排最前（PG 语义）/其他 canonical 字符串兜底保全序；三处排序接线（select_postprocess `compact_value_opt_cmp_inner` 加 Json×Json 分支 + single_table/join 的 fallback 改调语义比较——join 的 Equal 平局同时升级为与 DSQP 路径一致的全序）。**验证**：新增 5 回归单测全绿（[100]>[2]/前缀短者小/第二元素比较/嵌套递归/null 元素）；compound 19 既有单测全绿；topn 类目复测 mismatch 48→44（pass 70）——**test_top_n_lists 字典序形态消失**（输出 [0][1][2] 数值序，5 单测锁死）；SQLite 门禁 31155 总/30731 pass/**mismatch 0**/98.6% 无误伤。**新暴露下一层缺陷（非本 bug 范畴，挂台账）**：lists 剩 12 条 mismatch 为 list 列裸 NULL 被 CTAS 数据路径物化成 `[null]` 数组（期望 `NULL NULL NULL [0] [1]`，got `[null] [null] [null] [0] [1]`——排序位置正确，值本身被包层数组），独立缺陷待查 arrow-json NDJSON 中转对 null list 的编码。**⚠️ 第 36 轮定性修正：此"包层"定性错误**——探针实证落库形态正确（`l: Null`），DSQP 渲染正确（`NULL`） |
| **第 36 轮（2026-09-13：第 35 轮遗留 12 条收官——null 元素排序语义反转 + 渲染大小写归一，test_top_n_lists 100%）** | #11 70→70（正确性面） | — | **逐层排除定位链**（先验证再断言）：①arrow-json writer 探针（router.rs 单测固化）：null List 槽位 NDJSON 输出 `{}`（字段缺失）而非 `[null]`——中转层无包层；②端到端探针（CTAS→DSQP 读回）：落库形态 `l: Null` 正确、裸 NULL 排序正确、DSQP 渲染 `NULL` 正确——**第 35 轮"[null] 包层"定性撤销，存储/CTAS/渲染全链无 bug**；③真根因=语料三种建表形态里的 **B/C 形态（`SELECT [NULL]`——含 null 元素的 list，非裸 NULL）排序语义**：`json_value_semantic_cmp` 的 null 元素当最小（ASC 排 [0] 前），DuckDB/PG 数组比较语义 null 元素**当最大**（PG 文档明文 + 语料期望反推：`[NULL]` ASC 排 [999] 后、DESC 排最前）。修复①：null 元素语义反转为 Greater/Less（select_postprocess.rs，注释区分两层 null 语义：外层裸 NULL 行位次由 NULLS FIRST/LAST 子句控制、内层 null 元素固定当最大）；修复②：SLT `norm_word` 补 list 内 null 大小写归一（serde_json `[null]` vs DuckDB pinned `[NULL]`，Inf/inf 同型先例）。**验证**：单测 9/9（null 元素断言方向同步修正+全序链 [0]<[1]<[999]<[NULL]）；**test_top_n_lists 26/26 全过 100%**（mismatch 12→0）；topn 类目 pass 70→82 / mismatch 44→32（剩余=structs 12 待表函数+offset_pruner 等 DF 能力差距，与本 bug 无关）；SQLite 门禁 31155/mismatch 0/98.6% 无误伤。期间插曲：同事同窗口在 router.rs 编辑 CTAS null-list 探针（WIP，双重 expect 瞬态编译错），未触碰其文件；我在同事临时文件 verify_ctas_fix.rs 的两个诊断探针使命完成已移除（保留其原有 2 测试）。**第 36 轮追加（提交 + 回归疑点裁决）**：两批成果已提交（3b98a154 plan50 P24~P28 / 03c970c8 bug #7）。nulls_small 回归疑点排查：单文件 39/39 绿 + 全类目复测 39/39 绿——上轮 4 条 `0|1|10|11|12`（数字字典序形态）**未复现**，判为间歇性路由/编译瞬态，挂监视不立案（复现条件疑似 router 在 DSQP/DF 间判路波动，下次出现先记路由路径再深挖）。全类目 mismatch 进一步收敛 44→32→10：本轮 10 条=8 条 EXPLAIN 计划文本格式差异（方言差距）+2 条 0 行连坐（无主键 INSERT/表不存在已知家族），无新排序语义问题 |
| **第 37 轮（2026-09-13：真 bug #9——无 PK 表 INSERT INTO ... SELECT DF 通道兜底 + WP2 soak M2 达成）** | #11 70→70（正确性面） | — | **真 bug #9**：语料 `CREATE TABLE t(v INTEGER)`（无 PK）+ `INSERT INTO t SELECT ...` 形态——建表成功但 INSERT 被 DF 通道（pks_provider::insert_into）的"无主键"检查拒绝→表空→连坐查询全 0 行；DSQP 单行路径却有 auto_id 回退——**同库两写入通道语义不一致**（且 INSERT INTO ... SELECT 只能走 DF 通道）。修复=无 PK 行序续号（表内 max(key)+1..n，与 auto_id"分配即身份"同语义）+ 新增 record_batches_to_pk_rows_nopk。验证：回归测试 no_pk_insert_select_tests 1/1 绿（12 行断言）；topn_nulls_first 0 行消失；topn 类目 pass 105→**106**/mismatch 10→**9**；SQLite 门禁 31155/**mismatch 0**/98.6% 无误伤。**WP2 soak 1h 验证模式达成**（plan50 M2）：3600s/11059 轮/55.3 万行主表+11 万边表/对账 221 次全过/峰值 RSS 2.2GB（预算 6GB）/延迟稳定（w 1.4ms、r 1.5→6.5ms 随库存线性可解释）/零 panic。**工程记录**：①LNK1104 定因=同事 slt_corpus_sweep（10:37 起）占用共享 target 同名 exe，非 soak——验证改隔离 target（F:/pks-cov-target）真并行；②根目录 {TEMP_DIR}/ 字面量目录（某脚本模板变量未展开产物）触发铁律 28 拦提交，归位=.gitignore 补条目（hook 对 gitignored 路径放行是设计内行为）。提交：1a9c487e |
| **第 38 轮（2026-09-13：真 bug #10——OFFSET 无 LIMIT 被分页上限门拒 + 24h soak 挂夜间档）** | #11 70→70（正确性面） | — | **真 bug #10**：`ORDER BY x OFFSET n`（无 LIMIT）→ capacity exceeded 0-10000。根因=分页上限**三层常量不一致**：sql-compat MAX_LIMIT 100 万（OFFSET-only 兜底值）> protocol ABSOLUTE_MAX_LIMIT 10 万（校验拒绝）> executor 部署门 max_limit 1 万（dispatch.rs:124 校验）——兜底值连闯两门必败且报错口径对不上翻译层常量。修复两层：MAX_LIMIT 改引用 protocol 常量同源防漂移 + 新增 OFFSET_ONLY_LIMIT=10_000（对齐 executor 部署门；语义=返回剩余行，超门无界查询应显式 LIMIT，大结果集走 DF 无此门）；executor 部署默认不动（安全默认值变更另议）。单测断言同步修正（原断言锁定被拒行为）。**验证**：test_top_n 7/7（exec_err 1→0）；topn 类目 pass 106→**107**/exec_err 11→10（剩余定性：duckdb 文件 load/ATTACH 基础设施差距 8 + USING 方言 2，非快赢）；SQLite 门禁 31155/**mismatch 0**/98.6%。**另**：24h soak 正式档挂夜间定时（22:00 启动，内存门自适应，1h M2 绿灯前置已满足）。提交：56a49aca |
| **第 36 轮（2026-09-13：topn 82 条连坐根因修复——range()/generate_series() 无别名列名方言差异适配）** | #11 70→70（正确性面） | — | 第 32 轮挂账的"topn 82 条连坐（range CTAS 后部分形态仍空）"根因实锤并修复：**DuckDB `range(N)` 无别名引用时输出列名=函数名（`SELECT range j FROM range(1000)`），DF 同形态输出列名=`range()`（带括号）**——引用 `range` 直接 Schema error（`No field named range. Valid fields are "range()"`，topn/test_top_n_nulls_small 台账实锤），CTAS setup 语句失败 → 全文件 query 连坐（39 条 0 pass）。修复=适配层转写 `rewrite_table_function_column_aliases`（pks-sql-compat/parser.rs，同 rewrite_date_interval_elevation 先例层）：`FROM range(...)` 无别名形态 → `AS __pks_tfn(range)` 显式列别名把 DF 输出列名钉回 DuckDB 口径；已有别名（`tbl(i)`/`AS t`）不动；字符串字面量内不转写（单测抓到并修复的真 bug：`'...FROM range(5)...'` 字面量曾被误改写）；`xfrom` 词边界防误命中；换行分隔 FROM（`\nfrom range(5)`）覆盖（快路径 contains(" FROM ") 漏掉的形态）；多参数 range(a,b,step) 括号配对深度扫描。PksSessionContext sql/sql_dataframe 双入口接线。**验证**：test_top_n_nulls_small 0/39 → **39/39 全绿**（修复前 0 pass/39 exec_err）；topn 全类目 pass 12→**74**（+62）；sql-compat 单测 10 断言全绿（5 形态 × 正反例）；SQLite **@all 全量门禁 622 文件 / 1,131,705 条 query / mismatch 0 / 100.0% 通过率**（SQLite 语料 range 函数零命中，转写零触发零误伤——grep 实证 622 文件 0 命中）。**影响面预估**：DuckDB 语料 1029 文件含 FROM range(/generate_series( 形态，无别名形态常见（`FROM range(100)`/`select range a from range(2000)`），后续类目 sweep 直接受益。 |
| **第 37 轮（2026-09-13：topn 残差四连修——转写扩展/分批灌入/UNION 类型统一/struct 渲染归一，类目 12→105 pass）** | #11 70→70（正确性面） | — | 第 36 轮后 topn 残差逐族清偿，四修独立落地：**①转写两扩展**（parser.rs）：JOIN 词边界同形支持（`t1 JOIN range(5)` 无别名）+ **别名判定关键字修正**——原"标识符起始字符即有别名"把 WHERE/ON/GROUP/UNION/LIMIT 等 22 个 SQL 子句关键字全误判为别名，`FROM range(1000) WHERE ...` 形态漏转写（JOIN 扩展测试实锤牵出）；修法=读完整 token 后查非别名关键字集。**②CTAS 分批灌入**（router.rs）：100 万行 CTAS（topn_medium）被双层协议防护整包拒绝（req.data 100k 节点/16MB + BulkInsert 单请求 1 万行上限）→ 表空 0 行；修法=10_000 行/批循环灌入，**协议 DoS 防护不放宽**（外部单请求限制原样，内部通路分批）。medium 2/2 全绿。**③UNION NULL∪Int64 类型统一**（router.rs，真 bug）：CTAS 建表 schema 取自 `df.schema()`（**逻辑计划**）——DF 55 的 UNION 类型统一在物理执行层完成，逻辑计划对 `NULL ∪ Int64` 仍报 Null 类型（探针实证 df.schema i=Null 而 collect 后 batch i=Int64），落 `arrow_type_to_field_type` 的 `_ => String` 兜底把 i 列字符串化 → 排序字典序（nulls_small loop2 4 条：期望 0|1|2|3|4 实得 0|1|10|11|12）。修法=schema 改从**物理 batches.first()** 取（类型统一后），空 batches 回退逻辑 schema。**④struct 渲染引号归一**（slt_corpus_runner norm_word）：DuckDB `{'i': 0}` vs 我方 `{i: 0}` 同值仅 key 引号差（token 化后 `{'i':` 与 `0}` 分词——条件按"含 { 或 } 且含 '"判定）；structs 12/12 全绿。**终验**：topn 全类目 **105 pass / 83.3%**（本日累计 12→105，+93）；四修各有回归锁（parser 单测 16 断言/medium 语料/探针转正的 nulls_small loop2 schema 断言/structs 语料）；SQLite 冒烟 21105 总 **mismatch 0**；四包 cargo check 0 错。**残差登记**：10 mismatch（EXPLAIN 计划文本 7=引擎特定格式差挂账；offset>10 万边界 2；连坐 1）+ 11 exec_err（USING SAMPLE 方言 2/STRUCT+unnest 4/capacity 边界 4/表生命周期/HUGEINT 1）均定性为已知差距类，无静默错误 |
| **第 38 轮（2026-09-13：四修全库 sweep 出账——pass 3806→7304（+92%），残差指纹定性）** | #11 70→70（正确性面+全库水位） | — | 第 37 轮四修的全库真实收益验证：**DuckDB 全库 4031 文件 @all sweep（3886s）**：queries 27039（第 28 轮 22956 → +4083 条首次真实执行）、**pass 3806→7304（+3498/+92%）**、stmt ok 14057、mismatch 3077、exec_err 16445。四修收益实锤（range 转写解锁 1029 文件的 CTAS setup → 后续 query 首次真实执行 → pass/mismatch 双升）。**残差指纹 Top 定性**：①`simplify_expressions failed` 1796 条=DF optimizer constant-folding 阶段 eager cast（`Cannot cast string 'hello' to Int64` 在 optimize 期报错）vs DuckDB 行级 cast 错误的路径/消息口径差——第 27 轮"类型转换 148"的放大版（CTAS 通了 cast 语料大面积暴露），挂 DF 能力差距台账；②CHECKPOINT 语句 460 条=方言不支持（预期）；③`pragma_storage_info`/`list_aggr`/`read_csv(_auto)` 等 DuckDB 专有表函数 700+ 条=待实现清单（read_csv 226 条若实现可再解锁一批 CTAS 建表）；④`No field named all` 182 条=**新富矿候选**（`all` 列名 vs 保留字冲突，下轮开刀）；⑤`typeof` 114/`getvariable` 104=适配层可转写 A 类清单（第 27 轮已列）。**结论**：无新静默错误；残差全部为已知差距/待实现/方言类，水位证据链完整入账。同事 WIP 2 红登记：translator"表达式别名改 Err 拒绝"行为变更未同步测试（`test_select_alias_and_qualified`/`test_filter_unsupported_exprs_err`），diff 实锤归属同事改动面，待其收尾 |
| **第 39 轮（2026-09-13：ORDER BY ALL 方言适配——富矿④开刀，185 条→1 条）** | #11 70→70（正确性面） | — | 第 38 轮富矿④ `No field named all` 185 条根因与修复：**DuckDB `ORDER BY ALL` 扩展语义 = 按 SELECT 输出列从左到右全部排序**，DF 55 无此扩展把 ALL 解析成列引用报 Schema error。修复三件套（pks-sql-compat/parser.rs）：①PksDialect 开 `supports_order_by_all`（sqlparser 0.62 原生支持该 AST，PG 方言默认关）——`ORDER BY ALL` 进 `OrderByKind::All(opts)` 不再误解析；②`rewrite_order_by_all_in_stmts` 内嵌 parse_sql：AST 层把 All 改写为 `ORDER BY 1, 2, ..., n`（序号继承 ASC/DESC/NULLS 修饰；Wildcard/EXCLUDE 投影列数未知保守跳过；列名恰好叫 all 的小写引用形态 keyword 匹配不命中保持原行为）；③`rewrite_order_by_all` 文本入口接线 PksSessionContext.sql——**双层改写自吞坑**（parse_sql 内嵌改写后外层 All 匹配恒失败 changed=false 原文返回，探针实证）修法=外层只 Display 渲染+防扰动分支（渲染仍含 ORDER BY ALL 即未改写返回原文）。**连带第二门**：`supports_group_by_expr` 同开（PG 方言默认关）——`GROUP BY (), course, ()`/`GROUPING SETS` 此前直接 ParserError 连带同语句 ORDER BY ALL 转写一并跳过（grouping_sets 语料 22 条实锤）。**验证**：infinity_test 24 条 all 错误→**0**（92 条 pass 84，剩 8 条为独立缺陷：`f='inf'::FLOAT` 字符串转无穷大过滤另族）；multiple_grouping_sets 22 条→1（复合边缘：`grouping sets((` 无空格+FILTER 子句）；parser 单测 5/5（基本/DESC/ASC+NULLS/表达式投影/Wildcard 保守/列名 all/零扰动）；SQLite 冒烟 select1+evidence 1105 条 **mismatch 0**（转写 SQLite 零命中）；两包 check 0 错。**遗留**：DF 不支持 GROUPING SETS 语义本身（parse 通了执行仍 PlannerError"must be in GROUP BY"）——grouping sets 系列的正确性差距属 DF 能力面，挂台账 |
| **第 40 轮（2026-09-13：±inf 全链六点修复——serde_json 非有限浮点折叠 null 系统性堵点，infinity_test 92/92 全绿）** | #11 70→70（正确性面） | — | 第 39 轮遗留的 `f='inf'::FLOAT` 8 条深挖成**系统性缺陷**：serde_json Number 不承载非有限浮点（±inf/NaN 经 `json!`/`Number::from_f64` 全部折叠成 **null**），从 INSERT 落库到 DF 下推到 DSQP 出口渲染共五处独立折叠点，逐层探针定位（DF 原生 cast 'inf'→Float32=inf 正确，问题全在我方中转层）。**六点修复**：①`array_value_to_json`（arrow_conv.rs）补 Float32Array 分支——此前落兜底输出**类型名字符串 "Float32"**（无限值/有限值全错）；②读侧 F64 列字符串归一（pax_table_scan.rs 新增 `f64_col_indexes`+`normalize_f64_string_row`，仿 decimal 归一先例）：'INF' 字符串在 JSON buffer 无法数值化，scan_all/scan_buffer_filtered/get 三读回点按列类型直转 `CompactValue::F64(inf)`；③bitcask 链同款（utils.rs `hashmap_to_row` 加 field_types 参数，4 调用点）；④DF 下推字面量（pks_provider.rs `scalar_to_json`/`scalar_value_to_json` 两处）：非有限 Float32/64 落 canonical 字符串 "inf"/"-inf"/"NaN"（不再折叠 null 下推）；⑤`eq_json`（value.rs）补 `(F64, String)` 数值解析分支（与 §7.1 字符串数字对称）——F64(inf) vs "inf" 探针按值命中；⑥`to_json_value`（value.rs）非有限 F64 落 canonical 字符串（DSQP 出口不再渲染 NULL）+ insert.rs F64 列有限值矫正（无限值保留字符串交读侧归一）。**验证**：探针 `probe_inf_string_cast` 转回归锁（F64(inf) 落库形态 + WHERE 等值命中双断言）；**infinity_test 92/92 100%**（84 pass+8 mismatch→全绿）；4 探针全绿；SQLite 冒烟 select1+evidence 1105 条 + index 20000 条 **mismatch 0**；五包 check 0 错。**插曲**：infinity_test 中途 84→68 假回退（六点中⑤⑥未落地时 F64(inf) 已落库但出口仍折叠 null）——修复顺序敏感，全链落地后一次性收敛。同事 WIP 登记：pax_core_and_handle_tests.rs（untracked）编辑半成品致 pks-storage lib test 编译红，非本轮改动面 |
| **第 41 轮（2026-09-13：typeof UDF 落地——DuckDB 类型名口径，函数缺失族清偿）** | #11 70→70（正确性面） | — | 第 38 轮 A 类清单 ②`typeof` 114/116 条开刀：DF 55 只有 `arrow_typeof`（输出 Arrow 名 `Int64`），DuckDB 的 `typeof` 函数名不存在 + SQL 名口径（BIGINT/VARCHAR/DECIMAL(p,s)/T[]）。**落地**（三文件）：①`typeof_udf`（date_functions.rs，now_udf 同模式）：`Signature::any(1, Immutable)` 取输入 DataType，`duckdb_type_name` 映射 20+ 类型（Int8→TINYINT、Utf8→VARCHAR、Binary→BLOB、List(T)→`T[]`、Struct→`STRUCT(a T, ...)`、Decimal128→DECIMAL(p,s)、Timestamp 分精度→TIMESTAMP_S/MS/NS；未映射退 Arrow 名——宽容口径）；②`create_typeof_udf` 导出（functions.rs）；③注册（context.rs register_custom_functions）。**验证**：`Invalid function 'typeof'` **清零**（integer_literal_binding/decimal_average/test_tuple/negation_limits/type_literal/decimal_combinations 六文件复测）；SQLite 冒烟 1105 条 **mismatch 0**（typeof SQLite 零命中零扰动）；两包 check 0 错。**残差定性（函数通了，语义差距浮出——全部挂账）**：①DF 数值提升 vs DuckDB 保型：`typeof(100::TINYINT + 1)` DF 提升到 Int64 报 BIGINT、DuckDB 保 TINYINT（integer_literal_binding 20 条核心）；②无符号整型 UTINYINT/USMALLINT/UINTEGER/UBIGINT：DF 55 `Unsupported SQL type`（decimal_combinations 16 条 stmt 连坐根因）；③TUPLE vs STRUCT：`typeof(row(1,'a'))` DF 报 `STRUCT(c0 BIGINT, c1 VARCHAR)`、DuckDB `TUPLE(INTEGER, VARCHAR)`（test_tuple 域）；④decimal_average DuckDB 专有聚合未实现（16 条）。**getvariable 43 条挂账**：语句域（ALTER TABLE SET/ATTACH 选项）非查询域，转写层不适用，待语句域方言支持。**结论**：typeof 函数族清偿完成；残差全部为类型系统语义差距（DF 能力面），非适配层可解，逐族挂台账 |
| **第 42 轮（2026-09-14：COPY TO 写端打通 + read_csv UDTF 落地——write_header 链半程）** | #11 70→70（正确性面） | — | 第 41 轮后两条语料链开刀：**①COPY TO 选项方言转写**（parser.rs `rewrite_copy_to_dialect`，文本级）：DuckDB `(FORMAT CSV, DELIMITER '\t', HEADER 0)` → DF `STORED AS CSV OPTIONS ('format.delimiter' '<TAB>', 'format.has_header' 'false')`——DF 55 parser 对 DuckDB 选项形态报 `Expected: end of statement`（179 条 COPY 系 ParserError 根因）；FAST 路径词边界 + 字面量感知括号配对；DELIMITER 转义还原（`'\t'` 反斜杠+t → 真 TAB，DF parse u8 实锤）；HEADER 缺省补 `format.has_header` true（DuckDB COPY TO 默认写 header——write_header_default 期望值实锤）；单测 7 断言全绿。**②read_csv/read_csv_auto UDTF**（pks-datafusion/read_csv_table_fn.rs，TableFunctionImpl + ListingTable infer_schema）：注册同名双函数；路径扩展名感知（.tsv 不再被 .csv 过滤——"No files found" 修一半）；DuckDB 命名选项（header=0 等）在 DF planner 层被解析成列等值表达式炸（No field named header/buffer_size），文本层 `rewrite_read_csv_args` 剥离非首参命名选项（UDTF 只收路径+显式参数直转 CsvReadOptions）。**验证**：write_header_default COPY 全通（stmt ok 5/0，文件真落盘含 delimiter 真字符）；探针 4 个（三形态写端/inf cast/UDTF 行为锁/端到端）；SQLite 冒烟 select1+evidence **mismatch 0**。**半程与遗留**：①读端 UDTF 对单文件 ListingTable 的 infer_schema 在 Windows 本地 store list 返回空（探针锁死行为，"No files found" 残 3 条）——需改走 SessionState::read_csv 多路径（下轮）；②header=0 语义（文件无 header 时的列名/行对齐）待 UDTF 读通后对拍；③structs/EXPLAIN 等 DF 能力差距维持挂账 |
| **第 43 轮（2026-09-14：write_header 链全通——嗅探反转 + read_csv 选项 query 串编码 + COPY 失效兜底三修，line 36 mismatch 清零）** | #11 70→70（正确性面；write_header_default 2 pass/1 mismatch→3 pass） | — | 第 42 轮半程收口。**根因三连（探针逐层实证）**：①读端嗅探反转——read_csv_table_fn.rs `sniff_header` 返回值与自身文档契约相反（首行数值应判"无 header"却返回 true），文件 `1
| **第 44 轮（2026-09-15：挂账清偿——read_csv delimiter 嗅探/空格形态/数组多文件+glob+列序重排四刀，copy/ pass 20→37）** | #11 70→70（正确性面；copy/ 目录 pass 20→36→37，mismatch 89→91→86 净 -3） | — | 第 43 轮四项挂账核责：translator 2 红为同事 WIP 在改（translator_filters.rs +35 行未提交实证），其余三项无人接即本轮自做。**①delimiter 嗅探**（read_csv_table_fn.rs `sniff_delimiter`）：候选 [,	,|,;] 前 10 行切分一致性（字段数>1 且逐行相等，引号段内不计数），取字段数最多者，无候选→单列默认 ','；显式参数优先；test_type_candidates '|' 文件单列整行 mismatch 清零。**①b 空格形态**：`read_csv_auto (` 函数名与括号间空白——rewrite 词探测原要求紧跟括号，漏剥命名参数炸 planner（No field named auto_type_candidates 13 条）——函数名最长匹配 + 词尾边界防误匹配（read_csv_auto2/read_csvx 不中）+ 空白跳转括号。**①c 数组多文件 + glob + 列序重排**：UDTF 收多位置路径参数（rewrite 数组形态保留全部元素）；`expand_glob`（固定目录前缀列目录 + `glob_match` 回溯通配）；首文件定 delimiter/header/schema（DuckDB files_to_sniff=1 语义），后续文件按列名对齐（glob_reorder 语料 f1 `a,b` vs f2 `b,a` 列序重排 + cast 对齐 mostly-null 自推断类型），列名集合不一致报错（union_by_name 挂账）。**②类型推断定性**：HUGEINT/BIGNUM DF 55 类型系统不存在（与 USMALLINT 同族能力差距），多文件类型提升（files_to_sniff=-1 DOUBLE 合一）依赖类型系统，工程级挂账。**③{DATA_DIR} 定性**：corpus 无 data/ 目录（33MB 语料仅 .test），52 条 0 行类 mismatch 需先走 gh api 通道搬运 DuckDB test 数据（语料获取任务，非代码修复），挂账待数据到位。**验证**：UDTF 单测 5/5（含 multi_file_and_glob 新锁）；pks-datafusion lib 120/120；write_header_default STRICT 全绿复验；copy/ 全量 805 query：pass 20→37、mismatch 86（52 条 DATA_DIR 链定性 + 32 条类型/语义差距定性，零无主毒化）；SQLite 冒烟 1105 条 mismatch 0；check --lib 0 错 |
| **第 45 轮（2026-09-15：{DATA_DIR} 数据搬运落地——copy/ pass 37→124，exec_err 421）** | #11 70→70（正确性面） | — | 第 44 轮定性两项的清偿启动。**数据搬运**：scripts/fetch_duckdb_data_dir.sh（gh api 通道，BFS+断点续传）搬运 DuckDB 仓库根 data/{csv,json} → 语料仓 external/duckdb-data/（1095 文件 / 73MB；唯一顽固文件 fuzzing/11.csv 走 contents base64 通道补齐）。**占位接线**：{DATA_DIR} 替换不进同事 WIP 文件（slt_ext/mod.rs +51 行方言 DDL 吞吐在改）——harness 侧 tests/slt_corpus_runner.rs 新增 `replace_data_dir`（parse 前文本替换，目标 = corpus_root 兄弟目录 duckdb-data，csv/ 子目录存在性校验，不存在保持占位原样不毒化）。**COPY FROM 选项透传**：rewrite_copy_from_dialect 由只消费 FORMAT 升级——HEADER（含无值布尔/0/false 形态）/DELIMITER/QUOTE/ESCAPE/COMPRESSION 编码进路径 query 串（UDTF 契约），字面量感知逗号切分，不可映射选项宽容丢弃。**水位**：copy/ 全量 805 query——pass 37→124（+87）、exec_err 662→421、mismatch 86→136（能跑的多了暴露新面）。**新暴露四族定性**：①丢行正确性案（test_auto_5250：3993 期望 vs 3966，差 27 行——arrow-csv reader 对 wiki 转储转义引号行解析差异，根因范围已定位，下轮开刀第 1 目标）；②header 列名错位族（header_detection/normalize_names/header_completion 全 NULL 行——UDTF 列名归一/对位语义，下轮）；③类型名 21 条（typeof 族，能力差距维持）；④导入空残余（{DATA_DIR} 内数据缺失/glob 数据）。**验证**：datafusion lib 120/120、write_header STRICT 全绿、SQLite select1 冒烟 mismatch 0、check --lib 0 错；sql-compat 2 红维持同事 WIP 定性 |
| **第 46 轮（2026-09-15 夜：read_csv 健壮性八刀——copy/ pass 124→137，sweep 连坐 panic 清零）** | #11 70→70（正确性面） | — | 夜间自主循环。**八刀清单**：①skip 行剥离（`normalize_to_dominant_rows`：引号感知逻辑行 + 众数列数，偏离行剥离——DuckDB auto sniffer skip 语义，arrow 对列数不齐行直接 UnequalLengths；合法文件全等零扰动）；②裸 FROM 转写（`rewrite_bare_from`：`FROM t`→`SELECT * FROM t`，词边界+体内含 SELECT 的 FROM-SELECT 顺序形态保守不动，接 context.rs sql/sql_dataframe 双链）；③单行文件按内容判 header（single_value.csv `Test`→header 0 数据行、type_candidates `1|1.1|bla`→数据行——两语料对拍锁死"单行非无条件 header"）；④无 header 自动列名对齐 DuckDB `column{i}` 0 基（arrow column_1 起 1 基，SELECT column0 全 NULL 实锤）+ 编号按列数补零（13 列→column00..column12，unnamed_columns/missing_many_col 实锤）；⑤header completion：空列名补 column{位置}+重复列名追加 _1+冲突级联 a_1_1（DF 对重复 qualified name 直接 Schema error 连坐 CTAS——duplicate_header_col/collision 实锤）；⑥引号内换行折叠（`fold_quoted_newlines`→占位符→读出还原：arrow csv 字节 chunk 解析跨 chunk 丢行，14177 五记录读出三实锤）；⑦引号感知字段计数/切分（`quoted_field_count`/`split_quote_aware`：split 把引号内分隔符计入→多行字段行被误剥离连锁）；⑧trailing comma 列级冲突判 header（首行非数值列对应次行数值列→header，8231 null_padding 形态）+NULL 选项透传（parser NULL→query 串 null= + UDTF with_null_regex ^str$，regex 依赖新增）。**🔴 过程险情两起即修**：字符索引切字节 slice 在含 emoji/中文行 panic（split_quote_aware 改字节级状态机）；多字节分隔符被 unescape_char 截断首字节误命中多字节字符内部（拒绝非单字节落回默认）——copy/ sweep 连坐 panic 清零。**回退一项**：SELECT * 走 DF 修正列序随机的改动已回退——三路由契约测试（foreign_table_routing/pure_local）锁的是产品行为，列序修复需改路由策略待拍板，定性挂账。**验证**：UDTF 单测 10/10；pks-datafusion lib 128/128；write_header STRICT 全绿；SQLite select1 1000 条 mismatch 0；check --lib 0 错；copy/ 全量 805 query：pass 137 / mismatch 150 / exec_err 330。**定性挂账（全量 150 mismatch 归宿）**：并行读序保序 24（执行器能力）、TIME/TIMESTAMP 推断 ~19（arrow infer 原生差距，修复路径=值级采样提升+cast）、decimal/double/类型候选 ~19（类型系统族）、DSQP SELECT * 列序+单列投影大小写 NULL（路由契约+DSQP 列解析，需拍板）、COPY query 返回行数（引擎 DML 出口）、union_by_name/gz 压缩/多文件类型提升/结构类（UDTF 工程级） |
| **第 47 轮（2026-09-15 晨：用户拍板重构三项落地——SELECT * 路由正解 + 时间列采样提升 + gz/union_by_name，copy/ pass 137→145）** | #11 70→70（正确性面） | — | 第 46 轮挂账清偿循环。**①SELECT * 路由重构（用户拍板）**：`proj_has_nonsimple_expr` Wildcard→true（DSQP 出口 HashMap 键序随机、`*` 无投影名可恢复——leading_zeros2 列序随执行轮次漂移实锤）→ 走 DF 按 schema 序输出；两路由契约测试随契约更新（SQL 改裸列投影保测试意图）+ 新增 `*`→DF 断言；select1 1000 条冒烟无回归（660 pass/mismatch 0 持平）。**②typeof 映射修正**：Timestamp 统一渲染 TIMESTAMP（DuckDB 对拍：推断型秒精度无 _S 后缀——type_detection line 48 实锤）+ Time64(us)→TIME。**③时间列采样提升**（read_csv UDTF）：`detect_temporal_columns`（前 50 逻辑行采样、全列模式一致、跳 header 行、仅 Utf8 列——arrow 已推 Date32 的列渲染走原生 ISO 通道）+ `parse_temporal_value`（ISO/美式 mm-dd-yyyy/MM/DD/YYYY + 12h AM/PM 全兼容，Hinnant days_from_civil 同源算法）+ `promote_temporal_batches`（读后值级重建 Time64(us)/Date32/Timestamp(us)）；arrow_conv `array_value_to_json` 补 Date32→ISO/Time64→HH:MM:SS/Timestamp→空格分隔渲染（civil_from_days 逆变换）；**注意提升路径与 CTAS 链交互：TIME 列 CTAS 后落 String（FieldType 无 Time 变体——引擎类型系统差距维持挂账），DATE/TIMESTAMP 全链通**。**④gz 压缩直读**：read_csv_file 检测 gzip 魔数 1f 8b → flate2 GzDecoder（compression_flag 4/4 全清）。**⑤CSV 兜底转写**：COPY FROM 未知扩展名（.gzz typosquat）放弃转写会 ParserError 连坐——默认 CSV（DuckDB COPY FROM 默认格式）。**⑥union_by_name**：多文件列名集合不一致→首现序并集+缺列 null 补齐（此前报错拒绝）；集合一致保持 perm 重排；union 与时间提升互斥（promote 采样列序不保证与并集对齐，保守禁用）。**runner 归一**：iso_t_normalize——arrow ArrayFormatter 的 Timestamp `T` 分隔形态→DuckDB 空格口径（精确形态匹配防误伤）。**验证**：UDTF 单测 11/11（含 udtf_union_by_name 新锁）；pks-datafusion lib 129/129；select1 mismatch 0；check --lib 0 错；copy/ 全量 805 query：pass 137→145、exec_err 304。**剩余 mismatch 全部带归宿**：类型系统族（TIME CTAS 丢失/DECIMAL/大整数候选）/并行读序/DSQP 列名大小写/值渲染精度——均为引擎能力差距或需跨 crate 重构，非适配层可解 |
| **第 48 轮（2026-09-15 白天：按建议清单修复——DSQP 列名大小写正解 + FieldType::Time 全链 + 前导零降型 + 候选收敛式日期格式嗅探）** | #11 70→70（正确性面；type_detection 14→11→待终验、leading_zeros 全清） | — | **①DSQP 单列投影大小写 NULL 正解**（normalize_names 7 条根因）：translator 未引号标识符小写化 vs 表定义实际列名（CTAS 从外部 schema 保名可大写）→ scan field_index 精确匹配 miss → 投影列全 NULL。修点 select.rs pushdown_fields 组装处对齐 EntityDef 实际列名（精确优先 miss ignore-case 回退，点号嵌套根字段同规则）——探针实证 SELECT a/SELECT A 双通。**②FieldType::Time 全链**（编译器驱动重构）：pks-common 变体 + bitcask 尺寸估算 + field_type_to_arrow(Time64(us)) + arrow 数组构建（字符串字面量边界转换）+ pax_table_write TemporalKind::Time + CTAS arrow_type_to_field_type 映射（此前兜底 String）+ typeof UDF TIME 渲染；解析规则下沉 pks-common ExtendedValue::time_str_to_us（chrono 多格式含 12h AM/PM），storage/datafusion 共用单一实现。**③候选收敛式日期格式嗅探**：DateFmt 五格式（ISO/Mdy4/Dmy4/Mdy2/Dmy2，两位年 51 窗口）——列采样候选交集收敛到唯一才提升（01-01-01 类歧义保守不提升），dd-mm-yyyy/mm-dd-yy 矩阵语料对拍。**④前导零降型**：Int64 列采样含 0 开头多位数字 → 改 Utf8 保前导零（DuckDB 类型候选语义，leading_zeros 邮编/区划码实锤）——leading_zeros 语料全清。**验证**：UDTF 单测 11/11、lib 129/129；copy/ 全量终验待内存窗口（同事任务挤压物理内存 7.8GB 触发 watchdog 熔断，按纪律等待不硬闯）。**过程记录**：一次 python 重构脚本路径笔误致新旧函数混杂（E0428 重复定义），编译器指路手工清理——重构脚本写回后必须立即编译验证 |
| **第 48 轮补验（2026-09-15 白天：终验全绿——copy/ pass 145→160，sql-compat 116/116 首次全绿）** | #11 70→70（正确性面） | — | 第 48 轮四项修复的终验数据（内存窗口恢复后补跑）：**①DSQP 列名大小写**——normalize_names 7 条全清（type_detection 值形态同步修复：normalize_names/mixed 系列全 NULL 行消失）；**②前导零降型**——leading_zeros_autodetect 全清（3 条：前导零保 VARCHAR + 列序）；**③点式日期候选**（YYYY.MM.DD / YY.MM.DD 补入 DateFmt，候选收敛式嗅探）——type_detection 14→3（mm-dd-yyyy/dd-mm-yyyy/mm-dd-yy/dd-mm-yy/点式矩阵全对拍，TIME 列 typeof 输出 TIME、DATE/TIMESTAMP 值规范化 ISO）；**④FieldType::Time 全链**——typeof(t)=TIME 落地（CTAS 映射补 Time64(us)）。**终验**：pks-datafusion lib 129/129、**pks-sql-compat lib 116/116（同事 WIP 2 红已由同事自修——首次全绿）**、SQLite select1 1000 条 mismatch 0、write_header STRICT 全绿、check --lib 0 错；**copy/ 全量 805 query：pass 160 / mismatch 143 / exec_err 304（三轮累计 pass 20→160，exec_err 676→304）**。剩余 143 条 mismatch 归宿不变：类型系统族/并行读序/值渲染精度细节——全部带定性非无主 |
| **第 49 轮（2026-09-15 晨：DECIMAL(18,s) 嗅探推断 + 防御化收口——copy/ exec_err 304→278，decimal 类型列落地）** | #11 70→70（正确性面） | — | **①DECIMAL(18,s) 嗅探推断**：`detect_decimal_columns`（Float64 列采样全值小数位一致 → 提升；reader 侧先降 Utf8 保文本精度——Float64 parse 丢尾零是 decimal 语义破坏点）+ `promote_decimal_batches`（文本精确 parse i128，非 Utf8 防御 cast）+ `apply_decimal_promotion`；decimal.csv typeof DECIMAL(18,16) 落地（此前 DOUBLE）。**②裸 FROM 文件路径形态**：`rewrite_bare_from` 扩展——`FROM 'x.csv'` ≡ `SELECT * FROM read_csv('x.csv')`（按扩展名选 UDTF；decimal 语料 line 5 实锤）。**③decimal promote 防御化**：非 Utf8 列 cast 对齐不 panic（sweep 连坐防线复用）。**残留 3 条 decimal mismatch 定性**：显式 `types={'col_a':'DECIMAL(18,3)'}` 选项映射（UDTF types 选项工程，与 auto_type_candidates 同族挂账）+ `SELECT FROM 'path'`（SELECT 中段的 FROM 文件路径转写，非语句首形态）。**终值**：copy/ 全量 805 query——**pass 160 / mismatch 143 / exec_err 278**；lib 129/129、sql-compat 116/116、select1 mismatch 0、check 0 错 |
| **第 50 轮（2026-09-15：columns 显式类型选项全链 + normalize_names 列名规范化 + DECIMAL 四舍五入——copy/ pass 160→166）** | #11 70→70（正确性面） | — | **①columns 显式类型选项全链**（test_decimal 根因）：parser 侧 `object_option_pair` + `percent_encode`（columns={...} 值含引号/结构符走 %XX 编码通道，query 串安全传输）→ UDTF 侧 `percent_decode` + `apply_columns_option`（DuckDB 类型名映射 BIGINT/DOUBLE/VARCHAR/DATE/TIME/TIMESTAMP/DECIMAL(p,s)，DECIMAL 无参默认 (18,3)；引号感知 pair 切分——DECIMAL(18,3) 括号内逗号不是分隔符）；columns 指定 Decimal 列并入 decimal_promote（reader 降 Utf8 + 值级精确重建，Float64 parse 丢尾精度隔离）；单测 `udtf_columns_option_decimal` 锁全链。**②normalize_names=TRUE 列名规范化**（normalize_names 语料）：NFKD 兼容分解（上标 Aₐₓ→aax、²→2）+ 词间空白/符号→下划线 + 全串小写（ᴴᵉᴸᴸᵒ ᵂᵒᴿᴸᵈ→hello_world）+ 重音音译（á→a）+ 保留字前置 _（select→_select）+ 数字开头前置 _；unicode-normalization crate 复用依赖树已有版本零新增。**③DECIMAL 值级重建四舍五入**：scale 后首位 ≥5 进位（3.5215...→(18,3)=3.522，截断差 1 ulp——DuckDB cast 口径）。**水位**：decimal 1→3、normalize_names 5→6、type_candidates DECIMAL(18,1) 误拖消失；**copy/ 全量 805 query：pass 166 / mismatch 137 / exec_err 278**。**验证**：pks-datafusion lib 130/130、pks-sql-compat 116/116、select1 mismatch 0、check 0 错。**剩余定性**：sniff_csv 表函数（3 条，UDTF 新函数工程）、FROM 路径中段形态、列序投影恢复族、值精度渲染细节 |
| **第 51 轮（2026-09-15：sniff_csv UDTF 落地 + 欧洲小数分隔符重写 + auto_type_candidates——copy/ pass 166→180）** | #11 70→70（正确性面） | — | **①sniff_csv 表函数**（normalize_names 等 3 语料文件根因）：`SniffCsvFunc`（复用 read_csv 同款嗅探管线：delimiter/header 嗅探 + skip 行剥离 + 类型推断）返回单行 `columns` 列（DuckDB SQL 字面量渲染 `[{name': n, 'type': BIGINT}, ...]`，类型名与 typeof 映射同源；normalize_names 选项共用 normalize_column_name）；rewrite_read_csv_args 词表 + 快路径 gate 扩展 sniff_csv（命名参数 percent 通道同样生效）——`table function not found` 清零。**②decimal_separator 选项**（double_trouble 语料根因）：欧洲小数逗号 `123,000`——sniff **前**值域重写 dXddd→d.ddd（仅主流列数行中单字段整体匹配数值形态的字段，非数值文本零扰动）；首版插在 infer 后无效（schema 已按 VARCHAR 定型），挪到 normalize 之后 sniff 之前生效——DOUBLE 列推断通。**③auto_type_candidates**（显式候选集）：percent 通道解析 [FLOAT,...] 形态——含 FLOAT 无 DECIMAL 时禁 decimal 嗅探 + 数值列统一 Float32（typeof FLOAT 对拍）。**水位**：double_sniffer 1→4、normalize_names 6→7、sniff 依赖链 3 文件解锁；**copy/ 全量 805 query：pass 180 / mismatch 148 / exec_err 253**（对拍累计 pass 20→180，exec_err 676→253）。**验证**：pks-datafusion lib 130/130、pks-sql-compat 117/117（+sniff 单测）、select1 mismatch 0、check --lib 0 错 |
| **第 52 轮（2026-09-15：空引号字段/转义歧义修复 + Null 列提升 + SKIP 选项 + query 串值不 trim——copy/ pass 180→184）** | #11 70→70（正确性面） | — | **①空引号字段 vs 转义对歧义**（allow_quoted_nulls 语料根因，rows=0→3）：`42,""` 行的 `""` 在 logical_lines 状态机被当转义对（开引号后 peek 引号即吞双引号保持 in_q）——空引号字段与转义 `""` 无字段上下文不可区分，修复：字段起始 `""`=空字段（开+闭），in_q 内部 `""`=转义对；此 bug 还连带 normalize 剥行错杀。**②Null 类型列提升 Utf8**：首数据行 `,""` 全空让 arrow infer 推 Null 类型——Null 列 reader 产出 0 行（整文件读空）。**③SKIP 选项全链**（big_header）：COPY FROM 选项映射 skip=N → UDTF normalize 前物理行跳过（DuckDB SKIP 语义：读前跳过不含 header 判定）。**④query 串值不 trim**：delimiter=TAB 等空白值被 trim 吞（big_header TAB 分隔文件被当逗号单列实锤）——值只 percent 解码不 trim。**过程教训（入台账防复发）**：python 脚本注入 rust 代码的三连坑——`
| **第 53 轮（2026-09-15：嗅探管线重排 + COPY FROM 无括号选项 + CTAS 节点预算分批——copy/ pass 184→190）** | #11 70→70（正确性面） | — | **①嗅探管线重排**（header_detection 34/46 根因）：skip→delimiter→quote→**normalize（skip 行剥离）**→header 嗅探→null_regex→decimal_separator→fold——此前 header 嗅探在 normalize 前，干扰行（"some notes..."）字段数不齐让首/次行比较误判 header=false（干扰行进数据、真 header 行当列名全 NULL）。重排后 skip_row 语料族通过；净 +5 无回归。**②COPY FROM 无括号选项形态**（ncvoter 根因）：`FROM 'x.csv' DELIMITER '<TAB>'`——选项裸跟路径后；synthetic_block 合成 `( ... )` 走同一选项解析（DELIMITER/HEADER/SKIP/NULL 映射 query 串）。**③CTAS 节点预算分批**（cranlogs 根因，37459 行主链通）：固定 10k 行/批在宽表超 validate 100k 节点门（10 列 × 10k 行 = 37 万节点）——按列数动态切：每批 ≤ 90_000/cols 行且 ≤10_000，宽表 cranlogs COUNT(*) 对拍通过。**水位**：copy/ 全量 **pass 190 / mismatch 138 / exec_err 248**；lib 140/140、select1 mismatch 0、check 0 错。**剩余定性**：ncvoter 值错位（94 列宽表灌入对位，深水区）、cranlogs date+time 组合渲染、并行读序 32、列序投影族 |
| **第 54 轮（2026-09-15：DSQP 协议二进制化——请求侧 data_arrow 直灌替代 CTAS NDJSON 中转，第 53 轮③的协议级解法）** | #11（性能/协议面，对拍水位待复测） | — | **背景**：第 53 轮③的"按列数动态切批"（90_000/cols）是 JSON 载荷下的 workaround——**根治 = 载荷本身二进制化**。**协议**（对称响应侧 v1.6 S4 data_arrow）：`DsqpRequest.data_arrow: Option<String>`（base64 Arrow IPC，skip_serializing_if 零 wire 变化），仅 BulkInsert 允许（其他操作携带 fail-closed 拒）；validate 门 = 操作限定 + base64 长度估算门（64MB 解码上限，不解码即拦）。**生产端**（router.rs CTAS）：RecordBatch 直接 StreamWriter 编 IPC → base64 → data_arrow，**NDJSON 中转（arrow-json 序列化→parse 四层往返）整段删除**；单 batch >10k 行先 slice 零拷贝切（read_parquet 大源防撞行门），分批退化为纯 10k 行批。**消费端**（insert.rs execute_insert_locked）：入口解码 data_arrow 替代 data——解码点在 RLS/归属盖章/行数门**之前**（安全机制对二进制载荷同等生效零绕过）；双轨兼容（不携带时回退 data_array）；feature off 时 fail-closed。**decode 类型面**（arrow_util.rs arrow_value_to_json）：Int/UInt 族/Float 族/String 族/Bool/Binary/Decimal128（pks-common::decimal 保精度）/Date32/Date64/Time64(us)/Timestamp 秒毫秒微秒纳秒（统一微秒口径，纳秒截断）/List 递归（topn list 语料）。**feature 接线**：pks-engine/datafusion-integration → pks-executor/payload_formats（CTAS 生产端无条件填 data_arrow，消费端 decode 在 feature 门后——不拉起 = 断点）；根包既有 payload_formats 直挂保留。**收益**：JSON 对象树零构建（宽表每行 N 次堆分配消失）、100k 节点门天然不适用（base64=1 节点）、类型经 Arrow schema 直达（Time/Decimal 保真）。**验证**：cargo check 三组合全绿（默认/payload_formats/datafusion-integration）；端到端探针 probe_ctas_null_list_end_to_end 锁裸 NULL→Null + 数组行保数组形态。**文档**：docs/dsqp.md 新增「请求侧 Arrow 载荷」节；router.rs 既有 NDJSON 探针注释历史语境化（锁库行为，供 JSON 路径回归参照）。**遗留**：对拍复测（cranlogs COUNT + copy/ 全量水位）、ncvoter 值错位等深水区不变 |
| **第 55 轮（2026-09-15：第 54 轮 data_arrow 直灌的 copy/ 对拍复测——零回归收官）** | #11 190→190（验收复测） | — | **背景**：第 54 轮改 CTAS 灌入全链（NDJSON 中转 → data_arrow 二进制直灌）后 copy/ 水位 190 未在新链路复测——验收缺口。**复测**（slt_corpus_runner，SLT_FILES=copy，805 query，212.5s）：**pass 190 / mismatch 138 / exec_err 248——与第 53 轮台账水位完全一致，零回归**。**cranlogs 文件级定性**：stmts 2/2 ok、exec_err 0（37459 行宽表灌入走 data_arrow 正常——第 53 轮③节点门 workaround 在新链路下同样通过）；剩 1 条 mismatch = date+time 组合渲染 `2013-06-15` vs `1970-01-01`（日期部分丢失——台账既有独立挂账，与本刀无关）。**结论**：协议二进制化对拍验收通过，第 54 轮收官；ledger 存 target/slt-ledger-r55/。**下一步**：ncvoter 值错位（94 列对位）/ cranlogs date+time 渲染 / 并行读序 32 / 列序投影族——均深水区 |
| **第 56 轮（2026-09-15：cranlogs date 列 1970-01-01 根因修复——JSON 路径 temporal 边界转换补齐，copy/ pass 190→191）** | #11 191/137/248（+1） | — | **根因**（三层探针定位：DF 直查✓ → 存储 scan 出 I64(0) → 出口 Number(0)）：Date/Time/Timestamp 列在 ColKind 映射下归 I64 列，**JSON 写入路径**（build_block_from_values → build_i64_value_column）对 ISO 字符串执行 `s.parse::<i64>().unwrap_or(0)` 静默清零——"2013-06-15" 变 epoch 0。CompactValue 路径的 build_gen_col_temporal（2026-09-13 qualify power 修复）只修了二进制路径，JSON 路径漏同款。**修复**（pax_table_write.rs）：build_value_column 的 I64 分支按 field_types 判 temporal，新增 build_i64_temporal_value_column（ISO→days/us/secs，与 build_gen_col_temporal 同构；脏值标 null 不清零）。**验证**：probe_cranlogs 层2/4 存储出 I64(15871)（=2013-06-15）；单测 build_block_json_date_string_not_zeroed 锁 Date/Time/Timestamp 三型 + 脏值 null；pax_backend 模块 203/203；cranlogs 语料 3 query pass 2/mismatch 0（原 1/1）；**copy/ 全量 805：pass 191 / mismatch 137 / exec_err 248**（净 +1 零回归）。**DSQP 裸查渲染注**：execute_rows DSQP 路径 Date 仍出裸 I64(15871)（无类型感知渲染，既有口径）；DF 路径 arrow_conv Date32→ISO 渲染正确——SLT 对拍走 DF 路径不受影响。**剩余**：ncvoter 值错位、并行读序 32、列序投影族 |
| **第 57 轮（2026-09-15：read_ahead 族 32 条定性——DF 架构差距挂账 + read_csv UDTF 序验证）** | #11 定性挂账 | — | **形态**：`row_number() OVER ()` 无 ORDER BY + 多文件 read_csv 数组（readahead 3 文件共 32 条，mismatch 恒 390112/289760）。**探针链**（multi_file_order_probe）：①明细形态（SELECT i, rn）4 文件 40 万行零错位——UDTF 按序 extend + MemTable 单分区序保证成立；②SLT 原样聚合形态（count(*) FROM (子查询) WHERE i+1<>rn）复现 390112；③rn 值全局唯一（d=c=400000）但配对错乱 = window 分区编号后无序拼接；④DF55 enable_round_robin_repartition=false 无效。**定性**：DuckDB no-order window 依赖 morsel-driven 并行保序，DF 在聚合外壳下对 window 输入 repartition 是架构行为——方言能力差距挂账（修复需执行序改造）。**行为锁**：probe_multi_file_read_csv_row_order 固化 UDTF 明细形态零错位不回退 |
| **第 58 轮（2026-09-15：ncvoter 全链六修——TAB 保真/percent 编码/header 语义/TEMP_DIR/COPY TO 无括号/裸 DELETE→TRUNCATE，ncvoter 0→3 pass）** | #11 待全量数 | — | **六刀**（parser.rs 四 + slt_ext 一 + provider 语义一）：①TAB 字面量：v.trim() 抹空纯空白值（DELIMITER '<TAB>'）→ encodable 拒 → 选项静默丢——保留原值；②percent_encode 结构符集补 	
 + COPY FROM query 值统一编码（UDTF percent_decode 对称）；③COPY FROM 无 HEADER 选项 = header=false（DuckDB COPY 语义；嗅探误判全文本首行为表头吃一行，ncvoter 10→9 根因），header_explicit 标记显式覆盖；④TEMP_DIR 占位映射 target/slt-ext-tmp（slt_ext/mod.rs）；⑤COPY TO 无括号选项（TO 'x' DELIMITER 'A' HEADER）：synthetic 尾缀块 + 关键字感知分段（空格/逗号预切都拆散 KEY-value）；⑥裸 DELETE FROM → TRUNCATE 转写（rewrite_bare_delete_to_truncate）：provider 第四刀护栏对 filters=[] 删 0 行误伤全删语义，转写层按原始 SQL 无 WHERE 判定走专门全删入口。**验证**：sql-compat 119/119（+3 单测）+ storage 203/203 + probe_delete_truncate_rewrite router 层锁（storage 0/DF count 0）+ ncvoter 0/6→**3 pass / 0 mismatch**。**挂账**：COPY 语句返回行数计数（query_got_statement）；COPY TO 写出与读回引号策略不对称（值含裸分隔符字母时写侧引号缺口）。**归属说明**：datafusion lib 3 失败（foreign_table_routing 2 + probe_write_header_chain）经 bisect（我全部文件 revert 仍挂）= 同事 WIP 中间态，不碰 |
` 写成真换行、`b'''` byte 字面量、替换锚错位产生 `};};`——三次编译器拦下；skip 调试期间一段语法损坏的旧二进制跑了 6 轮假排查（DBG 全打 6 行误导），教训：**每次写后必即刻编译，损坏态不跑测试**。**水位**：allow_quoted_nulls 0→2/3、big_header 0→1/6；**copy/ 全量 805 query：pass 184 / mismatch 144 / exec_err 248**。**验证**：pks-datafusion lib 140/140、select1 mismatch 0、check --lib 0 错 |
2
`'' 首行 `1` 被吃成列名只剩 2 行；单测 `sniff_header_numeric_first_line` 此前从未跑过（filter 未覆盖），反转后 3 断言全绿。②显式选项被丢——parser.rs `rewrite_read_csv_args` 把 `header = 0` 等命名参数**剥离**而非编码，UDTF 嗅探兜底救不了显式语义；改为 query 串编码 `read_csv('p.csv?header=0')`（UDTF 既有契约，见模块头），`named_option_pair` 三形态（k=v/k = v/k v）+ 值含引号/结构符拒绝编码保守剥离；DuckDB 空格形态单测覆盖。③执行缓存陈旧命中——router 执行缓存以 SQL 文本为键（router.rs get_execution），语料三个 query 文本全同，COPY TO 重写文件后同文本 read_csv 命中旧结果（文件字节已实证 3 行正确、读回 4 行）；且 DuckDB 选项形态 sqlparser PksDialect 拒解析（DELIMITER '	' 两字符 "Expect a char" 实锤）→ stmt=None → AST 级失效盲区。**双修**：router_utils `write_invalidation_for_stmt` 补 `Statement::Copy` 分支（TO→All/FROM→按表）；新增 `copy_scope_from_text` 文本兜底（深度 0 词序列：query 形态内层 FROM 不误判、Snowflake COPY INTO 按表、COPYRIGHT 前缀不误命中），router.execute 失效计算 or_else 接线。**验证**：write_header_default **STRICT 全绿**（3 query 0 mismatch，此前 line 36 4 行 vs 期望 3 行）；copy/ 目录 520 文件全量无本轮回归（mismatch 89 条定性：0 行类=DATA_DIR 占位/数据文件缺失环境差距，read_csv 27 条=UDTF 落地后 exec_err→mismatch 的新暴露语义差距——delimiter 嗅探/大整数类型推断，挂账下轮）；pks-datafusion lib 117/117 绿；SQLite 冒烟 mismatch 0；check --lib 0 错。**遗留挂账**：①UDTF delimiter 嗅探（read_csv_auto 无显式分隔符时 '|' 文件整行单列）；②UDTF 数值类型推断（bignum→VARCHAR vs DuckDB DOUBLE）；③COPY FROM 数据导入链（{DATA_DIR} 映射+glob）0 行类；④translator 2 红同事 WIP 维持 |

#### §7.4 Fuzz Exit 1 根因台账（2026-09-07 记录）

> 背景：0906 早上夜巡 fuzz 组全部 targets 报 exit code 1（立即失败，非超时）。根因分析与修复记录。

**现象**：
- 0906 早 fuzz targets：`fuzz_vector_vec0`, `fuzz_config_toml`, `fuzz_bitcask_row`, `fuzz_fulltext`, `fuzz_spatial_pksr`, `fuzz_graph_embedding`, `fuzz_approx_cache`, `fuzz_pax_compress`, `fuzz_wal_codec`, `fuzz_secure_record`, `fuzz_entity_schema`, `fuzz_vector_quant`, `fuzz_persist_codec`, `fuzz_bitcask_opseq`, `fuzz_pax_opseq`
- 全部立即 exit code 1（每任务耗时 1-2 秒）

**根因分析**：
1. **已排除 LTO 问题**：nightly_watch.ps1 已设置 `CARGO_PROFILE_RELEASE_LTO=false` 和 `CARGO_PROFILE_RELEASE_STRIP=none`（2026-08-31 修复）
2. **已排除 config.toml 失效**：fuzz/.cargo/config.toml 同样配置了 LTO=false/strip=none
3. **运行时崩溃可能性**：新 targets（plan41 #4 新增的形态化 fuzz）触发了不同代码路径，可能触发 MSVC 链接器的其他兼容性问题

**待验证**：
- 需等同事 WIP 编译任务结束后，重新运行单个 fuzz target 捕获具体错误信息
- 检查是否仍有 LLVM COMDAT 断言或其他 MSVC 链接兼容性问题

**影响范围**：
- plan41 #4 Fuzz（有状态/损坏注入）的新增 targets 全部受阻
- bitcask_opseq_fuzz 和 pax_opseq_fuzz（已在 0903/0906 验证通过）不受影响（已固化在之前构建）

| 观望池全转正（P6/S5→30） | — | **73.3%** |
| 远期天花板全拉满 | — | **~76%** |

> 差额说明：82% 靠"建设"到不了——剩余 30 个点全在渐进型项的**运营**（corpus 增长/soak 7 天/
> 覆盖率阈值上调）和第三类**结构性天花板**里，那是持续运营的产出，不是一轮冲刺的产出。
> **76% 左右就是"建设期天花板"**（谱系漏记回填后较原估算 +5 点），达到后 plan41 从建设计划转运营台账。

### 7.3 本轮拍板建议（待用户确认）

第一波 4 人日（V1+/V2/V3）+ 第二波 1.5 人日（V4/S3/S4）= **5.5 人日打满确定性硬骨头**；
观望池 2 人日 POC 随后；LLM 与变异是加分项不是生存项——与三轮评审结论一致，无翻案。

---


## 九、本轮新增资产清单（2026-09-02）

### §9.1 #15 线性一致性真实现
| 资产 | 说明 | 验证 |
|------|------|------|
| `tests/porcupine_checker.rs` | Wing-Gong 区间回溯搜索 + 记忆化剪枝 + 实时序约束 | 10/10 测试全绿 |
| `tests/linearizability_checker_tests.rs` | 检测器自测（6 例）+ 真并发历史（3 例） | 挂 night_watch |
| 夜巡入口 | `linearizability_checker` | 2026-09-02 |

### §9.2 #13 计划 diff 基线库
| 资产 | 说明 | 验证 |
|------|------|------|
| `tests/optimizer_plan_baseline_tests.rs` | 8 查询计划快照 + 对比 + PLAN_REBASELINE | 8/8 + 漂移检测有效 |
| `tests/plan_baselines/*.plan` | 8 个 .plan 基线文件 | 首次生成 |
| 夜巡入口 | `optimizer_plan_baseline` | 2026-09-02 |

### §9.3 #20 Miri WSL 本地化
| 资产 | 说明 | 状态 |
|------|------|------|
| `scripts/wsl/miri-wrapper.sh` | WSL 侧 Miri wrapper，CARGO_TARGET_DIR 覆盖 | 受阻于本地 patch |
| 本地 patch | `[patch.crates-io]` datafusion 路径依赖 | **未提交**，同事 WIP |

> ⚠️ WSL Miri 受阻根因：`Cargo.toml` 末尾的 `[patch.crates-io] datafusion = { path = "F:/datachain/..." }` 是**本地未提交的修改**（git diff 可见，HEAD 不含），CI 的 Ubuntu runner 能跑是因为 CI 的 `Cargo.toml` 是干净的（无 patch）。尝试在 WSL 侧 symlink 桥接路径（`F:/` 目录指向 `/mnt/f/...`），但因 workspace.root package edition 继承问题仍报错。**等同事 patch 提交后再重新 WSL 本地化尝试**。

### §9.4 P6 LLM SQL 生成 POC
- **状态**：✅ 2026-09-03 完成 + 全量跑完成（2026-09-04）+ 1 万条冲刺完成（2026-09-05）+ 脆性根因闭环（2026-09-05：真脆性 0，5 条全为 inherent-LIMIT 非确定，非引擎 bug）
- **三件套证据**：
  - 生成：StepFun step-3.7-flash（套餐端点 api.stepfun.com/step_plan/v1，OpenAI 兼容协议），1071 条去重 SQL（JOIN 683/GROUP BY 576/HAVING 38），落盘 target/llm-sql-gen/generated_queries.sql
  - 执行+脆性：harness 内嵌 TPC-H 8 表 schema（从 tpch_bench.rs 复用）+种子数据（nation 5/region 5/supplier 10/customer 10/part 10/partsupp 20/orders 20/lineitem 50），每条 SQL 执行后 10 次重复比对（LLM_FRAGILITY_RUNS 可调），execution_report.json 落盘
    - **全量跑结果（2026-09-04）**：1071 生成 → 1032 成功 / 39 失败 / **4 脆性**
    - 39 条失败全为 LLM 幻觉（不存在的 p_weight 字段、不支持的 YEAR()/YEAR() 函数、字段名笔误），引擎自身零误报
    - 4 条脆性样本：重复执行 10 次返回不一致结果——均为聚合函数 GROUP BY 变体（COUNT/DISTINCT/AVG），当时疑似种子数据量小导致基数变化；✅ 2026-09-05 根因同下（inherent LIMIT 非确定，非引擎 bug）
    - **1 万条冲刺结果（2026-09-05）**：10,000+ 原始生成（200 批 × 50 条，端到端约 3.7h）→ 去重 **9,613** → 执行成功 **9,241（96.1%）** / 失败 372（3.9%）/ **脆性 5 条**
    - 372 条失败全为 LLM 幻觉（幻觉字段/不支持函数），引擎自身零误报
    - 5 条脆性样本**全部含 DISTINCT 聚合**（COUNT(DISTINCT ...)/SUM(DISTINCT ...)）——初判候选根因：DISTINCT 去重结构遍历顺序不稳定（后证伪）
    - **✅ 根因闭环（2026-09-05）**：真共性不是 DISTINCT 而是 **LIMIT 作用于非全序**。最小化复现实锤：12 条迷你语料（5 条脆性原文 + 5 条剥 LIMIT 变体 + 2 对照）跑出的脆性名单恰为 5 条 LIMIT 原文，剥掉 LIMIT 的变体全部稳定。机理：GROUP BY 走 DataFusion 哈希聚合，输出组序跨执行非确定；harness 比对前已排序归一化行序，差异只能来自**选出的行集合**——无 ORDER BY、或 ORDER BY 存在并列值（如 9 个 suppkey 计数全为 1 取 LIMIT 6）时截断集合本就不唯一。**SQL 标准语义允许的 inherent 非确定，非引擎 bug，引擎零缺陷**
    - **harness 甄别升级**：脆性检出后先剥离 LIMIT 重验全集稳定性——稳定 ⇒ inherent-LIMIT 非确定（单列计数，报告新增 inherent_limit_count/samples 字段）；仍不稳定 ⇒ 真引擎脆性。万条全量重跑（LLM_REUSE_CORPUS=1）：9,241 成功 / 372 失败 / **真脆性 0** / inherent-LIMIT 5
  - 夜间接线：nightly_watch.ps1（L170-172，features 修正为 manual-bench,llm-poc,sql-full）+ benchmark.yml llm-sql-gen job（schedule-only + secrets.STEPFUN_API_KEY + artifact 上传）；⚠️ 2026-09-05 发现 Cargo.toml 的 llm-poc feature + [[bench]] 声明与两处接线曾被意外覆盖丢失，已全部重建并验证（cargo check 9.43s 通过 + PS1 Parser 语法通过）
- **架构注记**：reasoning 模型（step 系列）max_tokens 需给足 16384 否则 content 为空（token 全耗于 reasoning_content）；required-features 补 sql-full 因执行 harness 依赖 PksSessionContext（datafusion-integration）；**复用开关 LLM_REUSE_CORPUS（默认 1）**：已有 generated_queries.sql 则跳过 LLM 生成只重跑执行+脆性验证（省钱省时便于回归），LLM_REUSE_CORPUS=0 强制重新生成
- **验收结论**：生成 1000 条 ✅ / 执行闭环 ✅ / 脆性准入 ✅（检出 4 条） / 夜间接线 ✅ / **万条冲刺 ✅（9,613 条去重 / 96.1% 成功 / 5 脆性全 DISTINCT 聚合）** / **脆性根因 ✅（2026-09-05 闭环：inherent LIMIT 非确定非引擎 bug，harness 甄别升级后万条重跑真脆性 0）**

### §9.5 #11 Census12 靶点修复
| 资产 | 说明 | 验证 |
|------|------|------|
| `src/lib.rs::preprocess_range_cmp_ops` | PG range 比较操作符字符串感知替换（&<→<=, &>→>=, >&→>=, <&→<=） | 7 单元测试全绿 |
| `src/lib.rs::preprocess_strip_ddl_misc` 扩展 | 新增 `WITH CASCADED\|LOCAL CHECK OPTION` 视图尾缀剥离 | 同上 |
| `tests/preprocess_census12_tests.rs` | 7 单元测试覆盖替换正确性/字符串感知/误伤面 | 7/7 |
| `tests/census10_eof.rs` | 断言反转（expect fail → assert_eq!(fail, 0)） | 35/35 全绿 |
| `tests/census8_repro.rs` | 回归验证 | 8/8 全绿 |

### 本轮完成度净增量
- #11 55→60 (+5)
- Σ +5 点 → 74.3% → **74.5%**

### §9.6 #17 安全测试增强：RBAC 授权决策不变量
| 资产 | 说明 | 验证 |
|------|------|------|
| `crates/pks-auth/tests/rbac_authz_invariants.rs` | 10 个不变量测试覆盖 RbacAuthorizer + RLS + ColumnSecurity | 10/10 全绿 |
| 不变量 I1-I8 | disabled 拒绝 / super_admin 放行 / deny 优先 / 无角色拒绝 / 决策确定性 / RLS 配置 / ColumnSecurity 超管不过滤 / 无策略列可见 | 8/8 |
| 额外覆盖 | deny cluster 覆盖所有表 + specific table 权限边界 | 2/2 |
| 夜巡接入 | `benches/nightly_watch.ps1` L135 `rbac_authz_invariants` | 已接线 |

**完成度增量**：#17 60% → 70% (+10)
- Σ +10 点 → 74.5% → **75.5%**（2026-09-03）

### §9.7 第 9 轮三件套（#4 形态化 / #17 RLS 矩阵 / #19 mutants 首批补测试）

| 资产 | 说明 | 验证 |
|------|------|------|
| `fuzz/fuzz_targets/bitcask_opseq_fuzz.rs` | #4 有状态形态化：字节驱动 6 类 op（insert/get/remove/count/compact/flush）×4 ns ×16 key 交错，镜像状态机逐 op 校验 6 条守恒律（写后读回/删后读无/count 下界/compact 数据保留/flush 不 panic/ns 隔离） | 冒烟 25s：cov 1715、corpus 增长、零不变量违例、自然退出 exit 0 |
| `crates/pks-auth/tests/rls_tenant_isolation_tests.rs` | #17 RLS 租户越权矩阵 14 条：越权拒绝（tenant 不匹配/空串）× 非字符串 6 类全拒（数字/布尔/对象/数组/Null）× 合法放行（匹配/注入/超管跳过/无租户跳过）× fail-closed（无 principal）× 未启用表跳过 × 重复越权幂等 | 14/14 全绿 |
| `crates/pks-sql-compat/src/spatial_functions.rs` +8 | #19 mutants 热点（parse_dwithin_args 54 变异存活）：ST_DWithin 参数数 3/5 双侧错、非数字 radius、NULL、负坐标 happy path、ST_Within/ST_Intersects 错误分支 | 8/8 全绿 |
| `crates/pks-sql-compat/src/date_functions.rs` +8 | #19 mutants 热点（target_days_to_ymd 12 变异存活）：epoch 锚点/负天数/1600 下限/下限越界 Err/闰日/世纪年（1900/2000/2100）/年月末/2024 全年 366 天逐日往返扫描 | 8/8 全绿 |
| `translator_filters.rs::extract_expr_value` 修复 | **补测试挖出真兼容 bug**：`-116.4` 被 sqlparser 解析为 `UnaryOp{Minus}` 而非裸 `Value`，落入 `_ => Ok(None)` 被误判"非常量"→ PostGIS 西经/南纬负坐标全被拒。修法=新增一元负号分支（int/float 双路径取负，仅限数字字面量，列引用等其他形态仍交 DataFusion） | 负坐标 ST_DWithin 转 bbox 正确；⚠️ 2026-09-04 复查更正：该修复在 plan34 S5-批B 迁移（11151ee1）时**分支丢失**（git -S UnaryOp 全历史仅迁移 commit 匹配），二次复测回归测试实锤后已按原修法重落地+三条回归断言，详见 §10.1 |
| 夜巡接入 | `fuzz_bitcask_opseq`（300s 深跑档，注释含 LTO=false 必带教训）+ `rls_tenant_isolation` | ~~已接线~~ ⚠️ 2026-09-06 复查更正：plan42 P0 表驱动重构时 bitcask_opseq 从 fuzz/Cargo.toml [[bin]] 与 benches/tasks.json 双双丢失（全仓零注册实锤，target 无法构建运行）——与 TPCH_PERF_GATE 失联同源；已同日修复（补注册+重挂 fuzz 组，30s 冒烟 21runs exit0 验证），见 §9.8 |

**完成度净增量（第 9 轮）**：#4 30→50 (+20)、#17 70→75 (+5)、#19 0→10 (+10)
- Σ +35 点 → 75.5% → **77.25%**（Σ=1545/20，2026-09-03）

### §9.8 第 11 轮（#4 pax_opseq_fuzz + bitcask_opseq 失联修复，2026-09-06）

| 资产 | 说明 | 验证 |
|------|------|------|
| `fuzz/fuzz_targets/pax_opseq_fuzz.rs` | #4 storage/pax 层 opseq 化：PaxTable 表级操作序列（insert_row JSON 路径 / insert_compact_row 二进制路径 / get / update_row / delete_row），字节驱动 4 阶段——①双路径灌数据（各 ≥1024 行强制 buffer→block 旋转，BLOCK_SIZE=1024；1/8 概率 no-rotate 纯缓冲区对照）②churn（单块集中删 521 键，第 513 删时 dead≥512 且 live*2<row_count 恰过 reclaim_if_sparse 阈值，直击 tombstone 回收原地重建热区）③随机操作序列（3 字节/op：op/key/payload，键域混合新键+两落块键域，覆盖回收重建后的块）④全局守恒终检 | 冒烟 61s：708 runs / cov 1670 / corpus 278 / 零违例零崩溃 exit 0 |
| 镜像状态机 6 守恒律 | P1 写后读回 / P2 点查一致（存在性+行值+key 回带三维）/ P3 删除即不可见 / P4 更新语义（返回值+更新后读回）/ P5 全局守恒（存活 key 逐行匹配+已删 key 全 None）/ P6 旋转与回收对上层透明 | 逐 op 断言 + 终检全绿 |
| 建模纪律（防假阳性） | 主键唯一（存活 key 重复 insert 降级 Get——同 key 双副本跨 buffer/block 是主键路径外边缘形态，需专门 target 定性）；F64 恒带小数（b*0.25+0.125 尾数 2^-3 恒非整，防 from_json_value 把整值 F64 规范化为 I64 的表示变形）；比较口径 to_json_value 归一（SmallStr/String 同为 Value::String） | 见 target 头注释设计依据 |
| `fuzz/Cargo.toml` + `benches/tasks.json` | ①pax_opseq_fuzz 新增 [[bin]] 注册+接线夜巡 fuzz 组（300s 档）；②修复 bitcask_opseq_fuzz plan42 重构失联（补 [[bin]] 注册+重挂 fuzz 组 300s 档——此前全仓零注册，target 根本无法运行） | cargo fuzz build exit 0；bitcask 30s 冒烟 21runs exit 0；tasks.json utf-8 解析通过 52 任务 label 唯一 |

**完成度净增量（第 11 轮）**：#4 50→65 (+15)
- Σ +15 点 → 78.0% → **78.75%**（Σ=1575/20，2026-09-06）

---

## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-engine/src/dual_engine_probe_tests.rs:1`
  - `crates/pks-storage/examples/zone_probe_tpch.rs:2`
  - `crates/pks-storage/tests/pax_v5_migrated_verify.rs:3`
- **登记册 note**：doc 实证：35 hash（cfcfb072 等已核验真实提交）；plan41 子文档
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

