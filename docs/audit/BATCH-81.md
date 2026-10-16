# BATCH-81 登记册（跑批器死锁根修：任务③线程装置三形态演化，2026-10-16；80 号被同事动态除法批占用顺延）

- 编号说明：v14 pg-regress 验收触发 → 跑批器 `run_record_hard_kill` 死锁根修；非语料批次
- 改动面：`tests/slt_corpus_runner.rs`（单函数重写 + 调用点 2 处 `.await`）

## 一、发现链（全实锚）

1. **v14 验收 seg1 首跑**：`aggregates.slt:232` `select sum(null::int4) from generate_series(1,3);` 60s 挂死 → `stmt_timeout_hard` → **共享库毒化熔断**（HARD_KILL_LEAK_LIMIT=1），全段 93 文件弃跑。
2. **两文件最小集**（00_test_setup + aggregates）稳定复现；跳过 aggregates 后 arrays.slt:2167（`array_agg(distinct ... order by ...)` FROM generate_series）同样挂死；再跳过 boolean.slt:349（普通两表 join）也挂——**不是特定语句型，是累积状态型**。
3. **排除矩阵**（全部干净复测）：
   - 单跑同语句（router 直连/OS 线程 block_on 装置/scope_principal 包裹/无分号形态/setup 41 条重放+探针）→ 全不挂
   - 摘 RlsHook / 禁 enum_fn_udfs+duckdb_fn_batch4 / 禁 pg_catalog 注册 / 禁 check_estimated_rows UDTF → 全仍挂
   - 无共享 catalog（每文件新库）→ 仍挂（15 文件各 1 次，boolean 在列）
   - **v13-era worktree（0a1af2126 干净代码）同文件集** → 70.5s 全过零 timeout
4. **git bisect**（0a1af2126..64f508697，setup+boolean 最小集）：first bad = **64f508697**（该提交捎带入库的同事任务③ WIP：每语句 spawn 专属 OS 线程 + `Handle::block_on` + `recv_timeout` 硬杀装置）。
5. **分段追踪**（EXEC-PRE/POST + SQL-PHASE）：挂死点 = `df.collect()`（物理执行层），规划/注册/预处理全正常通过。
6. **回退 runner 到 a361d4b61（任务③装置入库前）** → GOOD。定罪完成。

## 二、死锁机理

原任务③装置：专属 OS 线程内 `handle.block_on(runner.apply_record(...))` —— 从**非 worker 线程** block_on 进入外层 multi-thread runtime。`df.collect()` 内部 spawn 的 DF 任务若被调度到「正被 block 的调用方 worker」上 → **唤醒丢失** → 整条语句永不 resolve。无共享 catalog 时单文件内自愈（文件结束换新库/新会话），共享 catalog 时泄漏线程持有共享 PksDb → 连环挂死熔断。

同事 v7 sqlite 线全绿未暴露：slt_good 文件形态（纯 SELECT 语句流）不触发该调度窗口；pg 语料 DDL+查询交错 + 共享库放大。

## 三、修复三形态（演化全记录，后人别再踩）

| 形态 | 实现 | 结果 |
|---|---|---|
| ①任务③原版 | OS 线程 + `Handle::block_on` 外层 rt | ❌ 跨 rt 唤醒丢失死锁（本次根因） |
| ②协作式回退 | `tokio::time::timeout(apply_record)` 同线程 | ❌ DF 面修复，但**真同步阻塞杀不死**（innodb v4 `create_tablespace_8k.slt` 实锚：CPU 零推进 >8min，语句级 timeout 与 300s 文件级看门狗全部只能放弃等待——外层 `catch_unwind(AssertUnwindSafe(run_file))` 的 await 同样被同步栈拖挂，整批卡死） |
| ③**终版** | OS 线程 + **独立 `Runtime`（2 worker）** + `rt.block_on`；看门狗在调用方线程用 `try_recv` 50ms 轮询（不 block_on、不嵌套） | ✅ 语句执行链（含 DF spawn）全落独立 rt 自洽调度，无跨 rt 唤醒丢失；同步阻塞挂死时看门狗超时返回、线程泄漏（原语义）+ 文件熔断 |

终版代价面（诚实呈报）：每条语句一个新 rt（构建 ~ms 级，语句本身 ms~s 级，开销可忽略）；真同步阻塞仍无法杀线程（与任务③相同——OS 线程无法安全强杀），泄漏计数+文件熔断兜底。

## 四、验证

- 最小集（setup+boolean）BAD→GOOD 实锚（修复前同集挂死/修复后 70s 全过）
- v14 四段全量（修复②形态下完成）：**零毒化零 timeout**——pass 571 / mm 2,541 / ee 5,592（v13 对照 581/2,487/5,497；差异主因=任务③装置入库后 file_runner_lost 语义变化导致的语句覆盖差 + CREATE POLICY 5 条从 Unsupported 转入桥验证错误面）
- 修复③形态最小集 GOOD；四段全量+innodb v4 验收因同事三 cargo 占满内存被 watchdog 纪律性熔断（42/20/15/1 文件），待内存大窗口重跑

## 五、遗留

- v14 四段终版全量 + innodb v4 + sys_vars 重跑：等内存窗口（台账目录已备：pgregress-v14-seg1~4 / suite-innodb-v4 / suite-sysvars-v3-fixcheck）
- 修复②→③的 file_runner_lost 语义恢复后，v13/v14 pass 口径需以③形态终跑为准

## 六、遗留销账（2026-10-17 补）

- ~~v14 四段终版全量~~：210/210 文件全覆盖——四段 pass 688（8.00%，vs v13 581/6.78%）+ seg1 尾 3 文件（join/join_hash/json，pass 23）= **711 pass**；**零 timeout 零毒化**（③形态终版实锚）
- ~~innodb v4~~：697/697 全覆盖，stmt ok **80.6%**（v3 基线 70.4%，+10.2pt——ENUM/B68 SET 收编见效）
- ~~sysvars 重跑~~：739/739 全覆盖，stmt ok **78.3%**（与 v3 持平零回归；150 条 err 分诊表见 BATCH-78 交接）
- 注：pg resume 与 SHARED_CATALOG 互斥（runner 6733 行设计行为），seg1 尾 3 文件以独立台账 `pgregress-v14-seg1-tail` 补齐
