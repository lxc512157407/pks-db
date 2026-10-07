# 组合路线三件套执行报告：WAL 粒度 / rotate 合并 / 物化视图（2026-10-03）

> 前序：[`oltp-track-validation-20261003.md`](oltp-track-validation-20261003.md)（§5 fsync 归因）、
> [`olap-pg-parity-20261003.md`](olap-pg-parity-20261003.md)（OLAP 追评）。
> 本报告收口三项待办：① WAL 单线程延迟 ② rotate 冷热合并 ③ 物化视图接线，
> 并追加遗留失败清零（§追加）。全部判据达成、回归全绿、`cargo check --lib` 全仓零错误。

## ① WAL 等待粒度修复：18.29 → 0.90 ms/op（判据 ≤3ms，超额 3 倍）

**两层修复叠加**（缺一不可，实测分离）：

| 层 | 改动 | 单独效果 |
|:---|:---|---:|
| timeBeginPeriod(1) | `wal/timer_resolution_guard.rs`（RAII 引用计数，零依赖 FFI，winmm 先例同款）挂 `GroupCommitWal` 生命周期 | 18.29→15.71ms（sleep 路径 4.6→1.7ms 生效；**channel 等待不吃这套**） |
| adaptive 攒批 | `collect_batch` 首条到手且通道无积压 → 立即 flush，不空等满窗口；每收一条再探积压提前收束 | 15.71→**0.90ms**（贴 fsync 地板 0.88ms） |

**机理修正**（实测结论）：Windows 上 `recv_timeout` 超时唤醒走内核对象等待，
**不受 timeBeginPeriod 影响**（实测 15.58ms 恒定）；根治靠不进入超时等待——
adaptive 攒批让"空闲快闪、繁忙合批"（通道有积压时 recv 立即返回，攒批收益
完整保留）。

**连带收益（计划外，最大一笔）**：产品 UPDATE 路径 **61 → 1016 ops/s（16 倍）**——
三臂基准 A 臂直接起飞，证实"UPDATE 慢"的真凶一直是 WAL 等待粒度而非 PAX
update_row（block_query.rs:89 的"性能灾难"自评在 1024 行块量级上正式证伪）。
并发摊薄同步升到 5065 ops/s。

**验证**：`wal_sync_cost_tests` 三臂新基线；`wal::` 48 测绿；e2e 保序
（wal_ordering_e2e）绿。

## ② rotate 冷热合并修复：旧让位新（热区重定向前置清除）

**修复**（`recluster.rs drop_duplicate_rows_in_blocks` 语义反转）：原"key 已在
key_index → 软删**新**行"对重扫场景（原防御目标，旧/新同数据谁活都对）正确，
对**热区新版本场景净丢更新**（杀新 + cleanup 删热区 = 两版皆失）。统一语义：
**热区行恒为该 key 最新版**（读路径热区优先的既定约定）→ key 冲突时软删
**旧块行**，新行接管索引。

**验证**：`hot_redirect_diag_tests` 判据翻绿（`Some(42)` + 行数守恒 200）；
pax_backend lib **583/583** 绿；持久化集成 12 绿；bench 补齐 save/reopen
闭环断言后三臂全绿（1016 / 357k / 1181 ops/s）。原 BATCH8-8.3 防御语义保留。

## ③ 物化视图接线：CREATE / REFRESH / DROP 全链路

**设计**（`route.rs` + `apis.rs`）：
- `CREATE MATERIALIZED VIEW v AS q`：改写 CTAS 复用既有物化链路（任意 SQL
  天然支持）+ 定义持久化（views 存 `MATERIALIZED:` marker）。
- `REFRESH MATERIALIZED VIEW v`：`apis::execute` 前置文本拦截（sqlparser
  0.62 无此 Statement 变体）→ drop 表 → 带 AST 重放定义 → **失效表缓存**
  （否则 TTL 内回放旧物化结果）。
- `DROP VIEW` 分支兼容 marker：MV 名字连带 drop 表本体。
- 重启重建无需特判：`ensure_views_registered` 先查 `table_exist`，MV 表在盘
  天然跳过虚拟视图注册。
- 选型注：pks-matview crate 的受限模型（三型+observer 增量）不覆盖任意
  SQL，未接入；PG 手动 REFRESH 语义（不承诺自动增量）。

**验证**：`olap_matview_tests` 生命周期 7 步全绿。

## 追加：遗留失败清零（2026-10-03 同日）

用户裁决（本仓当前无并行修改者、不留活茬）后，此前"定责同事 WIP"的两处
失败直接修复：

1. **wal_reader_tests 16 失败 → 31/31 绿**：测试自身两缺陷——encode helper
   重复粘贴块（txn/prev 各写两份 = 多 8 字节，帧错位读成 3 条残帧）；op=8
   断言过时（WalOpType 已扩 16 变体，CreateTable=8 合法）。改判据：op=200
   非法 + op=8 正向钉死。
2. **DELETE 复合谓词零删 → 修复**（executor 真 bug）：
   `extract_table_filters` 的 `!k.starts_with('$')` 剥掉 `$or/$and/$not/$nor`
   → 复合 filters 沦空 → router 吞"解析不出"错误转 DF 兜底 → DF DELETE
   静默 no-op。修复：`$` 键二分（逻辑键保留——存储层 `eval_filter_op_logical`
   本就支持；其余 `$` 系统键仍剥）。SLT 回归 6/6 翻绿（原版全形态删 6 行剩
   [1,5,6,9] 精确命中）、executor **1015/1015** 绿。
   定位：三层分离法（转译产物直查 → 存储层直打 → DSQP 直达绕 router）。

## 挂账清偿（同日追加）

- **SLT runner 增量落盘 → 完成**：每 N 文件（`SLT_LEDGER_EVERY`，默认 10，
  0=关）把当前台账写为 `target/slt-ledger-partial/` 快照（`write_ledger_files`
  加 `dir_suffix` 参数，PARTIAL 标记进 files_spec）——长跑批被杀不再颗粒无收。
  实测：SLT_FILES=select1.test + EVERY=1，partial 产出与 `[PARTIAL 1/1]` 标记验证。
- **UDAF 大表内存口径 → 量化完成**（`tests/olap_udaf_scale.rs`）：10 万行
  percentile_disc/mode 实测工作集增量 **35.8MB**（含 DF 执行批缓冲；理论值
  驻留 2.4MB），200MB 上界断言通过；值级锚点复验（mode 全平票取最小 0.0、
  percentile_disc(0.5)=499.0）。**histogram merge 维持挂账有了立项判据**：
  单组行数 × ~24B/值 ≥ 数百 MB（约 ≥1000 万行/组）才立项；100 万行外推
  ~24MB 仍可控。

## 验证状态汇总

`cargo check --lib` 全仓零错误；新增/改动测试全绿：wal_sync_cost（新基线）、
timer_resolution_guard（引用计数）、hot_redirect_diag（翻绿）+ bench（闭环）、
olap_matview（新建）、wal_reader（31/31）、slt_correctness（6/6）、
executor utils（新语义断言）；OLAP 三套（matrix/values/matview）复跑绿；
router 模块 237 测绿；wal:: 48 测绿；pax_backend 583 测绿；executor 1015 测绿；
sql_dsqp_parity 绿。
