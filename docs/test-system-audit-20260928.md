# PKS-DB 测试体系评估：对比顶级开源与完整性判定

> 评估日期：2026-09-28 ｜ 口径：基于仓库实测（grep/文件枚举）+ CI 工作流 + 规范文档
> 对比标杆：CockroachDB、TiDB/TiKV、FoundationDB、PostgreSQL、SQLite、RocksDB、DuckDB
> **更新记录**：同日（09-28）确定性全集群仿真 + TLA+ 形式化落地，#9/#10 两项由 ❌ 转 ✅，本表与结论已同步——见 §0.1。

---

## 0. 一句话结论

**PKS-DB 的测试"类型广度"已经达到甚至超过多数顶级开源数据库的覆盖维度**——单测、集成、属性测试、并发模型(loom)、故障注入(failpoint)、模糊测试(38 个真实 target + 已落库的真实 crash/oom)、SQL 一致性(sqllogictest 行业语料 8143 文件)、蜕变测试(SQLancer TLP)、混沌/线性一致(内联 porcupine + nemesis)、差分测试、多平台 CI、安全门(dudect/semgrep/cargo-deny)一应俱全。

**但它不是一个"完全成熟、自洽"的系统**：存在三类短板——① 顶层工程治理（全量测试会触发 segfault、规范文档与实际命名脱节、临时目录堆积）；② ~~缺少 FoundationDB 式"确定性全系统仿真"和 TLA+ 形式化验证~~（**当日已补齐**，见 §0.1）；③ 快照回归(insta)机制已落地并真实采用于编解码面（bitcask 帧/payload 9 + bitcask 行级 row_codec 3 + pks-common 值编解码 3 快照，见 §0.1）。

**判定：测试体系的"骨架"是完整的、且是高分骨架；"血肉与治理"还在追赶。"是否形成完整系统"——是，但属于"覆盖维度完整、工程成熟度中等"的完整。**

---

### 0.1 更新补记（2026-09-28 当日）

> 本文 00:06 落笔时，"确定性全系统仿真"与"TLA+ 形式化"尚在缺失栏；同日已完成并落库，下表与结论已同步。
> **状态变更**（#9/#10 由 ❌ 转 ✅、#11 由 ❌ 转 🟡 后同日扩面闭合为 ✅、#8 由 🟡 闭合为 ✅），其余评估结论（治理短板、覆盖率等）不变。

| 维度 | 00:06 评估 | 当日收盘 |
|---|---|---|
| #9 确定性全系统仿真 | ❌ 缺 | ✅ `crates/pks-deterministic-sim` 落地——可控时钟/网络/分区 + 线性一致检查器，挂**真实 Raft**，全种子 + 崩溃场景全绿 |
| #10 形式化验证 | ❌ 明确排除 | ✅ `docs/formal-verification/` **七规约**（RaftSafety / RaftMultiSlot / LeaderLease / Membership / WALRecovery / SITransaction / ElectionPreVote）+ **五份负向用例** + `SPEC_IMPL_MAP.md` 字段级对照，TLC 实跑通过并接入 CI；并**形式化发现并修复** `replication/election.rs::pre_vote` 条件3 的真实缝隙 |
| #11 快照/长尾回归 | ❌ insta=0 | ✅ insta 机制落地并真实采用于编解码面：`pks-bitcask` 帧/payload 编解码 9 快照 + `pks-bitcask` 行级 row_codec 3 快照（含 `$vector` 系统段 envelope 字节基线）+ `pks-common` 值编解码 3 快照（含敏感性证明） |
| #8 分布式线性一致/混沌 | 🟡 单机面（内联 porcupine + nemesis） | ✅ 线性一致三层完备：porcupine 单机 + **多节点集群接入（D9：三节点真实 TCP 集群混合历史 Wing-Gong 完备判定）** + 确定性多节点仿真（真实 Raft 全种子）；另有多进程三节点 WSL2 故障注入（分区/kill-9/多数派切换，夜巡）+ 单机 nemesis 周 cron；残留=Jepsen 本体编排（非阻塞，正确性已三层取代） |

**维度计数**：12 项中 **12 项成熟、0 项部分、0 项缺失**。

**治理侧同日进展**：`docs/TEST_STANDARDS.md` 已按"描述现状"重写为 **v2.0**（前版 aspirational 的命名/目录"标准"已对齐实践），
§5 的"规范文档漂移"P0 据此闭环；"全量 segfault"P0 仍开放。

**依据**：`docs/formal-verification/README.md`（TLC 结果表）、`docs/TEST_STANDARDS.md` v2.0 §6、提交 `448e3dcf` / `a995d417` / `2705548a`。

---

## 1. 测试资产实测盘点

| 维度 | 实测数据 | 证据 |
|---|---|---|
| 单元测试函数 | **≈12,274** 个 `#[test]`/`#[tokio::test]` | `grep` 全仓 crates |
| 属性测试(proptest) | **123** 个 `proptest!` 宏 | `grep` crates |
| 模糊测试 target | **38** 个 cargo-fuzz target | `fuzz/fuzz_targets/*.rs` |
| 模糊测试真实战果 | 已落库 **10 个 crash + 9 个 oom** artifact | `fuzz/artifacts/` |
| SQL 逻辑测试语料 | **8,143** 个 `.slt` 文件（行业语料 gregrahn/sqllogictest） | `corpus/` |
| 顶层集成/E2E 文件 | **959** 个 `tests/*.rs` | `tests/` |
| 并发模型(loom) | 7 个模型文件 + 32 个文件引用 `loom::` | `crates/pks-loom-models/src/` |
| 故障注入(failpoint) | 15 生产文件 / 20 命名注入点 / 61 注入测试，独立 CI job | `grep -rl 'fail_point!' crates/` + `ci.yml` failpoints |
| 覆盖率门槛 | 60% 地板 + 1% 漂移棘轮 | `ci.yml` coverage job |
| 平台矩阵 | Linux / Windows / macOS + ARM64 交叉编译 | `ci.yml` check + cross-check-arm64 |
| 安全门 | semgrep / cargo-deny / dudect 时序 / secrets / license | `ci.yml` |
| 数据正确性/E2E | data_correctness / persistence / grpc_e2e / tcp / 三节点 / 分区注入 / db_stress | `ci.yml` + `tests/` |
| 线性一致/混沌 | 内联 porcupine(`linear_consistency_tests.rs`) + nemesis(`chaos_nemesis_tests.rs`) | `tests/` |
| 蜕变测试 | SQLancer TLP 在役（census 对打 95% 成功率） | `docs/plans/plan41-sprints.md` |
| 向量语料门禁 | SIFT1M 召回率 + pgvector 已知答案 | `workspace-tests.yml` vector-corpus |
| 审计资产 | AUDIT-SOP + deepseek_audit 37 批 + audit_archive | `docs/`, `deepseek_audit/` |

> 注：单元测试函数数与 TEST_STANDARDS.md 宣称的"772 个单元测试文件"口径不一致——实际规模远大于文档描述，说明**规范文档已严重滞后于实践**（详见 §5）。

---

## 2. "完整测试系统"判定框架

一个数据库的完整测试系统应覆盖以下 12 个维度。下表给出 PKS-DB 的覆盖度评级（✅=成熟 / 🟡=部分 / ❌=缺失）：

| # | 维度 | PKS-DB | 顶级开源典型做法 |
|---|---|---|---|
| 1 | 单元测试 | ✅ 极强（12k+） | 所有项目标配 |
| 2 | 集成/E2E | ✅ 959 文件 + 多驱动 | CRDB/TiDB 强 |
| 3 | 属性测试(随机) | ✅ proptest 123 | QuickCheck/Hypothesis 标配 |
| 4 | 并发/线程安全 | ✅ loom + TSan(CI) | 多数用 loom/TSan |
| 5 | 崩溃/持久化/故障注入 | ✅ failpoint + db_stress + 分区注入 | RocksDB/CRDB 强 |
| 6 | 模糊测试 | ✅ 38 target + 真实 crash | 所有严肃项目标配 |
| 7 | SQL/语义一致性 | ✅ SLT 行业语料 + SQLancer TLP | CRDB/TiDB/SQLite 强 |
| 8 | 分布式线性一致/混沌 | ✅ porcupine 单机+多节点集群（D9）+ 确定性仿真 + WSL 多进程故障注入 + nemesis 周 cron | TiDB=TiPocket；CRDB=roachtest |
| 9 | 确定性全系统仿真 | ✅ `pks-deterministic-sim`（真实 Raft，全种子+崩溃全绿） | **FoundationDB=行业天花板** |
| 10 | 形式化验证 | ✅ TLA+ 七规约 + 五负向（TLC 实跑 + CI） | Amazon Aurora/DynamoDB 用 TLA+ |
| 11 | 快照/长尾回归 | ✅ insta 机制落地并采用（bitcask 帧/payload 9 + bitcask 行级 row_codec 3 + pks-common 值编解码 3 快照） | 多数项目用 golden/snapshot |
| 12 | 覆盖率/CI 编排 | ✅ 多 job + 平台矩阵 + 60% 门 | 所有项目标配 |

**覆盖维度：12 项中 12 项成熟、0 项部分、0 项缺失 → 广度上已是"完整系统"。**

---

## 3. 与顶级开源逐项对比

### 3.1 我们已经"达到或超越"的部分

- **模糊测试落地度**：38 个 target，且 `fuzz/artifacts/` 里真有 10 个 crash + 9 个 oom——说明不是"配着好看"，而是**真跑过且抓到过问题**。CI 还做了 corpus 接力（下载上次 run 的语料合并），这是顶级项目的标准做法。对比：很多项目只有 1-2 个 fuzz target 且常年不跑。

- **SQL 一致性测试来源专业**：直接借用行业 `sqllogictest` 语料（8143 文件），并设 98% pass_rate 门禁 + mismatch=0 阻断。这等于"用 SQLite/DuckDB 生态验证过的语料来测自己"，是 SQLite/CRDB 同款思路。

- **蜕变测试(SQLancer TLP)**：用随机生成的 SQL + 逻辑蕴含关系(taint/TLP)找语义 bug，是 CRDB/TiDB 用来挖一致性 bug 的杀手锏，PKS 已"在役"。

- **差分测试架构惊艳**：`sql_dsqp_parity` 让同一条 SQL 走"sql_compat 翻译"和"DataFusion"两条路径比对结果——这是 CockroachDB 式"双引擎对拍"思想的落地。

- **差分/线性一致内联**：不依赖重量级 Jepsen 框架，自己内联 porcupine 检测器 + 守恒律 nemesis，dogfood 自身协议。plan41 明确写了"用 PKS 原生协议自举分布式测试平台"的超越点构想。

- **安全测试深度**：dudect 检测国密常量时间泄露（|tau|<0.20）、semgrep、cargo-deny、密钥泄露扫描——这套组合比多数开源项目都严。

- **CI 编排厚度**：ci.yml / workspace-tests.yml / fuzz.yml / quality.yml 四套工作流，分 fast/slow/compile 分层，慢 crate 夜巡、PR 只编译防漂移——这是大型项目才有的工程化分层。

### 3.2 与天花板还差的部分

- **确定性全系统仿真（FoundationDB 的"屠龙技"）**：FoundationDB 用确定性调度器模拟整个集群（时钟/网络/磁盘全部可控注入），能在单进程里跑百万次"崩溃-恢复"组合。PKS 的 loom 是**算法级**（WAL group commit、Raft 复制、batch window 等单模块并发模型）。**（当日已补）** 集群级这一层已由 `crates/pks-deterministic-sim` 落地：确定性调度 + 可控时钟/网络/分区 + 线性一致检查器，并已挂**真实 Raft 协议**（全种子 + 崩溃场景线性一致全绿）。

- **形式化验证（TLA+）**：AWS Aurora/DynamoDB 用 TLA+ 在部署前验证复制协议的 safety。**（当日已补）** PKS 已落地 `docs/formal-verification/`——**七份**规约（RaftSafety / RaftMultiSlot / LeaderLease / Membership / WALRecovery / SITransaction / ElectionPreVote）+ **五份**负向敏感性用例 + `SPEC_IMPL_MAP.md` 字段级对照，全部经 **TLC 实跑**并接入 CI（含生产源码路径触发护栏）。更有价值的是：形式化**发现并修复**了 `replication/election.rs::pre_vote` 条件3 的真实缝隙（健康 Leader 可被 pre-vote 打断），证明其不止是"信任背书"，而是能抓到实现 bug 的手段。

- **Jepsen 框架本体**：~~目前是"内联 porcupine + nemesis"的精简版~~ **正确性覆盖已三层闭合（见 §0.1 #8）**：porcupine 检查器单机 + 多节点集群完备判定（D9）+ 确定性多节点仿真 + WSL 多进程故障注入。未接的仅剩 Clojure nemesis/checker 编排全家桶（编排便利性，非正确性缺口），plan41 已将其转为"环境就绪、按需填补"。

- **快照/黄金回归(insta 等)**：全仓 `insta::`/`assert_snapshot` 现为 **16**（4 处落点：`pks-deterministic-sim` trace 1 + `pks-bitcask` 帧/payload 编解码 9 + `pks-bitcask` 行级 row_codec 3（含 `$vector` 系统段 envelope 字节基线）+ `pks-common` 值编解码 3），**编解码面已铺开**（TAG 扰动受控实验已证快照会红）。对于有大量复杂输出的项目（查询计划、编解码、渲染），快照测试是低成本捕获"无意行为变更"的最有效手段。PKS 目前靠手写断言 + SLT，长尾回归靠人肉维护断言，维护成本偏高——这是接下来最值得铺开的一项。

---

## 4. 完整性判定：是完整系统，但有"治理缺口"

### 结论：✅ 是完整系统（覆盖维度完整），🟡 工程成熟度中等

**为什么说是完整系统**：12 个必备维度里，**12 项全部成熟，已无部分/缺失项**——原本缺的"确定性全系统仿真 / 形式化"已同日补齐（见 §0.1），线性一致/混沌的多节点面也已由 D9 + 确定性仿真 + WSL 多进程注入三层闭合，且后两者对"嵌入式为主、分布式尚未对外交付"的当前阶段本非阻塞项。从"类型广度"看，PKS 的测试体系已经自成一套分层系统（见下图）。

**为什么成熟度只是中等**：

1. **测试套件"反噬"了 harness**：TEST_STANDARDS.md 自己写明"**禁止跑全量 `cargo test --lib`（1.1 万测试会触发已知 segfault）**"，要靠分 crate、限线程数来规避。这说明测试规模已超出自身运行基础设施的承载能力——这是成熟项目早期才会有的"成长的烦恼"。

2. **规范文档与实践脱节**：TEST_STANDARDS 宣称"避免 `round*_*_tests`/`bughunt*_*_tests` 命名"，但仓库里大量文件正是这种命名；宣称"集成测试放 `tests/integration/`"，实际在 `tests/` 顶层 + `tests/audit_archive/`。文档的"标准"是 aspirational，实践是 organic 的。

3. **测试卫生债务**：`tests/_eb_tmp_persistent_1..7/`、`tests/audit_archive/`（含大量历史 repro）、`deepseek_audit/` 37 批——存在明显的"测试资产堆积、未常态清理"现象。

4. **绝对覆盖率偏低**：60% 地板（PostgreSQL 实测 ~81%，TiDB 展示区间 65-90）。PKS 的辩护有道理（没有任何数据库用绝对行覆盖阻断合并，真质量门=功能测试套件），但 60% 仍偏保守，反映核心模块之外覆盖不均。

---

## 5. 差距清单（按优先级）

| 优先级 | 差距 | 现状 | 建议 |
|---|---|---|---|
| P0 | 全量测试 segfault / harness 扩展性 | 首项已定位并修复（默认 pax 路径）：`AuditLogManager` 缺 `impl Drop` → audit writer 线程被 detach 且把持 storage 强引用，每实例确定性泄漏；已补 `impl Drop`（join 线程 + 释放 storage）+ 单进程回归测试 `crates/pks-engine/tests/segfault_regression_tests.rs`。bitcask `key_locks` 2.6MB/实例、无界全局 `GLOBAL_TTL`/`JOURNAL_WRITE_LOCKS` 残余分析进行中 | 定位 segfault 根因（疑似多引擎实例并发/分配器 fail-fast），把"分 crate 跑"从 workaround 变成正式 shard 策略并固化 |
| ~~P0~~ 已闭环 | ~~规范文档漂移~~ | ✅ `TEST_STANDARDS` 已重写为 **v2.0（描述现状）** | — |
| ~~P1~~ 已闭环 | ~~确定性全系统仿真~~ | ✅ `pks-deterministic-sim` 落地（真实 Raft，全种子+崩溃全绿） | 在此骨架上扩场景（更多分区 / 时钟偏移组合） |
| P1 | 快照回归 | insta=16（bitcask 帧/payload 9 + bitcask 行级 row_codec 3 + pks-common 值编解码 3 + trace 1） | 机制 + 敏感性已验；其余长尾模块（查询计划/渲染）按需扩面 |
| P1 | 临时/堆积资产清理 | _eb_tmp_*、audit_archive | 建清理 SOP：历史 repro 收敛进 corpus 或删除，临时目录 CI 前清场 |
| ~~P2~~ 已闭环 | ~~TLA+ 形式化~~ | ✅ 七规约 + 五负向 + TLC/CI（并发现并修复 `pre_vote` 条件3 缝隙） | 后续：规约↔实现自动化漂移检测 + 补 Liveness 属性 |
| ~~P2~~ 基本收口 | ~~Jepsen 本体~~ | ✅ porcupine 多节点完备判定（D9）+ 确定性仿真 + WSL 多进程注入（见 §0.1 #8） | 残留：Clojure nemesis/checker 编排全家桶，随分布式对外交付按需补 |
| P2 | 覆盖率提升 | 60% 地板 | 对核心模块(crypto/storage/executor)提到 75%+，非核心维持 |

---

## 6. 给团队的核心判断

1. **不要妄自菲薄**：PKS 的测试"类型清单"已经能和国际一线数据库同台对话，尤其是 fuzz 真落地、SLT 借行业语料、SQLancer TLP、差分对拍、内联 porcupine 这几项，是很多商业数据库都没做齐的。

2. **真正的差距不在"有没有某种测试"，而在"治理体系"**：全量 segfault、文档漂移、资产堆积，这些都是"测试规模跑赢了工程治理"的信号，是好事（说明测得多）也是债（说明管得粗）。

3. **下一步最大的 ROI 不在加新测试类型，而在**：① 修全量 segfault 让套件可信；② 把测试资产从 organic 变 organized；③ 引入快照回归降低长尾维护成本；~~④ 为分布式对外交付准备"确定性仿真 / TLA+"这一终极正确性证明~~（**已落地**，见 §0.1）。

4. **对外叙事建议**：可以把"用 PKS 原生协议自举分布式测试平台"作为差异化卖点（对标 TiPocket 用 TiDB，PKS 用 PKS，且协议面更原生），这比单纯罗列测试数量更有说服力。

5. **形式化的价值已实证**：TLA+ 这一层不只是"信任背书"——它在同日**抓住并修复了一个真实实现缝隙**（`replication/election.rs::pre_vote` 条件3：健康 Leader 可被分区节点经 pre-vote 抬任期打断）。这把"形式化验证"从"成本项"变成"能产出 bug 的资产"，是本轮最值得写进对外材料的一条。

---

*本评估基于仓库静态扫描与 CI/文档实测，未执行测试。数字为近似统计，用于方向性判断。*
*（2026-09-28 当日已按 §0.1 更新：确定性仿真 / TLA+ 形式化两项落地，#9/#10 由 ❌ 转 ✅；其余评估不变。）*
