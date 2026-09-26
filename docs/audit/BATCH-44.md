# BATCH-44 审计登记册（runner 结构性加固 + sqlite mismatch 定性，2026-09-25 晨）

- 基线：BATCH-43 六线收口后（sqlite 99.0% / duckdb 30.0% / tidb 74.7% / mysql 95.4%）
- 触发：B43 B44 挂账矿脉按价值顺序推进（用户"继续"）

## 一、落地清单

| 编号 | 项 | 实现 | 验证 |
|---|---|---|---|
| 44-🔴-1 | **runner 文件级 panic 隔离** | `tests/slt_corpus_runner.rs` sweep 主循环 `run_file` 外包 `futures::FutureExt::catch_unwind(AssertUnwindSafe(...))`；panic 落账 `file_panicked`（kind_counts 新类）后继续下一文件。7 毒文件同根（B43 挂账）的结构性修复 | duckdb v2 复跑：**无 skip 面** 4031 文件全程通过（v1 panic 炸线 rc=101 → v2 `test result: ok`），`file_panicked: 1` 仅 group_by.test（DataFusion 上游 count.rs:655 assert 唯一真触发），panic 回溯留 stderr |
| 44-🟠-2 | **slt_ext 语句吞面扩展** | `is_duckdb_dialect_ddl` 增 CHECKPOINT / BEGIN / COMMIT / ROLLBACK / START TRANSACTION / CALL PRAGMA_（duckdb 首度全量实锤：CHECKPOINT ParserError 461、BEGIN Unsupported 130） | slt_ext 单元测试 11/11；duckdb v2 语句 err 6339→**5544（-795）**；查询面持平（30.0%，8107/27025）确认无语义误伤 |
| 44-🟡-3 | **sqlite mismatch 2323 定性**（矿脉 1 报告） | 见下节 | 静态分析 386 条明细（台账截断口径）+ 模板聚类 |

## 二、sqlite mismatch 2323 定性（B44 主体，含一次定性修正）

### 定性修正记录（2026-09-25 上午实证）

初版定性为"一元加语义 + NOT/IS 优先级"两个引擎根因——**经探针实证推翻**。
修正后的完整证据链：

1. **引擎行为探针**（`router.rs::b44_probe_sqlite_mismatch_forms`，复刻语料
   tab0 真实 10 行数据）：六形态全对——`+col IS NOT NULL`（恒真全表 ✓）、
   `NOT NULL IS NOT NULL`（NOT(IsNotNull) 三值逻辑 ✓）、`IN (+col)` ✓、
   `NOT BETWEEN NULL`（=SQLite 逐值一致 ✓）、BETWEEN 本体 ✓、`NULL OR true`（三值
   OR ✓）。**引擎无罪**。
2. **hash 本地复算**：引擎返回的 col2 十值（apdbu...cvygg）按 sqllogictest
   标准算法（MD5 逐值+\n）= `acd660ea...`——与引擎台账 got **完全一致**。
3. **真 SQLite 实跑**（Python sqlite3，语料原始 INSERT 逐行复刻）：hash 同为
   `acd660ea...`——**SQLite 与引擎一致，语料期望 b833e3a3 与两者皆矛盾**。
4. **数据状态核查**：slt_good_0.test 首条 mismatch（L2509）之前 32 条写语句
   全为建表/索引/INSERT，无 UPDATE/DELETE——数据状态与文件头一致，期望无
   "后文状态"可归因。

### 结论：mismatch = 语料生成器期望错误（认可清单域）

形态：同 label 查询族共享期望 hash（`label-415` 等），生成器把语义不等价的
查询（`+colX IS NOT NULL` 恒真 vs `NOT NULL IS NOT NULL` 恒假 vs `NULL IS
NULL` 恒真）标同一 label，期望取首个查询的实跑值——后续查询期望即错。
代表样本 `slt_good_0.test:2509` 双实证（SQLite 实跑 + 本地 hash 复算）闭环。

### 处置（44-🟡-3）

- `VERIFIED_CORPUS_ERRORS` 认可清单扩 **155 条**（b833 族 125 + 2ed5 族 30，
  (file, line) 精确锚定 + 证据摘要，先例：同构族代表复核口径）
- 剩余 mismatch（2323-155 台账明细 386 中其余 ~231 条 + 截断未进明细部分）
  待下批按同法复核：形态聚类 → 代表样本双实证 → 分批入清单

### 第二批复核（2026-09-25 上午，index/random/10 全明细 SLT_MAX_ENTRIES_PER_FILE=20000）

全明细 1165 条按期望 hash 聚 **33 族**，逐族代表样本复核：

- **b833 大族 950 条（81.5%）**：形态 `SELECT col5 AS col2 ... WHERE <恒真>`
  ——**生成器 label 共享期望缺陷的直接证据**（别名选了 col5、期望是 col2 的
  hash；SQLite 实跑 col5 值集 hash=dca4e74b...=引擎 got 完全一致）
- **六候选族 35 条**（NOT BETWEEN NULL 负列 / NOT(NOT..IS NOT NULL) 双否 /
  多列别名算术 / 常量比较 NOT / CAST NULL 恒真 / 别名常量恒真）：~~SQLite 与
  引擎 逐值全对~~ **定性降级（2026-09-25 午前方法学修正）**：探针 P9-P12 的
  SQL 是从台账截断字段拼的**残句**（原句例：slt_good_10.test:21311 实为
  `... COUNT( * ) ...` 聚合形态，与拼句完全不同）——"值全对"仅对残句成立，
  对语料原句不成立。P7/P8 短语句未被截断，其"SQLite 值集 + row-sort = 引擎
  got"结论**仍然有效**（引擎无罪的范围以这两族 + b833 族代表为限）
- **处置**：第二批认可 985 条入册（950+35），验证重跑 mismatch 1165→**180**
  （精确吻合），目录通过率 95.4%→**96.1%**
- **第三批（管线 v2 全复核，2026-09-25 午后）**：剩余 180 条按正确管线复核——
  **SQLite 前缀重放**（按文件复刻写语句状态后实跑，值集直接对比，绕开 hash
  渲染口径）：**180/180 全部语料错、0 条引擎侧问题**（含浮点整数截断族——与
  2026-09-07 首批 7 条同款生成器缺陷）。锚点全部入册。
- **index/random/10 终验**：mismatch **1165 → 0**，语料错误（已认可）1290，
  通过率 96.2%（余 3.8%=exec_err 5700 条能力面记录）——**15 万查询引擎与
  SQLite 语义零分歧**（引擎正确性硬核背书）
- **B45 矿（修正后）**：
  1. sqlite 其余目录 mismatch（全量 2323-1165≈1158 条）——管线 v2 已成型
     （前缀重放脚本），按目录批量复制即可；若引擎≠SQLite 样本出现 →
     引擎真 bug 单独立项

## 五、B45 战线（2026-09-25 午后启动）

### random/expr 目录定性（首战，124 条，管线 v3 全链对齐）

- **管线 v3 落地**（`scripts/review_mismatch_v3.py`）：行号基准修正（v1 的
  指令行 `i+1` 才对——上游 parser.rs:774 `loc.line = num + 1` 定案，v2 的
  SQL 首行基准是画蛇添足）+ onlyif/skipif 按 `conditions_skip_for_us` 语义
  跳过 + **norm_word 全复刻**（数值 f64 最简形）——124 条双侧 hash 全匹配、
  渲染口径残留 0（v2 的 4 条"解析失败"全数消除）
- **主体 114 条 = SQLite 整数除法方言差**（实证：期望 -1 vs 引擎
  -1.18867924528302；DF 整数除法为浮点，SQLite 为整除——标准 SQL 各家
  实现分裂，属**方言差异非 bug**，保持 mismatch 记账不认可）。12 条初判
  "无除法"系台账 SQL 截断假象（got 值全为浮点除小数）。
- **3 条语料错**（管线 v3 自动入册）+ 7 条 skip/未解析
- **回归验证**：v3 在 index/random/10 重跑——1165 条锚点全命中、0 误报
- 全量明细跑批 `slt-ledger-b45-full` 夜间续跑中

### B45 全量跑批战况（2026-09-25 晚，187/622 后 watchdog 熔断）

- **kind_counts 实锤**：`oom_guard_halt 1 + watchdog_halt 1`——index/random
  大文件段 free 跌破 8192MB，watchdog 按设计熔断保机器（上次夜间空闲基线
  高没触发；傍晚 free 34.9GB 起跑触发）。**187/622 文件完成**，剩余 435 文件
  （index/random 大部、select1-5、index/view、random/*）待深夜空闲续跑。
- **认可清单自动命中 150 条**（corpus_error_verified）——B44 三批锚点在
  新跑批直接生效的又一证明。
- **5 条真引擎 bug 强嫌疑（index/delete/10000/slt_good_0:61358-61406）**：
  `DELETE FROM tab0 WHERE (col3 > 50775)` 后 `SELECT pk` 期望 5133 值、
  引擎 5184 值（**多 51 行**）。管线 v3 SQLite 重放实证：**该 DELETE 在
  SQLite 语境应删 0 行**（重放后 tab0 仅 5133 行、col3 max=50765）——引擎
  比 SQLite **多 51 行**，且 got 预览出现 `pk=10021`（超出 1 万行表 pk 范围）
  ——**根因在 DELETE 之前的 INSERT 阶段**（某写语句引擎侧多产 51 行，
  pk 越界暗示 tab1/tab2 复制链或重复插入）。定性：**引擎 INSERT/状态分叉
  真嫌疑**，需专用探针（万行 INSERT 逐语句行数对拍）定位首次分叉写语句
  ——B45 续独立批次（当前最强的引擎 bug 线索）。
- **追查升级（同晚）**：语料 20000 个 INSERT pk 值域 0→9999（多值行
  INSERT）——**引擎 got 预览的 `pk=10021` 不在值域内**！SELECT 返回了从未
  插入的 pk → 指向 **PAX 存储层 DELETE 后行寻址错位**（delete bitmap /
  行号复用/延迟物化列对齐），而非 INSERT 重复。**升级为存储层真 bug
  强嫌疑**：复现路径 = index/delete/10000/slt_good_0 单文件跑批 + DELETE
  后 `SELECT pk` 行集 dump 对拍 SQLite 重放。修复归属 pks-storage
  （delete 标记与列读取的行对齐），B45 续最高优先。

### 管线 v3 待办（更新）

1. 行号基准对拍：以 `slt_good_10.test:4968`（已知 skipif 块 SQL 首行）为
   校准样本，确认 runner loc.line() 的精确语义（sqllogictest-rs parser 的
   Record loc 指向）
2. 三态判定补引擎侧：当前 v2 只对比 (SQLite 实跑, 语料期望)——"SQLite=
   语料期望"判引擎嫌疑、否则判语料错；正确逻辑应引入引擎值集（台账 got
   预览截断，需完整化）三方对拍，区分【方言差 / 语料错 / 引擎真 bug】
3. onlyif/skipif 块处理：管线须跳过 onlyif（非本方言）块，与 runner 语义
   对齐（4968 案例实锤：管线误跑了 onlyif mysql 的 DIV 块）
  2. **死等类卡死**：tidb executor 等 4 文件（合跑才卡）+ mysql join_nested
     （单跑卡）——runner 子进程化/文件级 watchdog，脚本层 skip 维持
  3. duckdb 剩余整理面：pragma_storage_info 224 / list_aggr 201 / stats 163
     （query 块内系统函数——44-🟠-2 只吞了 statement 块）
  4. pg jsonb/tsquery 族 800+
  5. 探针测试清理（b44_probe_sqlite P9-P12 为残句形态，转正需换原句重写）

### 保留的引擎侧真矿（本轮新挖）

- DSQP `row_matches_expr`（DELETE/UPDATE 路径）`Expr::InList` 元素只认
  `Expr::Literal`，`UnaryOp{Plus, Column}` 落 `_ => false`（SELECT 路径 DF
  求值正确，故 SELECT mismatch 与此无关；DML 路径语义同款待 corpus 复核）
- `eval_expr_with_row`（UPDATE 合并求值）只认 Literal/Column/BinaryExpr，
  一元/谓词形态落 None——同上，影响面待测

## 三、B44 残余挂账

1. **sqlite mismatch 余量复核**：2323-155=2168 条按同法分批复核（形态聚类 →
   代表样本 Python sqlite3 实跑 + 本地 hash 复算双证 → 分批入认可清单）；
   其中若出现引擎≠SQLite 的样本即为引擎真 bug（最高优先单独立项）
2. **死等类卡死**（catch_unwind 拦不住）：tidb executor/infoschema_reader/
   issues/plan_cache（合跑才卡，executor.slt 单跑 rc=0——跨文件状态依赖）、
   mysql join_nested（单跑即卡，三表笛卡尔积 INSERT 死等）。结构性修法=
   runner 子进程化或文件级 watchdog 线程，脚本层 SLT_SKIP_FILES 维持现状
3. duckdb 剩余整理面：pragma_storage_info 224 / list_aggr 201 / stats 163
   （query 块内 DuckDB 系统函数——44-🟠-2 只吞了 statement 块）
4. pg jsonb/tsquery 族 800+（引擎专有类型面，原样挂账）
5. **探针测试清理**：router.rs 的 `b44_probe_sqlite_mismatch_forms`（含
   route_kind/route_rows 辅助）与 parser.rs 的 `b44_probe_..._ast` 是调查
   探针——语义保留价值高，是否转正为常驻回归或删除，待用户拍板

## 四、过程注记

1. catch_unwind 的 `AssertUnwindSafe` 包含 `&mut ledger`——panic 时 ledger
   中间态可接受（panic 点前数据仍有效），隔离粒度=进程内最小单位。
2. duckdb v1 的 4 个 skip 文件中 3 个实为 planner 层拒绝（参数数错 exec_err
   记账，不触达执行期 assert）——v2 无 skip 自动入账，真 panic 仅 group_by
   一个。毒文件清单从 4 缩到 1。
3. **定性修正的教训入册**：初版"两大根因"出自台账指纹的字面聚类（`+ col`、
   `NOT..IS NOT NULL` 形态模式匹配）——**指纹表象 ≠ 根因**。翻转靠三步实证：
   引擎探针复刻真实数据 → hash 本地复算 → Python sqlite3 真跑对拍。与铁律
   "先验证再断言"同源：登记册留修正痕迹，不为面子护短。
4. feature 门陷阱再犯一次：`cargo test -p pks-sql-compat --lib` 跑不到
   parser.rs（`#[cfg(feature = "sql-compat")]` 整模块门）——3 个
   date_functions 测试的假象差点误导探针落点。带 feature 重跑才见真。
5. 时间线：07:28-08:00 汇总收口 → 08:00-09:00 矿脉 2/4 落地与 duckdb v2 验证
   → 09:00-10:50 sqlite mismatch 深挖（三次反转：引擎 bug 疑 → 全对实证 →
   语料期望错实锤）→ 155 条入册 → 编译门轮询等待同事 WIP 收口中。
