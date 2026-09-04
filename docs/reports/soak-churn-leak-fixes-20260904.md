# Soak v6 死亡归因与修复验证（2026-09-04）

> 续 [soak-dual-baseline-20260901.md](soak-dual-baseline-20260901.md)。
> v6 10h 穿预算死亡 → 归因探针闭环 → 两根因修复 → 600s 对照验证 → v7 重拉。
> 数据口径：进程 WS（tasklist /FI PID），预算 12288MB（SOAK_MEM_BUDGET_MB）。

## 1. 事实链

### v6 死亡（2026-09-03 17:40:35 → 09-04 03:43:11）
- t=36089s / 29550 轮 / 库存恒 2500 / del_total=147.5 万——内存 12260MB 穿 12288 预算，测试自杀 EXIT=101（[soak5000_20260903_v6.log](../../logs/soak5000_20260903_v6.log)）。
- 延迟同步恶化：d 1.2→9.7ms、r 0.1→2.7ms——增长结构拖慢扫描，与内存同源。

### 30 分钟旧版复现（修复前同负载同节奏，~9.5 轮/s）
- 内存 274→3959MB（t=1797s），晚窗斜率 ~3.4MB/s **超线性**（[soak_repro_30min.log](../../logs/soak_repro_30min.log)）。
- 15926 轮对账零失手 → 纯泄漏，非真实数据增长。

### 归因探针（tests/probe_audit_mem_tests.rs，A~L 序列收官）

| 探针 | 负载（DSQP 层） | 300/600s 内存 | 判定 |
|:---|:---|:---|:---|
| D | 纯引擎插删（无 DSQP/审计） | 7→132MB 走平 | 引擎层无罪 |
| J | 纯 insert | →337MB（库存线性涨，≈纯数据） | insert 自身非主凶 |
| L | insert+query | →462MB | query 路径小额开销 |
| **K** | **insert+delete（无 update）** | **→834MB，probe_t 块数线性增殖（273 块）** | **churn 主凶最小复现** |
| E | 全量（insert+delete+update+query） | →582MB，同 K 趋势 | 与 K 一致 |

## 2. 两个根因与修复

### 根因 ①：__audit_log 无上限（WORM 无界累积）
`AuditConfig` retention 默认全 0 = 不限累积；soak harness 设的 `SOAK_AUDIT_MAX_ENTRIES` **无任何代码消费**（环境变量悬空）。churn 每轮 2-4 条审计行（insert/delete 各记 old/new values JSON）。

修复（接线，非新逻辑）：
- `crates/pks-engine/src/builder.rs:249` `with_audit_config()` setter（`build()` 于 `builder.rs:520` 经 `retention_from_config` 真实消费，非死代码）；
- `tests/soak_tests.rs:31` `soak_db()` 读取 `SOAK_AUDIT_MAX_ENTRIES`/`SOAK_AUDIT_GC_SECS`（默认 5000 条 / 300s GC，FIFO 归档 WORM）。

### 根因 ②：pax 死块永不回收（小块与回收门错配）
`reclaim_if_sparse` 原门槛 `dead < BLOCK_SIZE/2` 隐含"块恒为满 BLOCK_SIZE"假设；但热区旋转产生的块多为不满块（row_count < 512），**全死小块 dead 恒 < 512 → 永不回收**，blocks Vec 随轮数线性增殖（每块含 PaxBlock 结构体 + tiered LRU 条目 + aeris 区间）。

修复（`crates/pks-storage/src/pax_backend/pax_table.rs:345`）：
- 全死块（live==0）**无条件清壳**（keys/deleted/columns/bloom 全 take 归还）；
- 部分存活小块按自身规模定门槛：`min(BLOCK_SIZE, row_count)/2`（满块行为不变）；
- 部分存活重写改**原地写回本块**（原实现追加新块 + 清壳旧块，Vec 只增不减）；key_index 原地重指，blocks Vec 长度恒定。

## 3. 修复验证（600s，同负载同节奏对照）

| 指标 | 旧版 | 修复版 |
|:---|:---|:---|
| 峰值内存 | ~850MB@600s 仍线性爬（30min 至 3959MB） | **374MB 封顶，t=300s 后 348~361MB 走平** |
| d（delete 延迟） | 2.2ms@t=370s → 5.5ms@30min | **1.3ms 恒定** |
| r（read 延迟） | 0.5ms → 1.4ms | **0.1ms** |
| 对账 | 15926 轮零失手 | **5750 轮零失手**（原地重写无数据丢失） |

日志：[soak_churn_fixverify_600s.log](../../logs/soak_churn_fixverify_600s.log)。

## 4. v7 重拉（2026-09-04 04:55 起 24h，止于 8.45h）

- 修复版 exe（soak_tests-508d4236325c2915，与 600s 验证同 hash），预算 12288MB，5000 条审计上限 / 300s GC，节奏 1200ms/轮。
- **判据**：审计 FIFO 首 GC（~t=300s）后内存应走平于 ~350MB 段并 24h 持平；d 恒定 ~1.3ms；对账零失手。任一不满足即回到归因。
- **结局（13:31:50 止于 t=30428s / 8.45h，人为终止）**：25250 轮 live=2500 精确平衡、del_total=126 万；mem=300MB 稳态平台、peak=443MB（对照修复前 ~2GB/h 漂涨）；d 恒 1.5ms、w 1.2ms / r 0.2ms；日志全程零 FAIL/panic/mismatch——**三条判据在窗口内全部满足**。终止原因：辅助 AI 会话未核实 `SOAK_DURATION_SECS=86400` 覆盖、将 1200ms/轮的 healthy sleep-loop 误判为挂死并 taskkill（EXIT=1 非测试自亡）。24h 全口径未走满，结论以 8.45h 平台化 + 600s 对照 + 双基线闭合；如需 24h 正式口径，按夜间窗口纪律重拉 v8。
- 日志：[soak5000_20260904_v7.log](../../logs/soak5000_20260904_v7.log)；meta：[soak5000_20260903_v3.meta.log](../../logs/soak5000_20260903_v3.meta.log)。

## 5. 遗留

- 生产语义确认：嵌入式/内存模式默认 retention=0（不限）是有意设计，长跑部署须显式设上限——文档化待办。
- aeris 区间条目、tiered LRU 在清壳路径的配套归还已随修复覆盖（take 归还 + 原地重写），但 evicted 块（Warm 层）回收语义未动，留待独立验证。
