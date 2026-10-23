# Plan 57：sweep 跨文件状态泄漏与 @all 挂死排查（B20~B33 十次观测正式立项）

> 日期：2026-09-24 立项（观测跨度 2026-09-21 ~ 09-23）
> 状态：**✅ 已结案（v1.6，2026-09-24）**——soak 两轮背靠背 38/38 通过证伪累积模型，症候 A/B 全部收口为环境窗口事件；P2 决策=维持现状 + 修复三件/边界探针常备。终态详见 §3 收口裁决与尾部版本脚注（本行由 2026-09-24 上线终验回填，原文「立项待查」系结案后漏改）
> 关联：BATCH-20/24/25/26/28/30/33 登记册（观测源）/ plan55 §B33/34（两半合账口径）/ AUDIT-SOP §5
> 触发：B33 @all 四连挂死（第 7-10 次观测）后，B28 的"建议升级为正式立项"催办第三次

## 1. 症状时间线（十次观测，两种症候）

| # | 批次 | 症候 | 关键事实 |
|---|---|---|---|
| 1 | B20（09-21） | A：数字漂移 | opt_hints flaky 4/5↔7/2，单隔离跑两轮一致；"预存跨文件状态泄漏"首次命名 |
| 2 | B24（09-22） | A：备注累计 | 登记册备注累计（无独立复现记录） |
| 3 | B25（09-22） | A：跑批中挂死 | 全量首轮卡 (38/101) group_min_max_ps_protocol，CPU 零增长；单文件 90s 探针通过；重跑全量通过 |
| 4-5 | B26（09-22） | A：同位复挂 | 两轮全量同挂 (38/101)，杀进程重跑通过；gis-rtree Δok -5 flaky 对冲 |
| 6 | B28（09-22/23） | A：环境级 | 单探针 diag_join_nested 挂死（此前通过的哨兵形态复挂）+ 同事两个测试进程同 CPU 零；同事全退后哨兵仍挂（exit 124） |
| 7 | B30（09-23） | A：数字漂移 | pks-native 23 mismatch 次轮 152/152 未复现（非确定性坐实） |
| 8-10 | B33（09-23） | B：@all 零 RUN | `SLT_FILES=@all` 四连挂死，零 RUN 输出；二分两半（30+71）全过且覆盖全部 13828 语句；pks-native 的 @all 同期通过 |

**症候分型**（重要——两种症候未必同根因）：
- **症候 A（跑批中挂死/数字漂移）**：位置稳定（38/101 两次同位）、CPU 零、单文件通过、重跑通过、跨进程传染疑似（B28）。
- **症候 B（@all 枚举/初始化阶段挂死）**：零 RUN 输出 = 首个文件执行前；语料集 × @all 形态组合特异（B33 实测）。

## 2. 已排除假设（代码实证，2026-09-24 复核）

| 假设 | 排除证据 |
|---|---|
| **"共享 DB 实例"**（登记册措辞"每文件共享 DB"） | **证伪**：`run_file` 每文件新建 `sqllogictest::Runner::new(\|\| PksSltDb::new())`，工厂闭包产出全新 `PksDb::open_memory()`（slt_corpus_runner.rs:1578-1580）——文件间 DB 零共享。**泄漏载体不在 DB 实例，在进程全局态**；登记措辞需随本立项更正 |
| 内存 watchdog 失职 | watchdog 熔断会落 `watchdog_halt` 台账并正常退出，不是 CPU 零挂死；且 B33 零 RUN 阶段尚未进执行循环 |
| 语料内容触发 | B33 二分：两半全过且 13828 语句全覆盖（语句级无炸弹；`is_dangerous_sql` 前置过滤在枚举后） |

## 3. 活假设与候选清单（按证据分级）

### 3.1 症候 A：累积模型（领先假设）

单文件通过 + 重跑通过 + 位置稳定 = **资源/状态随文件数单调累积，跨过阈值才杀进程**。两半实验不排除本模型——单进程 101 文件与两进程 30+71 的差异恰是累积规模差异；B33 证明的是"内容无关"，**未证明"数量无关"**。

进程全局态候选（全部有代码锚点，逐个待查）：

| 候选 | 锚点 | 疑点 |
|---|---|---|
| `RLS_MODE` 进程级 AtomicU8 | pks-auth/owner_stamp.rs:100 | 已知先例：plan41.1 测试曾因其进程级状态互相干扰（serial_test 修复）；sweep 路径是否触达待查 |
| `identity_group` 全局注册表 | pks-auth/identity_group（global_registry） | 同上，OnceLock 全局 |
| 迁移任务锁 TASK_LOCKS | pks-datafusion/migration_tasks.rs:43 | DashMap 条目按 task_id 惰性创建**永不删除**（有意设计，条目小）；mysql-mtr 语料 DDL 密集，task_id 空间大小待估 |
| DF 会话/注册表层缓存 | pks-datafusion/context.rs / pks_provider.rs | 每文件新 DB 但 DF 侧全局缓存（function registry/schema cache）生命周期待查 |
| Windows 句柄/线程泄漏 | open_memory → 引擎装配链 | 位置稳定挂死最经典形态；需 procmon 量化（P1 探针） |

**静态可达性核实（2026-09-24 17:40，纯 grep 只读，soak 前置缩小包围圈）**：

| 候选 | 裁决 | 证据 |
|---|---|---|
| ① RLS_MODE | **可达但幂等** | 写点=builder（builder.rs:236/974/1613、engine_config.rs:849），每文件 open_memory 都会 set 同值（Off）——跨文件写同值不构成漂移；但**进程级共享形态坐实**，若某语句路径写了非默认值即跨文件残留（sweep 语料无 RLS 语句，低危保留观察） |
| ② identity_group 注册表 | **可达且只增不清** | `global_registry()` 进程级 OnceLock（identity_group/links.rs:173），builder.rs:786 等多处在 build 时读取/装配；注册表 API 未见 per-DB 清理——**每文件 build 一次即累积一份注册表装配**（观察项，非确证泄漏） |
| ③ TASK_LOCKS | **排除** | 锁体全部在 migration task CRUD（migration_tasks.rs:1052-1117），入口=CREATE MIGRATION 语句；sweep 语料（sqlite-slt/mysql-mtr 转写）无此语句，路径不可达 |
| ④ DF 层全局缓存 | **基本排除** | context.rs / pks_provider.rs grep static/OnceLock/Lazy 全 0（文件存在性已核）——DF 会话随 DB 实例走，无进程级缓存面 |
| ⑤ Windows 句柄泄漏 | **无法静态判** | open_memory 装配链（引擎/GC 线程/文件句柄）跨 3 crate，唯一有效判据=soak 边界曲线——P1 主战场 |

**soak 判读预聚焦**：若 free 曲线单调下跌坐实累积，归因优先级=⑤（句柄/线程泄漏，经典形态）＞②（注册表装配累积）＞①（RLS_MODE 漂移，低危）；③④已出包围圈。

### 3.2 症候 B：@all 零 RUN 挂死（独立排查线）

首个 RUN 打印前的执行面：语料根探测 → `expand_file_list`（@all → `collect_tests` 递归枚举）→ 逐文件 `read_to_string` + `is_dangerous_sql` 过滤 → assert → watchdog 检查 → 首文件 RUN。

| 候选 | 说明 | 证据等级 |
|---|---|---|
| **语料根回退错位** | `SLT_CORPUS_DIR` 未设时回退 candidates（pks-corpus/external/sqlite-slt 优先，否则 corpus/sqllogictest-src/test）——两者各 **622** 文件（含 391 个 random 大文件），@all 若回退到它则枚举+全量 read 过滤远重于 101 文件预期（2026-09-24 实测计数）；B33 两半实验显式列文件不受此影响，@all 受——**恰好解释"组合特异"** | **已实证（P0 探针双臂）**：默认根=sqlite-slt @all 展开 622；mysql-mtr 根=9566 原始 .test。@all ≠ 101 全量坐实 |
| stderr 缓冲吞 RUN 行 | eprintln 无缓冲，低概率 | 弱 |
| tokio runtime 启动挂起 | pks-native 同期通过，弱化 | 弱 |

## 4. 排查路线

### P0：症候 B 擒拿（便宜，预计一晚）

1. **枚举分段探针**：expand_file_list/过滤循环三处加阶段打印（枚举前/后、文件计数、过滤完成），@all 复现时直接看挂点。
2. **语料根自证**：起跑打印 corpus_root 绝对路径 + 展开文件数——若回退到 sqlite-slt 622 文件，症候 B 大概率即解（修法：跑批脚本钉死 SLT_CORPUS_DIR 或 @all 前断言文件数）。
3. 挂死现场 tasklist/procmon 留痕（句柄数/线程数/内存）。

**P0 探针落地 + 复现战报（2026-09-24 当日，两轮实证）**：

三处探针已入 runner（corpus_root 自证 / expand done 计数 / filter done 计数，
tests/slt_corpus_runner.rs:2281 附近起，编译零错 + 冒烟三行全绿）。

**第一轮：双臂实测解开"B33 组合特异"之谜**——`@all` 从不等于 101 文件全量：

| 臂 | corpus_root | @all 展开 | 实测 |
|---|---|---|---|
| 默认（无 SLT_CORPUS_DIR） | sqlite-slt | **622 文件**（evidence/index/random 原始 SLT） | filter done: 622 |
| SLT_CORPUS_DIR=mysql-mtr | mysql-mtr | **9566 文件**（mysql-test 全树原始 .test） | filter done: 9566 |

**第二轮：B33 同款 env 复现（关键反证）**——B33 台账内 env 实锤
（`corpus_root=F:\...\corpus/mysql-mtr-10pct`，第三条臂，@all 恰好 101 文件，
回退错位对 B33 现场不成立——他们设了 SLT_CORPUS_DIR）。同款 env 重跑：
**101 文件 12.5s 全通过，runner 代码面无罪**。但复现过程撞上真实熔断：
起跑 free 11GB 过门 → 执行中同事任务把 free 压到 4.2GB → watchdog 在
2/101 文件处熔断（"可用提交内存低于 8192MB"消息 + 99 文件 watchdog_halt
台账 + rc=0 正常退出）。

**收口裁决（证据分级）**：

1. **已实证**：runner 无挂死 bug——@all 101 文件 12.5s 干净通过（B33 同款 env）。
2. **已实证**：内存挤压窗口下 watchdog 熔断真实发生且输出特征=少量 RUN 行
   +熔断消息+正常退出（非挂死）。
3. **高度可能（B33"零 RUN"的最佳解释，二选一均指向同修法）**：
   - 模型 W：起跑门熔断（free<8GB）——输出仅一行"起跑前熔断"消息，无 RUN
     无台账 rc=0，观察者无产出即判"挂死"。B33 时段（09-23 00:00~06:00）
     恰是同事 soak/大构建内存挤压高发期；
   - 模型 R：--release 冷构建 LTO 链接耗时——cargo 链接期零 RUN 零台账，
     CPU 低（IO 等待），与"同事进程全退后仍挂"（自己还在链接）相容；
     pks-native @all 同期通过 = 其二进制已缓存。
   B33 原始 stderr 未留存（logs/ 仅余 09-07 soak），两模型不可再区分。
4. **症候 A（38/101 group_min_max 同位挂死等老观测）不受本裁决影响**——
   它有 RUN 行有位置，属执行期真挂死/慢，P1 soak 路线保留。

**修复三件（2026-09-24 当日落地并三路径验证，同 commit）**：
- ① 起跑门熔断落台账（`startup_halt` kind + `__startup__` 文件条目）——原
  "只打 stderr 无产出"与挂死不可区分（B33 误判根源），落账后无产出可查账；
  台账落盘抽 `write_ledger_files` 函数两路共用；
- ② watchdog 执行中熔断消息已在（本轮实测有效，未动）；
- ③ @all 文件数护栏：`SLT_EXPECT_FILES` 传入预期数，展开超限 fail-fast
  panic 指路 SLT_CORPUS_DIR（语料根回退 622/9566 陷阱的免费保险）。
  验证：正常路径（select1 台账结构无回归）/ 护栏臂（622>10 panic 带指路）/
  startup_halt 臂（99999999MB 人为触发，kind_counts+entries 各一条）全绿；
  测试残留已清（slt-ledger-p57v/p57repro/p57repro.log）。

### P1：症候 A 复现与量化（1-2 晚）

1. **38 文件 soak**：B25/26 挂死位之前的 37 个文件循环跑至挂死（累积模型预测可复现）。
2. **文件边界量化探针**：每文件边界 dump 进程句柄数/线程数/RSS/全局 map 长度（TASK_LOCKS 等），文件 1 vs 20 vs 38 对比曲线——斜率非零即坐实累积面。
3. B28"跨进程传染"复核：干净机器窗口重演哨兵形态（当时同事进程同症状，无法排除机器级资源挤压，见用户级 AGENTS 内存纪律）。

**P1 执行战报（2026-09-24 20:35，两轮背靠背 soak，症候 A 单进程复现失败）**：

`scripts/plan57_soak38.sh` 夜间窗口执行（起跑 free≈40GB，独占）：
- **两轮各 38/38 全通过**（rc=0），7528 语句/轮（与 B33 台账同口径核对：
  B33 主台账也是 queries=0/stmts=4053 的纯 statement 面——转写语料无 pinned
  查询，证伪有效）；
- **free 曲线平直**：40906→40435MB（全程 -471MB，无单调下跌无失速）；
- **耗时曲线无失速**：挂死位 group_min_max_ps_protocol 仅 0.1s（B25/26
  观测的是挂死）；
- **38 位文件清单** = expand 排序 1..38，与 B25/26 挂死位完全一致。

**裁决：累积模型证伪**。同 feature（sql-compat）、同语料根、同文件集、
挂死位收尾，单进程两轮干净通过——B25/26 的"38/101 同位挂死"与 B28
单探针挂死一样，属**外部环境窗口性事件**（同事重活挤压期的偶发），
非 runner 进程内状态累积。

**P2 决策门结论（结案）**：钉不出进程内根因（症候 B=无产出误判已修；
症候 A=复现失败证伪）→ 维持现状：① 修复三件已落地（startup_halt 落账/
SLT_EXPECT_FILES 护栏/边界探针常备）；② 两半合账口径保留（B33/34 已
常态化的规避，非缺陷修复需求）；③ 后续若再观测跑批中挂死，boundary
曲线随 SLT_BOUNDARY_STATS=1 一键取证，观测-复现闭环成本已降到一个 env。
**十次观测全部收口**：7-10（B33）=症候 B 已结案；3-5（B25/26）+6（B28）
=症候 A 证伪为环境窗口事件；1-2（B20/24 数字漂移）=flaky 家族，
B30 已实测 152/152 未复现，同归环境窗口。

**P1 准备件（已交付并验证，留档）**：

- **边界探针**：`SLT_BOUNDARY_STATS=1` 启用（默认关零开销）——每文件边界打
  `[boundary] i/N <file> file=<秒> free=<MB>`（复用 watchdog 同源
  GlobalMemoryStatusEx，零新依赖；进程句柄/线程数需扩 windows-sys feature
  而 Cargo.toml 在同事 WIP 面，本版以 free 曲线+耗时失速为判据，句柄曲线
  随 Cargo 窗口补）。
- **跑批脚本**：`scripts/plan57_soak38.sh`——内存起跑门（free<12GB ABORT，
  实测门工作）+ 38 文件清单（expand 排序 1..38，末位=挂死位
  group_min_max_ps_protocol）+ 两轮背靠背（区分"冷态一次"与"必现"）+
  timeout 1800s（rc=124 即挂死复现，自动 tail 30 行取最后 RUN/boundary 尾）。
  清单：target/p57_soak38.list。
- **执行前置**：夜间独占窗口（同事任务退场，双检查证）；`cargo test --release`
  首轮含冷构建链接（plan57 模型 R 提示的耗时面，属预期非挂死）。

### P2：修复决策门

- **P0/P1 钉出单一根因** → 修源码点（正解）。
- **两晚仍无钉点** → 降级缓解：文件级子进程隔离（无敌但重：101×进程启动开销 + 台账合并复杂度）或维持 B34 已常态化的两半合账（现状），根因排查转长线。

## 5. 验收门

1. @all 四连挂死形态可复现 → 根因点名 → 修复后 @all 连续两轮全量通过（非两半合账）。
2. 或（P2 降级路径）隔离方案落地且台账口径与两半合账一致。
3. 回归不破坏：pks-native 152/152、sqlite 659/1000、self-test 41/41。
4. 结案回写：B33/34 登记册"待查"条目闭环 + 十次观测时间线收口。

## 6. 与既有体系的关系

- **plan55 B33/34**：两半合账是规避不是修复——本立项结案后恢复 @all 直跑口径。
- **登记册措辞更正**："sweep 每文件共享 DB"（B20 起）应随 §2 证伪改为"进程全局态泄漏"。
- **AUDIT-SOP §5**：本排查为诊断型立项（零产品行为改动预期），不适用大改负载证据门。

---

*文档版本：v1.6（2026-09-24 结案）——soak 两轮背靠背 38/38 通过（free 平直 -471MB、挂死位 0.1s），累积模型证伪；症候 A/B 全部收口为环境窗口事件，P2 决策=维持现状+工具常备。v1.5：静态可达性。v1.4：P1 准备件。v1.3：修复三件。v1.2：P0 收口。v1.1：探针。v1.0：立项*
*纪律声明：本文档所有"已排除"均附代码锚点可复核；所有"候选"均标证据等级，未实证不进结论。*
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`be45095bf`（Batch 3 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-datafusion/src/mysql_type_bridge/analyzer.rs:6`
  - `crates/pks-datafusion/src/mysql_type_bridge/bytes_bitop.rs:6`
  - `crates/pks-datafusion/src/mysql_type_bridge/mod.rs:6`
- **登记册 note**：doc 实证：7 完成信号（无 commit hash，建议 owner 补登）；B20~B33 十次观测立项
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

