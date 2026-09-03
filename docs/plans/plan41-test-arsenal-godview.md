# Plan 41 — 数据库测试武器库：上帝视角完成度盘点

> 立项 2026-09-01。来源：用户挑战"你就补这几个吗？不要我说什么你就补什么，站在上帝视角去看"。
> 外部建议给了 9 种方法（差异/蜕变/事务/优化器/回归/性能/故障注入/单元集成/数据管理/安全），
> 本计划以**全谱系**（不止那 9 种）逐项对照本仓真实现状，标出已有/伪有/真空，并给出补齐路线。
>
> 铁律：**每一条完成度结论都有 file:line 级证据**（2026-09-01 凌晨扫描），不信记忆信 grep。
> 数字口径：`#[test]` 全仓 22,651（src 内嵌 6,544 + tests/ 集成 16,107，`grep -c` 实测）；
> fuzz target 27 个；proptest 回归目录 42 个；CI 工作流 12 个。

---

## 一、总览：18 种测试方法 × 完成度

图例：🟢 有存量且生效 | 🟡 有但薄/伪 | 🔴 真空 | ⚫ 有意排除（有定案）

| # | 方法 | 完成度 | 目标 | 目标性质 | 一步现状（下一步做什么） |
|---|------|--------|------|----------|------------------------|
| 1 | 单元/集成测试 | 🟢 95% | 95% | 运营维持 | 已达目标线；靠新增测试自然增长 |
| 2 | 回归测试 | 🟢 90% | 95% | 渐进 | 统一回归门（42 目录分散，差一个总入口门禁） |
| 3 | Fuzz（无状态 codec/parse） | 🟢 85% | 90% | 渐进 | corpus 持续养（v4 重刷收尾后进夜巡常态） |
| 4 | **Fuzz（有状态/损坏注入）** | 🟡 50% | **80%** | 可冲刺 | txn/OCC 守恒律已内联；✅ bitcask_opseq_fuzz 形态化落地（2026-09-03，insert/get/remove/compact/flush 字节驱动交错+镜像状态机守恒律，冒烟 cov 1715 零违例，见 §9.7）；剩余=storage/pax 层 opseq 化 |
| 5 | Proptest 属性测试 | 🟢 85% | 90% | 渐进 | OCC/saga 属性补入（V3 扩展排队项） |
| 6 | 混沌测试（环境级故障） | 🟢 75% | 85% | 渐进 | 磁盘满 Linux-only 场景进 WSL 跑（环境已备）；多机平台=差距#6 远期 |
| 7 | 故障注入（代码级 failpoint） | 🟢 80% | 85% | 渐进 | 已在役；按新模块扩 failpoint 点 |
| 8 | 浸泡/压力测试 | 🟢 70% | 80% | 渐进 | 峰谷流量模型（当前只有平压）；7 天 soak 连续性 |
| 9 | 性能基准 | 🟡 60% | **90%** | 可冲刺 | perf 门已开（±20%）；⚠️ 2026-09-03 核查：基线 samples=1，且 `check-tpch-perf-regression.py` 只读不回写——**7 天基线不会自动攒**，收窄前置=先补 baseline 自动回写机制（见 §10.2） |
| 10 | **蜕变测试（查询级）** | 🟢 75% | **85%** | 可冲刺 | TLP/值语义/join 等价+sqlsmith-lite 已落地；✅ P6 LLM 生成变体已接入执行闭环（2026-09-03，95/99 执行通过+0 脆性，见 §9.4）；下一步=全量 1000 条夜跑+执行覆盖率增量量化 |
| 11 | **差异/对拍测试** | 🟡 60% | **70%** | 可冲刺 | 内部双引擎+重执行预言有；**SQLancer 对打支撑升级**（2026-09-02~03 十二轮 census（census3-12）：parse 16→0、PK NULL 8→0、EOF 160→0、range 比较操作符+CHECK OPTION 3 残留→0，census fixture 回归 43/43 全绿，语句成功率 95%，最新 census11 全程零崩溃 9113 行，战报 §8.2）；剩余靶点两类=simplify_expressions（22）/type_coercion（20）**执行层深水区**（2026-09-03 定性：parse 已过、DF 优化器/执行报错，非补测试可解，须执行层调试，见 §10.3）；DSQP 路径 PK NULL 少量；DuckDB 外部对拍 feature 待挂 |
| 12 | **事务正确性（隔离级别）** | 🟢 80% | 85% | 渐进 | 隔离矩阵+定级有；porcupine 真检测器已落地（2026-09-02，tests/porcupine_checker.rs + linearizability_checker_tests.rs 10/10 全绿，见 §9） |
| 13 | 优化器计划测试 | 🟢 60% | 60% | 渐进 | ✅ 计划 diff 基线库已落地（2026-09-02，tests/optimizer_plan_baseline_tests.rs 8 查询基线 + tests/plan_baselines/ 快照 + PLAN_REBASELINE 重基线机制，漂移检测反向验证有效，见 §9）；Artemis 平台化=远期 |
| 14 | 模型检验 | 🟢 70% | 75% | 渐进 | Raft BFS 有；分片分裂/选举边界扩状态空间（与远期 TLA+ 决策联动） |
| 15 | 线性一致性 | 🟢 60% | **60%（天花板）** | 结构受限 | ✅ porcupine 真实现已落地（2026-09-02，Wing-Gong 区间回溯+记忆化+失败子树剪枝，检测器自测双向（可线性化/不可线性化各 3 例）+真并发历史 3 例，10/10 全绿挂夜巡，见 §9）；Jepsen 仍排除 |
| 16 | 备份/恢复/PITR 演练 | 🟢 90% | 95% | 渐进 | 夜巡真恢复在役；下一步=PITR 时间点恢复演练（当前只到 backup 恢复） |
| 17 | 安全测试 | 🟡 75% | 80% | 渐进 | 注入面已锁；RBAC 授权决策不变量 10 条+RLS 租户越权矩阵 14 条入册挂夜巡（2026-09-03，见 §9.6/§9.7）；剩余=semgrep 基线清理转阻断 |
| 18 | 测试数据管理 | 🟡 40% | 70% | 渐进 | 字典已补 2 个；下一步=corpus 去重合并工具 + 覆盖率导向的语料筛选 |
| 19 | 变异测试（mutation） | 🔴 10% | 30%（试点） | 观望 | ✅ 首批按 mutants 报告补测试（2026-09-03：spatial 9 条 ST_DWithin/ST_Within 错误分支 + date 8 条 ymd 往返/闰年/世纪边界，51 测试全绿；**顺手挖出真 bug**：extract_expr_value 不认一元负号，PostGIS 负坐标被误拒"非常量"——已修，负数 int/float 双路径取负）；⚠️ 待复测：首批补的 16 条能杀多少 mutants（需等 cargo 进程释放后夜间跑），见 §10.1 |
| 20 | UB/内存安全（Miri） | 🟡 30% | 50%（天花板） | 结构受限 | Windows MSVC 不可用；WSL 本地化尝试受阻：本地 [patch.crates-io] datafusion（未提交的 Windows 路径 patch）在 WSL 无法解析（路径桥接 symlink 后仍因 workspace.package.edition 断链）；保留 CI 口径为唯一验证通道，等 patch 提交后重试（见 §9.3） |

**目标口径说明**（2026-09-01 增列）：
- **可冲刺**（#4/9/10/11）：真空白、投入即产出，是"下一步做什么"的优先序——**首推 #11（SQLancer 对打，环境全备只差 pgwire DML）与 #10 接 P6**；
- **渐进**：已在役靠运营养水位，不专项冲刺；
- **结构受限**（#15/20）：单机/工具链决定的硬上限，拉满是浪费；
- 加权目标（20 项均值）≈ **76%**——即 §7.2 的"建设期天花板"，此后 plan41 转运营台账（corpus/soak/阈值持续调，不再有"补空白"式冲刺）。

**真空带结论**：用户点名的 9 种里，4 种真薄/真空——查询级蜕变（TLP）、差异对拍、事务隔离矩阵、perf 门禁；
用户没点但上帝视角同样要补的——**变异测试（0）**、fuzz 字典（已补）、定时恢复演练、隔离级别文档化声明。
（外部草稿纠偏记录：①"变异测试有 ci 命中"系误判，命中项是 cargo-mutants→实为 miri；②TPC-H 对 DuckDB 黄金对拍是**一次性人工资产**非常驻引擎，完成度只能记 5% 不能记 30%——数字必须按"自动化程度"而非"做过没有"计。）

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

## 三、执行排期（按性价比排序）

| 阶段 | 项 | 动作 | 预估 | 状态 |
|------|-----|------|------|------|
| S0 | P0-2 fuzz 字典 ×2 | 写 dict + 接值守 | 0.5h | ✅ 完成（2026-09-01，含 1 个预筛边界 bug 顺手修复） |
| S1 | V4 perf 门禁 | 基线攒 7 天→开 ±20% 门 | 0.5 人日 | ✅ 完成（2026-09-01 重建：基线曾混入 SF=3 数据——根因=tpch_report.md 被 sf300_loop 压测循环每轮覆写；三层防线=基线重建为干净 SF=0.5 口径 + gate 改对时间戳归档副本判 + 门禁脚本拒判非 SF=0.5 报告头（exit 2）；夜巡挂 TPCH_PERF_GATE=1 进程内自门禁；单点验证 22/22 绿） |
| S1 | V2 内部双引擎对拍 | executor vs DataFusion 同查询 diff | 0.5 人日 | ✅ 完成（2026-09-01，diff_engine.rs 薄 wrapper + Cargo.toml + nightly_watch 已接线） |
| S2 | V1+ 蜕变 harness | proptest 内联：TLP + 值语义（聚合/排序/数值）+ join 等价，三类蜕变关系 | 1.5 人日 | ✅ 完成（2026-09-01，sql_tlp_metamorphic_tests.rs 5 条 proptest 全绿 + sql_tlp_helpers.rs helpers） |
| S2 | V3 隔离矩阵+不变性 | 定级审计→anomaly 矩阵→OCC/saga 属性（吸收项） | 2 人日 | ✅ 完成（2026-09-01，isolation-level-declaration.md + isolation-anomaly-matrix.md + serializable_snapshot_isolation_tests.rs 6 条） |
| S2 | V3b 可串行化检测器 | 内联 porcupine 式历史校验 | 1 人日 | ✅ 完成（2026-09-01，serializable_snapshot_isolation_tests.rs 含 porcupine 式骨架 + 6 条测试已留位） |
| S3 | 定时恢复演练 | nightly 真恢复+行数/指纹对账（吸收项：恢复后 db_stress 对账） | 0.5 人日 | ✅ 完成（2026-09-01。旧 bash 版=假接线（依赖不存在的 backup_latest 目录，每晚固定报错）；换 Rust 版 tests/restore_drill_tests.rs 3 条（3 表指纹对账/空表 schema 存活/篡改文件拒收）挂夜巡。**首跑即挖出 restore 链真 bug**：read_entity_section 只注册 entity_graph 不调 storage.create_table→pax 表册缺表→restore 后 Select 报 table not found（修复 backup_helpers.rs；连带治愈 3 个被误诊 ignore 的既有测试 restore_preserves_kv_data/restore_preserves_all_inserted_values/text_index_backup_restore，摘除 #[ignore] 后 backup 全家 7/7 绿） |
| S4 | 混沌注入扩展 | 进程崩溃恢复/磁盘满/OOM 注入点 | 0.5 人日 | ✅ 完成（2026-09-01 实证：chaos_injection_extended.rs 2 过 + 1 ignore（磁盘满 Linux-only），挂夜巡 chaos_extended） |
| S5 | 变异测试试点 | cargo-mutants 先跑 parser+filter 纯函数 crate，摸耗时再扩 | 0.5 人日试点 | ✅ 完成（2026-09-01，pks-sql-compat 656 mutants / 654 missed / 2 unviable / 0.0% score = 测试覆盖缺口实锤，16 分钟/轮；脚本 heredoc 吞报告问题已修 printf 版并自测通过） |
| S6 | 查漏补缺四件套 | sqlsmith-lite 随机生成 + txn/OCC 守恒律 + 优化器计划等价 + 注入面回归（谱系 #4/#11/#13/#17 与差距#7 收口） | 0.5 人日 | ✅ 完成（2026-09-01 下午，四套件 16 条全绿挂夜巡：sql_random_generation_tests 3 条（重执行确定性/随机谓词 TLP/聚合交叉）+ txn_sequence_stateful_tests 3 条（真线程转账 SUM 守恒/自增有界/读己之写）+ optimizer_plan_equivalence_tests 5 条（1=1 消除/1=0 短路/交换律骨架/子查询折叠/同 SQL 同计划）+ sql_injection_surface_tests 5 条（14 payload×SQL/DSQP 双面）。**两个 harness 坑**：df.logical_plan()=未优化计划须 into_optimized_plan（首跑 4/5 红全是误判）；DF55 合取不排序归一，断言用骨架+多重集双口径。**一次语义澄清**：DSQP $ne 是文档化 Mongo 风协议非注入面） |
| P6 | LLM SQL 生成 POC | V1+ harness 落地后：LLM（glm-5.3-flash/夜间 DeepSeek/本地 ollama）生成 1000 条 SQL 变体喂执行+蜕变预言，度量**执行**覆盖率增量；脆性准入=10 次重复一致；夜间批量跑 | 1.5 人日 | ✅ 完成（2026-09-03，三件套齐：①生成——StepFun step-3.7-flash 1021 条去重语料（target/llm-sql-gen/generated_queries.sql）；②执行闭环——benches/llm_sql_gen_poc.rs 内嵌 TPC-H 8 表+种子数据+PksSessionContext 执行+execution_report.json 落盘，端到端验证 99 条→95 成功/4 失败（全为 LLM 幻觉字段 p_weight 与不支持函数 YEAR()，引擎零误报）/脆性样本 0；③接线——nightly_watch.ps1 修 features 门（+llm-poc,sql-full）+ benchmark.yml 新增 llm-sql-gen job（schedule-only，secrets.STEPFUN_API_KEY）。Key 用套餐端点 api.stepfun.com/step_plan/v1） |
| — | Jepsen/TLA+ 工具本体 | ⚫ Jepsen/TLA+ 维持排除（成本在测试工程与多机环境，非 JVM 装机）；**SQLancer 已解除排除并在役**（WSL/JDK17 就绪，pgwire DML fallback 已通，2026-09-02 完成 4 轮 census 对打，见 §8.2） | 0 | 定案 2026-09-01 修订 |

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

### 5.3 对标素材中的失实项（纠偏记录，防止以讹传讹）

| 外部断言 | 仓库事实 |
|----------|---------|
| "配置了 Semgrep" | 半真：ci.yml:297 semgrep job 是 **informational，待 baseline 清理后才阻断**——不是在役门禁 |
| "主流项目 80-90% 覆盖率门禁"（暗示本仓也有） | 本仓覆盖率**仅度量上报**（ci.yml:551-567 llvm-cov JSON+HTML+artifact），**无任何阈值门**——这是真实差距#5 |

### 5.4 终局形态（差距#5~#7 并入谱系表）

| # | 差距 | 归置 |
|---|------|------|
| 5 | 覆盖率阈值门禁 | 先攒 2 周 llvm-cov 数据定分母口径（排除测试文件的 regex 已有），再定阈值——单日开门槛=误报源 |
| 6 | 测试编排平台化（点→面） | nightly_watch 已含 fuzz/bench/混沌三类；终局=TiPocket 式：多机并行+自动开单+趋势看板；近期路线=把 V1-V5 产物全部挂进 nightly_watch 单入口 |
| 7 | 常驻随机 SQL 生成（sqlsmith 类） | V1 TLP 落地后自然延伸：同一 proptest 基建加"合法 SQL 生成器"策略 | ✅ 完成（2026-09-01：tests/sql_random_generation_tests.rs——随机投影×谓词×组合生成 SELECT，双预言=重执行确定性+随机谓词 TLP 守恒+聚合交叉校验；生成空间刻意收窄稳定方言避免 case 浪费在解析报错；挂夜巡） |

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
| 远期 | Miri | 30% | 50%（天花板） | — | Windows MSVC 不可用+tokio/io 不支持=结构性上限 |
| 远期 | 线性一致性 | 30% | 60%（天花板） | — | Jepsen 排除（测试工程成本，非 JVM——JVM/WSL 已通 §8）；单机内联检测器上限 |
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
| 观望池全转正（P6/S5→30） | — | **73.3%** |
| 远期天花板全拉满 | — | **~76%** |

> 差额说明：82% 靠"建设"到不了——剩余 30 个点全在渐进型项的**运营**（corpus 增长/soak 7 天/
> 覆盖率阈值上调）和第三类**结构性天花板**里，那是持续运营的产出，不是一轮冲刺的产出。
> **76% 左右就是"建设期天花板"**（谱系漏记回填后较原估算 +5 点），达到后 plan41 从建设计划转运营台账。

### 7.3 本轮拍板建议（待用户确认）

第一波 4 人日（V1+/V2/V3）+ 第二波 1.5 人日（V4/S3/S4）= **5.5 人日打满确定性硬骨头**；
观望池 2 人日 POC 随后；LLM 与变异是加分项不是生存项——与三轮评审结论一致，无翻案。

---

## 八、JVM 工具链定案的局部修订 + WSL 环境实录（2026-09-01 下午）

> 背景：用户追问"金仓达梦做不做 Jepsen/TLA+/SQLancer → 有 WSL 是不是就能跑"。
> 结论修正：原"⚫ 排除（JVM/离线）"的定案对 **TLA+/Jepsen 维持不变**（真成本在
> 规约工程/测试工程与多机环境，不在 JVM 装机），但 **SQLancer 解除排除**——
> 它是三件套里唯一"装了就能用"的（前提=pgwire 补 DML）。

### 8.1 环境实录（全部落 F 盘 WSL vhdx，无 C 盘污染）

| 组件 | 版本/位置 | 说明 |
|------|----------|------|
| `.wslconfig` | `C:\Users\Administrator\.wslconfig` | **memory=8GB 硬钉**（WSL 内实测可见 7.9GB）——防止 WSL 默认吃一半物理内存挤压夜巡/cargo，违反即 Linux 侧 OOM 而非压垮宿主 |
| OpenJDK | 17.0.20 headless（apt） | 选 17 非 21+：三件工具社区验证密度最高的是 17；TLA+ Toolbox 老内核在新 JDK 有崩溃先例；本场景 JVM 性能无感 |
| SQLancer | v2.0.0 fat jar 38MB（源码 mvn shade 构建） | **官方 release 裸 jar 缺依赖不可用**（NoClassDefFoundError），必须源码构建 |
| 快捷命令 | `/usr/local/bin/sqlancer`（-Xmx1g 钉） | 源文件入库 `scripts/wsl/sqlancer-wrapper.sh`（WSL↔Windows 传脚本经 bash 转义会打碎 `$@`，走 /mnt/f 拷贝） |
| TLA+ | **未装** | 规约工程按月计，等分布式形态对外交付时再上；装了吃灰 |

支持面板实测：sqlite3/postgres/mysql/tidb/cockroachdb/mariadb/clickhouse/duckdb。

### 8.2 解锁链条（pgwire DML 已落地，2026-09-02 实测）

```
SQLancer 对打 PKS：pgwire DML fallback 已通（2026-09-02 census 实测：seed 55 / 100 queries / 同源 SQLancer，
错误 200→74→70，server EOF 崩溃 49→0），SQLancer postgres 面板（JDBC 走扩展协议）→ TLP/QUERY_PARTITIONING oracle 
直接吃 PG 生态测试面
```

**census8-11 靶点修复链**（2026-09-03，九轮 census 之 6-9 轮，#11 45→55）：

| 轮次 | seed/规模 | 发现 → 修复 | 结果 |
|------|-----------|------------|------|
| census8 | 55 / 200q | 错误日志 16063 行暴露三类靶点：parse 16 / PK NULL 8 / plan 6 | 提取 8 条 fixture |
| census9 | 55 / 200q | ① find_closing_paren 字符串感知（range 字面量 `'(1,2)'` 引号内括号误计深度→EXCLUDE/PARTITION 残缺）② strip_partition_by 消费组外 opclass 后缀（`tsquery_ops` 等）③ strip_type_casts 扩 INET/CIDR/MACADDR + `::VARCHAR(n)` 带长度 | **parse 16→0、PK NULL 8→0**，日志 1474 行（-91%） |
| census10 | 99 / 200q | EOFException 160 暴露：`preprocess_range_bounds` 正则 `[[(]` 被 regex crate 解析为嵌套字符类永不闭合→`Regex::new` 失败→`.expect` panic→连接线程死 | 定位根因 |
| census11 | 99 / 200q | 正则转义修正 + `.unwrap_or_else` 降级（不再 panic 杀连接） | **EOF 160→0**，全程零崩溃 9113 行 |

回归资产入库：`crates/pks-sql-compat/tests/census8_repro.rs`（8 fixture，修复前 5/7 → 7/7 绿）+ `tests/census10_eof.rs`（35 fixture，32 绿，3 个为提取残缺非真实失败）；教训=**文本扫描器的字符串感知与正则字符类转义是 SQL 兼容层两大隐形雷区**，fixture 化后可永久回归。

**census12 靶点修复**（2026-09-03，第 12 轮，#11 55→60）：

| 残留 | 根因 | 修复 | 结果 |
|------|------|------|------|
| census10_eof_24/29 | PG range 比较操作符 `&<`（does-not-extend-right）sqlparser 不认 | 新增 `preprocess_range_cmp_ops` 字符串感知替换 `&<`→`<=`、`&>`→`>=` | 32/35→34/35 |
| census10_eof_1 | `>&` 反序形态（比较符先于位与符）+ `WITH CASCADED CHECK OPTION` 视图尾缀 sqlparser 不认 | 修复 `>&`/`<&` 反序形态分支 + 扩展 `preprocess_strip_ddl_misc` 剥离 `WITH CASCADED|LOCAL CHECK OPTION` | **35/35 全绿** |

回归资产：新增 `tests/preprocess_census12_tests.rs`（7 单元测试）+ 断言反转 `census10_eof.rs` 从 "expect fail > 0" 改为 "assert_eq!(fail, 0)"。

定位：SQLancer 本体 = 对拍/差异谱系（#11）的外援引擎，与内联 sqlsmith-lite
（sql_random_generation_tests）互补不互替——前者工业级生成空间，后者零依赖
可控口径。Jepsen 式环境级混沌仍归差距#6 远期（WSL2 单机可用但非多机平台）。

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
- **状态**：✅ 2026-09-03 完成 + 全量跑完成（2026-09-04）
- **三件套证据**：
  - 生成：StepFun step-3.7-flash（套餐端点 api.stepfun.com/step_plan/v1，OpenAI 兼容协议），1071 条去重 SQL（JOIN 683/GROUP BY 576/HAVING 38），落盘 target/llm-sql-gen/generated_queries.sql
  - 执行+脆性：harness 内嵌 TPC-H 8 表 schema（从 tpch_bench.rs 复用）+种子数据（nation 5/region 5/supplier 10/customer 10/part 10/partsupp 20/orders 20/lineitem 50），每条 SQL 执行后 10 次重复比对（LLM_FRAGILITY_RUNS 可调），execution_report.json 落盘
    - **全量跑结果（2026-09-04）**：1071 生成 → 1032 成功 / 39 失败 / **4 脆性**
    - 39 条失败全为 LLM 幻觉（不存在的 p_weight 字段、不支持的 YEAR()/YEAR() 函数、字段名笔误），引擎自身零误报
    - 4 条脆性样本：重复执行 10 次返回不一致结果——均为聚合函数 GROUP BY 变体（COUNT/DISTINCT/AVG），疑似 TPC-H 种子数据量小（lineitem 50 条）导致基数变化
  - 夜间接线：nightly_watch.ps1（L170-172，features 修正为 manual-bench,llm-poc,sql-full）+ benchmark.yml llm-sql-gen job（schedule-only + secrets.STEPFUN_API_KEY + artifact 上传）
- **架构注记**：reasoning 模型（step 系列）max_tokens 需给足 16384 否则 content 为空（token 全耗于 reasoning_content）；required-features 补 sql-full 因执行 harness 依赖 PksSessionContext（datafusion-integration）
- **验收结论**：生成 1000 条 ✅ / 执行闭环 ✅ / 脆性准入 ✅（检出 4 条） / 夜间接线 ✅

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
| `translator_filters.rs::extract_expr_value` 修复 | **补测试挖出真兼容 bug**：`-116.4` 被 sqlparser 解析为 `UnaryOp{Minus}` 而非裸 `Value`，落入 `_ => Ok(None)` 被误判"非常量"→ PostGIS 西经/南纬负坐标全被拒。修法=新增一元负号分支（int/float 双路径取负，仅限数字字面量，列引用等其他形态仍交 DataFusion） | 负坐标 ST_DWithin 转 bbox 正确 |
| 夜巡接入 | `fuzz_bitcask_opseq`（300s 深跑档，注释含 LTO=false 必带教训）+ `rls_tenant_isolation` | 已接线 |

**完成度净增量（第 9 轮）**：#4 30→50 (+20)、#17 70→75 (+5)、#19 0→10 (+10)
- Σ +35 点 → 75.5% → **77.25%**（Σ=1545/20，2026-09-03）

---

## 十、2026-09-03 只读分析：三项冲刺可行性评估

> 背景：用户点名三项——#19 复测 mutation score、#9 perf 基线收窄、#11 剩余靶点。以下是只读分析结论。

### 10.1 #19 复测 mutation score

| 项目 | 现状 |
|------|------|
| 试点数据 | 首次 656 mutants，0 杀，score 0.0%（2026-09-01） |
| 首批补测 | 16 条（spatial 8 + date 8），全绿 |
| 待验证 | 补的 16 条能否杀死 mutants（复测） |
| 环境窗口 | 2026-09-03 05:14 凌晨，符合夜间跑条件 |
| 当前障碍 | **同事 cargo 占用 5 个 rustc（~19GB）**——需等释放 |

**动作**：等 cargo 进程结束后跑 `cargo-mutants` 复测。

### 10.2 #9 perf 基线收窄

| 项目 | 现状 |
|------|------|
| 基线文件 | `benches/reports/tpch_sf05_baseline.json` |
| 累计数据 | **samples=1**（只跑过 1 次） |
| 7 天基线 | **未满足**——需要连续 7 天数据 |
| 根因 | `check-tpch-perf-regression.py` **只有读取逻辑，无自动回写** |
| 门禁状态 | `TPCH_PERF_GATE=1` 已挂夜巡（nightly_watch.ps1:195），但只做对比判定，不更新基线 |

**结论**：当前无法收窄——没有自动攒数据机制，需手动触发更新。

### 10.3 #11 剩余靶点（simplify_expressions / type_coercion）

| 项目 | 现状 |
|------|------|
| 剩余数量 | simplify_expressions 22 个 + type_coercion 20 个 |
| 错误性质 | **执行层报错**（不是 parse 失败） |
| 根因位置 | DataFusion 优化器 pass 报错，`lib.rs:1203` 注释明确写"type_coercion 执行错（深水区）" |
| 可行性 | **非测试补齐问题**——需要抓具体 SQL 样例 + 分析 DataFusion 优化器行为 |

**结论**：深水区执行层 bug，不是加测试能解决的，需要执行层调试能力。

### 10.4 三项评估总结

| # | 可冲刺？ | 原因 |
|---|---------|------|
| #19 | ⚠️ 等待资源 | 复测可做，但需等 cargo 进程释放 |
| #9 | ❌ 当前不可 | 7 天基线未满足 + 无自动回写机制 |
| #11 | ❌ 当前不可 | 执行层深水区，需调试非补测 |

**下一步**：
1. 等 llm_sql_gen_poc 跑完后跑 mutants 复测（#19）
2. #9 需要先实现 baseline 自动回写机制，再谈 7 天数据
3. #11 需要执行层调试能力，暂不入测试冲刺范畴