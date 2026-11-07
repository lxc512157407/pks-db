# 传统功能完备性矩阵（代码实证版，2026-10-21 v4）

> **版本行**：v1（2026-10-19 初版）→ **v2（2026-10-19 同日勘误）**——v1 定罪的
> 「CHECK/FK 写路径强制缺失」两项**均为误判**，写路径强制其实已于 2026-09-30
> （3e7ad0d3c）/2026-10-07（e314a9d2d）落地；v2 撤销两项假缺口、补误判复盘、
> 登记当日新挖出的真残余（MERGE 旁路）及其修复。误判根因见 §五。
> → **v3（2026-10-20）**：BATCH-92 补 MERGE/UPDATE-FROM 约束旁路；BATCH-93
> 收口 pg_catalog 批 B 二刀（信息面三列 + 运行时目录 + 序列）；BATCH-94
> rowsort 双侧同规（+101 pass / 0 DOWN）；BATCH-95 补
> `pg_input_is_valid`/`pg_input_error_info`（65 类型，探针 199/201）；
> BATCH-96 根修 collate.windows.win1252 "挂死"（temporal 改写器非 ASCII
> char-boundary panic，此前长期 skip 的文件恢复入分母）；BATCH-97 补
> INSERT 尾部缺列 DEFAULT、DROP 标识符折叠、FK 引用名折叠与 `REFERENCES`
> 缺省父表主键；BATCH-98 收口 `DEFAULT VALUES` 与显式 `DEFAULT` 关键字
> （bit.slt pass 7→17）。
> → **v4（2026-10-21）**：①**FULL OUTER JOIN 推断格转实证**（探针
> `feature_matrix_probes.rs`：join.slt:1783 原形态 15 行硬断言全过，含
> NULL 填充/双匹配/右单侧）；②**generate_series 行勘误**——v3 引用错位：
> ctor.rs:220 挂账的"DuckDB 语料 226 条"是 read_* 文件系表函数的账，
> generate_series 本体系 DF 55 内置 UDTF 且整数形态三层接线全通（parser
> 别名改写/物化上限/短路判定）；探针实测 timestamp+interval 变体
> **T 分隔符形态 28/28 全过**（与 PG 期望一致），真残 = 空格分隔时间戳
> 字面量与 `infinity` 字面量的 cast 解析层（plan64 属地），非 UDTF 缺席；
> ③**SAVEPOINT 行定性拆分**——功能本体 2026-09-30 已闭环
> （txn_savepoint.rs 三函数 + savepoint_tests.rs），残的是语料 fixture 链，
> v3 表述"分区表/SAVEPOINT fixture 链"易误读为功能缺失；④骨架完备度按
> 16 项清单复算刷新（~90%→93.75% 宽口径，计分规则见 §四）；⑤新增 §七
> 8 库开源横评（2026-10-20 官方文档核查，URL 全锚）。**口径警告**（v3
> 遗留仍有效）：日期批全量重转后 queries 6,996→5,027，v16/B94 全量数字
> 与当前语料不可直接对拍，新口径基线待重建（见 §四）。
>
> **验证方法**：每项均经**源码符号搜索（file:line）+ 提交记录 + 语料通过率**
> 三方交叉验证，不采信旧文档描述（文档普遍滞后）。本文件即最新基准——
> 旧文档与本矩阵冲突处以本矩阵为准。
> 目标口径（用户拍板 2026-10-19）：**传统 + 向量原生合一**——传统面是
> "及格前提"（PG 有的传统功能我们也要有，非兼容 PG），向量是差异化。
> 缺传统面 = 重型向量库，用户须再配传统库依托 → 原生优势归零。

## 一、已验证具备（代码 + 测试 + 语料三方实证）

| 功能 | 代码锚点 | 测试/语料证据 | 备注 |
|:---|:---|:---|:---|
| 窗口函数（含 PG EXCLUDE 方言） | context/frame_exclude_e2e_tests.rs:93-111 | e2e `OVER (ORDER BY ... EXCLUDE ...)` | DF 55 内核 + 方言细节已接 |
| CTE（含递归） | DF 55 内核直通 | select1-5 语料 **8,884/8,884 = 100%**（v9.1） | 人写复杂查询全通过 |
| 视图（持久化） | router/create_view_tests.rs:38；ctor.rs:276 会话重注册 views.json | e2e 建查删 + 重启恢复 | |
| UPSERT（ON CONFLICT DO NOTHING/UPDATE） | sql_compat_integration_tests.rs:114,135 | e2e 幂等/改写两形态 | |
| 主键/NOT NULL 强制 | 引擎写路径 | mtr 语料 46 条"PK NULL 拒绝"实锚（PKS 比 MySQL 严格） | |
| SEQUENCE 序列 | pks-engine/src/sequence.rs（可编程性 #9）；sequences.json 持久化 | route.rs:2911 跨重启接线 | |
| 正则 regexp_matches（PG 复数形） | context/external.rs:152 | pg-regress v5 指纹 19 处根修后 | |
| 聚合扩展（stddev/array_agg 系） | context/external.rs:140；ordered_set_udaf.rs | mtr v5 指纹根修 | |
| 时钟基础（current_date/now） | context/external.rs:48-49 | date_add/current_date UDF 已注册 | 时区面仍缺（见下） |
| SAVEPOINT / LIMIT-OFFSET / CHECK 约束 DDL 解析 | entity_def.rs:34,64；route.rs:1816 | CHECK 元数据 + ALTER 支持 | DDL 面确认 |
| **CHECK 约束写路径强制**（v2 勘误入表） | `select_core.rs` `enforce_row_constraints`（fail-closed，含 ENUM/SET 值域）；接线：insert_main.rs:210 / insert_upsert.rs:195 / update_main.rs:164；ALTER ADD CONSTRAINT 存量行预检 alter.rs:897 | sql_compat_integration_tests.rs:76-83（INSERT 违例拒绝）；insert_deep_tests.rs:437-443（UPSERT 违例拒绝）；alter_add_constraint_regression.rs（存量违例拒挂） | 全写路径覆盖（BulkInsert 同走 execute_insert） |
| **外键参照完整性强制**（v2 勘误入表） | 子表侧：`enforce_foreign_keys`（select_core.rs:587，MATCH FULL/Simple 语义+NULL 豁免），接线 insert_main.rs:219 / insert_upsert.rs:204 / update_main.rs:170；父表侧：`referential.rs` ON DELETE/ON UPDATE 五动作（Restrict/NoAction/Cascade/SetNull/SetDefault，BFS 级联+自引用收敛），接线 delete.rs:135 / update_main.rs:174-198 | referential.rs 内嵌 8 测试（级联/SET NULL/SET DEFAULT/自引用 BFS 全覆盖）；sql_compat_integration_tests.rs:95（REFERENCES 建表+拒绝） | 2026-09-30（3e7ad0d3c）/2026-10-07（e314a9d2d）落地；**BATCH-97 补**：`REFERENCES parent` 省略列 = 引用父表主键（建表解析 + 执行期懒回退），引用表名/父键名同折叠 |
| **PG 输入校验函数族**（v3 入表） | `math_functions/pg_input_functions.rs`：65 类型分派校验器 + `pg_input_is_valid`（标量 UDF）+ `pg_input_error_info`（4 列 SRF），注册于 context/external.rs | `corpus_pinned_tests` 199 条语料期望逐字钉住；独立探针 201 条 pass 199（99.0%）；aclitem role 存在性 2 条诚实降级（标量 UDF 无 catalog） | BATCH-95 |
| **PG 缺省语义三件**（v3 入表） | translator/translate_dml.rs（无列清单 INSERT 尾部缺列 → 引擎 DEFAULT 层）；router_utils/folded_leaf_name（DROP TABLE 折叠）；router/route.rs + executor select_core.rs（FK 引用名折叠 + 缺省主键） | 单测 test_insert_no_columns_trailing_columns_take_defaults；探针 ins_default 1/1、comp_fk 1/1、case 6/6；foreign_key HEAD 探针 statement ok 408→527 | BATCH-97 |
| **FULL OUTER JOIN**（v4 探针转实证） | DF 55 内核直通；pgwire handlers/skeleton.rs:211 显式处理 `JoinOperator::FullOuter` | `feature_matrix_probes.rs` full_outer_join_e2e_probe：join.slt:1783 原形态（J1 11 行+J2 9 行），15 行 = 7 匹配 + 4 左单侧 + 4 个 NULL-i 行，NULL 填充/i=2 双匹配/右单侧 (NULL,0) 全断言通过 | 2026-10-21 实测；此前 v3 横评记 1 分系推断，本行转直证 |
| **generate_series 表函数（整数 + timestamp 变体）**（v4 勘误入表） | DF 55 内置 UDTF；整数形态三层接线：parser `__pks_tfn` 别名改写（pks-sql-compat parser/mod.rs:515）、物化行数上限（route.rs:2292）、短路判定顺序（db_api.rs:75） | `feature_matrix_probes.rs`：int8 越界带符号串 11/11（int8.slt:702 期望一致）、step=0 报错语义与 PG 一致（int8.slt:717）、timestamp+interval **T 分隔符形态 28/28**（timestamp.slt:1330 期望一致）、timestamptz 变体通；另有 nullcast 挂死根修回归（generate_series_nullcast_regression.rs） | 真残 = 字面量层两处（空格分隔时间戳 / `infinity`），见 §二 |

## 二、验证发现的真实缺口（v2 勘误：原两项"约束强制缺失"撤销，见 §五复盘）

| 缺口 | 现状（代码实证） | 完备性影响 | 建议批次 |
|:---|:---|:---|:---|
| ~~CHECK 约束写路径强制~~ | **v2 撤销**——已实现（见 §一 v2 行：enforce_row_constraints 全写路径接线 + ALTER 存量预检） | 无 | 已闭环 |
| ~~外键参照完整性强制~~ | **v2 撤销**——双侧已实现（子表 enforce_foreign_keys + 父表 referential.rs 五动作） | 无 | 已闭环 |
| **MERGE 写路径绕过约束闸门**（v2 新登记，**当日已修**） | route.rs MERGE 四分支（Matched Update/Delete、NotMatched INSERT、NotMatchedBySource Update/Delete）原直写 storage，绕过 CHECK/FK/父表侧闸门；v2 修复：四分支接入同闸门（INSERT 走 enforce_insert_constraints 全套，Update/Delete 走 CHECK/FK/参照动作），先全批验证再写入 | 中（旁路已堵） | 已修复（merge_tests.rs 5 新测试钉死） |
| **timestamp 时区/特殊字面量** | **部分落地（2026-10-20）+ asctime 收口（2026-10-23）**：INSERT 矫正层 + 查询侧 typed-string 改写（today/epoch/now/±infinity、月份名/Julian/紧凑、interval 渲染）；date.slt 18→60、timestamptz 0→2、time 2→4；asctime+PST 形态已落地（plan69 §6.2，timezone 6 passed） | 中（残 DateStyle 会话变量渲染语义；SET 参数名已入白名单 plan41-sprints:1887） | plan64 时钟/日期批后续 |
| **generate_series timestamp 字面量层残项**（v4 勘误改写） | ~~v3 表述"ctor.rs:220 挂账（DuckDB 语料 226 条）"系**引用错位**：226 条是 read_* 文件系表函数的账，generate_series 本体 DF 55 内置（见 §一 v4 行）~~。真残两处均在**字面量 cast 解析层**：①空格分隔时间戳串 `'2020-01-01 00:00'`（Arrow Parser error，T 分隔符 `2020-01-01T00:00:00` 全通）；②`'infinity'`/`'-infinity'` 关键字（"timestamp must contain at least 10 characters"） | 中（timestamp.slt/timestamptz.slt 语料大量使用空格形态 + infinity 极值；T 分隔符改写器可短期兜底） | plan64 时间字面量线（同事进行中）；或独立小批做空格→T 归一化改写 |
| **分区表 / SAVEPOINT 语料 fixture 链** | **v4 定性拆分**：SAVEPOINT **功能本体已闭环**（2026-09-30 缺口 #8：txn_savepoint.rs 三函数 execute_savepoint/rollback_to/release + savepoint_tests.rs 6 测试 + fastlane e2e，TxnWorkspace 快照/嵌套栈/ROLLBACK TO 保留检查点语义）——残的是 **foreign_key.slt 语料夹具**未搭 BEGIN 上下文（`SAVEPOINT requires BEGIN` statement err）；分区表父表缺失同属语料夹具层 | 低（statement 级，不解锁新功能） | 按 v18 基线排序 |
| **date/time 函数族广度** | date_add/current_date 在；date_trunc 等族未扫到 | 中 | pg_catalog 批 B 连带 |
| ~~INSERT 显式 DEFAULT 形态~~ | **v3 当日收口（BATCH-98）**：`DEFAULT VALUES` → 单元素空对象数组 `[{}]` 走引擎 DEFAULT 填充层；`VALUES (DEFAULT)` → `InsertValue::Default` 跳过该列（显式 NULL 仍落 NULL）。探针 4/4 statement + 1/1 query；bit.slt 夹具解锁 **pass 7→17** | 已闭环（残 = 表不存在的 fixture 层，见下行） | 已修复（BATCH-98） |
| **分区表/SAVEPOINT fixture 链（合并行）** | 已拆分改写至上一行（v4） | | |

## 三、语料级语义磨平差距（功能在、边缘语义差）

> **口径**：下表通过率为 **v16（828164c15，旧语料口径）** 快照；B94 在同一
> 语料上实测 16.91%（rowsort 修复 +101 pass）。2026-10-20 日期批全量重转后
> queries 6,996→5,027，**当前语料与 v16/B94 不可直接对拍**，新口径基线待重建。
> 表中 views/date/timestamp 行附 2026-10-20 增量实测（单文件口径）。

| 域 | pg-regress v16 通过率 | 主因（指纹实证） |
|:---|:---|:---|
| timestamp/time | 0% / 0% | 特殊字面量 + 时区（plan64）；2026-10-20 增量：timestamptz pass 0→2、time 2→4，残 asctime/时区渲染 |
| date | 29.7%（旧口径） | 2026-10-20 日期批后单文件 60/91=65.9%（转换器四修 + 月份名/Julian/紧凑收编） |
| join | 3.7% | $$ 美元引号 TokenizerError（12 条）+ fixture 级联残留，**非算子缺失** |
| window | 3.2% | 窗口行展开渲染序（功能本体已通，见一） |
| aggregates | 8.6% | cast 细节 10 条 + duplicate schema（**B89 改写器可跨线复用**） |
| views | 8.3% | `No field named is_updatable/utc_offset` = pg_catalog 系统列缺失——**BATCH-93 批 B 二刀后 sysviews.slt 19/19 全绿**，信息面查询恢复执行 |
| int/select/strings/date | 24-36% | cast 规则 + 渲染格式 |
| boolean/collate/float/union/json | 53-84% | 基本能打；collate.windows.win1252 挂死已由 BATCH-96 根修（不再 skip） |

## 四、完备度结论（v4 基线，2026-10-21）

- **骨架完备度 93.75%（宽）/ 90.6%（严格）**：v4 按 16 项清单复算（清单与
  计分规则见 §七——支持=1/部分=0.5/不支持=0）。宽口径 15/16：唯一整缺项
  已清零——generate_series 变体实存（v4 勘误）、FULL OUTER JOIN 转直证、
  SAVEPOINT 功能闭环（v4 拆分定性），16 项中 14 项满分 + 时区半分 +
  generate_series 字面量残半分。严格口径差异仅在 SAVEPOINT 记半分
  （内存工作集快照语义，无存储层子事务与行锁对拍）。v1 的 ~85% 系约束
  强制误判拉低，v3 的 ~90% 系 generate_series 引用错位与 SAVEPOINT
  误读拉低——两次上修全部来自"缺口被证伪"，非功能新增。
- **语义磨平度 ~55%**（pg-regress 加权，v16 定基口径 17.81%；B94 旧语料
  实测 16.91%，提交态对拍以 v16 为准——BATCH-93 §九/§八）。B94 rowsort
  +101 pass/0 DOWN；B95 pg_input_* 探针 199/201、B97 fixture 缺省语义
  statement 级 +119——**但日期批重转后 queries 口径已变（6,996→5,027），
  三项收益的全量口径须在新基线上复测**，v16/B94 不作跨口径外推。
- **与"传统+向量原生"目标的距离**：传统面**无功能面性硬缺口**（v1 结论
  作废），差距收敛为**三类边缘语义磨平**（时区/渲染/cast 细节）。约束
  强制已闭环（v2 连 MERGE/UPDATE-FROM 旁路一并修复，BATCH-92）；
  2026-10-20 又补三处 PG 缺省语义：INSERT 尾部缺列取列 DEFAULT、
  `REFERENCES parent` 省略列引用父表主键、DROP TABLE 裸标识符折叠与
  CREATE 对称（BATCH-97）。
- **下一切片归属（2026-10-21 按 §七横评复核）**：
  - **plan64 时钟/日期/interval 批**：**同事进行中**（工作区实锚 2026-10-21
    00:22：rewrite_temporal_special.rs 脏改 + 新文件 interval_unit_clause.rs
    + rewrite_insert_overriding.rs，INSERT OVERRIDING 方向亦在推进）。
    generate_series 的两处字面量残项（§二）属其属地，本矩阵不列为建议项，
    避免撞车；BATCH-96 已在其文件内补非 ASCII 字符边界守卫（若对方整文件
    重写需保留）。
  - **pg_catalog 批 B**：首刀 + 二刀已落地（BATCH-93）——information_schema
    三列 + pg_timezone 两表 + 8 张运行时目录 + 序列注册；sysviews 19/19。
    残留 = ctid 系统列 / 视图 DML 语义 / ALTER-DROP 解析族（均独立归属）。
    **runner rowsort 已由 BATCH-94 根修（+101/0 DOWN）**。
  - **pg_input_* 函数族已收口（BATCH-95）**：65 类型 + UDF + 4 列 SRF，
    探针 201 条 pass 199；仅 aclitem role 存在性 2 条诚实降级。
  - **fixture 缺省语义已收口两层（BATCH-97/98）**：尾部缺列 DEFAULT +
    `DEFAULT VALUES` + 显式 `DEFAULT` 关键字（bit.slt pass 7→17，DEFAULT
    探针 4/4+1/1）；证据见 BATCH-97/98。下一层候选：分区表/SAVEPOINT
    fixture 链（功能本体已闭环，纯语料夹具活）、CREATE TABLE identity 族、
    DML-through-view 语义（`df_view_dml` 骨架在）。
  - **低优先挂账**：ctid（165 处集中在 tidscan/tidrangescan/brin 等 PG 内部
    测试，需物理行定位语义）、ALTER/DROP 解析族（多数为 ALTER CONVERSION/
    LANGUAGE/FDW、DROP ROLE 等 PG 内部 DDL，产品价值低）。
  - 附带建议（同源顺手项）：TRUNCATE 不查 FK 的语义差异（PG TRUNCATE
    CASCADE 对齐），见 BATCH-92 §四留档。

## 五、v1→v2 误判复盘（否定性断言纪律的再次实证）

**v1 声称**："CHECK/FK 写路径零强制（engine/executor/pax 写路径零求值命中）"，
五处穷尽记录四处分（①③④⑤全部漏检）。

**误判根因（按 AGENTS.md 否定性断言五处穷尽纪律逐条对照）**：
1. **①提交历史扫描漏**：按类型名 `CheckConstraint`/`ForeignKeyConstraint` 搜
   executor 写路径零命中——但实现走的是**字段级消费**（`entity.checks` /
   `entity.foreign_keys`）+ 独立函数名（`enforce_row_constraints` /
   `enforce_foreign_keys`），类型名只在元数据定义处出现。"单关键词浅 grep"
   陷阱的又一实例（同义词/消费点形态未枚举）。
2. **②工作区 WIP 漏**：`referential.rs`（父表侧 FK 五动作 + BFS 级联）2026-10-07
   已提交，v1 矩阵写作时已在工作区，未被搜出。
3. **④测试存在性漏**：`referential.rs` 内嵌 8 测试、
   `alter_add_constraint_regression.rs`、`insert_deep_tests.rs:437`（UPSERT
   CHECK 拒绝）三处专项测试都在，v1 声称"测试目录无 constraint 强制 e2e"为假。
4. **⑤提交时间线漏**：3e7ad0d3c（2026-09-30）就已落地 CHECK/FK 强制，v1 的
   "最近 N 天 commit 全量过一遍"未执行到位。

**连带发现（本轮真残余）**：复查覆盖面时挖出 **MERGE 四分支直写 storage 绕过
全部约束闸门**（route.rs 原状）——这才是真实存在的旁路缺口，当日已修（见 §二）。
印证方法论：**误判撤销不等于全绿，重新穷尽才能定罪**。

## 六、锚点与复验方法（v4 口径）

- FULL OUTER JOIN / generate_series 变体复验（v4 新增）：
  `cargo test -p pks-datafusion --test feature_matrix_probes --features
  sql-compat -- --test-threads=2`（探针即常驻回归锚：15 行 join 断言 +
  int8 11 行 + step=0 报错 + T 分隔符 28 行 + timestamptz + 字面量层
  边界断言——后两处 plan64 落地时需翻转注释已标）。
- SAVEPOINT 功能本体复验（v4 新增）：`git grep -n "execute_savepoint" --
  crates/pks-executor/src/transaction/` + savepoint_tests.rs（router 层
  6 测试，PksSqlRouter + scope_with_auth harness）。
- 交叉验证时间：2026-10-19（v1 基线 commit 1d28f2f31；v2 勘误同日，MERGE 修复
  基于当日工作区）；v3 2026-10-20；v4 2026-10-21（探针实测）
- CHECK 强制复验：`git grep -n "enforce_row_constraints" -- crates/`
  （3 处主路径接线）+ `cargo test -p pks-datafusion --lib --features sql-compat
  merge_tests -- --test-threads=2`
- FK 双侧复验：`cargo test -p pks-executor --lib referential -- --test-threads=2`
  （8 测试）+ `git grep -n "enforce_foreign_keys\|enforce_referential_actions"
  -- crates/`
- 否定性断言搜索面要求（v1 违反、v2 修正）：除类型名外必须扫**字段消费形态**
  （`entity.checks`/`entity.foreign_keys`）、**函数名形态**（`enforce_*`）、
  **独立模块文件名**（referential.rs 这类语义命名），及 `git log -S` 符号历史。
  v4 再实证一次：generate_series"缺口"实为引用错位 + 字面量层残项，
  SAVEPOINT"缺口"实为语料夹具层——**功能面否定性断言必须先过探针实测**
  （读文档/读代码都不够，feature_matrix_probes.rs 模式可复用）。

## 七、开源 8 库横评（2026-10-20 官方文档核查，v4 沉淀）

> **口径**：16 项 PG 传统功能清单（窗口/CTE+递归/视图/UPSERT/PK 强制/
> SEQUENCE/正则匹配结果/聚合扩展/CHECK 强制/FK 子侧/FK 父侧五动作/MERGE/
> FULL JOIN/SAVEPOINT/generate_series/TIMESTAMPTZ），PG=100% 参照，
> 支持=1、部分=0.5、不支持=0。**"骨架完备度"无行业标准定义，本节为
> 2026-10-20 逐库官方文档核查实测**（每库 16 格证据 URL 已核，代表性格式
> 见下；本文档外另有完整底稿）。注意：分数衡量"PG 传统功能覆盖面"，
> 不是产品质量排名（ClickHouse 缺约束是 OLAP 设计取舍）。
>
> **⚠ 代表性边界（2026-10-21 v4 自审补注，回答"16 项够吗"）**：不够——
> 16 项系从本矩阵自身"已验证/缺口"清单提炼的**差距指示器**，非 PG 传统
> 功能面的完备性审计。已知采样偏差：约束类占 5/16（PK/CHECK/FK×2/
> UPSERT 仲裁），偏向本库近期补强面；未覆盖的大类至少包括——触发器/
> 规则/事件触发器、PL/pgSQL 过程语言与 DO/函数/过程、分区/继承/外部表/
> 物化视图、类型族（ENUM/ARRAY/JSON/JSONB/RANGE/DOMAIN/XML/几何/网络/
> 全文检索 tsvector）、表达式族（LATERAL/GROUPING SETS/ROLLUP/CUBE/
> FILTER/DISTINCT ON/RETURNING/可写 CTE/IS DISTINCT FROM/数组运算）、
> 索引族（GIN/GiST/BRIN/SP-GiST/部分/表达式/INCLUDE/exclusion 约束）、
> 权限族（角色/GRANT/列权限/RLS/SECURITY DEFINER）、事务族（隔离级别/
> 两阶段提交/咨询锁）、目录面广度（pg_catalog/information_schema 全量）、
> 管理面（VACUUM/ANALYZE/COPY/游标/PREPARE/LISTEN-NOTIFY/EXPLAIN）。
> **本表得分只能用于"头部传统功能谁领先"的粗排，不得外推为"传统面
> 完备"或对外宣称**；完备性审计需按两层清单（域×项，建议 10 域×5-8 项
> ≈60-80 项）或直接以 PG 官方文档章节为分母重做。本库语义深度佐证：
> §三 语料通过率（join 3.7%/window 3.2%/aggregates 8.6%）与本节 93.75%
> 不矛盾但**必须并读**——前者是打磨深度，后者只是功能有无。

| 数据库 | 版本锚点 | 得分 | 主要缺口 |
|:---|:---|:---|:---|
| YugabyteDB | v2026.1（YSQL=PG15） | 91% | MERGE（官方 Coming soon 名单） |
| DuckDB | current（1.4/1.5 线） | 91% | SAVEPOINT；FK 无 ON DELETE CASCADE |
| CockroachDB | v26.4 | 84% | MERGE（issue #51373 open）；无 regexp_matches |
| MariaDB | 12.3 LTS | 72% | MERGE（仅 ROADMAP）；FULL JOIN（13.3+/14.1 计划） |
| TiDB | v8.5 | 72% | MERGE；FULL JOIN；generate_series；CHECK 默认关 |
| MySQL | 26.10 GA | 66% | MERGE/FULL JOIN/SEQUENCE/generate_series 四缺 |
| SQLite | 3.4x/3.5x | 63% | SEQUENCE/MERGE/TIMESTAMPTZ；FK 默认 OFF |
| ClickHouse | 26.x | 53% | UPSERT/FK 双侧/UNIQUE/SEQUENCE/MERGE/SAVEPOINT（OLAP 取向） |
| **PKS-DB** | **v4 复算** | **93.75%（宽）/90.6%（严格）** | 时区深水区（plan64 进行中）；generate_series 字面量两处 |

横评代表性证据（完整 16×8 格底稿不入库，关键锚）：CRDB MERGE 缺席 =
v26.4 sql-grammar 861 产生式无 merge_stmt + issue #51373 open；
YB MERGE = pg15-features 页 "not yet implemented but are planned…Merge
command"；MySQL 26.10 sql-statements 清单无 MERGE/CREATE SEQUENCE；
SQLite FK 默认 OFF = foreignkeys.html 原文；TiDB CHECK = constraints 页
"disabled by default"（`tidb_enable_check_constraint`，v7.2.0+）。

> **深档（60 项审计，2026-10-21 首计；2026-10-26 增量刷新，回答"16 项够不够"）**：以
> PG 18 官方文档为分母（183 条 SQL 命令 / 21 章类型 / 31 类函数）按 10 域
> × 6 项抽样审计见 [`pg-docs-baseline-audit.md`](pg-docs-baseline-audit.md)——
> **PKS 70.8%（42.5/60；2026-10-26：RANGE 施工转 ◐ +0.5，LATERAL/全文检索/GIN/
> PL-pgSQL/复合类型五项落地后曾自 66.7% 上修至 70.0%）、YugabyteDB 85.0%
> （51/60）、MySQL 55.0%（33/60）**。
> 两者**不可混用**：本节 16 项看"头部传统功能有无"（PKS 排第一的意义仅在
> 此），深档 60 项看"文档面覆盖"（PKS 落后 YB 约 14 个百分点，短板在
> 表继承/EXCLUSION/真 GiST/规则系统/事件触发器等生态型缺口 + RANGE 收口 +
> LATERAL 相关列/PL-pgSQL 深化面）。
> 对外引用必须带口径名，禁止单指标宣称"传统面完备"。
PKS-DB 位次解读：宽口径 16 项下已列 9 库第一（93.75%），严格口径与
YB/DuckDB 并列第一梯队（90-91%）——**但这只是 16 项口径**；60 项深档
（见上）PKS 70.8% vs YB 85.0%，位次与差距以深档为准。反超路径 = RANGE
收口（plan71 施工中：rangetypes 18→33、multirange 2→46，余 ~538 条 +
`::range` cast 拒点）+ 时区深水区收口（plan65/70 已清偿大半，horology/
timestamptz 残留在档）+ INHERITS 静默件收口（留档决策，须与语料线协调；
~~TABLESAMPLE~~ 已诚实拒绝 BATCH-115）；真 GiST AM/规则系统等大件另立批次评估。

## 八、当前缺口清单（2026-11-06 增量复核，代码 + git 双实证）

> **时点快照，不是永久边界**。本文件 v4 计分（§四/§七）与 60 项审计
> （`pg-docs-baseline-audit.md`，2026-10-26）均早于本节，其间共有 **94 条提交**
> （`git log --since=2026-10-26`），引用旧分数必须并读本节。复核方法：
> `git log` 主题检索 + `git grep` 符号 + 源码直读，**不采信旧文档描述**。
> 判定标准（用户 2026-11-06 明确）：**只部署 PKS-DB 一个库**即可承接业务主数据
> 写入 + 向量/全文混合查询；下列均为待补齐能力缺口，不是设计边界。
> 本节**不改 v4 计分**，超过 7 天未刷新即视为过期快照。
>
> **⚠ 本节是「剩余待补清单」，不是「能力清单」**：只回答"还差哪些具体条目"，
> **不得外推为"PG 生态为零 / 传统库能力不行"**。生态主体已落地，见 8.0。

### 8.0 先读：生态主体已落地（防把缺口清单读成能力清单）

> **表述勘误（2026-11-06）**：本节初稿把"60 项审计表里剩余几个打 0 分的窄条目"
> 写成「PG 生态型 0 分项」，读起来等于"生态为零"——**这是错误表述，已作废**。
> 下表按代码与提交实证列出已落地的生态面；缺口只是 60 项分母里的少数格子。

| 面 | 已落地实证 | 锚点 |
|:---|:---|:---|
| **60 项审计总分** | **✓33 / ◐18 / ○1 / ✗8 = 42.5/60 = 70.8%，52/60 项有覆盖**；10-01 起生态类提交 **278 条** | `pg-docs-baseline-audit.md` §二/§三（10-26 工作树态）；`git log --since=2026-10-01` 主题计数 |
| 查询/过程/触发器 | LATERAL 改写(A)、全文检索 SQL 面(B)、JSON 键 GIN 倒排(C-1/C-2)、PL-pgSQL 解释器(D) **四批全落地**；PROCEDURE/CALL、行级触发器、游标、SRF | 审计 §八 A~D；`procedural.rs`、`rewrite_lateral.rs`、`rewrite_pg_fulltext.rs`、`block_gin.rs` |
| 目录与内省 | 8 张运行时目录 + information_schema 三列 + 序列注册，sysviews.slt 19/19 | BATCH-93；本文件 §一 |
| 权限与安全 | RBAC / GRANT-REVOKE / RLS / CREATE USER 落盘 / 列级安全钩子 / 全仓 **18 个 `impl PksHook`** | `pks-auth`、`aa3ed0fd2`、AGENTS.md 挂载点清册 |
| 线协议与多生态 | pgwire / mywire / RESP 三生态差分 harness；COPY / EXPLAIN / LISTEN·NOTIFY / 咨询锁 / SAVEPOINT / 隔离级 / 2PC 内部 | 审计 D5/D10 ✓ 行；BATCH-142/145/146 |
| 类型与约束 | ARRAY / ENUM / DOMAIN / JSONB / RANGE(◐ 施工) / 复合类型 / CHECK·FK 双侧五动作 / MERGE / UPSERT | 本文件 §一 v2 勘误、`type_map.rs:239`、`referential.rs` |
| 索引与存储 | 权威持久化索引等价物、ZoneMap(BRIN 类)、BM25 倒排、HNSW/IVF 向量索引、AS OF 文件级快照 | `42db6393`/`c42eef455`/`2fa03bc4f`、`0ae97a965`；审计 §七 C |

**结论**：把 8.2 的清单外推成"生态为零"，与上表 52/60 覆盖、278 条生态提交、
A/B/C/D 四批落地证据直接冲突。能力水位一律以 §一 / §四 / 60 项审计得分为准。

### 8.1 本轮证伪：60 项审计表中已过时的两格（10-26 后提交推翻）

| 格 | 10-26 记 | 11-06 代码实证 | 锚点 |
|:---|:--:|:---|:---|
| D8-6 全文检索 | ✗「仅目录名，无 to_tsvector」 | **SQL 表面已落地**：`to_tsvector` 1/2 参 + `json[b]_to_tsvector` 三参 + english 词干化 + `to_tsquery` + `@@`/`ts_rank` 桥 BM25；仍非 PG 原生 tsvector 类型（文本承载、ranking 近似） | `pks-sql-compat/src/tsvector_functions.rs:3,212,241,424`、`math_functions/geometry.rs:324`、`parser/rewrite_pg_fulltext.rs`；`67f070b52`（11-06 二参形态收口） |
| D3-3 表继承 INHERITS | ✗「静默接受、零语义」 | **父列并入已落地**（建表不再丢父列），**继承查询面仍无**：`SELECT * FROM parent` 不扫子表，代码注释明写诚实降级 | `router/route.rs:333 parse_inherits_parents`、`:3693-3702`（plan71 三十三 / BATCH-144） |

→ **60 项审计分数未随本节重算**，对外引用须同时带本节注记；两格实际应转 ◐（非 ✗）。

### 8.2 真缺口（按「是否挡住单库承接主数据」排序，每条带锚点）

**第一档 · 事务与正确性（直接挡生产）**

1. **隐式事务生命周期 / BEGIN-less SAVEPOINT**：当前 fail-closed（无 BEGIN 时
   SAVEPOINT 直接报错）。`377c2a14a` 的隐式 BEGIN 实测全量 3019→3006 净负回退，
   收益依赖完整 COMMIT 语义与行可见性，登记「事务子系统批」。
   锚：`router/route.rs:5015-5019`（`route_savepoint_stmt` 注释留案）。
2. **约束语义静默忽略**：**CREATE TABLE 的 DEFERRABLE 面已收编**（G-13 全形态：
   表级 PK/UNIQUE/FK + 列级 FK + 列级 PK/UNIQUE（2026-11-06 补漏，`Unique{..}`/`PrimaryKey(_)`
   匹配曾吞 characteristics）——`INITIALLY DEFERRED` 诚实拒绝、IMMEDIATE 类接受，
   g13 测试五形态锚定）。**余 DOMAIN 域级**：域约束里的 UNIQUE/FK deferrable 语法
   接受但不求值（`domains.rs:176` 自述诚实忽略——域级 UNIQUE/FK 需行集合层面校验）；
   审计 D4-3 / D2-5 记 ◐。属"不报错却给错语义"类，优先级高于第三档的 PG DDL 窄条目。
3. **时间深水三族**（`docs/plans/plan70-pgregress-triage.md:462-465`，均①功能缺口）：
   ① 比较运算触发的隐式 ns cast 溢出（L2148/L2153，回退的
   `unify_comparison_ts_operands_to_us` 目标面，`iso_date_part` 落地后待重评）；
   ② Arrow/chrono 负年 BC 字面量解析（L470/L2158/L2163/L2901… 第三方 parser 不支持）；
   ③ BC 年号写法 + 时区名显示层（L2137，DateStyle 会话渲染语义）。

**第二档 · 类型与查询能力（挡迁移，不挡基本主数据）**

4. **RANGE / MULTIRANGE 收口**：`::range` cast 被 DF planner 拒（~58 条）、
   multirange 容器语义、比较算符长尾；审计 D2-4 ◐，plan71 施工中
   （rangetypes 18→33、multirange 2→46）。锚 `translator/type_map.rs:239`、
   `math_functions/range_constructors.rs`。
5. **LATERAL 相关列**：`rewrite_lateral.rs` 仅剥关键字（非相关派生表 / SRF 形态），
   相关列受 DF 55 `OuterReferenceColumn` 物理计划限制；审计 D1-2 ◐。
6. **◐ 深化面**：复合类型列存储（`domains.rs:271` 诚实拒绝）、WITH ORDINALITY、
   可写 CTE / UPDATE-DELETE RETURNING（现仅 INSERT RETURNING）、PL/pgSQL 异常块 /
   动态 SQL / 游标生命周期、date_trunc/date_bin 族与 DateStyle 渲染
   （审计 D2-6 / D7-5 / D1-6 / D6-1 / D8-2 + 本文件 §二）。

**第三档 · 60 项审计 8 个 ✗ 中本轮实证仍缺的 6 个窄条目（生态主体见 8.0）**

> 8 个 ✗ = D3-3 表继承 / D4-4 EXCLUSION / D6-5 规则 / D6-6 事件触发器 /
> D7-6 CREATE AGGREGATE / D8-6 全文检索 / D9-4 SECURITY DEFINER / D10-6
> TABLESAMPLE。其中 D8-6、D3-3 已被 8.1 证伪（转 ◐），**实际剩余 6 项**：
> 规则系统、事件触发器、SECURITY DEFINER、CREATE AGGREGATE、EXCLUSION 约束、
> TABLESAMPLE。全是 PG DDL 内部/窄使用面，**不挡单库承接业务主数据**；
> 真 GiST/SP-GiST/BRIN 在 60 项里是 ◐（GIN 已真实现）、**不是 0 分项**。

7. `CreateRule` / `CreateEventTrigger` / `SecurityDefiner` / `CreateAggregate` /
   `EXCLUDE USING` —— 本轮 crates 全树 0 命中，事件触发器解析层即拒
   （审计 D6-5/6、D9-4、D7-6、D4-4）。**仅这 5 个 DDL 内部符号缺席**，不等于
   生态缺席；同类能力已由钩子挂载 / RLS / 行级触发器等承担（见 8.0）。
8. **真 GiST/SP-GiST/BRIN AM（◐ 深化面，非 0 分）**：GIN 已真实现；
   gist/spgist→fulltext 登记、brin→ZoneMap 自动（`route.rs:6226`、
   `ddl.rs:1644`）。审计 §七 C 定案「不克隆 PG AM 接口，按用途补能力」，
   这是**有意路线取舍**，不是能力归零。
9. **TABLESAMPLE**：`route.rs:188` 已改诚实拒绝（BATCH-115），功能仍无
   （列存未暴露随机行抽取接口）；静默忽略的质量风险已消除。
10. **管理面 ◐ 语义未证**：VACUUM/REINDEX/CLUSTER 执行语义、SQL
    `PREPARE`/`EXECUTE`、2PC SQL 面、TRUNCATE CASCADE、列级 GRANT、ctid
    （本文件 §四低优先挂账）。**同域的 COPY / EXPLAIN / LISTEN·NOTIFY /
    咨询锁 / 游标 / SAVEPOINT / 隔离级在 60 项里已是 ✓**，见 8.0。

**第四档 · 生产化实测水位（是"无可引用实测"，不是"不支持"）**

11. 数千并发 / TB 级分析 / 主从切换 / PITR 生态：无对外可引用的实测报告。
    不得写成"已达标"，也不得写成"未实现"。
12. **pg-regress 语义磨平**：**现价（2026-11-07 22:01 重跑）= 3369 / 7579
    = 44.45%**（`target/slt-ledger-full-1107b/slt-ledger-latest.json`，`@all`
    210 文件 / 569.6s / `EXIT=0` / panic 0，非共享 catalog + `SLT_BOOL_STYLE=tf`，
    与 full46 同口径可比）。mismatch 1367、exec_err 2838、stmt ok
    16615/25191（65.96%）。上一全量节点 full46（11-01 20:39）= 3182/7579
    = 42.0%，**六天 +187 pass / +2.47pp**；10-24 基线 2492/7579 = 32.9%
    （曲线见 [`corpus-waterline-20261106.md`](../reports/corpus-waterline-20261106.md)
    §四，本轮文件级对拍与现价边界见 §八）。
    210 文件对拍：192 持平 / 15 净涨（regex、strings 各 +54，unicode +20）/
    **3 净退**（horology −27、rangetypes −17、multirangetypes −12，均为
    pass→mismatch、exec_err 不变，属时间/rangetypes 结果语义漂移，归因未定）。
    **边界**：本轮是工作树态读数（同事 `9b5616dc4` 的
    `timestamptz_micros_cast.rs` 21:50:01 写入、21:51:15 已进二进制，
    21:54:56 才落 HEAD），不可归因到单一提交；纯净 HEAD 数须另跑。
    ⚠️ 11-05 `full-1105c` 的 29.1% 是内存熔断在第 41/210 文件的残账；
    11-07 首轮 74/210 中断是 `rewrite_substring_similar.rs` UTF-8 char boundary
    panic（已修 `5ce05d459`），其 partial 账 41.7% 也**均不可引用为全量水位**。

### 8.3 已收口，禁止再列为缺口

- BATCH-147「pks-sql-compat 四测连续红」：2026-11-06 交互轮 100% 清偿，
  双 feature 全量 **786 绿 / 0 红**（`docs/audit/BATCH-147.md` §五）；立案时
  "断言红"定性不成立，真因含 13 天无人认领的 jsonpath cfg 门编译红，已一并修。
- 10 月已落地大批传统 OLTP 能力（真 ALTER / 隔离+死锁 / 权威持久化索引 /
  AS OF / CHECK·FK / 窗口·CTE / PL-pgSQL / ANALYZE），逐条 commit 见
  `docs/compatibility-matrix.md` §5.1；§5.2 曾误转录 10-02 旧账，已由
  `ed264b1d9` 勘误。
- **生态四批 A/B/C/D 已全部落地**（LATERAL 改写 / 全文检索 SQL 面 / JSON 键
  GIN 倒排 / PL-pgSQL 解释器，审计 §八），连同 pg_catalog 批 B、索引权威化、
  AS OF 全链、CHECK·FK 全写路径强制、pgwire / mywire / RESP 三生态 harness。
  **禁止再以「PG 生态缺口」整体挂账**；只允许逐条点名 8.2 第三档的 6 个窄条目。

### 8.4 引用规则（防再拿旧文档说事）

- 回答"还差什么"以本节为起点，但**必须先 `git log --since=<本节日期>` 与代码
  grep 复核有无新提交推翻**，再逐条给锚点；本节 7 天未刷新即过期。
- 每条缺口须带 commit 或 `file:line` 锚点 + 复核日期，**无锚点不写**。
- **禁止外推（2026-11-06 勘误）**：8.2 只是「剩余待补条目」清单，**不得**据其
  声称"PG 生态为零 / 传统库能力不行 / 生态没做"。能力水位须引 §一 / §四 /
  60 项审计得分（当前 **42.5/60 = 70.8%，52/60 有覆盖**）与 8.0 盘点；
  第三档 6 个窄条目的分母是 60 项抽样，不是整个 PG 生态。初稿「PG 生态型
  0 分项」标题已作废，错误根源是把"打 0 分的格子"写成了"生态为零"。
- 现状基准优先序：本节 > `pg-docs-baseline-audit.md`（60 项，10-26）> 本文件
  §一~§七（v4，10-21）> 其余历史文档；冲突以更靠近代码实证者为准。
- **版本漂移留档（2026-11-06 复核）**：`pg-docs-baseline-audit.md` 的 10-26 §九
  增量复核、本文件 §七 的 70.8% 刷新，目前均为**工作树未提交态**，HEAD 中
  两处仍是 10-21 口径（70.0%）。按共享 checkout 纪律，本提交不夹带他人 WIP。
  引用分数须以各自文件的版本行为准，**勿把 HEAD 里的旧分数当现状**。
