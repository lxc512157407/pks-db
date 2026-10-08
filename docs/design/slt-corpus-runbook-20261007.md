# SLT / mysql-mtr 跑批 runbook（从 memory 下沉，2026-10-07）

> 目的：把 God-mode 会话里沉淀的跑批经验固定成可执行文档，避免每次重踩数小时的坑。
> 来源：`.workbuddy/memory/MEMORY.md` §七（2026-09~10 实测）。

## 1 sqlite-slt 语料与耗时模型

- 语料根：`../pks-corpus/external/sqlite-slt`，**622 文件 ~1066MB**。
  - `evidence` 12、`index` 214、**`random` 391/651MB**、根下 `select1~5`。
- **耗时 ≈ 18 s/MB，与字节体积强相关**（不是行数、不是 SQL 条数）。
  ⇒ 全量约 **5.3h**（早期"全量 3.5h"估算是错的，别再引用）。
- `@all` 单次跑不完被杀则**颗粒无收**：runner 只在末尾打一次汇总。
  ⇒ 必须等距抽样：

```bash
find . -name '*.test' | sed 's|^\./||' | sort | awk 'NR%10==5'   # 62 文件 / 104MB
paste -sd,                                                        # 拼成 SLT_FILES 值
```

- 62 文件样本：95%CI 约 **±7.5%** ⇒ **只当区间估计，不当精确门禁**。
- 绕过 cargo 直接跑已构建 exe 省重编译（同样板指尖逐步编译成本可观）。
- 环境变量：
  - `SLT_BOUNDARY_STATS=1`：逐文件耗时 + free 曲线（诊断挂死/内存误判）
  - `SLT_EXPECT_FILES`：文件数护栏
  - `SLT_MIN_AVAIL_COMMIT_MB`：默认 8192；**内存受挤压时会误判成挂死**，用 `df` 核实真实剩余
- 确定性慢点（位置可复现，非随机超时）：`random/select/`、`random/expr/`（多次停在 52~54/62）。

## 2 mysql-mtr

- runner：`tests/slt_corpus_runner.rs::slt_corpus_sweep`，`SLT_FILES=@all` 顺序跑
  `SLT_CORPUS_DIR=corpus/mysql-mtr-slt-norm`（**1403 文件**），每 10 文件落增量台账。
- 排除：`SLT_SKIP_FILES="a.slt,b.slt"`。
- **卡死判定**：进程存活但台账停滞、stderr 定格在某 `(N/total) RUN x.slt`
  = 死循环/挂起（不是内存阈值误判，务必 `df` 确认）。
- **已知死循环 skip 清单**：
  - `create.slt`、`create-big_myisam.slt`（都建 `t1` 等表，@all 跨文件 catalog 状态触发；单跑干净）
  - `join_nested.slt`（三表笛卡尔积 INSERT，BATCH-44 定案）
  - duckdb 4 文件（plan_cache / count assert，BATCH-43）
  - 【2026-10-08 新增，tidb-mtr-slt-norm 库】`ddl.slt`——@all 上下文卡死于第 51 文件（增量台账 28min 零进展、进程存活）；单文件复跑 1.02s 干净，与 create.slt 同款模式；skip 后 259 文件全程无卡死（台账 `slt-ledger-tidb-full-v1`）。**各库 skip 清单独立维护**（SLT_SKIP_FILES 按文件名匹配，跨库同名文件会被误伤）。
- **复跑纪律**：
  - 带 `SLT_SKIP_FILES` 跳过上述死循环清单
  - `SLT_MAX_ENTRIES_PER_FILE=200000` 防单文件台账过大
  - 跑完失败指纹 Top30 → 下一批工作项矿（登记 plan60 §9.3）

## 3 相关文档
- `docs/PKS_SLT_CORPUS_SPEC.md`：pks-native 语料 / runner 契约
- `docs/plans/plan55-superset-runner.md`
- `docs/audit/BATCH-47.md`、`BATCH-48.md`（失败分析与 RED/YELLOW 定案）
