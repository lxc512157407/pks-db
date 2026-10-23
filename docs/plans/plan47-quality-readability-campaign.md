# Plan47 — 夜窗质量与可读性战役（GLM 免费窗 9/3–9/20）

> 日期：2026-09-05 立项（夜窗 04:20 首批）｜状态：B1 ✅ B2 ✅ B5 ✅（B2/B5 纯文档+CI yaml，编译门豁免）；终验回填（2026-09-24）：§2 台账 B4 系列/交互批次/A1 层/V2 层亦已 ✅（含 OCC 丢失更新三连修复等正确性战果），状态行此前偏保守未同步
> 来源：用户指令（2026-09-05）——"9/3–9/20 每夜 23:00–9:00 glm-5.3-flash 免费，利用免费窗，
> 按业务流程从端到端/注释等各层面提高代码质量与人工可读性，避免人工屎山。"
> 定位：五债（AUDIT-SOP §9）的常态化夜窗巡检 + 活性文档可读性提升。**不是重构战役，
> 不碰同事 WIP，不改写历史快照文档。**

## 0. 现状锚点（2026-09-05 普查）

- **LLM 驱动 E2E 基建在本仓库不存在**：全仓无 `E2E_MODEL`（含 git 历史搜索）；用户指令中
  该词所指基建属其它仓库或待建。本仓库最接近资产 = `benches/llm_sql_gen_poc.rs`
  （`LLM_PROVIDER`/`GLM_API_KEY`/`GLM_MODEL` 接线先例，plan41-sprints.md §三排期表 P6 行；原 plan41-test-arsenal-godview.md:123 已拆分归档）。
  现有端到端资产：tests/ 下 8 个 `*e2e*_tests.rs` 集成测试 + `tests/slt/` SLT 驱动正确性
  E2E + `test_fixtures/test_e2e.py`（SDK 级）+ `docs/test-scenarios/` 12 场景 md。
  → 本战役主线先落"门禁巡检 + 活性文档对账 + 测试可读性"；LLM-E2E 基建立项列 B4 待拍板。
- **机械脚本三件套已存在**：`scripts/check-unimplemented.sh`（今日 0 违规）、
  `scripts/check-comment-density.sh`、`scripts/check-test-naming.sh`。
- **同事活跃线**（避让对象，动文件前 `git status --short` 动态复核）：plan46-long-file-split
  （`hooks/adapters.rs` 2497 行 → `adapters/` 目录 14 文件）+ SLT 正确性回归 + soak v8。

## 1. 五债门禁基线（2026-09-05 全仓核验，§9 修正后口径）

| 门 | 基线 | 备注 |
|:--|:--|:--|
| 1 注释撒谎 | 0（`src/ + crates/` 全仓口径） | 门禁命令已修正——原指向已删文件 `src/error.rs`/`src/mcp/server/mod.rs`，**门禁空转**（0 是文件没了，不是内容干净） |
| 2 错误链拍平 | 0 违例 / 19 处合法 `StorageError(format!)` | 原命令只扫 `src/` 属范围失真，已改全仓口径 |
| 3 bughunt 命名 | 0 | — |
| 4 skeleton | 0 | `check-unimplemented.sh` 同日 0 违规 |
| 5 性能基线 | `benches/reports/duckdb_compare.md` 存在 | — |

已失效豁免句一并清理：`write_journal_entry` 已改型 `PksResult<()>`（`crates/pks-storage/src/saga/executor.rs:102`）。

**根因教训**：门禁命令写**具体文件路径**会随重构腐烂（本次两门同时空转即是实证）；
新门禁一律指向**模式 + 目录**，范围写全仓口径。

## 2. 批次台账（append-only，夜窗每批一行）

| # | 批次 | 范围 | 状态 | 验证口径 |
|:--|:--|:--|:--|:--|
| B1 | `hooks/adapters.rs` → `adapters/` 旧路径引用修复 | 15 个活性文档 28 处（AGENTS/README 双语/CONTRIBUTING 双语/architecture×11/plugin-market 清册表/ownership-rls 双文档/hook-system-design/AUDIT-SOP 门1门2/patents 01·03·04·06）| ✅ 2026-09-05 | 纯文档批次，编译门豁免（0 编译单元触及，台账留痕）；顺带修正 **CdcHook 挂载点 on_batch→after_wal**（源码覆写 + architecture.md 双证，plugin-market 原表撒谎）；插件清册 17 个 `impl PksHook` 逐符号核验落点 |
| B1 有意不碰 | 同事 blast radius + 历史快照 | `crates/pks-engine/Cargo.toml:52`（hooks 线）、`crates/pks-mcp/src/http_security.rs:225`（脏文件）；`docs/audit-reports/`、`docs/plans/plan31/37/46`、`docs/reports/20260825-todo.md`、`src/docs/todo-new.md`（历史记录不改写）| 挂起待 plan46 落地后回补 | — |
| B2 | docs/features 锚点漂移修复 | 9 份 features 文档 11 处 `src/` 老简写改为 crate 规范路径（crdt/saga/ttl/sandbox/adaptive-cache/learned-index/agent-memory/ownership-rls/token-identity-map）；逐个 find+符号核验真身；token-identity-map §3.3 标题按事实改写（`src/auth/jwt_middleware.rs` 系当年备选方案从未创建，实际落位 http_security.rs 提取 Bearer → adapters/jwt.rs JwtAuthHook） | ✅ 2026-09-05（**2026-09-06 复扫补漏 1 处已修**：pg-wire.md:5 `src/pgwire/` → `crates/pks-pgwire/`——原"仅剩 pipeline.md"复扫结论失实；pipeline.md 指向根 `src/storage/pipeline.rs` 属有意保留不变） | 纯文档批次；验证=features 全量锚点复扫。`src/...` 简写是 crate 拆分前遗留，deep-dive/ 等其余目录留 B2' 处理 |
| B2 有意不碰 | 根 src 实体锚点 | `docs/features/pipeline.md:5` 指向根 `src/storage/pipeline.rs` 为真实实体代码（非 shim），不改 | — | head 验证非转发 |
| B2' | deep-dive 锚点活性扫描与修复 | 普查 16 文档 45 个 .rs 锚点：16 OK / 29 STALE，其中 **30 处命中集中在历史快照**（DSQP_ALIGNMENT_REPORT 17/PLAN 7/papers 6，按政策不改写）；活性文档欠账仅 3 份 7 处已全修：search-engine×6（BM25 真身已分家——索引/评分/RRF 在 `crates/pks-fulltext/src/bm25/`、HybridSearcher 在 `crates/pks-vector/src/storage/bm25/`，文档写明双家）、storage-engine×1（bloom→pks-bitcask）、ai-capabilities×2（sandbox→pks-storage、crdt→pks-bitcask）；显示文本与链接 href 同步修 | ✅ 2026-09-05 | python 全量复扫=活性 deep-dive 失效锚点 0。**方法沉淀：锚点普查用 python（os.path.isfile）勿用 MSYS `[ -f ]` 管道——同事高负载编译下出现过整批瞬时误判 STALE 的 cygheap 边缘症状** |
| B3 | ~~E2E 测试模块头补注释~~ **前提不成立，改scope** | 2026-09-05 实测：tests/ 8 个 `*e2e*_tests.rs` 全部干净且**都已有 `//!` 中文模块头**（plan41 测试武器库遗产）——原设想无活可干。改scope为「`docs/test-scenarios/` 12 场景 md ↔ 实现对账」，排入夜窗 automation 队列 | 改scope 2026-09-05 | **教训：批次动手前先抽样验证前提，别按假设排活** |
| B4 | **LLM-E2E 合并战役**（2026-09-05 用户拍板：不做二选一，类型合并；设计见 §2.1） | **生成层+执行端+A3 事务层三段入库**：生成层 `b5c91a7d`；执行端 `62af1e54`（编译/lint/重放三绿）；A3 事务层 `188808ae`（runner 事务线程化：begin 捕获服务端 txn_id→via 携带→commit/rollback 消费；**rollback 撤销/in-txn 读己之写/commit 持久化/upsert 双语义全部验证通过**）。**🔴 正确性发现（今夜战果之冠）**：`188808ae` 登记——事务内执行过点查后，rollback 对扫描路径生效但**主键点查仍返回已回滚行**（幻影 `_pks_uid:Null`）；最小四步序列 `begin→insert→select(事务内)→rollback→select(点查)`，无事务内读则正常→根因指向**事务内读入查询缓存、回滚未失效**（P2 双缓存投毒同族）；独立复现 `tests/txn_rollback_pk_phantom_repro.rs`（#[ignore]，三证：scenario 两轮+独立 repro）；**修复归属 transaction.rs/pax_table_scan.rs/cache fingerprint=同事 WIP 区，登记待协同，禁改 fixture 掩盖**。接线守卫 `faeb3100`。**下一步队列**：①夜窗量产 A4 场景（需 GLM_API_KEY）；②A2 程序化扩；③A5 对抗输入；④A1 接 TLP+DuckDB 差分；⑤🔴bug 修复协同（摘 repro ignore 转回归）——**2026-09-05 晚已由 plan41 侧顺手完成**（用户质疑"只挂账不修"后动手）：`8e80925e` execute_rollback 用 take_workspace 取表名后 invalidate_table+bump_generation（与 COMMIT 路径 transaction.rs:330-337 对称，根因=事务内 SELECT 把工作集视图写入结果缓存、ROLLBACK 未失效）。**验证三绿**：phantom_repro 摘 ignore 前复跑转绿 ✅；a3_transaction_atomicity 场景转绿 ✅（a4 重放 11 FAIL→10 FAIL）；bench 侧同步二修：txn_begin 捕获 transaction_id + via 携带（per-thread 事务隔离，对齐 with_txn 模式）。**🔥 追加战果（2026-09-06 凌晨，`3b45f28d`）——上段"高冲突率预期行为"归因已被推翻**：tpcc 守恒律继续深挖出**并发丢失更新引擎 bug 三连**并全部修复——①事务内 SELECT 命中 F6 结果缓存绕过 workspace（不记 snapshot→OCC 无凭据 + 不合并 pending→read-your-writes 失效），修复=显式事务 Select 禁结果缓存；②架构声称"写写 2PL 已覆盖"（architecture.md:819 以此论证不需 MVCC）但 COMMIT 无读集校验，修复=execute_commit 增 validate_occ_read_set（first-committer-wins）；③OCC 冲突提前 return 泄漏表写锁→全局挂死，修复=完整 abort 清理。最小复现 `tests/occ_lost_update_repro.rs` 转正式回归（已挂夜巡 proptest 组）。**对 B4 的直接影响：a4 场景判卷失败 11→4（6 个 llmgen 场景因事务语义修复转绿）——剩余 4 个归本战役收尾**。全部验证：tpcc 4线程×5000 三轮双守恒律全 PASS（≈3万tps）+ repro 8/8 轮 diff=0。详见 plan41 W2-6 节。 | A3 ✅ / 🔴→✅ 已修复 | 三证确定性复现+复验三绿 |
| B4-交互批次 | **出题官=会话本身（用户点破：无需 key，key 只供无人值守脚本量产）**：6 个 A4/A3 场景（转账守恒/库存 bulk 生命周期/PATCH 字段隔离/事务内删除回滚恢复✓删除方向缓冲/upsert 幂等重放/事务 bulk 提交链）全绿 + A5 对抗语料 14 用例（`a5_adversarial_protocol.jsonl`）；runner 扩 bulk_insert+jsonl 目录全量每文件独立引擎。**🟡第二发现：insert data 传裸字符串被放行**（数据形态校验缺口），待定性登记、fixture 校准 any。现存唯一红=🔴已知 bug 预期表现 | ✅ `30a97e1e` | lint+重放：jsonl 27 用例绿；场景 8/9 绿+1 已知红 |
| B4-A1 层 | P6 万条 corpus 重放接入：`tests/llm_e2e_a1_sql_replay.rs`（TPC-H 8 表 harness 自 P6 移植，P6 本体不动）。**终值：9,613 全量｜通过 9,241（与 P6 基线精确吻合，两套独立 harness 交叉验证）**｜幻觉类 357｜引擎类 15——18 条逐条定性无新引擎 bug，但**🟡第三发现：裸 `type_coercion` 错误无上下文**（DF 错误经 PksSessionContext 透出消息丢失只剩变体名，日期列 LIKE 触发约 7 例，错误链拍平家族）| ✅ `08ea6d61` | 编译门+限量试跑+全量重放；warm 约 11s |
| B4-V2 层 | **结果级判卷第一块：TLP 元组分区**——`tests/llm_e2e_v2_tlp_replay.rs` + 共享 `tests/tpch_fixture.rs`（a1/v2 复用）。对 corpus 可分区子集做 `rows(Q)=rows(Q∧C)++rows(Q∧¬C)`（C=主键奇偶，非空列免疫 NULL 三值逻辑）。**全量终值：839 已检｜违反 0**｜无效 SQL 跳过 10。**乌龙自纠**：首跑 12 条违反全因出题官谓词极性错误（NOT(col%2=1)≡col%2=0 偶数行双收录）——蜕变判据对出题者同样有效 | ✅ `e712c0f0` | 编译门+限量+全量三步；warm 1.6s |
| B4-夜巡接线 | B4 三个重放接入夜巡任务清单（plan42 表驱动）：新组 `llm_e2e_replay`（merged/a1/v2 三任务，gate 15 分钟余量，corpus 缺失优雅跳过；注记唯一预期红=🔴）。接 `432a0cd2`；**tasks.json 编辑教训：python json.dumps 重写整文件造成 255 行格式 churn，回退改用文本拼接+Edit 工具，最小 diff 10 行** | ✅ `432a0cd2` | JSON 合法+9 组+最小 diff |
| B4-量产实战 | 用户提供 GLM key（**只存 `.env.local`，gitignore 覆盖未入库**）。首冒烟 429=glm-5.3-flash 免费窗外限制→`--model glm-4-flash`（常免档）打通。生成器四项加固：429/5xx 指数退避；.env.local 读取；事务感知模拟器（dict 覆盖模型：buffer/tomb/commit/rollback/upsert 复活）；轮次级容错+场景即时落盘。**31 个 llmgen_* 场景量产入库（`aed84de1`，33 文件）**。过程中自纠三连：body 构造被编辑吞掉、init buffer 误置 set()、upsert 复活语义缺失 | ✅ 场景入库 | 引擎重放被同事 pks-engine 重构 churn 持续阻塞（cxl_pool 5 错，哨兵 8×10 分钟探测未恢复）——**重放移交今晚 23:00 automation（夜巡组 llm_e2e_replay 同任务）**，树稳定即出判卷 |
| B4-夜窗首判 | 23:07 树恢复（同事全部落地，脏文件 126→28），全量重放：手写 9 场景+jsonl 41 用例全绿；31 llmgen 中 10 失败→三根因修复后**40 场景+41 用例全绿**（`ff511622`）。三根因：①引擎真实防御语义未建模=**update/delete 空 filters 全表保护拒（确定性）+非空 filters delete 无论 meta 都执行（探针双证）**②校验器反向盲区（非重复插入误标 error、select 误带 error 未修正）③LLM 场景自身逻辑矛盾（删除后期待行还在）。修复：runner 加 Step.meta→RequestMeta；模拟器按实证收口四条语义；手写场景 delete 补 meta.why；llmgen 重校准回写 | ✅ 全绿 | 重放+lint 双绿（`ff511622`） |
| 🔴-修复确认 | **rollback 点查幻影已被同事重构修复**：a3_transaction_atomicity 重放转绿；`tests/txn_rollback_pk_phantom_repro.rs` 已摘 ignore 转正式回归（`b60265d9`，同事执行），本夜复跑通过（0.31s） | ✅ 修复确认 | repro 永久回归在树，复跑绿 |
| B4-通宵量产 | 用户睡前指示免费窗持续生成：挂无人值守链 `llm_e2e_gen --count 300 --k 5`（glm-5.3-flash 正门免费档，429 退避+即时落盘）→ 完成后自动接全量重放，日志 /tmp/overnight_{gen,replay}.log。产出与判卷结果由次日会话入库 | 🔄 运行中 | — |
| B4-生成层二次进化 | 09-06 复盘：通宵链实锤 **glm-5.3-flash 平台 API 全夜 429（免费窗不覆盖 open.bigmodel.cn v4）**，零产出；换 glm-4-flash（常免档）后拒绝率 96%（弱模型记不住 error 步规则）。两修：①prompt 上 few-shot 完整范例；②**重复主键 error 步由模拟器确定性合成**（id 取自场景既有行，机械必然正确——规则本意由 oracle 保证，不寄望弱模型）。5 新场景过引擎重放全绿 | ✅ `703ec9cb` | selftest+全量重放绿；白天量产链（glm-4-flash count 50→自动重放）已挂 |
| B4-量产链首批 | 白天量产链（glm-4-flash count 50→自动重放）首战全绿：**50 新场景入库（`3ae67580`）**，场景总量 **86 llmgen + 9 手写 + 41 jsonl 用例，重放 42s 零失败**。业务面显著铺开：订单/支付/退款/库存/换货/预订/对账等多主题流。**可常态化**：白天 glm-4-flash 量产 + 夜窗 5.3-flash（若拿到正确端点）+ 每夜夜巡自动重放 | ✅ `3ae67580` | 生成→重放全链自动化验证 |
| B4-出题官直产 | **路线定型（用户两次点破）：出题官=会话直产，零 key 主路线**；llm_e2e_gen.py+key 降级备胎（待可用端点）。首批 15 个跨业务域场景（酒店/图书馆/餐厅/考试/优惠券/积分/调拨/订阅/事务批量/回滚恢复/长链路/边界混合/空表/重复取消/事务冲突），算术程序化构造+模拟器零修正 | ✅ `3509b219` | 全量重放绿（56 场景+41 用例 52.5s） |
| B5 | **2026-09-06 审查报告修复战役**（`docs/code_review_report_20260906.md` 出具当日闭环） | 5 个分布式 🔴 接线断裂全修（选举心跳/Leader 路由/幂等 term/重试切片/membership）+ WAL LSN 乱序根治（send_gate，吞吐复测 78k vs 72k 无回归）+ 上线建议 🟠 5 项 + 遗留 9 项；**上帝视角交叉验证**（grep 调用链+diff 行为核对）另行命中 4 个次生问题：evict_stale 零调用方死代码修复（重犯 A5 类错误→接线 2PC 终态路径）、net_guard IPv6 zone-id 静默放行真安全洞（剥 zone 再 parse + DNS fail-closed）、reader.rs 伪修复注释（零行为变更，回退）、zone-id 测试断言错（产品策略 % 全拒，改测试）；向量 3🔴+2P2 经核验早已修（报告表述过时，就地修订） | ✅ 2026-09-06 | check --lib 0 错 + 183 目标单测绿（dist 68/bitcask 25/obs 24/storage 66）+ failpoint 7 绿；台账补记于报告 §9；**教训：修完必 grep 调用方——"方法写了没接线"和"注释冒充修复"是单测扫不到的假动作**  另：**深夜三节点集群 E2E**（three_node_cluster_tests.rs，真 TCP+持久化+分区注入）三场景全绿——分区收敛/脑裂防护、Leader 崩溃重启副本一致、成员变更 majority 认知；挖出并修复两个单测扫不到的引擎缺口：FollowerCatchUp2（心跳不带追赶条目→分区愈合 Follower 永久掉队）+ MembershipWire（proto 层丢 membership 字段→成员变更真网络失效）；分布式评级 🟡观察中→🟢可用（带条件：生产必持久化模式）。报告 §9.5 归档 ||
| B5 | 五债门禁固化进 CI | `.github/workflows/quality.yml` 新增 `five-debt-gates` job（阻断级，纯 grep 秒级）：门1/门2 全仓口径（修正后）、门3/门4 保持 SOP 原 src/ 口径（crates/ tests/ 下有合法 unimplemented! 测试脚手架——reconciliation_tests.rs mock 方法，**全仓扩门前须先加测试脚手架豁免**）、门5 基线文件存在 | ✅ 2026-09-05 | YAML 解析验证 + 门1~5 本地全量模拟通过 |
| 巡检 | 五债门禁夜窗巡检（B1~B5 全 ✅ 无待开批次，按 §3 退化条款执行） | 五条命令全仓口径（docs/AUDIT-SOP §9 原文）：门1 注释撒谎 0 / 门2 错误链拍平 0 / 门3 bughunt 命名 0 / 门4 skeleton 0 / 门5 duckdb_compare.md EXISTS | ✅ 2026-09-09 03:40 | 纯 grep 巡检，零文件改动，编译门豁免（台账留痕）；工作区 28 脏文件全属同事 WIP（datafusion/router/sql-compat/pgwire 域）+ 本战役遗留 tasks.json/insert.rs 两件（已闭环待吸收），均未触碰 |
| 巡检 | 五债门禁夜窗巡检（同上退化条款；同事两日大批次合码后复检） | 五条命令全仓口径：门1 注释撒谎 0 / 门2 错误链拍平 0 / 门3 bughunt 命名 0 / 门4 skeleton 0 / 门5 duckdb_compare.md EXISTS | ✅ 2026-09-11 23:05 | 纯 grep 巡检，零文件改动，编译门豁免（台账留痕）；工作区脏文件 28→**164**（同事大规模 WIP：sql-compat/executor/datafusion/pgwire/mcp tests 域），全数避让未触碰；无 cargo/rustc 编译占用 |
| 巡检 | 五债门禁夜窗巡检（同上退化条款） | 五条命令全仓口径：门1 注释撒谎 0 / 门2 错误链拍平 0 / 门3 bughunt 命名 0 / 门4 skeleton 0 / 门5 duckdb_compare.md EXISTS | ✅ 2026-09-12 23:05 | 纯 grep 巡检，零文件改动，编译门豁免（台账留痕）；脏文件 164→181（同事 WIP 续演），审查报告 code_review_report_20260908_sop.md 仍未跟踪未接——持续避让，待脏文件落定后普通交互轮评估接 B5 模式修复战役 |
| 巡检+修复 | 五债门禁夜窗巡检——**门5 首次破防并当场修复** | 门1~4 全绿（0/0/0/0）；门5 翻红：duckdb_compare.md 消失——查证该文件**从未入 git**（log/索引双空，纯工作区本地产物），已被同事大批次期间清理；定性=基线演进未跟门：`tpch_duckdb_report.md`（09-06，TPC-H DuckDB 外部对照）接任现役基线，旧文件被清但门禁指向未更新——**§1 教训"门禁写死具体路径随重构腐烂"的门5 复刻**。修复：quality.yml five-debt-gates 门5 改指向 tpch_duckdb_report.md（YAML 合法性验证 + 文件 EXISTS 实测双过）；AUDIT-SOP §9 门5 行同需同步但 **SOP 当前在同事脏列表，避让待落定后改** | ✅ 2026-09-14 23:15 | 纯 CI yaml 批次（B2/B5 同类，编译门豁免）；脏文件 181→**280**（同事 WIP 继续膨胀）全数避让；**遗留**：①tpch_duckdb_report.md 本身也未入 git（同会再丢），普通交互轮建议入库基线文件；②SOP §9 门5 行同步 |
| 巡检+对齐 | 五债门禁夜窗巡检——**门5 口径对齐收尾** | 门1~4 全绿（0/0/0/0）；门5 上轮遗留双解决：①AUDIT-SOP.md 已落定（出脏列表）且同事落定版**自行升级了门5 口径**——权威基线改为 `tpch_compare_sf10_20260906.md`（三方对拍：DuckDB/DataFusion地板/PKS全链，5.5KB 完整版）；②quality.yml 仍指我上轮改的 tpch_duckdb_report.md（729B 中间产物）→ **两处分裂**。修复：quality.yml 门5 对齐 SOP 权威指向（YAML 合法 + EXISTS 双验）；入库建议相应更新为 tpch_compare_sf10_20260906.md。审查报告 code_review_report_20260908_sop.md 已被同事提交入库（`7644abaf`）——是否接 B5 模式修复战役留普通交互轮评估 | ✅ 2026-09-15 23:10 | 纯 CI yaml 批次（编译门豁免）；脏文件 280→**93**（同事大批次落定大半）；教训补强：**"门禁随重构腐烂"有两向——路径腐烂（上轮）与口径分裂（本轮），权威口径源（SOP）更新后须同步核对所有门禁副本** |

### 2.1 B4 合并设计：多层语料 × 判卷矩阵（2026-09-05 用户拍板"类型越多越复杂越能找出自己的 bug"）

原则：**生成与执行解耦**——LLM 只在免费窗产语料**文件**，runner 消费文件执行判卷（LLM_REUSE_CORPUS 同哲学），白天可重放回归。**每层强制配 oracle，无 oracle 不入队**（防"跑了但判不了"的日志农场）。

| 层 | 语料形态 | 生成方式 | 靶点 | 判卷 oracle |
|:--|:--|:--|:--|:--|
| A1 单发 SELECT 轰炸 | SQL 语句文件 | **P6 现成**（9,613 条 corpus 复用，不重做） | 执行引擎语义 bug | V1 执行+脆性甄别（P6 现成）+ V2 TLP 蜕变 + V3 DuckDB 差分 |
| A2 方言边界轰炸 | SQL/参数文件 | **纯程序生成，零 LLM 成本**：NULL/空串/unicode/超大 Decimal/负溢出/混合类型比较/深嵌套/CTE/窗口函数/保留字 | 解析+边界语义 | V6 预期错误码匹配（错误码=稳定契约，i18n 政策）+ V3 差分 |
| A3 DML/事务序列 | 操作序列 JSONL | LLM 夜窗生成 + 模板混合 | 事务原子性/WAL 恢复/GSI 一致性 | V4 守恒律（行数/合计）+ crash 重放不变量（journal_replay #27 血统） |
| A4 业务场景模拟 | 场景 JSONL（setup/steps/invariants/expected） | **LLM 夜窗按 schema 写场景**——含 AI 原生特性：agent-memory 生命周期/sandbox 权限流/TTL 过期/saga 补偿/CRDT 合并 | **特性间交互 bug（人类最不常测的面）** | V4 场景内不变量断言 + 终态快照对拍 |
| A5 对抗输入 | 畸形输入文件 | 程序生成+LLM 混合 | 注入面/崩溃（sql_parse_fuzz、DSQP $ne 血统） | 不崩 + 错误码正确 |

**实现约束（避同事冲突，硬性）**：
1. 不动 P6 harness 主体（`benches/llm_sql_gen_poc.rs`，同事所有权，plan41:257）——A1 直接复用其 corpus 产物文件。
2. runner = 新增 `tests/` 自动发现文件（**免 Cargo.toml [[test]] 登记**，绕开 Cargo.toml 被覆盖丢失事故面）+ `tests/fixtures/llm_e2e/` 语料目录。
3. `#[ignore]` + 环境变量门控：默认不跑，显式 `cargo test --test X -- --ignored` 触发；无 LLM 依赖，白天可重放。
4. 每层战果记 plan47 台账（哪层挖到哪类 bug）——用数据验证"类型越多挖越多"假设。
5. 附带：CI grep 门断言 llm-poc feature+[[bench]]+夜间接线存在（防覆盖丢失复发）。



1. 动文件前双查：`git status --short`（脏=避让）+ `tasklist | grep -iE 'cargo|rustc'`（编译中=不动源码）。
2. Cargo 双门照用户 AGENTS.md ①~⑦（并行上限、内存核算、fork 报错即停）；pks-db target 锁
   被 soak 占用时，编译门改独立 `CARGO_TARGET_DIR` 或推迟——纯文档批次可豁免但须台账留痕。
3. 注释/文档引用规范：**文件 + 符号名，不写行号**（行号必漂移）；插件清册现查现引：
   `grep -rn "impl PksHook for" crates/pks-engine/src/hooks/adapters/`。
4. 每批收尾：更新 §2 台账 + `cargo check --lib`（如触及编译单元）+ 写交接记忆。
5. 08:30 起不开新批，09:00 前收口，不留半改的编译单元。
6. 冲突即停：发现同事正在改同一文件，台账记"冲突"后跳过，不叠加改动。

## 4. 关联

- [plan46-long-file-split](plan46-long-file-split.md)（同事）：B1 正是其 hooks 拆分的下游文档对账。
- [AUDIT-SOP §9](../AUDIT-SOP.md)（五债门禁）：本战役主巡检面；门1/门2 命令已于 2026-09-05 修正为全仓口径。
- [plan41-sprints](plan41-sprints.md) §三排期表 P6 行（LLM SQL 生成 POC）：B4 的接线先例（plan41 拆分后内容所在处）。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-common/src/backend_utils/utils/project.rs:1`
  - `crates/pks-plugin-core/src/registry.rs:1`
  - `crates/pks-crypto/src/crypto/sm9/pairing/g1_scalar.rs:2`
- **登记册 note**：doc 实证：22 hash（b5c91a7d 等已核验真实提交）+ 29✅（agent 交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

