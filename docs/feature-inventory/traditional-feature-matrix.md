# 传统功能完备性矩阵（代码实证版，2026-10-20 v3）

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
> （bit.slt pass 7→17）。**口径警告**：日期批全量重转后 queries
> 6,996→5,027，v16/B94 全量数字与当前语料不可直接对拍，新口径基线待重建
> （见 §四）。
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

## 二、验证发现的真实缺口（v2 勘误：原两项"约束强制缺失"撤销，见 §五复盘）

| 缺口 | 现状（代码实证） | 完备性影响 | 建议批次 |
|:---|:---|:---|:---|
| ~~CHECK 约束写路径强制~~ | **v2 撤销**——已实现（见 §一 v2 行：enforce_row_constraints 全写路径接线 + ALTER 存量预检） | 无 | 已闭环 |
| ~~外键参照完整性强制~~ | **v2 撤销**——双侧已实现（子表 enforce_foreign_keys + 父表 referential.rs 五动作） | 无 | 已闭环 |
| **MERGE 写路径绕过约束闸门**（v2 新登记，**当日已修**） | route.rs MERGE 四分支（Matched Update/Delete、NotMatched INSERT、NotMatchedBySource Update/Delete）原直写 storage，绕过 CHECK/FK/父表侧闸门；v2 修复：四分支接入同闸门（INSERT 走 enforce_insert_constraints 全套，Update/Delete 走 CHECK/FK/参照动作），先全批验证再写入 | 中（旁路已堵） | 已修复（merge_tests.rs 5 新测试钉死） |
| **timestamp 时区/特殊字面量** | **部分落地（2026-10-20）**：INSERT 矫正层 + 查询侧 typed-string 改写（today/epoch/now/±infinity、月份名/Julian/紧凑、interval 渲染）；date.slt 18→60、timestamptz 0→2、time 2→4 | 中（残 asctime/时区渲染/DateStyle 会话变量） | plan64 时钟/日期批后续 |
| **generate_series 表函数族** | ctor.rs:220 挂账（DuckDB 语料 226 条） | 中 | DuckDB 线批次 |
| **date/time 函数族广度** | date_add/current_date 在；date_trunc 等族未扫到 | 中 | pg_catalog 批 B 连带 |
| ~~INSERT 显式 DEFAULT 形态~~ | **v3 当日收口（BATCH-98）**：`DEFAULT VALUES` → 单元素空对象数组 `[{}]` 走引擎 DEFAULT 填充层；`VALUES (DEFAULT)` → `InsertValue::Default` 跳过该列（显式 NULL 仍落 NULL）。探针 4/4 statement + 1/1 query；bit.slt 夹具解锁 **pass 7→17** | 已闭环（残 = 表不存在的 fixture 层，见下行） | 已修复（BATCH-98） |
| **分区表/SAVEPOINT fixture 链** | foreign_key.slt 剩余 statement err 主类：分区父表缺失、`SAVEPOINT requires BEGIN`、共享 catalog 冲突残留 | 低（statement 级，不解锁新功能） | 按 v18 基线排序 |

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

## 四、完备度结论（v3 基线，2026-10-20）

- **骨架完备度 ~90%**：v1 口径 ~85% 系约束强制误判拉低。通用传统功能项
  （CRUD/JOIN/聚合/窗口/CTE/视图/序列/UPSERT/主键强制/正则/时钟基础）+
  **约束强制全件套（CHECK/UNIQUE/FK 子表+父表/ENUM 值域）**全部有真实现；
  剩余真缺口 = 时区深水区 + generate_series/date 函数族广度（功能面）。
- **语义磨平度 ~55%**（pg-regress 加权，v16 定基口径 17.81%；B94 旧语料
  实测 16.91%，提交态对拍以 v16 为准——BATCH-93 §九/§八）。B94 rowsort
  +101 pass/0 DOWN；B95 pg_input_* 探针 199/201、B97 fixture 缺省语义
  statement 级 +119——**但日期批重转后 queries 口径已变（6,996→5,027），
  三项收益的全量口径须在新基线上复测**，v16/B94 不作跨口径外推。
- **与"传统+向量原生"目标的距离**：传统面**无功能面性硬缺口**（v1 结论作废），
  差距收敛为**三类边缘语义磨平**（时区/渲染/cast 细节）。约束强制已闭环
  （v2 连 MERGE/UPDATE-FROM 旁路一并修复，BATCH-92）；2026-10-20 又补三处
  PG 缺省语义：INSERT 尾部缺列取列 DEFAULT、`REFERENCES parent` 省略列引用
  父表主键、DROP TABLE 裸标识符折叠与 CREATE 对称（BATCH-97）。
- **下一切片归属（2026-10-20 深夜按工作区 WIP 复核，防重复处理）**：
  - **plan64 时钟/日期/interval 批**：**同事进行中**（时间字面量第三刀 +
  interval 族；工作区 date_functions/rewrite_temporal_special/parser 改动
  实锚）。本矩阵不列为建议项，避免撞车；BATCH-96 已在其文件内补非 ASCII
  字符边界守卫（若对方整文件重写需保留）。
  - **pg_catalog 批 B**：首刀 + 二刀已落地（BATCH-93）——information_schema
    三列 + pg_timezone 两表 + 8 张运行时目录 + 序列注册；sysviews 19/19。
    残留 = ctid 系统列 / 视图 DML 语义 / ALTER-DROP 解析族（均独立归属）。
    **runner rowsort 已由 BATCH-94 根修（+101/0 DOWN）**。
  - **pg_input_* 函数族已收口（BATCH-95）**：65 类型 + UDF + 4 列 SRF，
    探针 201 条 pass 199；仅 aclitem role 存在性 2 条诚实降级。
  - **fixture 缺省语义已收口两层（BATCH-97/98）**：尾部缺列 DEFAULT +
    `DEFAULT VALUES` + 显式 `DEFAULT` 关键字（bit.slt pass 7→17，DEFAULT
    探针 4/4+1/1）；证据见 BATCH-97/98。下一层候选：分区表/SAVEPOINT
    fixture 链、CREATE TABLE identity 族、DML-through-view 语义
    （`df_view_dml` 骨架在）。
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

## 六、锚点与复验方法（v2 口径）

- 交叉验证时间：2026-10-19（v1 基线 commit 1d28f2f31；v2 勘误同日，MERGE 修复
  基于当日工作区）
- CHECK 强制复验：`git grep -n "enforce_row_constraints" -- crates/`
  （3 处主路径接线）+ `cargo test -p pks-datafusion --lib --features sql-compat
  merge_tests -- --test-threads=2`
- FK 双侧复验：`cargo test -p pks-executor --lib referential -- --test-threads=2`
  （8 测试）+ `git grep -n "enforce_foreign_keys\|enforce_referential_actions"
  -- crates/`
- 否定性断言搜索面要求（v1 违反、v2 修正）：除类型名外必须扫**字段消费形态**
  （`entity.checks`/`entity.foreign_keys`）、**函数名形态**（`enforce_*`）、
  **独立模块文件名**（referential.rs 这类语义命名），及 `git log -S` 符号历史。
