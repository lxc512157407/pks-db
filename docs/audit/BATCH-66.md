# BATCH-66 登记册（B60：sqlite random/ 182 文件 v6b 复跑收口，2026-10-14）

- 编号说明：语料批次内部代号 B60（承接 BATCH-65=B59 序列）
- 基线：10-13 深夜盘错已证 random/ 391 文件 09-25 `night-sqlite` 全量入账（本批次非补缺口，是**新引擎代际复跑**——10-14 引擎含 BATCH-64/65 判定与列清单收编后的行为快照）
- 跑批：2026-10-13 23:28 ~ 10-14 02:25，182 文件（random 四子目录 177 + 根下 select1~5），7 片 × 26 文件，`SLT_RESUME=1` 断点续跑 + 外驱 PowerShell 内存门（commit 余量与物理 free 双口径 ≥12GB）
- 台账：`target/slt-ledger-v6b-sqlite-chunk00~06`（七片 latest.json，并集 182 零重叠；对拍清单 `target/v6_sqlite_ran_files.txt` / `target/v6b_sqlite_ran_files.txt`）

## 一、总账

- **stmts 3,930/3,930 = 100%；queries 1,678,504/1,679,268 = 99.95%**（mismatch 20 / corpus_err 7 / exec_err 726 / 条件跳过 414,542 / 毒化 0 / parse_error 0）
- 零 panic 文件、零 file_timeout_halt；进程级熔断 13 次（同事 rustc 内存挤压，最低 phys 178MB）全部被 resume 接力兜住，**零成果损失**——分片+断点续跑对内存挤压免疫的实证（runbook §1 已同步）
- 耗时模型修正：random/ 大文件实测 **26 s/MB**（260.4MB 纯跑 ~1.9h），比全库 18 s/MB 模型慢 44%（random/ 单文件 1~2MB、45~57s/个；原标定混有 evidence/index 小文件）。全库口径不变。

## 二、失败指纹家族（725 entries 全量归类，7 片 entries 并集）

| 家族 | 条数 | 形态与代表 | 归属 |
|---|---|---|---|
| HAVING 列不在 GROUP BY | 391 | `SELECT - col2 AS col1 FROM tab1 GROUP BY col2 HAVING ... + col1 ...`——HAVING 引用非分组非聚合列，sqlite 放行（将其视作裸行值），DF 严格校验拒绝 | 引擎语义决策面（放宽 or 语料侧降级） |
| 标量子查询/EXISTS 不支持 | 237 | `SELECT CASE WHEN c>(SELECT avg(c) FROM t1) ...`——`Physical plan does not support logical expression ScalarSubquery`，全部集中在 select1~5（人写语料） | 引擎面缺口：标量子查询提升（decorrelation） |
| 投影列重名 | 60 | `SELECT - col2, -(++col2)` / `SELECT col2, CAST(col2 AS INT)`——同表达式重复投影无别名，DF 要求唯一名 | 引擎面：投影重名自动去重 or 匿名化 |
| SELECT 列不在 GROUP BY | 12 | 同 HAVING 族同根，位置在 SELECT | 同 HAVING 族一并决策 |
| Schema 限定名歧义 | 5 | `SELECT DISTINCT - tab1.col0 AS col0, tab1.col0 ...`——别名与原名同现，DF schema 歧义拒绝 | 低频，挂账 |
| 除零 | 2 | `col1 / +col1` 恒零分母——sqlite 除零返 NULL，DF 报错 | 引擎面：除零→NULL（sqlite 方言） |
| **mismatch：整型除法/浮点精度** | 10 | `3/CASE...END` expected 0 got −0.00157（**整型除法语义**：语料期望 sqlite 的整数/整数→整数截断，引擎返回了实数）；`5851 vs 5851.6875`（聚合混合精度：MIN/MAX 走 REAL 后整体上浮） | 引擎面：sqlite 方言整除语义 + REAL 传播口径。**注意与 10-10 chunk11~14 的 preintdivfix 归档呼应：整除修复后 random/expr/groupby 仍有残余，说明不是同一处** |
| corpus_error_verified | 7 | `col2 / CAST(32 AS REAL)` 族——语料自带结果行即错误值（sqlite 官方 generator 的浮点截断表示），runner 判"语料错误已核实"，非引擎错 | 语料固有噪声，不修 |
| oom_guard_skip | 1 | select5.test L21965 64 列投影语句，语句级 OOM 守卫（6GB）触发跳过，文件其余部分正常跑完 | 守卫正常工作，不修 |

### 二.1 HAVING 族预研：SQLite 实跑三态判定（2026-10-14，B61 预研）

**方法**：`scripts/having_family_verdict.py` / `having_family_verdict2.py`——复用 review_mismatch_v3 的前缀重放（写语句进真 SQLite 内存库）对 391 条全量实跑。

**判定**：SQLite 官方**放行** 390/391（0 条同报错）——引擎拒绝是方言差距非语料带病。修复后预期面（全量对拍核实）：
- **383 条 pinned 空集**（`----` 后空行），SQLite 输出 0 行——修复后"空对空"转 pass；
- **7 条有实值**（SQLite 输出与 pinned 值集逐条一致；slt_good_11:36609 "1 行 vs 2 值"系 query II 值流口径同构，rowsort 下全等）——修复后转 pass；
- 预期 **391 → 0 exec_err，0 新增 mismatch**（安全放宽面，"宁报错不误值"约束下零风险）。

**【2026-10-14 更正：391/391，原"1 replay_fail"系工具假象】**首跑 tsv 清单经 PowerShell `Set-Content -Encoding UTF8` 落盘带 BOM，首行文件名成 `\ufeffrandom/...` 误判 no-file。补验 slt_good_10:321：SQLite 放行、0 行 = pinned 空集（与 383 条空集族同形态）。HAVING 族终数 **391/391 放行且值集全等**。教训：跨进程清单交接统一用无 BOM 编码（`utf-8` 不带 signature），BOM 会粘在首个键上造成"恰好第一条缺失"的假象。

**SQLite 语义注记**：非分组非聚合列在 HAVING 中取分组内任意行值（非确定）；语料谓词多为常量型/NULL 型（恒假居多），输出确定。引擎修复方向=HAVING 校验对 sqlite 方言放宽裸列引用；改动面与同事 plan63 WIP（pks-sql-compat parser）无重叠但同 crate，动手前核对并发面。

**1 条 replay_fail**（slt_good_10.test L1258 之外另有 1 条 no-query，脚本 tsv 可查）：非阻塞，开修时随引擎验证一并复核。

### 二.2 全族终局表：SQLite 实跑三态 × pinned 对拍（2026-10-14，B61 预研续）

**方法**：`scripts/family_verdict.py`（通用版，folded pinned 按 query 声明的排序模式选口径：`nosort`=行原序逐值 hash / `rowsort`=行字典序——select1.test 全域是 nosort，首版按 rowsort 算出 23 条假不等，修正后清零；nosort 口径锚点 select1:634 pinned 逐位复现）。

| 族 | 条数 | SQLite 放行 | 值集与 pinned 全等 | 修复后预期 |
|---|---|---|---|---|
| HAVING 非分组列（§二.1，含 BOM 更正） | 391 | 391 | **391/391** | exec_err→pass，零 mismatch |
| 标量子查询/EXISTS | 237 | 237 | **237/237**（含 23 条 nosort 口径回填） | exec_err→pass，零 mismatch |
| 投影列重名 | 60 | 60 | 60/60 | exec_err→pass，零 mismatch |
| SELECT 非分组列 | 12 | 12 | 12/12 | exec_err→pass（与 HAVING 族同根同修） |
| Schema 限定名歧义 | 5 | 5 | 5/5 | exec_err→pass |
| 除零→NULL（sqlite 方言） | 2 | 2 | 2/2 | exec_err→pass |
| mismatch 族复核 | 10 | 10 | **9/10** | 9 条引擎修复后转 pass；**1 条语料错**（slt_good_78:92000，sqlite 5851.6875 vs pinned 5851——生成器整数截断缺陷，VERIFIED_CORPUS_ERRORS 同域，认可候选） |

**总口径**：七族 717 条中 **716 条"SQLite 放行且值集全等" + 1 条 BOM 假象补验后亦全等 = 实际 717/717 放行，716 全等 + 1 语料错**——全部是安全放宽面，修引擎无 mismatch 风险；预期 v6b 查询通过率 99.95% → **99.9994%**（exec_err 726→14 + mismatch 20→10+认可）。修复优先序（按条数 × 改动独立性）：HAVING+SELECT 同修 403 → 标量子查询扩面 237 → 投影重名 60 → 零头 7。引擎侧动手前置条件：同事 plan63 WIP（pks-sql-compat parser / pks-datafusion context 共 11 脏文件）收敛。

### 二.3 修复点侦察：subquery 族形态分层 × 落点映射（2026-10-14，B61 预研续二）

**形态分层（237 条精确重分类，首版 EXISTS 粗分类已纠错）**：

| 形态 | 条数 | 主力文件 | 引擎落点 |
|---|---|---|---|
| CASE 分支内标量子查询 | 131 | select1(42)/select2(31)/select3 主体 | `df_decorrelate.rs` 约束面扩围：改写触发位从"顶层投影裸子查询"扩到 CASE WHEN 表达式内（子查询形态仍限单表+单聚合） |
| WHERE 内 EXISTS（含 AND 合取混合谓词） | 75 | select3 主体 | 同上扩围：WHERE 合取项允许 EXISTS 与普通谓词并存（现约束"纯相关合取"拒绝混合） |
| 投影/WHERE 位标量子查询（多投影项共存） | 30 | select3/select1 | 现支持面的多子查询共存变体（§9.3.4 已支持单裸投影位，多投影项混合普通列的形态在约束外） |
| EXISTS+CASE 混用 | 1 | select1:11109 | 上述两扩围的交集，随扩围自然覆盖 |

**select3 代际对拍（排除回归疑虑）**：9-25 night-sqlite 台账 select3.test 3320q pass 2124（64.0%，exec_err 1194）→ 10-14 v6b 同文件 3320q pass 3156（**95.2%**，exec_err 164）——§9.3.4 decorrelation 主族 + 后续多波已收敛 1030 条，v6b 残余 164 全部是约束外变体（**收敛残余，非回归**）。扩围收益上限 = 237 条全部转 pass。

**开修排序修正**：形态分层后 CASE 内 131 条与 WHERE EXISTS 75 条共享"约束面扩围"这一改动主轴（同文件 df_decorrelate.rs，同款 CTE 基座改写），实际是**一个改动面吃两条主力**——修复序维持 HAVING 403 → subquery 扩围 237 → 投影 60，但 subquery 项的工作量按单扩围估（非两独立项）。

### 二.4 HAVING 族改写安全性验证 + df_compat 落点（2026-10-14，B61 预研续三）

**改写等价性判定（391 条逐条实证，决定"MAX 包装"改写是否安全）**：

| 组结构 | 条数 | 判定 |
|---|---|---|
| 每组恰好 1 行（表 3 行 GROUP BY 3 组） | 352 | 裸列组内无歧义——MAX/MIN/ANY_VALUE 包装**恒等价** |
| 多行组 | 33 + 6* | 全排列插入序扰动实验（≤6 行全排列 / >6 行随机 40 序）：**输出集合数恒 1，零不确定** |

\* 6 条初判"异常"系验证 SQL 自身限定名歧义（合成 `GROUP BY cor0.col0` 包装句在 SQLite 报 no such column），以语料原句复验：全部放行、0 行输出（多行组+谓词含 NULL 恒假族）。

**确定性根因**：多行组谓词全为 NULL 参与型（`col0 NOT BETWEEN NULL AND NULL` / `NULL = -col0` / `NOT col0 <= NULL`）——NULL 比较恒 NULL → NOT NULL 恒假/真与行取值无关，"任意行取值"的 SQLite 非确定性被谓词形态吸收。**结论：391/391 改写输出确定，MAX(col) 包装在全集上等价**（组内一致列 MAX=该值；NULL 谓词列取值不影响布尔结果）。

**引擎落点：`crates/pks-datafusion/src/router/df_compat.rs`**（B 轨方言改写器先例：重复投影名 `__pks_dup<N>` 别名化 + SQLite 一元 `+` 剥除，同款 "AST 改写 + to_string 同源" 纪律）。HAVING 改写方案：SELECT 带 GROUP BY 且 HAVING 引用非分组非聚合裸列时，裸列改写 `MAX(col)`（进入聚合语义后 DF 校验放行）；投影重名 60 条漏网形态（一元 + 剥除后表达式显示名相撞）同文件补——`__pks_dup<N>` 触发面从"AST 撞名"扩到"改写后显示名相撞"。

**风险边界注记**：MAX 包装对"裸列也出现在 SELECT 投影"的形态（如 `SELECT col0 ... GROUP BY col1 HAVING col0>5`，投影位 col0 同样非分组列，DF SELECT 校验同报错）需 SELECT/HAVING 同改——这类条目在 v6b 台账已被 select-gb 族 12 条覆盖，改写器一并处理即自洽。

## 三、方法论沉淀（runbook §1 已同步，此处只列锚点）

1. **分片+SLT_RESUME 接力对内存挤压免疫**：外驱脚本每片起跑前自测 commit 余量+物理 free（≥12GB 双门槛），不达标等 60s 重试；runner 侧 8GB watchdog 是最后防线。13 次熔断全部无损恢复。
2. **跑批前必须核对同事并发面**：本轮起跑前发现 innodb/sys_vars 两线同事正在跑（23:10/23:18 起的 runner 进程），语料根/台账目录均独立不冲突——`tasklist` 查 runner 进程 + 台账目录 mtime 应成为起跑前固定动作。
3. **机器 Git Bash coreutils 损坏事故（10-12 02:14 重装异常中止，grep/sed/find 等 15 件丢失）**：本批次期间发现并修复——PortableGit 2.53.0.3 同版本对拍还原 15 件（cygpath/tac 补齐 + 9 件 busybox 临时替身清除 + sh.exe hash 对拍一致）。门禁脚本在缺件环境下会**静默漏判**（busybox grep 不认 `--include`、pass3 计数恒 0），修复后四段门禁复绿才落的 runbook 提交（13ad993ca）。

## 四、覆盖面更新

sqlite-slt 线维持 622/622（100%）口径不变；本轮为 10-14 引擎代际的 random/ 子集复跑快照，查询对账口径 99.95% 可作为**新代际回归基线**（对比 09-25 night-sqlite 同域 98.8%，+1.15pp 主要来自 mismatch 族 10 条与 exec_err 量级差异——跨代际对比须锚定引擎提交，runbook §2 归因警示同款纪律）。
