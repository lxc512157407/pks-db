# SLT / mysql-mtr 跑批 runbook（从 memory 下沉，2026-10-07）

> 目的：把 God-mode 会话里沉淀的跑批经验固定成可执行文档，避免每次重踩数小时的坑。
> 来源：`.workbuddy/memory/MEMORY.md` §七（2026-09~10 实测）。

## 0 全语料库跑批总览（2026-10-13 盘点口径）

九条线合计约 8,352 个可执行文件，已跑过至少一轮 ≈6,549（**≈78%**）。各线最近全量台账：

| 语料线 | 可执行文件 | 已跑 | 覆盖 | stmt 通过率 | 最近台账 |
|---|---|---|---|---|---|
| mysql-mtr 主线（本表 §2） | 1,321 | 1,309 | 98.9% | **85.74%**（60,561/70,637） | 10-13 `slt-ledger-v15-mysql-mtr-b58` |
| mysql suite·engines_funcs | 291 | 291 | 100% | 92.5%（94,272/101,939） | `suite-enginesfuncs-v1` |
| mysql suite·innodb | 709 | **0（整线未跑）** | 0% | — | 无台账 |
| mysql suite·sys_vars | 739 | **0（整线未跑）** | 0% | — | 无台账 |
| sqlite-slt（§1） | 622 | 440 | 70.7% | ~100%（语句收编口径；random/ 大文件留夜巡） | 10-12 `v6-sqlite-chunk00~14` |
| duckdb-slt | 4,040 | 4,030 | 99.8% | stmt 86.0% / 查询对账 37.6% | 10-11 三分片（1791665895/…596/…7490） |
| pg-regress | 210 | 208 | 99.0% | 55.9%（12,779/22,856，plan63 进行时） | 10-13 `pgregress-v13-seg1~4` |
| pgvector | 14 | 14 | 100% | 100%（473/473） | 10-09 `pgvector-v12` |
| tidb-mtr | 406（260 主线+146 子目录） | 257 | 63.3% | 73.7%（27,445/37,229） | 10-08 `tidb-full-v1`（子目录线无台账） |

- **口径警示**：各线"通过率"不可直接横比——sqlite 100% 是语句收编口径（查询对账另算）、duckdb 查询对账 37.6%、pg-regress 是共享 catalog 根修后的进行时数字。
- **待开垦大块**：innodb suite（709）+ sys_vars suite（739）= 1,448 文件整线未跑；sqlite random/ 182 个大文件；tidb 子目录 146 个。
- **mysql-mtr 主线九波改写曲线**（v6→v15，同集可比口径）：76.40% → 80.29%（v8，IS 恒空派生表）→ 80.77%（v9，类型强制面）→ 82.94%（v10，ParserError 四层清剿）→ 83.91%（v11，系统表读面）→ 84.22%（v12，会话用户函数）→ 85.02%（v13，--error CREATE 镜像）→ 85.30%（v14，时间函数+rlike）→ **85.74%**（v15，引擎函数注册+服务面映射）。累计 +9.34pp、err 17,027→9,417（-45%）。各波登记册：`docs/audit/BATCH-58.md` ~ `BATCH-64.md`（对应内部代号 B52~B58）。
- mysql-mtr 主线未跑 12 文件 = §2 skip 清单 10 个 + v15 当轮临时 2 个（variables_community/variables_debug）；另 func_str.slt 中途 panic（行 1811 `repeat('hello', 4294967296)` 内存炸弹，v8 同点非新引入）。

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
  `SLT_CORPUS_DIR=corpus/mysql-mtr-slt-norm`（**1321 文件**，2026-10-13 起；原始 1543 个 .test 中 222 个 MTR 指令密集全 skip 被诚实移出），每 10 文件落增量台账。
- 排除：`SLT_SKIP_FILES="a.slt,b.slt"`。
- **卡死判定**：进程存活但台账停滞、stderr 定格在某 `(N/total) RUN x.slt`
  = 死循环/挂起（不是内存阈值误判，务必 `df` 确认）。
- **已知死循环 skip 清单（v9 全量 10 文件版，2026-10-13 更新）**：
  - `create.slt`、`create-big_myisam.slt`（都建 `t1` 等表，@all 跨文件 catalog 状态触发；单跑干净）
  - `join_nested.slt`（三表笛卡尔积 INSERT，BATCH-44 定案）
  - `loaddata.slt`、`partition_datatype.slt`、`type_float.slt`、`update.slt`（2026-10 增补，同款"单跑干净、@all 挂死"）
  - `generated_invisible_primary_key.slt`（v8 挂死 @402 位）、`lock_multi.slt`（v8 挂死 @212 位）——2026-10-12 增补，单跑干净（12/26 err）
  - `union.slt`——2026-10-13 v9 挂死 @1245 位（首跑卡死，CPU 8s 零推进双采实锤；单跑 3.5s 干净 769/929）
  - duckdb 4 文件（plan_cache / count assert，BATCH-43）
  - 【挂死规律，2026-10-13 更新至 18 例】v8×2（402/212）+ v9×1（1245）+ v10×2（809/1248）+ v11×5 + v13×5 + v15×2（variables 区段，第 17/18 例）——挂死位置分散、候选文件单跑全干净 → **进程长跑态随机踩中**而非特定文件毒。
  - 【BATCH-64 看门狗边界，2026-10-13 实测】runner 已加文件级看门狗（`SLT_FILE_TIMEOUT_SECS` 默认 300s，超时落账 `file_timeout_halt` 继续下一文件），但 v15 两例挂死**未被兜住**——挂死形态阻塞在 await 点之外，tokio 协作式取消无法中断。**真根修需语句执行线程与看门狗线程分离（硬杀）或独立子进程**，已挂账。过渡方案：外部 python 接力器（CPU 双采 + 台账停滞判定 → taskkill → SLT_RESUME 接力 + 挂点后首文件临时 skip；每轮起跑前**清空主目录台账**防"回载态假快照"短路——taskkill 收尾钩子会把含 done 集的回载总账落主目录，下轮 RESUME 读到即全跳过假完成，BATCH-61 实锚）。
  - tidb `ddl.slt`（2026-10-08，见下）
  - 【口径警示（BATCH-59）】跨批次 pass 率对比必须用**同文件集**（common set）；全量口径受 skip 清单扩容/全 skip 文件移除影响不可直接比（v10 移除 25 个 MTR 指令密集全 skip 文件）
  - 【2026-10-12 排查沉淀：duckdb 台账"全零"≠没跑】台账总览零 + 错误指纹有数 = 10-02 前落盘 bug（`tests/slt_corpus_runner.rs` 台账归零修复，见该函数注释）的假零，真实产出在**同轮日志 stdout 汇总**（target 下 night-corpus 系列 duckdb 日志）与逐文件表（假零总览不影响 files 数组真值，slt-ledger-night-duckdb-v2 即证）。duckdb 真成绩看 10-02 后台账：10-11 三分片并集 27466 查询 pass 37.6% / stmt ok 86.0%（台账 1791665895、1791666596、1791667490 三份）。**归因警示（同文件对拍实证）**：runner 本就每文件新建内存库（run_file 内 PksSltDb::new，无跨文件共享 catalog）；parallelism 目录 09-25 全错（2121 查询全 exec_err）→ 10-05 全对（2121 全 pass）是**引擎版本差**（concurrent_checkpoint_insert.test 用 loop+ATTACH 自造 db0~db100，09-25 引擎不支持，10-05 前已修），不是"分片 vs @all 跑批模式"差异——判读跨轮成绩必须锚定引擎提交时间，别把引擎进步错记成跑批模式收益。
  - 【2026-10-08 新增，tidb-mtr-slt-norm 库】`ddl.slt`——@all 上下文卡死于第 51 文件（增量台账 28min 零进展、进程存活）；单文件复跑 1.02s 干净，与 create.slt 同款模式；skip 后 259 文件全程无卡死（台账 `slt-ledger-tidb-full-v1`）。**各库 skip 清单独立维护**（SLT_SKIP_FILES 按文件名匹配，跨库同名文件会被误伤）。
- **复跑纪律**：
  - 带 `SLT_SKIP_FILES` 跳过上述死循环清单
  - `SLT_MAX_ENTRIES_PER_FILE=200000` 防单文件台账过大
  - 跑完失败指纹 Top30 → 下一批工作项矿（登记 plan60 §9.3）
  - 直接跑已构建 exe（`D:\pks-cache\pks-db\target\release\deps\slt_corpus_runner-*.exe` 最新 hash），省 cargo 重编译；**改过 runner/tests 或引擎源码后必须先 `cargo build --release --test slt_corpus_runner --features sql-full`** 再用新 exe

## 3 mysql-mtr 改写管线（九波收编，2026-10-12~13）

双层管线：`.test` --`scripts/mysql_mtr_to_slt.py`--> `corpus/mysql-mtr-slt` --`scripts/mysql_dialect_normalizer.py -o`--> `corpus/mysql-mtr-slt-norm`。改完脚本必须双层重生成 + 清 stale（norm 目录按 mtime>4min 删）+ 重挂全量验证。已收编面（细节见各 BATCH 登记册）：

| 波 | 登记册 | 主要收编面 |
|---|---|---|
| B51 | BATCH-58 | information_schema 未知表恒空派生表（33 表列清单） |
| B52 | BATCH-58 | GROUP_CONCAT→string_agg 补参 / IS 谓词守卫 / 边界字面量饱和 / now(n)/from_unixtime/regexp 族 |
| B53 | BATCH-59 | MTR 指令 SKIP_LINE 扩 14 分支 / let+skip 双吞并状态机 / 孤儿段白名单（ParserError -45.5%） |
| B54 | BATCH-60 | mysql/performance_schema/sys 读面恒空派生表（33 表 + 别名让位） |
| B55 | BATCH-61 | user()/current_user() 字面量化 / ALTER 单列去括 |
| B56 | BATCH-62 | --error CREATE→DROP 镜像（exists/not-raised 主宗）+ expect_error 泄漏根修 |
| B57 | BATCH-63 | 时间函数带参/别名 / rlike→regexp_like |
| B58 | BATCH-64 | 引擎 UDF 第三组（found_rows/weight_string/aes 穿透）+ 服务面字面量化 |

自测：`python scripts/mysql_mtr_to_slt.py --self-test`（41 用例）+ `python scripts/mysql_dialect_normalizer.py --self-test`（14 用例）——改脚本后先跑自测再重生成。

## 4 相关文档
- `docs/PKS_SLT_CORPUS_SPEC.md`：pks-native 语料 / runner 契约
- `docs/plans/plan55-superset-runner.md`
- `docs/audit/BATCH-47.md`、`BATCH-48.md`（失败分析与 RED/YELLOW 定案）
