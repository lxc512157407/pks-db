# BATCH-86 登记册（跑批器装置性能根修：池化 runtime + 事件驱动看门狗，2026-10-17）

- 编号说明：BATCH-81 v3 装置 ~7 倍减速的性能根修（BATCH-83 附录同事通报的 expr_91 43.58s→300s+ 实锚）
- 改动面：`tests/slt_corpus_runner.rs` 单文件（run_record_hard_kill 重写 + HardKillPool 新增）

## 一、A/B 三方对拍（expr_91.test，2.1MB / 12 stmt + 10,000 query）

| 形态 | 用时 | 备注 |
|---|---|---|
| 原生（任务③ 之前，tokio timeout） | 43.58s | 同事 BATCH-83 附录实锚 |
| BATCH-81 v3（每语句独立线程+新 runtime） | **300s+**（文件级看门狗放弃，本轮复现同事实锚） | 每语句构建 runtime 的开销 |
| **BATCH-86 v4（常驻池 + thread_local rt 复用 + 事件驱动看门狗）** | **57.4s** | 与原生差 1.3 倍；12 stmt/10,000 q 全跑完 |

## 二、两刀拆解（7 倍差距的两个独立源）

1. **runtime 构建开销**（v3 主因）：每语句 spawn 线程 + 构建新 multi-thread runtime（2 worker）+ 用完丢弃。修复：常驻 worker 线程池（2 个）+ thread_local runtime——**首任务构建一次终身复用**，正常路径零构建。
2. **看门狗轮询地板**（池化后剩余差距主源）：v3 的 try_recv + 50ms sleep 轮询在 expr_91 实锚 ~97s 地板（1,945 查询 × 每条至少一轮空转）。修复：`spawn_blocking(recv_timeout)` 事件驱动——阻塞线程被 send 即时唤醒，超时语义不变。

## 三、语义保持（与 BATCH-81 v3 全量对齐）

- 死锁安全性：每 worker runtime 独立（无跨 rt 唤醒丢失——BATCH-81 §二根因不复现）；
- 挂死处理：超时 worker 随毒语句**遗弃**（不再回队列），泄漏计数 +1、`file_runner_lost` 熔断语义不变；池在**下次提交时懒补充**新 worker（构建成本只在泄漏后支付）；
- 真同步阻塞：abort 杀不掉（与③相同），文件级看门狗兜底不变。

## 四、验证

- expr_91：池化 v1 142.4s → 事件驱动 **57.4s**（轮询地板 ~97s 消除）；12 stmt / 10,000 q 全跑完
- 挂死集回归（query_prealloc/slow_query_log×2/sha256，无 B85 修复的基线 worktree）：err 12 条全数归账（5 slow_log + 5 t1 级联 + 1 TEXT(200) + 1 connection_id）——**零回归**
- 编译零错；主仓同补丁编译通过

## 五、遗留

- 主仓最终合入待同事 jsonpath 批次编译窗口（本登记时点 jsonpath 已零错，可直接跑）
- 跑批基线数字在新装置下恢复可比性（BATCH-83 附录的"不可比"注记可随本批撤销）

## 六、看门狗五形态演化补记（v5 终版，duckdb 全量实战触发）

BATCH-86 首版（池化+spawn_blocking 事件驱动）在 duckdb 全量跑批实战暴露新缺陷并迭代到 v5：

| 形态 | expr_91 | 缺陷 |
|---|---|---|
| v1 固定 50ms 轮询 | 142s | 轮询地板 ~97s |
| v2 spawn_blocking(std recv_timeout) | 57.4s | **每次超时泄漏一个阻塞 recv 线程**（std mpsc 无取消）→ 连续同步挂死后退出阶段 join 挂死 = 无声 exit 1（row_group_fetch_bulk DELETE 30 万行实锚） |
| v3 指数退避 1→50ms | 177.5s | 爬坡曲线自身引入平均 ~17ms 检测延迟 |
| v4 固定 2ms | 139s | 短语句（1-5ms）检测延迟翻倍 |
| **v5 tokio::sync::mpsc recv().await + timeout** | **94.6s** | 无——纯异步零地板，超时仅 drop future 无任何泄漏 |

配套修复：render 层 FixedSizeList 非浮点内层（duckdb Utf8 数组）的 unwrap 炸 → Debug 兜底（render 层永不许杀进程）。

## 七、duckdb 全量并账终版（v5 装置，2026-10-17）

- **4,034/4,036 文件**全覆盖（2 个为 RUN 途中进程退出遗留，RESUME 可再补）
- **查询对账 10,682/27,518 = 38.8%**（基线 37.6% → +346 pass，batch4+quantile_disc/approx_top_k 两刀全量生效）
- stmt 19,306/22,451 = **86.0%**（与基线持平）
- 全程 ~576s（首跑 289s + 两次 resume 287s），零进程死亡零毒化熔断
