# 项目测试组织标准（v2.0 — 描述现状）

> 版本：v2.0 ｜ 最后更新：2026-09-28 ｜ 维护者：开发团队
>   
> 本版基于实测盘点（grep / 文件枚举 / CI 工作流）重写，**描述 PKS-DB 测试体系的真实状态**，
>   
> 而非理想状态。前版（v1.1）的"标准"部分是 aspirational，与实践脱节，本版予以对齐。

---

## 0. 本文件立场

测试体系评估结论（见 `docs/test-system-audit-20260928.md`）：

- **类型广度已与顶级开源同台**：12 个必备维度里 8 项成熟、2 项部分、2 项（确定性全系统仿真 / 形式化）曾缺失——**本轮已全部闭合为 12 项成熟、0 部分、0 缺失**（见 §3.1）。
- **治理成熟度中等**：全量测试 segfault、规范文档漂移、临时资产堆积这三类"成长的烦恼"是主要短板。
- **本轮（v2.0 同期）已闭合的差距**：见第 6 / 8 节——确定性全集群仿真 `pks-deterministic-sim` 已挂**真实 Raft**（全种子 + 崩溃场景线性一致全绿），TLA+ 七规约（`RaftSafety` + `RaftMultiSlot` + `LeaderLease` + `Membership` + `WALRecovery` + `SITransaction` + `ElectionPreVote`）+ 五份负向用例 + `SPEC_IMPL_MAP.md` 字段级对照文档**已用 TLC 实跑通过并接入 CI**（含生产源码路径触发护栏），天花板差距从 ❌ 升为 ✅。此外，形式化**发现并修复**了 `replication/election.rs::pre_vote` 条件3 的真实缝隙（健康 Leader 可被 pre-vote 打断），同步补上生产单元测试 4 例与负向回退护栏 `ElectionPreVote_nocontact_buggy.tla`。

---

## 1. 参考标准（对标对象）

测试体系的对标基准（来自评估）：

- **FoundationDB** — 确定性全系统仿真（DeterministicSimulation），本版 §6.1 的追赶目标（已落地）
- **CockroachDB / TiDB / TiKV** — roachtest、TiPocket 混沌、SQLancer TLP 蜕变测试、差分对拍
- **SQLite / DuckDB** — sqllogictest 行业语料
- **RocksDB** — failpoint + db_stress 崩溃持久化
- **Amazon Aurora / DynamoDB** — TLA+ 形式化验证 Safety
- **Rust 生态** — Tokio（loom 并发模型）、Serde 测试组织、insta 快照回归

---

## 2. 测试体系全景（L1–L9 成熟度分层）

实测分层（由底向上）：

| 层           | 形态                                                                     | 实证数据                                                                                                                                                                                                                                                   | 成熟度                         |
| :---------- | :--------------------------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :-------------------------- |
| L1 单元测试     | `src/` 内 `#[cfg(test)]` / `{module}_tests.rs`                          | ≈12,274 个测试函数                                                                                                                                                                                                                                          | ✅ 极强                        |
| L2 属性测试     | `proptest!` 随机生成                                                       | 123 个宏                                                                                                                                                                                                                                                 | ✅ 成熟                        |
| L3 集成/E2E   | `tests/*.rs` 顶层                                                        | 959 个文件 + 多驱动                                                                                                                                                                                                                                       | ✅ 成熟                        |
| L4 模糊测试     | cargo-fuzz target                                                      | 38 target + 已落库 10 crash / 9 oom                                                                                                                                                                                                                       | ✅ 极强（真抓到过）                  |
| L5 SQL 一致性  | sqllogictest + SQLancer TLP                                            | 8,143 `.slt` + TLP 在役                                                                                                                                                                                                                                  | ✅ 成熟                        |
| L6 并发模型     | loom 算法级枚举                                                             | 7 模型文件 + 32 文件引用                                                                                                                                                                                                                                       | ✅ 成熟（算法级）                   |
| L7 故障注入/混沌 | failpoint + nemesis（周期 CI） | 15 生产文件 / 20 命名注入点 / 61 注入测试 + 周 cron | 🟡 部分——failpoint 注入面 ✅ 成熟（独立 CI job）；nemesis 混沌单机 ✅ 已固化周 cron，多节点随机 nemesis 编排 ⏳（非阻塞；正确性维度已由 #8 三层闭合，见 §9） |
| L8 确定性全集群仿真 | `pks-deterministic-sim`（真实 Raft 升级）                                    | 单进程多节点 + 真实 Raft 状态机 + 线性一致检查器                                                                                                                                                                                                                         | ✅ 生产协议模型                    |
| L9 形式化验证    | TLA+ Raft Safety + Lease 读安全 + 单步成员变更 + WAL 崩溃恢复 + SI 事务 + Pre-Vote 选举 | `RaftSafety.tla` + `RaftMultiSlot.tla` + `LeaderLease.tla` + `Membership.tla` + `WALRecovery.tla` + `SITransaction.tla` + `ElectionPreVote.tla`（+ 五份负向用例 + `SPEC_IMPL_MAP.md`），TLC 实跑通过 + CI 接入（含生产源码路径触发护栏）；含形式化发现并修复的 `pre_vote` 条件3 缝隙 + 生产单元测试 4 例 | ✅ 生产级（规约 + TLC + CI + 实现修复） |

> L6 与 L8 的区别（易混淆）：`pks-loom-models` 枚举**单模块并发原语**的全部交错（算法级）；
>   
> `pks-deterministic-sim` 跑**全集群**场景（可控时钟/网络/分区 + 集群级 history）——两者是双轨，互补不替代。

---

## 3. 测试类型与位置（现状）

### 3.1 12 维度覆盖度（评估口径）

| #  | 维度          | 评级 | 证据                                                                                                                                                                                                                                 |   |   |   |
| -- | :---------- | :- | :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | - | - | - |
| 1  | 单元测试        | ✅  | 12k+ 函数                                                                                                                                                                                                                            |   |   |   |
| 2  | 集成/E2E      | ✅  | 959 文件 + pgwire/tcp/grpc 驱动                                                                                                                                                                                                        |   |   |   |
| 3  | 属性测试(随机)    | ✅  | proptest 123                                                                                                                                                                                                                       |   |   |   |
| 4  | 并发/线程安全     | ✅  | loom + TSan(CI)                                                                                                                                                                                                                    |   |   |   |
| 5  | 崩溃/持久化/故障注入 | ✅  | failpoint + db_stress + 分区注入                                                                                                                                                                                                       |   |   |   |
| 6  | 模糊测试        | ✅  | 38 target + 真实 crash/oom                                                                                                                                                                                                           |   |   |   |
| 7  | SQL/语义一致性   | ✅  | SLT 行业语料 + SQLancer TLP                                                                                                                                                                                                            |   |   |   |
| 8 | 分布式线性一致/混沌 | ✅ | 线性一致**三层完备**：porcupine 检测器单机（ci.yml all-targets + 夜巡）+ **多节点集群接入（D9：三节点真实 TCP 集群混合历史 Wing-Gong 完备判定）** + 确定性多节点仿真（真实 Raft 全种子）；另有多进程三节点 WSL2 故障注入（分区/kill-9/多数派切换，夜巡）+ 单机 nemesis 周 cron；残留=Jepsen 本体编排（非阻塞，见 §9） |
| 9  | 确定性全系统仿真    | ✅  | `pks-deterministic-sim`（本轮新建，真实 Raft，全种子+崩溃全绿，见 §6.1）                                                                                                                                                                              |   |   |   |
| 10 | 形式化验证       | ✅  | TLA+ `RaftSafety` + `RaftMultiSlot` + `LeaderLease` + `Membership` + `WALRecovery` + `SITransaction` + `ElectionPreVote`（TLC 实跑通过 + CI 接入，含五份负向敏感性用例 + `SPEC_IMPL_MAP.md` 字段级对照 + 生产源码路径触发护栏）；并产出一次**真实实现修复**（`pre_vote` 条件3 时效门禁） |   |   |   |
| 11 | 快照/长尾回归 | ✅ | insta 机制落地并真实采用：bitcask 帧/payload 编解码 9 快照 + bitcask 行级 row_codec 3 快照（含 `$vector` 系统段字节基线）+ pks-common 值编解码 3 快照（含敏感性证明），详见 §8 |
| 12 | 覆盖率/CI 编排   | ✅  | 多 job + 平台矩阵 + 60% 门                                                                                                                                                                                                               |   |   |   |

### 3.2 单元测试 vs 集成测试（通用规则，保留）

- **单元测试**：`src/` 内，`#[cfg(test)]` / `{module}_tests.rs`，可访问 `super::*`，秒级。
- **集成测试**：`tests/` 顶层，仅公共 API（`use pks_db::*`），分钟级。

### 3.3 命名与目录（**现状，含历史包袱**）

文档 v1.1 曾"禁止"以下命名，但仓库实践已大量存在，本版如实记录：

- ✅ 仍鼓励：`{module}_tests.rs`、`{feature}_integration.rs`、`{scenario}_e2e.rs`。
- ⚠️ **现实存在且已常态化**：`round*_*_tests.rs`、`bughunt*_*_tests.rs`（按开发轮次/bug 狩猎命名）。
    
  这些是历史遗留，不强制改名（改名风险 > 收益），但**新代码不得新增**此类命名。
- ⚠️ **集成测试实际位置**：`tests/` 顶层 + `tests/audit_archive/`（历史 repro 收敛点），而非 `tests/integration/`。
    
  `tests/integration/` 在愿景中，实践中未全面采用——本版不要求回填。

---

## 4. 分片运行策略（P0 已闭合：把 workaround 固化成正式策略）

背景：`cargo test --lib` 全量（1.1 万测试）会在进程内累积数百引擎实例，触发分配器 fail-fast（segfault）。
  
CI（`workspace-tests.yml`）已按 crate 分片；**本地等价物**为：

```bash
scripts/run-tests-sharded.sh            # 全部（fast + slow）
scripts/run-tests-sharded.sh fast       # 轻量 crate（PR 即时反馈档）
scripts/run-tests-sharded.sh slow       # 慢 I/O 大户（nightly 档）
PKS_TEST_THREADS=4 scripts/run-tests-sharded.sh   # 覆盖并发度（默认 2）
```

原则（与 AGENTS.md 纪律一致）：

- 默认 `--test-threads=2`，每个 crate **独立进程**，避免单进程累积数百引擎实例。
- 排除 fuzz crate（依赖 nightly，归 `fuzz.yml`）。
- 本脚本只跑 crate lib 面；顶层 `tests/` 集成/e2e 归 `ci.yml` / `workspace-tests.yml`。

> **铁律（重申）**：禁止在单进程里跑全量 `cargo test --lib`。单测试目标内也不要逐 case `PksDb::open_memory()`——
>   
> 用 `OnceLock` 共享引擎（见 `tests/dsqp_meta_fuzz.rs` 的 `shared_db()`）。

### 4.1 顶层集成测试的引擎实例口径（2026-09-28 修订：纠正同日早版的过度处方）

先澄清三点，防止"为迁移而迁移"：

- 顶层 `tests/*.rs` **每文件是独立进程**，文件内裸 `PksDb::open_memory()` 本身不是缺陷；
- `TestDbBuilder::build()` 内部同样是 `PksDb::open_memory()`（builder.rs）——**换 builder 不减少引擎实例数**，对 segfault 零贡献；
- segfault 面 = `cargo test --lib` 单进程累积（§5.1）+ 单测试目标内逐 case 高频建引擎
    
  （`dsqp_meta_fuzz.rs` 先例，0xC0000409，已用 OnceLock 修复）。

**真正的规则按实例量，不按构造器**（与 §4 铁律同一条）：

- 单测试目标内逐 case 建引擎超过 ~10 次的，改 `OnceLock` 共享（`dsqp_meta_fuzz.rs` `shared_db()` 范式）；
- 实测高实例量文件（每文件 `open_memory()` 次数，2026-09-28）：`actuate_security_boundary_tests` 78、
    
  `search_ops_helpers_tests` 45、`graph_boundary_tests` 39、`pipeline_core_builder_tests` 33、
    
  `mutation_attack_tests` 28——目前均无 flaky 记录，**列为观察名单**，出问题先改这些，不预动。

**TestDbBuilder 定位：便利项，非正确性项**：

- 价值 = DDL 的 admin 接线（F1 后 fail-closed）+ 标准表样板，用于收敛 49 个复制粘贴的
    
  `make_db`/`setup_db` 本地 helper（重复代码维护问题，非正确性问题）；
- 其 `TEST_LOCK`/唯一后缀设计针对的全局 `ENTITY_GRAPH`/`RELATION_GRAPH` static 已在
    
  Plan 4 P4.R1 删除（实例化到 PksDb），锁与后缀保留作兜底；
- 新代码**可选用**；裸 `open_memory()` **不禁止**。本轮 3 个迁移文件
    
  （`executor_admin_transaction_tests` / `executor_admin_transaction_invariant_tests` /
    
  `txn_flush_failpoint_tests`，实跑 11+9+7 全绿）是样板收敛示范，**不构成批量迁移依据**。

> 统计方法论（保留）：`grep -l pattern tests/*.rs` 在文件数超 argv 上限时假阴性返回 0，
>   
> 统计必须走 `find -print0 | xargs -0`。

- 单一入口：`scripts/check.sh <quick|unit|slow|all|integ|tla|chaos|audit>`——
    
  回答"我改了 X 必须跑什么"的权威出处。

---

## 5. 特殊门禁

### 5.1 全量 segfault 治理（P0）

- **根因（已定位并根治）**：`AuditLogManager` 此前没有真正的 `impl Drop`，只有一个从不调用的
  同名普通方法 `fn drop()`。`Arc<AuditLogManager>` 引用归零时走默认 Drop，导致 `pks-audit-writer`
  后台线程被 **detach**（JoinHandle drop = 不 join），且该线程持有的 `Arc<dyn StorageBackend>`
  强引用把整套存储后端（含 2.6MB `key_locks` / mmap / GC worker）**保活到 channel 断开**。
  **每次 `open_memory()` 都会启动该线程**：build 路径 `crates/pks-engine/src/builder/builder_build.rs:73`
  调用 `audit_manager.attach_storage_with_retention(...)`，而 `open_memory()` 默认即走此 builder
  （`db_construct.rs:148`，默认 bitcask 引擎）。于是每个引擎实例都确定性泄漏一份后台线程 +
  一整套 storage；单进程并发存活大量实例时累积触发 mimalloc fail-fast / segfault。这与
  "分 shard + 限线程即规避"（限制并发存活实例数 = 限制并发 detach 的线程 + storage）的现象完全吻合。
- **修复**：`AuditLogManager` 现实现 `impl Drop`，销毁时调用已有的 `shutdown_writer()` +
  `shutdown_gc()`（断开 `writer_tx` Sender → channel 断开 + `handle.join()` 同步 join 线程），
  storage 强引用随线程退出立即释放。变更见 `crates/pks-executor/src/audit/audit_log/manager_gc.rs`。
- **回归测试**：`crates/pks-engine/tests/segfault_regression_tests.rs`——单进程内循环创建/销毁
  256 个引擎实例（顺序）+ 32 个有界并发实例，验证实例销毁后资源同步回收、不再累积。该测试
  **单文件即单进程**，直接否定"必须分 shard 规避"的必要性（默认路径）。
- **残余分析（已排查收敛，无第二处累积性泄漏）**：
  - `key_locks`（`KEY_LOCK_SHARDS=65536`）是**固定 2.6MB 的实例级字段**
    （`bitcask_backend/open.rs:89`，注释明确"不随 key 增长"），随实例 drop 释放；
    此前被审计线程强引用保活，现已随根因修复一并消除。
  - `GcWorker`（`gc_worker/worker.rs:306`）**已有正确的 `impl Drop`**（set shutdown + unpark +
    `handle.join()`）；测试用 Embedded profile 下 `gc_background_thread=false` → `start_*`
    返回 `None`，不 spawn 线程。非泄漏源。
  - 进程级全局均为 `OnceLock`/`Lazy` **set-once 单例**，不随实例数增长：`GLOBAL_TTL`
    （`cache/ttl_bridge.rs:11`，`Lazy<TtlManager>` 单例）、`GLOBAL_CONFIG`、`GLOBAL_COLUMN_SECURITY` 等。
    **`JOURNAL_WRITE_LOCKS` 在代码库中不存在**（旧假说已证伪）。
  - journal/vlog 临时文件名为 `tmp-journal-{pid}-{nanos}` / `tmp-vlog-{pid}-{nanos}`
    （`bitcask/journal/core/open.rs:68`、`bitcask/vlog/manager.rs:69`），**纳秒唯一，无碰撞**。
  - → 结论：**审计线程泄漏是唯一会造成"单进程实例累积触发 segfault"的根因**，已根治。
- **`os error 5 (AccessDenied)` 是独立 flake，非 segfault**：Windows 下 journal/vlog 临时文件被
  mmap 占用时 `delete_on_drop=true` 在 drop 阶段 `remove_file` 会遭 SharingViolation。与并发度、
  线程数无关，是清理竞态（drop 顺序 / mmap 句柄未释放）。回归测试已用瞬时 IO 错误有限重试规避；
  后续如需根除，应改 Windows 临时文件删除策略（如延迟删除或 `FILE_FLAG_DELETE_ON_CLOSE`）。
- 真并发 bug（竞态被测试暴露）≠ flaky，是资产，P0 修。

### 5.2 Flaky 测试登记制度（保留并沿用）

CI 偶发失败若不登记治理，会侵蚀"红了就要修"的纪律。发现 flaky 时：

1. 在下表登记一行（精确到 `--test <target> <test_name>` 可重放粒度）。
2. 标注症状 + 首次观察日期 + 归因。
3. 30 天内修复或写明根因；超期未动在 review 时阻止相关模块合入新特性。

治理优先级：数据依赖型(隔离改造,P1) > 时序型(换确定性同步,P1) > 资源型(限量复用,P1) > 真并发 bug(修,P0)。

**已知 flaky 登记（截至 2026-09-28）**

| 测试                            | 症状                            | 首次观察       | 归因/状态                                         |
| :---------------------------- | :---------------------------- | :--------- | :-------------------------------------------- |
| `engine_config_tests`（lib 内）  | 偶发 segfault                   | 2026-08-20 | 疑似多引擎实例并发，待复现窗口                               |
| 22 并发测试组（lib 内）               | 偶发失败                          | 2026-08-20 | pre-existing，未逐个归因                            |
| `tests/dsqp_meta_fuzz.rs` 全量跑 | 第 4 族进程 fail-fast（0xC0000409） | 2026-08-20 | **已修**（86e3e0f0）：逐 case 建引擎累积崩溃 → OnceLock 共享 |

---

## 6. 天花板差距已闭合（本轮核心交付）

### 6.1 确定性全集群仿真 —— `crates/pks-deterministic-sim`（差距 #9 ❌→✅）

FoundationDB 式"屠龙技"的起点。定位：在 `pks-loom-models`（算法级）之上，把仿真推到
  
**单进程多节点 + 可控时钟/网络 + 分区注入**的全集群级别。

组成（零运行时依赖，仅 dev-dep `insta`）：

1. `DeterministicRng` — xorshift64，所有"随机"决策唯一熵源（同 seed 完全复现）。
2. `SimClock` — 逻辑混合时钟，测试可回拨/快进。
3. `PartitionNetwork` — 消息投递/丢弃/分区由调度器决定（节点级隔离）。
4. `RegisterNode` — 单 key 线性化寄存器（最小 Raft-ish 主备，写需多数派持久）。作为基线对照存在；正式协议见 `RaftNode`。
5. `Simulator::run_scenario` — 驱动 N 节点 + 客户端（旧 `RegisterNode` 路径），注入分区，记录 history。
6. `LinearizabilityChecker` — 给定 history 判定是否存在合法线性化点序（Wing & Gong 回溯搜索，sound & complete）。
7. **`RaftNode` / `RaftSimulator`（`raft.rs`，已落地 ✅）** — 把被测协议升级为**真实 Raft**：
   - 多槽复制日志（`log`/`wal`）；
   - Leader 选举（任期 + 随机超时 + 多数派投票）；
   - 日志复制（AppendEntries + `prev_index`/`prev_term` 一致性）；
   - **按任期提交规则**（只直接提交当前任期条目，提交当前任期条目隐式提交其前所有条目）；
   - **WAL 持久化 + 崩溃/恢复**（崩溃清内存日志、从 WAL 重载；`commit_index` 由新 Leader 通过
       
     `leader_commit` 重建，**绝不**把 WAL 长度当作已提交量——否则触发 Leader Completeness 违例）；
   - 读安全：Leader 必须"锚定"（已提交前缀含本任期条目，即当选 no-op）后才服务读确认。

跑法：

```bash
cargo test -p pks-deterministic-sim                  # 冒烟（256 种子全线性化 + 真实 Raft 全绿）
cargo test -p pks-deterministic-sim --test deterministic_sim_test  # 含 insta 快照
```

正确性保证：写只在多数派按当前任期复制后才提交并确认；读只在 Leader 新鲜且已锚定（本任期
  
no-op 已提交、隐式追认其前条目）时服务 → history 必然线性化。**实测 13/13 测试通过**
  
（9 单元 + 4 集成）。真实 Raft 子套件加严：`raft_all_seeds_linearizable` 跑 256 个种子全过；
  
`raft_acked_writes_survive_crash` 在崩溃概率 0.12 / 恢复 0.2 / 200 tick / 12 客户端操作下跑 128
  
个种子全过——已修复 seed-2（写索引漂移）、seed-34（未锚定读旧值）、seed-38（WAL 恢复过提交导致
  
的 Leader Completeness 违例）三处真实 Raft 正确性坑。

状态：**差距 #9 已闭合**——`RegisterNode` 已升级为生产级真实 Raft 协议模型，全种子 + 崩溃场景
  
线性一致全绿。


### 6.2 形式化验证 —— TLA+ Raft Safety（差距 #10 ❌→✅）

`docs/formal-verification/` 下：`RaftSafety.tla` / `RaftMultiSlot.tla` / `LeaderLease.tla` / `Membership.tla` / `WALRecovery.tla` / `SITransaction.tla` / `ElectionPreVote.tla`（各含同名 `.cfg`）+ 五份负向用例 + `SPEC_IMPL_MAP.md` + `README.md`。
  
验证**规约**而非实现：用 TLC 模型检查器穷举协议所有可能交错，证明 Safety 不变量永不被违反。

提供**七份安全规约 + 五份负向用例 + 一份字段级对照文档**：

- `RaftSafety.tla`（single-decree 最小核）：单槽单值，`ElectionSafety` + `StateMachineSafety` + `Crash`/`Recover`。
- `RaftMultiSlot.tla`（**真实多槽全 Raft**，与 `crates/pks-deterministic-sim/src/raft.rs` 同构）：多槽日志 + WAL(`diskLog`) + 选举/复制/按任期提交/WAL 恢复，含 `ElectionSafety` + `StateMachineSafety` + `LogMatchingLite`。
- `LeaderLease.tla`（**Lease 读安全**，对应 `crates/pks-distributed/src/leader_lease.rs`）：`LeaseReadSafety`（Lease 有效期内其 `(leader, term)` 必与集群当前一致），覆盖续约/失联/重选，证明 `LeaseDuration < ElectionTimeout` 铁律。
- `Membership.tla`（**单步成员变更安全**，对应 `crates/pks-distributed/src/membership.rs`）：`QuorumIntersection`（变更在途时新旧配置多数派必相交，杜绝脑裂），约束一次只增删 1 个节点。
- `WALRecovery.tla`（**WAL 崩溃恢复持久性**，对应 `crates/pks-common/src/wal.rs` 契约 + storage 恢复协议）：`WALDurability`（已提交 LSN ≤ 已落盘 LSN，commit 不得越过 flush）+ `NoApplyUncommitted`（绝不回放未提交），建模 Append/Flush/Commit/Apply/Crash/Recover/Resume。
- `SITransaction.tla`（**快照隔离提交安全**，对应 `crates/pks-common/src/transaction.rs` 时间戳契约 + 并发控制层）：`NoWriteWriteConflict`（先提交者胜，写写冲突必 abort），建模 Begin/Commit（带 FCW 检测）/Abort。
- `ElectionPreVote.tla`（**Pre-Vote 选举安全**，对应 `crates/pks-distributed/src/election.rs::start_election` + `src/replication/election.rs::pre_vote`）：`HealthyReachesMajority`（「健康」≡ Leader 仍能触达多数派）+ `NoStaleTermInflation`（任期被抬高 ⟹ 必来自日志足够新的候选人）+ `StaleCannotReachQuorum`（陈旧候选人只得 1 票 < 多数派）+ `NoDisruptionWhenLeaderHealthy`（**存在健康 Leader 时任期不得被抬高**）。用**可穷举的集合关系**（`inWindow` 心跳窗口 / `cand ∉ inWindow` / 授予集 `G ⊆ (Servers \ inWindow) \ {cand}`）证明「健康 Leader 期间 pre-vote 无法过半」。证明 P3 防捣乱服务器的核心保证：**陈旧孤立节点无法抬高任期、健康 Leader 不会被打断**。
- 负向用例（放宽约束 / 展示被修复的缺陷，CI/脚本期望其触发对应不变量违例）：`Membership_buggy.tla`（放宽 ±2）、`WALRecovery_buggy.tla`（commit-before-flush）、`SITransaction_buggy.tla`（跳过 FCW）、`ElectionPreVote_buggy.tla`（去掉 pre-vote 门禁）、`ElectionPreVote_nocontact_buggy.tla`（**去掉条件3(a)，即修复前实现** —— 若该用例不再违例，说明安全侧门禁失效）。
- `SPEC_IMPL_MAP.md`（**字段级对照文档**：把每条规约的变量/动作/不变量逐项对应到生产源码，并记录 `election.rs` pre-vote 条件3 的**已落地修复** §5.1）。

**TLC 实跑结果（本地 Zulu JDK 17 + tla2tools.jar，CI 同款）：**

| 规约                                    | 配置                                                                  | 结果                                    | 状态空间                    |
| ------------------------------------- | ------------------------------------------------------------------- | ------------------------------------- | ----------------------- |
| `RaftSafety`                          | 3 节点 / `TermBound=3`                                                | ✅ No error found                      | 512 distinct states     |
| `RaftMultiSlot`                       | 3 节点 / `LogBound=2` `TermBound=2` / 值集 `{v1,v2}`                    | ✅ No error found                      | 822,965 distinct states |
| `LeaderLease`                         | 3 节点 / `TermBound=3` / `LeaseDuration=2` / `ElectionTimeout=3`（安全侧） | ✅ No error found                      | 48 distinct states      |
| `LeaderLease`（反例）                     | 同上但 `LeaseDuration=3` / `ElectionTimeout=2`                         | ❌ `LeaseReadSafety` 被违反               | 35 distinct states      |
| `Membership`                          | 4 节点 / `MinSize=1`（单步 ±1）                                           | ✅ No error found                      | 71 distinct states      |
| `Membership_buggy`（负向）                | 5 节点 / 放宽 ±2                                                        | ❌ `QuorumIntersection` 被违反            | 2 distinct states（首步即破） |
| `WALRecovery`                         | `LSNBound=3`                                                        | ✅ No error found                      | 59 distinct states      |
| `WALRecovery_buggy`（负向）               | `LSNBound=3` / 放开 commit-before-flush                               | ❌ `WALDurability` 被违反                 | 触发违例                    |
| `SITransaction`                       | `Keys={k1}` / `TidBound=4` / `TsBound=5`                            | ✅ No error found                      | 小状态空间（秒级）               |
| `SITransaction_buggy`（负向）             | 同上 / 跳过 FCW 检测                                                      | ❌ `NoWriteWriteConflict` 被违反          | 触发违例                    |
| `ElectionPreVote`                     | 3 节点 / `TermBound=3`                                                | ✅ No error found                      | 448 distinct states     |
| `ElectionPreVote_buggy`（负向）           | 同上 / 去掉 pre-vote 门禁                                                 | ❌ `NoStaleTermInflation` 被违反          | 50 distinct states      |
| `ElectionPreVote_nocontact_buggy`（负向） | 同上 / **去掉条件3(a)**（修复前实现）                                            | ❌ `NoDisruptionWhenLeaderHealthy` 被违反 | 72 distinct states      |

> 五个**负向用例**（连同 LeaderLease 反例配置）均被 TLC 抓到违例 —— 证明规约**确实在验证目标性质**（不是空跑）。负向测试的通过条件是**真的看到 TLC 的 `is violated`**（`run-tlaplus.sh` 已加固，避免把“配置写错不变量名 / 模块解析失败”误判为抓到违例）。

模型检查过程暴露并修正了三处真实协议坑（与 `raft.rs` 的 seed-2/34/38 同源）：

1. `votedFor` 崩溃恢复后必须持久化（否则同任期改投 → 双 Leader，选举安全违例）；
2. 选票必须绑定任期（`BecomeLeader` 仅统计本任期选票，杜绝跨任期借票）；
3. `LeaderAppend` 需有日志长度上限（否则状态空间无限 + `EntrySeq` 越界）。

> ⚠️ **`pks-distributed` 盲区已闭合（P0 结论 + 本轮动作）**：生产共识路径 `crates/pks-distributed`（`election.rs` / `leader_lease.rs` / `membership.rs`）是**独立实现**，**不**复用 `pks-deterministic-sim/src/raft.rs`（`Cargo.toml` 无后者依赖）。已用三层手段对齐：① **字段级对照文档 `SPEC_IMPL_MAP.md`**（把 `LeaderLease`/`Membership`/`WALRecovery`/`SITransaction`/`ElectionPreVote` 逐项对应到生产源码）；② **路径触发护栏**（CI 的 `paths` 含这些生产源码文件，含 `replication/election.rs`，改动即自动重跑规约）；③ **Dedicated 选举规约 `ElectionPreVote.tla`** —— 显式建模了此前未被任何规约覆盖的 **P3 Pre-Vote 阶段**。
>
> ✅ **一个由形式化发现、并已落地的实现修复**：`replication/election.rs::pre_vote` 条件3 原只判 `role != Leader`（注释却写「heartbeat 在窗口内则拒绝」），故**日志已更新但被分区**的节点仍可通过 pre-vote 抬高任期、逼健康 Leader 退位（**可用性扰动窗口，非安全违例**）。现已补 **条件3(a)**「距上次合法 Leader 消息 < `election_timeout_min` → 拒绝」，时效锚点 `RaftInner::last_leader_contact` **下沉到协调器**（在 `handle_append_entries` / `handle_install_snapshot` / `become_leader` 刷新）——因为 `pre_vote()` 有两条调用路径（`ElectionManager::handle_request_vote` 与 `grpc_transport` 入站 RPC 直连协调器），只改 ElectionManager 会漏掉 gRPC 面。安全侧 `ElectionPreVote.tla` 现证明 `NoDisruptionWhenLeaderHealthy`（TLC: 448 states, No error），负向 `ElectionPreVote_nocontact_buggy.tla` 作为**回退护栏**期望违例。生产单元测试 4 例锚定（`replication/election.rs::tests`）。详见 `SPEC_IMPL_MAP.md` §5.1。
>
> ⚠️ **条件3(a) 的上游配置前提**：窗口取 `election_timeout_min`，安全性依赖「心跳间隔 << 最小选举超时」（`types.rs` 默认 50ms << 150ms）。若把 `heartbeat_interval_ms` 调大到接近 `election_timeout_min_ms`，窗口内节点可能不足多数派 → 保证失效。CI `paths` 已含 `types.rs` 与 `replication/{mod,follower,snapshot,lifecycle}.rs`。

**接入方式（已全部落地）：**

- CI：`.github/workflows/formal-verification.yml` —— 改 `docs/formal-verification/**`、`scripts/run-tlaplus.sh` 或生产源码（`leader_lease.rs` / `membership.rs` / `election.rs` / `replication/election.rs` / `replication/{mod,follower,snapshot,lifecycle}.rs` / `types.rs` / `wal.rs` / `transaction.rs`）时推/PR 自动跑；外加每周一 UTC 06:00 周期复验 + 手动触发。**CI 直接调用 `bash scripts/run-tlaplus.sh`**（本地与 CI 单一可信来源，跑 7 安全规约 + 5 负向用例，含负向测试加固）。
- 本地一键：`scripts/run-tlaplus.sh`（无 Java 时自动下 Zulu JDK 17 + tla2tools.jar）/ `scripts/run-tlaplus.ps1`（Windows 原生）；不带参跑全部，带 `SpecName` 跑单个，带 `--negative SpecName` 跑负向用例（大小写=模块名）。
- 注：`LogBound=3`/`TermBound=3` 会把状态空间推到数千万级（实测 >2300 万仍在增长）；CI/本地默认用 `2/2` 保分钟级，要更强证明可在 `.cfg` 上调高。`WALRecovery`/`SITransaction` 状态空间很小（秒级）。

后续路线（plan41 §8 既定 + 本轮扩展）：把字段级对照做成自动化漂移检测（nightly 比对规约常量与实现 `majority()`/`election_timeout_min()` 等）；补 Liveness 属性（`Termination`/`LeaderElection`）；在更大 `LogBound`/`TermBound`/`LSNBound` 上复验以强化证明。
  
**本轮已完成**：按 `SPEC_IMPL_MAP.md` §5.1 修复 `pre_vote` 条件3（补条件3(a)「heartbeat 在窗口内则拒绝」），`ElectionPreVote.tla` 安全侧转正为 `No error` 并新增 `NoDisruptionWhenLeaderHealthy`，原缝隙用例更名为 `ElectionPreVote_nocontact_buggy.tla` 作为回退护栏。

---

## 7. 测试资产清理 SOP（P1 已闭合）

问题：`tests/_eb_tmp_persistent_*`、`tests/audit_archive/`（110 文件/1.6M）、`deepseek_audit/`（37 批/20M）、
  
`fuzz/artifacts/` 等存在堆积。

- **扫描（只读、绝不删）**：`scripts/scan-test-assets.sh` —— 列出上述资产堆，供人工审查。
- **SOP**：`docs/test-asset-cleanup-sop.md` —— 原则：报告优先、不删在用回归用例、收敛后再删、空目录可删。
- **防复发**：`audit_archive` 的历史 repro 收敛进 `corpus/` 或删除；临时目录在 CI 前清场。

---

## 8. 快照/长尾回归（差距 #11 ✅ 已闭合：insta 机制落地并真实采用）

全仓 `insta::`/`assert_snapshot` 曾为 **0**。现已从“破零演示”推进到**在真实生产模块上采用**
（依赖锁定 1.48.0，零网络可解析）：

- `pks-deterministic-sim`：`trace_snapshot_is_stable`（集群仿真 trace 渲染）——首个引例。
- `pks-bitcask`：`bitcask/format/encode_snapshot_tests.rs`——**帧与 payload 编解码字节** 9 张快照
  （`encode_frame` 3 + `encode_insert_payload` 2 + remove / vlog / namespace 4）。
- `pks-common`：`binary_codec/snapshot_tests.rs`——**核心值编解码字节** 3 张快照
  （保序 i64 边界表、全变体 tag 表、F64 总序边界）。
- `pks-bitcask`：`bitcask_backend/serialize/row_codec.rs`——**行级序列化字节** 3 张快照
  （含 `$vector` 系统段 envelope 字节基线，随向量随行耐久落地）。

全仓快照现共 **16 张**（trace 1 + bitcask 帧/payload 9 + bitcask 行级 3 + pks-common 值编解码 3）。

**为什么首选落在编解码**：字节格式是“静默破坏”风险最高的面——字段宽度 / TAG / CRC 覆盖范围一位之差，
功能测试常仍全绿（编码/解码成对改动互相抵消），但已落盘数据可能读不出、或排序语义静默翻转
（`CompactValue` 刻意保证“字节序 == 数值序”）。快照把整条字节序列固化为可 diff 基线。

**敏感性已证（非摆设）**：受控实验——把 `TAG_INSERT` 由 `0x00` 改成 `0x09`，相关 2 张快照**立即变红**；
还原后 12/12 全绿（其后行级快照再扩 3 张，现全仓 16 张）。证明基线是"承重"的，而非空转。

**项目快照标准（新约定）**：复杂输出（查询计划、编解码、trace 渲染）优先用 insta 把“手维护断言”
转成“快照 diff 审核”。新增快照走 `cargo insta review` 流程，`.snap` 文件随源码提交；
有意变更线格式时先 review 再接受，**禁止无脑 `INSTA_UPDATE=always` 覆盖**。
---

## 9. 混沌/线性一致常态化（差距 #8 ✅ 已闭合：线性一致三层完备，仅剩编排工具链残留）

已具备（**均为真实现，非骨架**）：

- **线性一致检测器（三层）**：`tests/porcupine_checker.rs`（Wing & Gong 1988 区间回溯，
  sound & complete）——
  1. **单机面**：`tests/linearizability_checker_tests.rs`（检测器自测 + 真并发历史），
     `ci.yml` 根包 `--all-targets` 覆盖 + 夜巡 `linearizability_checker` 任务；
  2. **多节点集群面（本轮收口，D9）**：`tests/linear_consistency_tests.rs::
     d9_porcupine_linearizability_on_three_node_cluster` 把检查器接上**三节点真实 TCP
     集群**——3 客户端并发混合负载（Majority ack 写 + Leader applied 读 + 交叉读），
     客户端墙钟区间采集 54 条历史，Wing-Gong 完备判定 **Linearizable**（9/9 全绿）；
     夜巡 `multinode_linearizability` 任务固化，`plan41-wiring-guard.yml` 守护挂载；
  3. **确定性多节点**：L8 `pks-deterministic-sim`（真实 Raft，256 种子 + 崩溃场景
     线性一致全绿）——与混沌互补（前者穷举可控场景，后者随机注入）。
- **多进程三节点真实集群**：`tests/wsl_three_node_tests.rs`（WSL2 内独立 `raft-node`
  进程 ×3，真多进程形态）——网络分区（leader 隔离）、kill -9 崩溃、多数派切换、
  过程扰动；夜巡 `wsl_three_node` 任务（另有 `wsl_two_process` / `wsl_fault_injection`）。
- **单机 Jepsen 式 nemesis**：`tests/chaos_nemesis_tests.rs`（负载 + 故障 + 守恒律
  L1/L2 三合一），固化进周期 CI `.github/workflows/chaos-nemesis.yml`（每周一
  UTC 02:00 + 手动触发），跑 `--features sql-full,nemesis-faults -- --test-threads=1
  --ignored`。语义：只选 pre 类注入点、排空后守恒律对账、防假绿（100% 注入必须出现
  可见故障）。
- **小时级深跑**：`benches/chaos_deep_run.ps1`（周度档 ≈1h+ 对账；人工触发，宁缺毋滥）。

**评级依据**：分布式线性一致的**正确性覆盖已三层完备**（任意并发交错的模型检查器判定
——单机、单进程多节点真实 TCP、确定性多节点仿真三面都闭环），多进程真实集群的分区/
崩溃确定性场景亦有夜巡防线。#8 由 🟡 升 ✅。

**残留（明确非阻塞，属编排工具链而非正确性缺口）**：对真实多进程集群的**随机 nemesis
长跑编排**（Jepsen 本体的 Clojure nemesis/checker 全家桶）——其正确性价值已被上述
"porcupine 多节点完备判定 + 确定性仿真随机注入 + WSL 多进程确定性故障场景"三层取代，
剩余仅编排便利性；留到分布式形态对外交付时按需补。

## 10. 覆盖率目标

- **地板**：60%（CI 60% + 1% 漂移棘轮），沿用不变。
- **非硬性阻断**：没有任何严肃数据库用绝对行覆盖阻断合并；真质量门 = 功能测试套件（SLT / 差分 / 混沌）。
- **方向**（评估建议）：核心模块 `crypto`/`storage`/`executor` 提到 75%+，非核心维持现状。不强制。

---

## 11. 测试编写规范（通用，保留）

### AAA 三段式

```rust
#[test]
fn test_cache_insert_retrieves_value() {
    // Arrange
    let mut cache = Cache::new(10);
    // Act
    cache.insert(key, value);
    // Assert
    assert_eq!(cache.get(key), Some(value));
}
```

### 精确断言原则

- ✅ `assert_eq!(result, expected_value)`；❌ 避免 `assert!(result.is_some())`。
- ✅ 每测试只验证一个行为；断言失败应清楚指出问题。

### Import 规范

- 单元测试：`use crate::...`（非 `use pks_db::...`）。
- 集成测试：`use pks_db::...`，不访问私有接口。

---

## 12. 持续改进

### 短期（1–2 周，本轮已交付大部分）

- [x] 分片运行器 `scripts/run-tests-sharded.sh`（P0 固化 workaround）
- [x] 资产扫描 `scripts/scan-test-assets.sh` + 清理 SOP（P1）
- [x] 确定性仿真骨架 `pks-deterministic-sim`（天花板 #9）
- [x] TLA+ Raft safety 规约（天花板 #10）
- [x] nemesis 周期 CI（P2 混沌常态化）
- [x] insta 破零（差距 #11）
- [ ] 根因清零全量 segfault（首项已修：审计 writer 线程泄漏 → `AuditLogManager` 补 `impl Drop` + 单进程回归测试 `segfault_regression_tests.rs`；bitcask `key_locks` 2.6MB/实例、无界全局 `GLOBAL_TTL`/`JOURNAL_WRITE_LOCKS` 残余分析进行中）
- [x] TEST_STANDARDS 重写对齐现状（本版）

### 中期（1 个月）

- [x] `pks-deterministic-sim` 挂真实 Raft 状态机/WAL（✅ 已落地，全种子 + 崩溃场景线性一致全绿）
- [ ] insta 扩面到查询计划/渲染模块（编解码面已完成：bitcask 帧/payload 9 + bitcask 行级 3 + pks-common 值编解码 3）
- [x] TLA+ 扩为多 log 槽全 Raft（`RaftMultiSlot.tla`）+ 进 CI（`.github/workflows/formal-verification.yml`，TLC 实跑通过）✅
- [x] TLA+ 扩至 Lease 读安全（`LeaderLease.tla` ↔ `pks-distributed/leader_lease.rs`）+ 单步成员变更（`Membership.tla` ↔ `pks-distributed/membership.rs`）+ 负向敏感性用例（`Membership_buggy.tla`），全部进 CI + 本地一键脚本（`scripts/run-tlaplus.sh`/`.ps1`）✅
- [x] TLA+ 再扩至 WAL 崩溃恢复持久性（`WALRecovery.tla` ↔ `pks-common/wal.rs` 契约 + storage 恢复协议）+ 快照隔离提交安全（`SITransaction.tla` ↔ `pks-common/transaction.rs` 时间戳契约 + 并发控制层），各配负向敏感性用例（`WALRecovery_buggy.tla`/`SITransaction_buggy.tla`），全部进 CI + 脚本✅
- [x] TLA+ 补 **Pre-Vote 选举安全**（`ElectionPreVote.tla` ↔ `pks-distributed/election.rs` + `replication/election.rs`），配负向用例 `ElectionPreVote_buggy`（去门禁）与 `ElectionPreVote_nocontact_buggy`（**条件3(a) 缺失=修复前实现**）；同时补 `SPEC_IMPL_MAP.md` §5 字段级对照与 §5.1 修复记录✅
- [x] **修复 `pre_vote` 条件3 缝隙**（`SPEC_IMPL_MAP.md` §5.1）：协调器新增 `last_leader_contact` 时效锚点 + 条件3(a)「距上次合法 Leader 消息 < `election_timeout_min` → 拒绝」；`ElectionPreVote.tla` 安全侧转正含 `NoDisruptionWhenLeaderHealthy`（448 states, No error）；生产单元测试 4 例✅
- [x] `pks-distributed` 盲区闭合：`SPEC_IMPL_MAP.md` 字段级对照文档 + CI 生产源码路径触发护栏（改 `leader_lease.rs`/`membership.rs`/`election.rs`/`wal.rs`/`transaction.rs` 即重跑对应规约）✅
- [x] 变异测试接入 CI（`.github/workflows/mutation-testing.yml` nightly + 手动，跑 `scripts/run-mutants-pilot.sh`）✅

### 长期（持续）

- [ ] 覆盖率对核心模块提到 75%+
- [ ] 与顶级项目保持对齐（roachtest 式、TiPocket 式常态化）

---

*文档版本: v2.0*
  
*最后更新: 2026-09-28*
  
*维护者: 开发团队*
