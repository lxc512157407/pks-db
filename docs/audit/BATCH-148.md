# BATCH-148：slt_corpus_runner hardkill 池泄漏——worker/tokio runtime 无上限累积致栈溢出+整机内存压死（夜巡三杀根因）

> 2026-11-04。起因：11-04 凌晨两次 0x1A 蓝屏（02:54/04:39）+ 10-31 19:20 一次，崩点全部
> 落在 duckdb_sweep 家族。用户拍板"硬件没问题，内存压死"后倒查根因，找到 runner 源码级
> 泄漏机制。本批登记+定位，源码修复走交互轮（B 类）。

## 一、崩溃指纹（四跑同点）

| 时间 | 任务 | 起跑 free | 存活 | 死因（err 解码实锤） |
|:---|:---|:---|:---|:---|
| 10-31 19:20 | duckdb_sweep_c | 高位 | ~3min | 整机 0x1A 蓝屏 |
| 11-04 02:42 | duckdb_sweep | 36GB+ | 12min | **0xC0000409**（buffer overrun/fastfail） |
| 11-04 04:27 | duckdb_sweep_b | 37GB | 6min | **0xC0000409** |
| 11-04 04:36 | duckdb_sweep_c | 36.9GB | 3min | **0xC00000FD STATUS_STACK_OVERFLOW，溢出线程名 `slt-hardkill-pool`（2008）** |

四跑主 log 双双 1904B、停在 `test slt_corpus_sweep ...` 行（harness capture 吞了进度输出，
进程死即丢缓冲）。11-04 04:39 整机蓝屏 minidump 存在：`C:\Windows\Minidump\110426-21156-01.dmp`
（交互轮可用 windbg 分析佐证）。

## 二、泄漏机制（源码定位，tests/slt_corpus_runner.rs）

1. **硬杀池设计**（~4000-4080 行）：语句 60s 超时（`STMT_TIMEOUT_SECS=60`，3975 行）→
   看门狗放弃等待 → worker 连同其 thread_local 的 tokio multi_thread runtime
   （`worker_threads(2)`）一起泄漏（future drop 无法取消同步阻塞）→ `abandoned.fetch_add(1)`；
2. **补偿 spawn 无上限**（`submit`，4035-4039 行）：`swap(0)` 取回泄漏数 → 按数补 spawn
   新 worker——**每个新 worker 又是 2MB 栈 + 一个潜在新 runtime**；
3. **累积**：语料中若有一批永不返回的语句（duckdb 语料 settings/pragma/事务壳类候选），
   每条 60s 泄漏一个 worker+2 线程 runtime；数百条即：线程栈 + runtime 堆 + tokio 内部
   buffer 线性爬升 → 触碰栈极限（overflow）/ commit 耗尽 → **整机 free 归零 0x1A 蓝屏**
   （Windows 内存管理杀全家）。

**为什么 11-04 前是"偶发栈溢出红"、11-04 变"整机崩"**：累积速率取决于超时语句密度；
b/c 组语料面不同 + 当晚目标目录缓存态不同，泄漏更快时进程死前已把整机 commit 拖垮。

## 三、佐证

- **整个 `target/slt-ledger/` 目录零 duckdb 语料账**（79 份 ledger 全是 sqlite/pg/mysql）——
  duckdb sweep **从未成功跑完过一次**，不是新退化是一直死（此前只当"栈溢出老红"记账）；
- runner 已有【起跑前】commit watchdog（`SLT_MIN_AVAIL_COMMIT_MB` 默认 8GB 门）但为一次性
  检查，运行中零监控——起跑 free 36GB 全部拦不住运行中爬升；
- 三份 err 均为 UTF-16 编码（PS 重定向），解码后崩溃块完整保留（本次证据来源）。

## 四、修复方向（交互轮定夺，本批不动源码）

1. **池上限**：`spawn_worker` 补偿处加 cap（如 workers ≤ 4），超限改记 ledger 放弃该文件
   （现"挂死几条补几个"策略在毒语料下自我放大）；
2. **runtime 复用降级**：泄漏 worker 的 thread_local runtime 无法回收 → 考虑进程级共享
   runtime 或 `worker_threads(1)` 降泄漏单价；
3. **运行中 watchdog**：文件级间隙检查 commit，低于阈值 fail-fast 写账退出（优雅红 vs 蓝屏）；
4. **防守层（A 类，另行落地）**：夜巡 tasks.json 对 sweep 家族包运行中内存看门狗——
   整机 free 跌破阈值先杀任务进程保整机，任务红一晚好过机器崩一夜。

## 五、夜巡锚点

- 崩溃实录：`benches/reports/task_logs/duckdb_sweep{,_b,_c}_20261104_*.log(.err)`；
- 时间线：watch_session.log 70147 段起（02:42/04:27/04:36/06:12 四跑）；
- minidump：`C:\Windows\Minidump\110426-21156-01.dmp`（04:39 整机蓝屏）。

## 六、B 类源码修复收口（2026-11-06 交互轮）

按 §四 方向 1+2 落地（`tests/slt_corpus_runner.rs`）：

1. **补养封顶**（方向 1）：`HardKillPool` 增 `spawned_compensated` 计数，
   `submit` 的补养改为 `min(遗弃数, cap - 已补养)`，`HARD_KILL_SPAWN_CAP=4`。
   原自我放大点（挂死几次补几个 × 每补 = 2MB 栈 + thread_local runtime）
   从此单调封顶：初始 2 + 补养 ≤4 = 池最大 6 worker；cap 外记账放弃，
   由既有 RUN 级 `HARD_KILL_LEAK_LIMIT(5)` 熔断与文件级看门狗接力。
   cap 耗尽打 stderr 一行（现场可查）。
2. **泄漏单价减半**（方向 2）：worker runtime `worker_threads(2)→(1)`——
   挂死遗弃从 1 主线程+2 worker 线程降为 1+1。死锁安全性不受影响
   （BATCH-86 论证不依赖 worker 数：语句链在所在 rt 内自洽调度）。
3. 方向 3（文件级运行中 watchdog）**未做**——既有 `is_commit_exhausted`
   已在语句级 + 起跑级双位布防（:3490/:3769/:7843），本批补养封顶后
   单文件泄漏上限 = 5（RUN 熔断线）× 单价减半，文件级新增位收益边际；
   留待下一轮真实夜巡数据裁决。

**回归锚**：`hardkill_pool_cap_tests` ×2——cap 算术边界（0/常规/截断/
cap 耗尽零补养）+ 池最大线程足迹与 RUN 熔断线的防线关系断言。

**验证**：runner 单测 49 绿（含 smoke 语料实跑 152s）；multirangetypes+
rangetypes 语料回归绿（正常路径零行为变化——补养只在泄漏后触发）。
方向 4（A 类看门狗）已由 0812d2152 先行落地（benches/nightly_watch.ps1）。
