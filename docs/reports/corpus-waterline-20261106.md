# 全语料水位盘点（2026-11-06 14:40 实测 / 23:00 增量复核）

> **数据来源**：直接解析 `target/slt-ledger*/slt-ledger-latest.json`（534 个目录，
> 532 份可解析），按 `corpus_root` 归类、按 `generated_unix` 取每批最新**完整**跑批。
> 未采信任何历史文档中的水位描述；本文所有数字均可按给出的 ledger 路径复核。
> 复核日期 **2026-11-06**。超过 7 天未刷新即视为过期快照。

## 一、口径（三种分母不能混）

| 口径 | 说明 | 适用语料 |
|---|---|---|
| **query 面** | `pass_rate = (queries_pass + queries_corpus_error + queries_known_defect) / queries`；有 SQL 结果断言 | pg-regress-slt、pgvector-slt、pks-native、sqlite-slt |
| **statement 面** | `stmts_ok / stmts`；MTR 语料本性 **0 query**（全是 statement + 期望错误断言），query 面对它们是 `0/0`，不是「零分」 | mysql-\*、tidb-\*、repro |
| **独立 harness** | 非 SLT 语料，命令面探针计数，不入 SLT 台账 | RESP、mywire/mysql harness |

`pass_rate` 字段含「语料错误 / 已知缺陷」豁免，故可能高于 `pass/queries`：
例如 `pks-native` @all 是 1174 pass + 3 known_defect = 100.0%，严格 pass 率是 99.75%。

## 二、语料规模（写了多少）

主目录 12 个有效语料批次合计 **5,345 个 `.slt` / 1,676,394 行**（不含备份与探针）；
`corpus/` 全树含历史备份共 **15,289 个 `.slt`**；外部 `../pks-corpus/external/sqlite-slt`
另有 **622 个 `.test`**。

| 语料批次 | .slt 文件 | 行数 | 字节 |
|---|---:|---:|---:|
| pg-regress-slt（PG 主线） | 210 | 168,431 | 4,405,130 |
| pg-regress-slt-norm | 211 | 224,146 | 4,539,802 |
| pgvector-slt | 14 | 3,491 | 69,491 |
| pks-native | 29 | 10,325 | 230,637 |
| mysql-mtr-slt / -norm | 1,321 ×2 | 257,182 / 247,099 | 7,054,833 / 6,725,237 |
| mysql-suite-innodb-norm | 697 | 73,720 | 9,833,392 |
| mysql-suite-engines_funcs-norm | 291 | 395,819 | 8,101,897 |
| mysql-suite-sys_vars-norm | 739 | 28,540 | 425,613 |
| tidb-mtr-slt-norm | 260 | 132,317 | 3,557,883 |
| tidb-mtr-subdir-slt-norm | 146 | 90,206 | 2,503,195 |
| repro | 106 | 45,118 | 1,598,312 |

## 三、各批次最新可引用水位

### 3.1 query 面

| 批次 | 最新完整跑批 | 时点 | queries | pass | mismatch | exec_err | 通过率 | ledger 锚点 |
|---|---|---|---:|---:|---:|---:|---:|---|
| **pg-regress-slt @all** | 210 文件 | **11-01 20:39** | 7,579 | **3,182** | 1,335 | 3,057 | **42.0%** | `target/slt-ledger-plan71-full46/` |
| pks-native @all | 29 文件 | 11-05 21:07 | 1,177 | 1,174 | 0 | 0 | **100.0%**（含 3 豁免；严格 99.75%） | `target/slt-ledger-pks-native/` |
| pks-native differential | 7 文件 | 11-05 21:12 | 912 | 912 | 0 | 0 | 100.0% | `target/slt-ledger-pks-native-diff/` |
| pgvector-slt @all | 14 文件 | 10-24 02:47 | 361 | 356 | 3 | 2 | **98.6%** | `target/slt-ledger-global/pgvector/` |
| pgvector 夜巡抽样 | 3 文件 | 11-05 08:45 | 73 | 72 | 1 | 0 | 98.6% | `target/slt-ledger-rotation-pgvector/` |
| sqlite-slt 定向 7 文件 | 7 文件 | **11-06 12:54** | 31,155 | 31,150 | 5 | 0 | **99.98%** | `target/slt-ledger/` |
| sqlite-slt 随机抽样 | 15 文件 | 11-05 08:30 | 150,000 | 138,055 | 11,917 | 0 | 92.0% | `target/slt-ledger-rotation-sqlite-slt/` |

PG 主线同轮 statement 面：`stmts 25,191 / ok 16,529 = 65.6%`，elapsed 579.3s。
sqlite 定向集与随机抽样分母不同（31,155 vs 150,000），**不可互比、不可相加**。

### 3.2 statement 面（MTR 语料本性 0 query）

| 批次 | 时点 | stmts | ok | err | ok 率 | ledger 锚点 |
|---|---|---:|---:|---:|---:|---|
| mysql-suite-engines_funcs @all（291 文件） | 10-24 11:55 | 106,172 | 99,078 | 7,052 | **93.3%** | `target/slt-ledger-global/mysql-engines/` |
| mysql-suite-innodb @all（697 文件） | 10-24 09:07 | 10,580 | 9,313 | 1,188 | 88.0% | `.../mysql-innodb/` |
| mysql-suite-sys_vars 分批 b1+b2 | 10-24 12:08 | 2,894 | 2,306 | 111 | 95.4%（按 ok/(ok+err)） | `.../mysql-sysvars-b1/` + `-b2/` |
| mysql-mtr-10pct @all（90 文件） | 10-27 11:17 | 13,121 | 12,452 | 615 | **94.9%** | `target/slt-ledger-b141-regress/` |
| mysql-mtr-slt-norm 抽样（20 文件） | 11-05 21:02 | 1,562 | 1,360 | 197 | 87.1% | `target/slt-ledger-partial/` |
| tidb-main @all（260 文件） | 10-24 02:58 | 39,045 | 29,695 | 8,972 | 76.1% | `.../tidb-main/` |
| tidb-sub @all（146 文件） | 10-24 03:02 | 27,234 | 20,927 | 6,219 | 76.8% | `.../tidb-sub/` |
| tidb 夜巡抽样（15 文件） | 11-05 08:37 | 2,339 | 1,941 | 376 | 83.0% | `target/slt-ledger-rotation-tidb/` |
| repro @all（106 文件） | 10-24 02:49 | 14,011 | 12,453 | 1,505 | 88.9% | `.../repro/` |

⚠️ `@all` 跨文件共享同一引擎实例，repro / tidb-sub 存在**状态泄漏级联**
（前置文件失败毒化后续），全量数字是**下界**；夜巡隔离抽样才是其更接近真实的水位。
sysvars 直跑 `@all` 在第 530 文件处累计态崩溃，故只能分批（≤370 文件/批，批间换实例）。

### 3.3 独立 harness（非 SLT）

- RESP：`docs/audit/BATCH-146.md` §五 9→18 族 **450/450 全绿**、N=100 压力
  **1803/1803 两遍幂等全绿**；`docs/audit/BATCH-145.md` 终态 184/185 / FAIL=0。
- mywire / mysql harness：`7501e9fdd` CAST AS SIGNED 收口后 **35/0 SKIP_MISSING 清零**、
  `92e886db8` UPDATE WHERE 隐转收口 **34/0 全绿**。

## 四、PG 主线增长曲线（query 面，同一分母 7,579）

| 时点 | ledger | pass | 通过率 |
|---|---|---:|---:|
| 10-24 02:52 | `slt-ledger-global/pg-regress` | 2,492 | 32.9% |
| 10-25 08:57 | `plan70-full` | 2,549 | 33.8% |
| 10-25 21:37 | `plan71-full1` | 2,628 | 34.7% |
| 10-26 13:16 | `plan71-full4` | 2,671 | 35.3% |
| 10-27 12:17 | `plan71-full13` | 2,759 | 36.5% |
| 10-28 11:32 | `plan71-full22` | 3,020 | 39.9% |
| 10-29 01:33 | `plan71-full34` | 3,123 | 41.3% |
| 10-30 15:43 | `plan71-full41` | 3,138 | 41.5% |
| 11-01 02:23 | `plan71-full45` | 3,159 | 41.7% |
| **11-01 20:39** | **`plan71-full46`** | **3,182** | **42.0%** |

10-24 → 11-01 共 **+690 pass / +9.1 个百分点**；90 份 ≥200 文件的全量账中，
最新一份即 full46（`generated_unix` 对应 2026-11-01 20:39）。

11-06 五份单文件账（本轮兼容提交后的直接验证，非全量）：

| 文件 | 起点（ledger 实证） | 最新 11-06 00:18–00:19 | 通过率 | 账目录 |
|---|---|---:|---:|---|
| jsonb.slt | 417/639（10-22 08:03） | **622/639** | 97.34% | `slt-ledger-u5reg-jsonb` |
| json.slt | 229/251（10-23 20:03） | **241/251** | 97.21% | `slt-ledger-u5reg-json` |
| regex.slt | 57/81（11-04 16:53） | **75/81** | 92.59% | `slt-ledger-u5reg-regex` |
| strings.slt | 112/291（10-25 18:27） | **177/291** | 60.82% | `slt-ledger-u5reg-strings` |
| unicode.slt | 0/22（11-06 00:04） | **20/22** | 90.91% | `slt-ledger-unicode-u5` |

## 五、不可引用的账（禁止当水位）

1. **`target/slt-ledger-full-1105c/`（29.14%）**：md 第 297 行明记
   `watchdog_halt` —— 内存熔断于**第 41/210 文件**，875 queries / 255 pass，
   剩余 169 文件未执行。分母残缺，pass_rate 失真，**不是能力回退**。
   同族 `full-1105c-partial`、`full-1105d-partial`、`full-20261105-partial` 同理。
2. 所有 `*-partial` 目录：中途快照，非终态。
3. 11-05 夜巡 `slt-ledger-rotation-*` 的 0.00%：MTR 套件 0 query，是口径不是零分。
4. `docs/reports/corpus-global-waterline-20261024.md` 表内 pg-regress 的
   2669/7579=35.2% 是 **10-26 补注**，已被 full46 的 3182 覆盖，仅作历史。

## 六、结论与现价边界

- **PG 主线最新可引用全量 = 3,182 / 7,579 = 42.0%（2026-11-01 20:39，full46）**。
  这是**下界意义的水位读数**，不是 11-06 现价。
- 此后落了 plan71 二十八~三十三与 11-06 三笔兼容提交
  （`67f070b52` 正则/SIMILAR/LIKE ESCAPE/tsvector、`b9c399140` normalize/U&''/
  IS NORMALIZED，以及 BATCH-147/148 修复），**全量 `@all` 未重跑**；
  单文件账显示五个深水文件均有净增（jsonb +205、strings +65、unicode +20 等），
  但**不能据此推算全量百分比**。当前真实水位未知，需重跑 `@all` 才能定。
- 其余批次最新完整读数见 §三；MTR 套件普遍在 76%~95% statement ok，
  pks-native / pgvector / sqlite 定向集在 98.6%~100%。
- **重跑前置条件**：工作树当前有 20+ 个同事未提交的源码 WIP，编译窗口不干净，
  此时跑出的数不可与 full46 对比；还需按 runbook 带
  `SLT_BOOL_STYLE=tf` / `SLT_SHARED_CATALOG=1` / 独立 `SLT_LEDGER_DIR` /
  `SLT_MAX_ENTRIES_PER_FILE=400`，并关闭 8GB 内存看门狗（否则重演 §五.1 熔断）。
  跑批口径见 `docs/design/slt-corpus-runbook-20261007.md`。

## 七、14:40 后增量（23:00 复核补录）

> §一~§六 的实测截止 **2026-11-06 14:40**。此后 **21:17–22:03 又产生 12 份 ledger**，
> 本节为补录。**不改变 §六 结论**：PG 主线全量 `@all` 仍未重跑，最新可引用全量依然是
> full46（11-01 20:39）的 **3,182 / 7,579 = 42.0%**。本节所有数字直接取各自
> `slt-ledger-latest.json` 的 `global` 字段，未采信任何文档转述。

### 7.1 新增跑批清单（全部为抽样 / 定向 / 部分集，无一份是全量 `@all`）

| 时点 | ledger 锚点 | 语料根 | 文件 | query 面 | statement 面 | 口径 |
|---|---|---|---:|---|---|---|
| 21:17 | `slt-ledger-rotation-sqlite-slt-partial` | sqlite-slt | 10 | 92,077 / 100,000 | 120/120 | 随机抽样中途快照 |
| 21:21 | `slt-ledger-rotation-sqlite-slt` | sqlite-slt | 15 | 138,023 / 150,000 = 92.0% | 180/180 | 随机抽样终态 |
| 21:25 | `slt-ledger-rotation-pg-regress`（+`-partial`） | pg-regress-slt | 10 | 77 / 235 = 32.8% | 1,205 / 1,835 | 10 文件定向夜巡 |
| 21:29 | `slt-ledger-rotation-tidb`（+`-partial`） | tidb-mtr-subdir-slt | 15 | 0 query | 3,022 / 3,368 = 89.7% | MTR statement 面 |
| 21:33 | `slt-ledger-rotation-mysql-suite`（+`-partial`） | mysql-suite-innodb | 15 | 0 query | 383 / 469 = 81.7% | MTR statement 面 |
| 21:37 | `slt-ledger-rotation-pgvector` | pgvector-slt | 3 | 73 / 86 = 84.9% | 89/89 | 3 文件夜巡 |
| 21:40 | `slt-ledger-rotation-repro` | repro | 5 | 0 query | 246 / 376 = 65.4% | MTR statement 面 |
| 21:55 | `slt-ledger` | pg-regress-slt | 14 | 563 / 1,088 = 51.7% | 1,378 / 1,469 | 标量类型 14 文件定向（int2…interval） |
| 22:03 | `slt-ledger-partial` | **duckdb-slt（外部）** | 540 | 1,207 / 6,353 = 19.0% | 2,620 / 3,161 | `[PARTIAL 540/999]` 部分集 |

同名 `-partial` 与终态目录属**同一跑批的中途 / 终态镜像，不重复计数**；§五.2 的
「`*-partial` 为中途快照、非终态」对 22:03 这份同样适用。

### 7.2 三条必须说清的口径（防误读为水位回退）

1. **22:03 的 19.0% 既不是 PG 水位回退，也不是全量重跑**：语料根是
   `../pks-corpus/external/duckdb-slt`（外部 DuckDB 语料，目录共 **4,040** 个
   `.slt`/`.test`），本轮 `files_spec` 自带 `[PARTIAL 540/999]` —— 圈定 999 个、
   实跑 540 个 select/join/aggregate/types/cast/cte/index/insert/limit/window 类文件。
   语料、分母、覆盖面与 `pg-regress-slt` 全不相同，**禁与 42.0% 并列比较或推算**。
   §二/§三 此前未列 duckdb 单独行，此处补记其存在与首次部分读数（该批次此前仅
   在 ledger 分组中出现，无完整可引用账）。
2. **21:55 的 51.7% 是 14 文件定向集、21:25 的 32.8% 是 10 文件夜巡**，
   都不是 210 文件 `@all`；只能作为「该子集」的读数，不能推算全量百分比。
3. **11-06 21:17–21:40 是新一轮夜巡**，§三 表内列的是 11-05 08:xx 那一轮；
   sqlite 随机抽样两轮 138,055 → 138,023（同为 150,000 分母）属抽样波动，非回归。
   §3.2 的 tidb 76.1% / innodb 88.0% 是 `@all` 分母，与本节 89.7% / 81.7% 的
   15 文件隔离抽样**分母不同，不可直比**。

### 7.3 语料文件本体状态（23:00 复核）

- 今日 **无任何 `.slt` 内容改动进入提交**：`git log --since='2026-11-06 00:00' -- corpus/`
  为空；`find corpus -name '*.slt' -newermt '2026-11-06 00:00'` 为空。
- `git status --short -- corpus/` 显示 **218 个 `M`**，其中 **217 个是 CRLF 行尾指纹**
  （普通 `--numstat` 等量进出，`--ignore-cr-at-eol` 后为空），不是语料变更。
- 唯一真实内容改动 = `corpus/pg-regress-slt/sequence.slt`（+41/−103，若干
  `statement ok` 改 `statement error` 并删一段），属**同事未提交 WIP**；按共享
  checkout 纪律不纳入本轮提交，也不计入任何水位。
- 所以本轮结论是：**语料文件本体未更新；更新的是跑批读数（ledger）与文档**。
  要得到「今天的 PG 全量现价」，仍须按 §六 的前置条件重跑 `@all`。
