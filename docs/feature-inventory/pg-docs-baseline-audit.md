# PG 官方文档基线审计（方案 B，2026-10-21）

> **目的**：回答"16 项清单够不够"——用 PostgreSQL 官方文档做分母，抽样成
> 10 域 × 6 项 = **60 项**清单，对 **PKS-DB / YugabyteDB / MySQL** 三家逐格
> 审计。其余 5 库（DuckDB/CRDB/MariaDB/TiDB/SQLite/ClickHouse 粗排名）沿用
> `traditional-feature-matrix.md` §七 的 16 项粗排，不在此重复。
>
> **分母来源**（PG 18 官方文档，2026-10-21 拉取）：
> - SQL 命令索引 **183 条**（sql-commands.html）
> - 数据类型 **21 章**（datatype.html：数值/钱币/字符/二进制/日期时间/布尔/
>   枚举/几何/网络/位串/全文/UUID/XML/JSON/数组/复合/范围/域/OID/pg_lsn/伪类型）
> - 内置函数 **31 类**（functions.html：逻辑/比较/数学/字符串/二进制/位串/
>   模式匹配/格式化/日期时间/枚举/几何/网络/全文/UUID/XML/JSON/序列/条件/
>   数组/范围/聚合/窗口/合并支持/子查询/行比较/SRF/系统信息/系统管理/
>   触发器函数/事件触发器函数/统计）
>
> **抽样规则（判断抽样，非随机）**：每域 6 项 = 该域 PG 文档二级小节各取
> 1 项（小节超过 6 的取高频核心 6 项；小节不足 6 的补核心项）。60/183 命令
> ≈ 33% 命令覆盖 + 类型 6/21 章 + 函数 6/31 类。**抽样偏差与局限**：条目
> 选择偏向"传统库必用面 + 已知跨库差异面"，未覆盖的 123 条命令（主要是
> 扩展/复制/外部表管理类）不参与计分；结论只对**这 60 项**负责，不得外推
> 为"184% 完备"。

## 一、证据与计分口径

| 记号 | 分值 | 含义 |
|:---|:---|:---|
| ✓ | 1.0 | 直证：PKS 侧=探针/单测/语料实证或源码实现+测试；外部库=官方文档明确支持 |
| ◐ | 0.5 | 部分：语法接受但语义有已知缺口；或官方文档标注 partial/仅部分形态 |
| ○ | 0.5 | 未证：继承性推断（PG 血统库默认继承其查询层）或仅有模块/目录存在、行为未实证 |
| ✗ | 0.0 | 不支持：官方明示不支持，或本库无实现（含探针报 "not implemented"） |

**外部库版本锚点**：YugabyteDB v2026.1 STS（YSQL=PostgreSQL 15 查询层）；
MySQL 26.10 GA。**PKS-DB 证据锚点**：源码符号/语料/`feature_matrix_probes.rs`
探针（本文件写作时 4/4 绿）。计分时间：2026-10-21。

## 二、60 项审计矩阵

| # | 域 / 项 | PKS | YB | MySQL | 证据要点（PKS 侧为主） |
|:--|:---|:--:|:--:|:--:|:---|
| D1-1 | JOIN 全形态（含 FULL） | ✓ | ✓ | ◐ | 探针：FULL OUTER JOIN 15 行断言全过；MySQL 无 FULL JOIN（join 语法仅 LEFT/RIGHT） |
| D1-2 | LATERAL 相关子查询 | ◐ | ✓ | ✓ | **2026-10-21 刷新**：`rewrite_lateral.rs`（parse_sql 接线，7/7 单测）剥 LATERAL 关键字——非相关派生表与 `LATERAL func()` SRF 形态即获解；**相关列仍 ✗**（DF 55 `OuterReferenceColumn` 物理计划限制，探针在）；MySQL 8.0.14+ 支持 |
| D1-3 | GROUPING SETS / ROLLUP / CUBE | ○ | ✓ | ◐ | DF 原生；语料 groupingsets.slt 存在未高通过；MySQL 仅 ROLLUP（官方 GROUP BY Modifiers 页无 SETS/CUBE） |
| D1-4 | 聚合 FILTER + 有序集聚合 | ✓ | ✓ | ✗ | ordered_set_udaf.rs + rewrite_mode_within_group.rs；MySQL 聚合页无 FILTER/percentile_cont/WITHIN GROUP |
| D1-5 | DISTINCT ON | ✓ | ✓ | ✗ | 探针通过（DF 原生）；MySQL 无此语法 |
| D1-6 | RETURNING / 可写 CTE | ◐ | ✓ | ✗ | dml_enh.rs handle_insert_returning（仅 INSERT）；可写 CTE/UPDATE-DELETE RETURNING 未证；MySQL 无 RETURNING/可写 CTE |
| D2-1 | ENUM | ✓ | ✓ | ✓ | BATCH-97 ENUM 值域 + enum_functions.rs；MySQL ENUM/SET |
| D2-2 | ARRAY | ✓ | ✓ | ✗ | array_enum_uuid_functions.rs + DF 数组；MySQL 无数组类型 |
| D2-3 | JSONB（含路径查询） | ✓ | ✓ | ✓ | jsonb_functions.rs + jsonpath_functions.rs；MySQL JSON（二进制存储，无 JSONB 名） |
| D2-4 | RANGE / MULTIRANGE | ✗ | ✓ | ✗ | 全仓无 range 类型实现（语料 rangetypes/multirangetypes.slt 存在但不通过）；MySQL 无 |
| D2-5 | DOMAIN | ◐ | ✓ | ✗ | domains.rs + domain_type_tests.rs；domains.rs:170 自述"域级 UNIQUE/FK deferrable 等诚实忽略" |
| D2-6 | 复合类型（CREATE TYPE AS） | ◐ | ○ | ✗ | **2026-10-21 刷新**：plan65 S5/S6a 落地——`domains.rs:311 mirror_composite_type`（TypeDef::Composite 字段表镜像）+ record 族 UDTF 按列提示建多列 schema（json/jsonb 678→858 ok）；**列存储语义仍拒**（`CREATE TABLE t (c jpop)` 引擎类型映射处诚实拒绝）；row 表达式/`ROW()` 比较可跑（探针通过） |
| D3-1 | CREATE TABLE 全选项 | ✓ | ✓ | ✓ | 临时表/LIKE/AS/IF NOT EXISTS 均有语料与实现 |
| D3-2 | 声明式分区 | ✓ | ✓ | ✓ | rewrite_partition.rs；MySQL 原生分区 |
| D3-3 | 表继承（INHERITS） | ✗ | ✓ | ✗ | **语法被静默接受但零语义**（探针：CREATE TABLE ... INHERITS 不报错，但子表只有自有列——`select a` 报 `column 'a' does not exist`；父表 count=1 不含子行）；建议改诚实拒绝或排期实现；YB 官方 linked |
| D3-4 | 物化视图 | ✓ | ✓ | ✗ | CREATE MATERIALIZED VIEW + REFRESH 前置拦截（apis.rs）；MySQL 无 |
| D3-5 | 外部表 / FDW | ✓ | ✓ | ◐ | foreign_provider.rs + copy_engine + read_* UDTF；MySQL FEDERATED 引擎（非标准 FDW） |
| D3-6 | IDENTITY 列 + 生成列 | ✓ | ○ | ✓ | rewrite_identity_options.rs；MySQL AUTO_INCREMENT + 生成列 |
| D4-1 | UNIQUE / PK 约束 | ✓ | ✓ | ✓ | 全写路径强制（v2 实证） |
| D4-2 | CHECK 约束 | ✓ | ✓ | ✓ | enforce_row_constraints 全接线；MySQL 8.0.16+ 强制 |
| D4-3 | FK 五动作 + DEFERRABLE | ◐ | ◐ | ◐ | 五动作全 ✓（referential.rs）；DEFERRABLE 语法接受语义诚实忽略（domains.rs:170 同款）；MySQL 无 SET DEFAULT/DEFERRABLE；YB deferrable FK partial |
| D4-4 | EXCLUSION 约束 | ✗ | ✗ | ✗ | 全仓无实现；YB 官方无文档；MySQL 无 |
| D4-5 | 索引 AM：GIN/GiST/BRIN/SP-GiST | ◐ | ◐ | ✗ | **2026-10-21 刷新（C-1/C-2 批）**：`map_pg_index_method`（btree/hash/gin 透传、gist/spgist→fulltext 登记、brin→ZoneMap 自动、未知拒绝 4/4 单测）+ **JSON 键 GIN 倒排真实现**（`block_gin.rs:24 GinPosting` + `:56 candidate_set` 剪枝真命中，eager/lazy 双路径 + v5 块尾序列化 + `CREATE INDEX USING gin` 端到端）；GiST/SP-GiST 仅登记映射非真 AM、BRIN 走 ZoneMap 近似 |
| D4-6 | 部分/表达式/INCLUDE/并发建索引 | ◐ | ✓ | ◐ | sql_index 的 concurrently 参数置 false（sql_index.rs:1922）；MySQL 表达式索引 ✓、部分/INCLUDE 无 |
| D5-1 | 隔离级别 | ✓ | ✓ | ✓ | plan61 SET TRANSACTION ISOLATION LEVEL（state/mod.rs:147） |
| D5-2 | SAVEPOINT 家族 | ✓ | ✓ | ✓ | txn_savepoint.rs 三函数 + savepoint_tests.rs（v4 实证） |
| D5-3 | 两阶段提交 / PREPARE TRANSACTION | ◐ | ✗ | ✓ | 分布式内部 2PC 痕迹（remote_backend），SQL 语法未证；YB XA 无文档（按不支持）；MySQL XA ✓ |
| D5-4 | 咨询锁 | ✓ | ○ | ✓ | external.rs pg_advisory + wire_compat_tests；MySQL GET_LOCK |
| D5-5 | 游标（DECLARE/FETCH/CLOSE） | ✓ | ✓ | ◐ | procedural.rs 真执行（物化批次+位置推进）；MySQL 仅存储程序内游标 |
| D5-6 | LISTEN / NOTIFY | ✓ | ○ | ✗ | plan64 收尾批 SQL LISTEN 通道注册表（router/mod.rs:107）；MySQL 无 |
| D6-1 | PL/pgSQL | ◐ | ✓ | ✗ | **2026-10-21 刷新（批次 D 落地）**：`procedural.rs:898 parse_plpgsql` 手写递归下降解释器（IF/LOOP/WHILE/FOR/RETURN/变量赋值），`route.rs:1086 try_dispatch_plpgsql_call` 真派发；探针断言 `neg_pl()` 返回 1（`feature_matrix_probes.rs:349`，8/8 绿）。**语义边界**：异常块/游标生命周期/动态 SQL/RAISE 部分形态未证（procedural.rs 语句级覆盖，控制流主干已通） |
| D6-2 | CREATE FUNCTION | ✓ | ✓ | ✓ | procedural.rs：DF 透传优先，失败降级目录+SQL 体重写 |
| D6-3 | CREATE PROCEDURE + CALL | ✓ | ✓ | ✓ | procedural.rs 逐条走完整 router 链路真执行；MySQL 存储过程 |
| D6-4 | 触发器（行/语句/transition/INSTEAD OF） | ◐ | ◐ | ◐ | procedural.rs 行级真挂载 DML 钩子；语句级/transition/INSTEAD OF 未证；MySQL 仅行级 BEFORE/AFTER；YB 触发器变体无文档 |
| D6-5 | 规则系统（CREATE RULE） | ✗ | ○ | ✗ | 无实现 |
| D6-6 | 事件触发器 | ✗ | ○ | ✗ | **解析层即拒**：`CREATE EVENT TRIGGER` 报 ParserError "Expected: an object type after CREATE, found: EVENT"；pg_catalog.rs:88 仅注册 pg_type 伪类型行（event_trigger OID 3838），非功能；**DSQP 的 Actuate Trigger/Notification（actuate/exec.rs:61-62）与 Subscribe（dispatch_route.rs:45，watch 订阅推送表变更）是致动/消息通知，不是 DDL 事件触发器**；语料 event_trigger.slt 仅转换入库（git log 2c716abdc/bbb37042b），$$ 块转换有损；MySQL EVENT 是调度器非 DDL 事件触发器 |
| D7-1 | 标准聚合 | ✓ | ✓ | ✓ | 全族 |
| D7-2 | 有序集聚合（percentile/mode/WITHIN GROUP） | ✓ | ✓ | ✗ | ordered_set_udaf.rs + rewrite_mode_within_group.rs；MySQL 无（官方聚合页证实） |
| D7-3 | 窗口函数全族 | ✓ | ✓ | ✓ | 矩阵 §一 + 语料 |
| D7-4 | 窗口帧 GROUPS / EXCLUDE | ✓ | ✓ | ◐ | 探针：GROUPS 帧通过；EXCLUDE 矩阵实证；MySQL 帧仅 ROWS/RANGE、无 EXCLUDE（官方帧规范页原文） |
| D7-5 | SRF（unnest/generate_series/ROWS FROM/ORDINALITY） | ◐ | ✓ | ✗ | unnest ✓、generate_series ✓（v4 探针）；WITH ORDINALITY 探针报 "not implemented"；MySQL 无 SRF |
| D7-6 | CREATE AGGREGATE（自定义聚合） | ✗ | ✓ | ✗ | 无 SQL 语法实现（内部 UDAF 注册不算对外能力） |
| D8-1 | 字符串函数族 | ✓ | ✓ | ✓ | functions.rs 广面（语料 strings 24-36% 系渲染语义，非函数缺席） |
| D8-2 | 日期时间函数族 | ◐ | ✓ | ◐ | 无本地 date_trunc/date_bin 实现（DF 内置部分继承）；plan64 进行中；MySQL 无 date_bin/AT TIME ZONE |
| D8-3 | 正则 / 模式匹配 | ✓ | ✓ | ✓ | regexp_matches（matrix）+ regexp_replace；MySQL REGEXP_* 8.0 |
| D8-4 | JSON 函数族 | ✓ | ✓ | ✓ | jsonb_functions + jsonpath |
| D8-5 | 数学函数 | ✓ | ✓ | ✓ | 全族 |
| D8-6 | 全文检索（tsvector/tsquery） | ✗ | ○ | ◐ | 仅 pg_catalog 目录名，无 tsvector 类型/to_tsvector；MySQL FULLTEXT 机制不同（无 tsvector API） |
| D9-1 | 角色 / GRANT-REVOKE | ✓ | ✓ | ✓ | RBAC 模型（pks-auth）+ grant_revoke 测试面 |
| D9-2 | 列级权限 | ◐ | ○ | ✓ | 引擎有 ColumnSecurityHook（列级安全），但 SQL 列级 GRANT 语法未证；MySQL 支持列级 GRANT |
| D9-3 | RLS / CREATE POLICY | ✓ | ○ | ✗ | rls_policy.rs 注册表+谓词求值 + policy_tests.rs；MySQL 无 RLS |
| D9-4 | SECURITY DEFINER | ✗ | ✓ | ✓ | 全仓无实现；MySQL SQL SECURITY DEFINER |
| D9-5 | pg_catalog 系统目录 | ◐ | ✓ | ✗ | BATCH-93 8 张运行时目录 + sysviews 19/19，面窄；MySQL 无 pg_catalog |
| D9-6 | information_schema | ✓ | ✓ | ✓ | BATCH-93 三列补齐 + sysviews 19/19 |
| D10-1 | VACUUM / ANALYZE / REINDEX / CLUSTER | ◐ | ◐ | ◐ | parser 有 VACUUM 关键字面，执行语义未证；YB 分布式维护有等价物但 CLUSTER 无意义；MySQL ANALYZE/OPTIMIZE 等价 |
| D10-2 | COPY | ✓ | ✓ | ◐ | rewrite_copy 模块（copy_from/copy_to，copy.slt 语料）；MySQL LOAD DATA/SELECT INTO OUTFILE 等价 |
| D10-3 | EXPLAIN | ✓ | ✓ | ✓ | DsqpResponse.explain 字段 + router EXPLAIN 路径 |
| D10-4 | PREPARE / EXECUTE | ◐ | ✓ | ✓ | 协议级 prepared statement 有（execute_stmt）；SQL 语法 PREPARE 未证 |
| D10-5 | TRUNCATE（CASCADE/RESTART IDENTITY） | ◐ | ✓ | ✓ | 存在，FK 语义差异已留档（BATCH-92 §四）；CASCADE 未证；MySQL 无 CASCADE 关键字 |
| D10-6 | TABLESAMPLE | ✗ | ○ | ✗ | **语法被接受但静默忽略**：探针 SYSTEM(10) 与 BERNOULLI(10/100/0) 均返回全量 1000 行（零采样）；DF 55 无采样实现；MySQL 无 |

## 三、域得分与总分

| 域 | PKS | YB | MySQL |
|:---|:--:|:--:|:--:|
| D1 查询与 DML | 4.5 / 6 | 6.0 / 6 | 2.0 / 6 |
| D2 数据类型 | 4.0 / 6 | 5.5 / 6 | 2.0 / 6 |
| D3 表与对象 DDL | 5.0 / 6 | 5.5 / 6 | 3.5 / 6 |
| D4 约束与索引 | 3.5 / 6 | 4.0 / 6 | 3.0 / 6 |
| D5 事务与并发 | 5.5 / 6 | 4.0 / 6 | 4.5 / 6 |
| D6 过程语言与触发器 | 3.0 / 6 | 4.5 / 6 | 2.5 / 6 |
| D7 聚合/窗口/SRF | 4.5 / 6 | 6.0 / 6 | 2.5 / 6 |
| D8 函数库 | 4.5 / 6 | 5.5 / 6 | 5.0 / 6 |
| D9 权限与目录 | 4.0 / 6 | 5.0 / 6 | 4.0 / 6 |
| D10 管理面 | 3.5 / 6 | 5.0 / 6 | 4.0 / 6 |
| **总分** | **42.0 / 60 = 70.0%** | **51.0 / 60 = 85.0%** | **33.0 / 60 = 55.0%** |

## 四、解读

1. **16 项 vs 60 项的口径差是真实存在的**：16 项粗排 PKS 93.75%，同库
   60 项审计 70.0%（2026-10-21 刷新：A/B/C/D 四批生态落地后自 66.7% 上修，
   LATERAL/全文检索/GIN/PL-pgSQL/复合类型五项 ✗→◐）。差在抽样面——16 项是
   "本库刚补强的头部功能"（约束类占 5/16），60 项把索引 AM、复合类型、
   继承、规则、事件触发器、全文检索、SECURITY DEFINER、TABLESAMPLE、
   PL/pgSQL 等**从没进过 16 项视野的大类**纳入了分母。**对外口径：以本
   文件 70.0% 为准；16 项 93.75% 只能作头部功能粗排**（两数并读，见矩阵
   §七 补注）。
2. **PKS-DB 的真实短板（60 项里的 0 分项，2026-10-21 刷新后余 9 项）**：
   RANGE/MULTIRANGE、表继承、EXCLUSION、**真 GiST/SP-GiST/BRIN AM**（GIN
   已落 ◐）、规则、事件触发器、SECURITY DEFINER、CREATE AGGREGATE、
   TABLESAMPLE；另 LATERAL 的**相关列**与 PL-pgSQL 的**异常块/游标生命周期/
   动态 SQL** 属 ◐ 深化面。多数是"生态型缺口"而非"骨架型缺口"：传统
   CRUD/约束/事务/触发器/
   存储过程/RLS/LISTEN 这些产品必用面已有真实现。补面优先级建议
   （**2026-10-21 刷新**：原清单 LATERAL/全文检索/GIN/PL-pgSQL 四项已落地，
   见 §二 行注）：
   RANGE 类型（真空白且语料族大）> 静默三件改诚实拒绝（INHERITS/
   TABLESAMPLE，小活高质）> 相关 LATERAL（等 DF 上游或自研改写）>
   真 GiST/SP-GiST AM（大工程）> 规则/事件触发器（使用面窄）。
3. **YB 85.0% 印证"PG 血统天花板"**：查询层直接 fork PG15，缺的几乎全是
   分布式代价相关（2PC/XA、索引 AM 部分、deferrable 部分）而非语法面。
4. **MySQL 55.0%**：强在函数库/事务/权限/管理面，弱在 PG 方言面
   （RETURNING/FILTER/DISTINCT ON/SRF/有序集聚合全无）——它本来就不以
   PG 兼容为目标，分数低不代表产品弱。
5. **未证格（○）共 11 格（PKS 1 / YB 10 / MySQL 0）**：主要是 YB 特性矩阵
   页无 ✓/✗ 标记的条目（官方文档结构所致），以及 PKS 的 DF 透传项。
   这些格按 0.5 中性记分，复核时优先补直证。
6. **静默忽略（质量风险，2026-10-21 刷新）**：~~三件~~ **余两件**——
   INHERITS / TABLESAMPLE 仍被语法层静默接受但零语义（探针实锚：继承不
   继承列/行、采样 0/10/100 全返回 1000 行）；~~plpgsql 函数 Invalid
   function~~ 已解（批次 D 解释器落地，`neg_pl()` 可执行返回 1）。不报错
   却给错结果比诚实拒绝更危险。建议至少改为诚实拒绝（同 domains.rs 对
   复合类型/RANGE 的处理范式），排期实现另议。

## 五、复验与维护

- 探针：`cargo test -p pks-datafusion --test feature_matrix_probes --features
  sql-compat -- --test-threads=2`（7 个测试：FULL JOIN / generate_series 变体
  ×2 / PG 文档语法 4 项 / 否定项 DDL 探针 / 否定项语义探针 / TABLESAMPLE
  Bernoulli 判别）。
- PKS 证据锚：`git grep -n "handle_insert_returning" -- crates/`；
  `git grep -n "rls_policy" -- crates/pks-auth/`；
  `git grep -n "fn execute_savepoint" -- crates/pks-executor/`；
  `git grep -n "CREATE TRIGGER\|create_trigger" -- crates/pks-datafusion/src/router/procedural.rs`。
- 外部证据锚：PG 18 文档（sql-commands/datatype/functions 三索引页）；
  YB `sql-feature-support` + `pg15-features`（MERGE/非确定性排序规则未实现）；
  MySQL 26.10 `sql-statements`/`data-types`/`window-functions-frames`/
  `aggregate-functions`/`group-by-modifiers`。
- **维护规则**：本文件与 `traditional-feature-matrix.md` §七 互为"深/浅"
  双档——矩阵 §七 记 16 项粗排（8 外部库 + PKS），本文件记 60 项审计
  （3 库）。任何一方的数字变动须在另一文件注明口径差异，禁止混用。

## 六、二轮复核记录（2026-10-21，用户点名两项）

> 用户指出"事件触发器应有实现（DSQP 有消息通知 + SQL 侧）"与"复合类型似乎
> 也有"。按否定性断言五处穷尽复验，结果如下。

| 复验面 | 事件触发器 | 复合类型 |
|:---|:---|:---|
| ①源码全拼写 grep | 仅 pg_catalog.rs:88 的 pg_type 伪类型行；无 CreateEventTrigger/Statement::CreateEvent | domains.rs:271 显式 NOT SUPPORTED + 拒绝测试 |
| ②DSQP 操作枚举 | `Subscribe`/`Actuate` 存在（消息通知/致动），无 DDL 事件触发器 | —（无关） |
| ③语料存在性 | event_trigger.slt 在，但属转换入库（$$ 块有损） | create_type.slt/rowtypes.slt 在；rowtypes 覆盖 ROW 表达式 |
| ④git log -S | "EventTrigger" 命中为 pgwire 生态提交；"CREATE EVENT TRIGGER" 命中为语料入库（2c716abdc/bbb37042b）——无实现提交 | "CompositeType"/"composite type" 零命中；"CREATE TYPE AS" 仅语料重生成提交 |
| ⑤探针实测 | `CREATE EVENT TRIGGER` → ParserError（解析层拒绝） | `ROW(1,2)=ROW(1,2)` 通（row 表达式）；`CREATE TYPE AS` → 诚实拒绝 |

**结论**：两项原判 ✗ 成立，证据从"未搜到"升级为直证。用户记忆对应的真实
功能分别是：

- "DSQP 消息通知" = `Subscribe`（watch 订阅表变更推送，dispatch_route.rs:45）
  + `Actuate` 的 Notification/Trigger 动作（actuate/exec.rs:61-62）——已实现，
  但与 PG DDL 事件触发器是不同机制；
- "SQL 侧触发器" = `CREATE TRIGGER`（DML 触发器，procedural.rs 真挂 DML
  钩子）——已实现，审计 D6-4 记 ◐（行级真、语句级/transition 未证）；
- "复合类型" = `ROW()` 行表达式/行比较（可跑）+ pg_input 复合字面量校验，
  但 PG 复合类型 DDL（`CREATE TYPE AS`）被诚实拒绝。

**本轮复核红利**：INHERITS / TABLESAMPLE / PL-pgSQL 三项"语法接受但零语义"
被探针揭出（§四 第 6 点）；三格计分维持 ✗（功能面为零），但证据升级，
且暴露了"静默忽略"质量风险。

## 七、生态型缺口评估（2026-10-21，回答"是否要做/是否必要"）

> 评估对象：§四 建议里的四项生态型缺口。四轴判据：**标准性**（SQL 标准/
> 主流实现标配）、**迁移摩擦**（PG 应用迁过来会不会被挡住）、**性能能力**
> （是否有不可替代的加速价值）、**生态预期**（ORM/工具链假设）。使用量
> 口径：语料命中次数（pg-regress 等测试语料，**是使用频次不是通过率，
> 仅作权重参考，非生产流量**）。

| 项 | 语料使用量 | 已有等价能力 | 传统库必要性 | 成本 | 建议 |
|:---|:---|:---|:---|:---|:---|
| **LATERAL** | 215 处 / 22 文件 | **无**（DF 55 物理计划不支持相关列，探针直证） | **高**：SQL:1999 标准；PG 9.3+/MySQL 8.0.14+ 标配；top-N per group、逐行展开函数是真实刚需 | 中：改写器兜底 2-3 种常见形态（top-N→窗口函数；LATERAL 函数→unnest 展开）；根治等 DF 上游 | **做**（批次 A，优先） |
| **全文检索（tsvector/tsquery）** | 5,016 处 / 47 文件 | **有内核**：`storage::bm25::TextPostingIndex` 已接生产写路径（insert/insert_upsert.rs:19）+ RRF 混合检索（vector_ops/text_hybrid_ops.rs:16）；HNSW/IVF 向量索引在（pks-vector） | **中**：PG/MySQL/SQLServer 均有；但 PKS 缺的是 **PG SQL 表面**（to_tsvector/@@/ts_rank/tsquery 解析器），能力本身已有 | 中：兼容层翻译到 BM25 内核；tsquery 语法子集 + ranking 对齐 | **做兼容层**（批次 B；与向量检索组合即混合检索差异化） |
| **索引 AM（GIN/GiST/BRIN/SP-GiST）** | 844 处 / 176 文件 | **能力强等价**：ZoneMap=BRIN 类列级 min/max（storage/zone_map.rs，PAX 块裁剪已接线）；倒排=GIN 类（bitcask 倒排指针 + BM25 posting）；HNSW/IVF=向量专用索引 | **低-中**：用户要的是"查询快"，不是 PG 的 AM 接口；PG AM 与 heap 存储强绑定，克隆到 PAX 架构价值低、风险高 | 高（克隆接口）/ 低（按查询规划器缺口接线） | **不做 PG AM 接口**；按用途补能力（批次 C：把现有 ZoneMap/倒排接入更多查询形态，如 JSONB/数组过滤） |
| **PL/pgSQL** | 1,698 处 / 354 文件 | **半条路**：procedural.rs 自研执行器（SQL 体函数/过程/触发器/游标，真挂 DML 钩子）；**无 plpgsql 解释器**（探针：建了调不了） | **低（传统库本身不要求）**：SQLite 无存储过程、MySQL 用另一套语言，传统库不以 plpgsql 为必要项；**PG 迁移场景高**（存量 PG 应用触发器/函数大量 plpgsql） | **很高**：解释器 + 异常/事务块语义 + 动态 SQL + 类型系统 + RAISE + 游标生命周期 | **缓做**：不进近期批次；若战略转向"PG 平滑迁移"再独立立项（批次 D，战略评估） |

**结论**：

1. **四项不是同一类问题**：LATERAL 与 PL/pgSQL 是**真能力缺口**；索引 AM
   与全文检索主要是**PG 语法面缺口**——能力已有半成品（BM25 倒排/ZoneMap/
   HNSW），缺的是 PG 用户熟悉的 SQL 表面。
2. **传统库必要性排序**（按"不做会挡住用户"）：LATERAL > 全文检索兼容层 >
   索引能力接线 > PL/pgSQL。LATERAL 是唯一"标准 + 标配 + 无替代 + 成本可控"
   四项全中的。
3. **反向提醒（对外口径）**：60 项审计的 ✗ 只代表 PG 表面缺席，不代表能力
   缺席——BM25/ZoneMap/倒排/HNSW 在 60 项表里无法体现。对外既不能用
   70.0% 贬低实际可用性，也不能用 16 项 93.75% 吹完备。
4. **批次状态（2026-10-21 刷新）**：~~批次 A（LATERAL）~~ ✅、~~批次 B（全文
   检索 SQL 兼容层）~~ ✅、~~批次 C（索引能力接线：C-1 映射 + C-2 JSON GIN
   倒排）~~ ✅、~~批次 D（PL/pgSQL 解释器）~~ ✅——四批全部落地（A `d737aab5c`
   / C-2 `0aa76384d` / D procedural.rs），分数 66.7%→70.0% 即源于此。
   深化项（相关 LATERAL / plpgsql 异常块）与剩余 ✗（RANGE/继承/EXCLUSION/
   规则/事件触发器）按 §四.2 优先级另批。

## 八、生态型缺口落地记录（2026-10-21，批次 A/B/C/D 实施）

> 按 §七 排期 A→B→C→D 实施，本节点记录四项实际落地状态与边界，供后续维护与对外口径引用。

### A. LATERAL 改写器（已完成）
- 新增 `crates/pks-sql-compat/src/parser/rewrite_lateral.rs`：`rewrite_lateral(sql)` 剥除
  `LATERAL` 关键字（派生表 `(subquery)` 与 FROM 列表 SRF `func(args)` 两类），复用 PKS 已有
  的派生表连接 / SRF 支持。引号/注释感知，未命中零扰动。
- 接线：`parse_sql.rs` 改写链在 `rewrite_unnest_agg` 之后调用；`mod.rs` 声明模块。
- 测试：7 个单测（派生表 / JOIN-ON / SRF 函数 / JOIN 内 SRF / 无 LATERAL 零扰动 /
  字符串字面量不误改 / 带引号标识符仍按表因子剥除）。
- 边界：相关子查询（top-N per group 等）仍依赖 DF 上游支持相关列；本改写不做易错的
  窗口函数改写，相关形态仍由 DF 上游诚实拒绝（探针已证：相关列在物理计划报错，不静默
  产出错误结果）——与审计"根治等 DF 上游"口径一致。

### B. 全文检索 SQL 兼容层（已完成）
- 新增 `crates/pks-sql-compat/src/parser/rewrite_pg_fulltext.rs`：`rewrite_pg_fulltext(sql)`
  将 PG 全文检索表面翻译到既有 `match_against(cols, query, boolean)` UDF（桥接 BM25 倒排内核，
  零新内核代码）：
  - `to_tsvector(e)` / `to_tsquery(q)` / `plainto_tsquery` / `phraseto_tsquery` → 内部表达式/字面量
  - `a @@ b` → `match_against(a, b, false) > 0`
  - `ts_rank(a,b)` / `ts_rank_cd(...)` → `match_against(a, b, false)`
- 接线同 A（`parse_sql.rs` + `mod.rs`）。测试 11 个单测（含字面量体内不误改、无关键字零扰动、
  嵌套包裹剥离、右操作数含 `)` 引号/括号感知、多 `@@` 并列保留连接词）。
- 边界：本层只做 SQL 表面翻译；ranking 精度（BM25 权重/归一化）与 PG `ts_rank` 存在语义差，
  属已知近似，已在注释标明。tsquery 语法子集（&/|/!）由 `match_against` 布尔模式承接。

### C. 索引能力接线（部分完成）
- **C-1（已完成）**：消除 `CREATE INDEX ... USING <am>` 的"静默忽略"质量风险（审计 §四.6）。
  原 `pks-sql-compat/src/lib_impl/ddl.rs` 将 `using` 硬编码为 `None`，与 router 路径
  （`route.rs` 诚实拒绝 gin/gist/brin/spgist）不一致。现抽出 `map_pg_index_method(am)`：
  - `btree`/`hash` → 原样透传；`gin`/`gist`/`spgist` → 映射到内置倒排/BM25（`"fulltext"`，
    GIN 类等价物，即"把现有倒排接入更多查询形态"）；`brin` → `None`（ZoneMap 在 PAX 块裁剪
    自动生效）；未知/向量方法 → 诚实拒绝（含等价能力说明）。
  - 测试：`c_index_am_tests` 4 个单测。
  - 注：router 路径目前对 gin/gist/brin/spgist 仍硬拒绝，后续可对齐本映射（将 GIN 类路由到
    fulltext）以统一两路径行为。
- **C-2（已完成，2026-10-21）**：把现有 ZoneMap/倒排真正接入 JSONB `@>`/`?` 与数组
  `&&`/`@>` 谓词的**索引选择**（规划器缺口接线）。PG `jsonb @> '...'` / `col ? 'k'` / `?|` /
  `?&` 与数组 `&&` / `@>` 在 parse 期已被 `df_jsonop` / `pks_expr_planner` 改写为 UDF 调用
  （`json_contains` / `jsonb_exists` / `jsonb_exists_any` / `jsonb_exists_all`）；新增
  `build_inverted_index_selections`（`pushdown_range.rs`）在规划器下推阶段识别这些谓词、提取
  （列、种类、探测值、是否已有持久化倒排），由 `scan_impl` 经 `PksScanExec::
  with_inverted_index_selections` 携带进扫描计划（EXPLAIN 经 `DisplayAs` 暴露
  `inverted_index_selections=[...]`，`PKS_INVINDEX_TRACE=1` 可追踪）。谓词权威仍由
  DataFusion FilterExec 兜底，识别+携带零改变既有扫描语义。单测 `inverted_index_selection_tests`
  （7 个：@>/?/?|/?&、数组 overlap、非 JSON 列不识别、AND 合取扁平化、ZoneMap 列）+
  端到端探针 `pg_docs_audit_c2_inverted_index_selection_probe` 全绿。
  - 切块边界（诚实标注，非 C-2 规划器接线缺口）：现有 `FieldPostingIndex`（倒排）是**整列等值**
    posting，服务 JSON **内部键** 需新建 JSON 键 GIN 倒排（高风险专项，见 §八 C-2 收尾）。
    AM→PKS 等价表：GIN→倒排/BM25、GiST→rtree+倒排、BRIN→ZoneMap、SP-GiST→倒排。
- **C-2 最后一公里（存储层 JSON 键 GIN 倒排，已完成，2026-10-21）**：审计原标注的"高风险专项"
  已落地——`@>`/`?`/`?|`/`?&` 现在真正据键 posting 命中，不再全表逐行求值。
  - **建侧**：`GinPosting`（`columnar_store/block/block_gin.rs`）——键(规范化串)→行 PK 列表的
    倒排，按列存于 `ColumnBlock.gin`。键空间 = `pks_common::storage_backend::gin_keys_for_row`
    （建/查单一实现）：对象行→top-level 键；数组行→各元素规范串（字符串裸内容/数值 f64 域
    文本（25 与 25.0 同键，对齐 PG numeric 等值）/嵌套数组递归下钻）；标量行→自身规范串。
    JSON 列盘载解码产物实证是 `Str` 形态（VarLenBuffer JSON 文本）——`extract_gin_keys` 对
    Str/Bytes 通道尝试 JSON 解析后走同一行规则。构建时机：`register_block` /
    `register_blocks_batch`（rotate/recluster/buffer flush 全漏斗，`json_gin` 标记列）+
    `load_blocks_v5`（盘载重建——**不序列化进 .pax**，随列数据确定性重建，零格式/回归风险，
    崩溃恢复最坏仅重建绝非数据损坏）。posting 按 PK（行身份）索引，块内重排/软删不失效。
  - **查侧**：`build_inverted_index_selections` 识别的包含谓词经 `gin_probes_from_selections`
    解析探测键（JSON 数组/PG text-array 两形态，解析失败→弃用不剪不漏），`scan_impl` 传给
    `lazy_chunk_stream` → `LazyChunkStream` 构造期解析探测列索引（keys_only/投影外列丢弃探测，
    保守多扫）→ `fill_batch_stash` stable 块解出后对探测列**按需建 posting** →
    `candidate_set`（`?|` 并集 / `?&`·`@>` 交集）→ 候选 PK 集作为**必要条件掩码**进
    `lazy_block_chunk(gin_keep)` 行过滤（不候选必假可剪，候选行 FilterExec 兜底终判）；
    交集空整块跳过（零解码收益沿 zone hints 同款管线）。零候选整剪 + 部分候选行剪。
  - **测试**：`gin_probe.rs` 4（键空间规范化含嵌套下钻/数值域/标量自键）+
    `block_gin.rs` 8（对象键/数组元素/标量自键/NULL跳过/candidate_set 交集并集/List 列/
    字符串裸内容锚）+ `gin_stream_prune_tests` 3（端到端：? 键剪 100→50 不漏行、交集空
    整剪、投影外探测弃用全量放行）+ `gin_probes_from_selections` 6（?/?|/?&/对象 @>/数组
    @> 规范化、不可解析弃用）。`pax_lazy_tests` 14/14（含修复既有 `forbp` 字节审计测试的
    三重 v5 布局漂移：文件头 32→40B（seq）、块头 block_len 自描述、deleted 位图 ceil(n/8)、
    v5 帧头 enc_tag u8 前置——与本批次功能无关的既有测试债）。
  - **诚实边界（2026-10-21 二轮收口后更新）**：① ~~eager 路径未接~~（已接：
    `scan_columns_pruned_with_gin`，posting 由 shell 表锁内预建，语义与 lazy 同款——见下）；② ~~CREATE INDEX 语法通道~~（已接，见下）；③ delta 尾块（写缓冲热行）
    不参与 GIN（无 posting，FilterExec 兜底）——**仅余此一项，量级小挂账**。
  - **eager 路径剪枝（已完成，2026-10-21）**：`PaxBackend::scan_columns_pruned_with_gin`
    （downcast 直调，与 lazy_chunk_stream 同款模式）→ shell 表锁内对探测列预建 posting →
    `PaxTable::scan_columns_impl` 块循环候选集行掩码（干净块共享直出在候选在场时禁用）。
    测试 `gin_probe_eager_scan_prunes`（100→50 不漏行 + 行键/值对拍）。
  - **v5 块尾 GIN 节序列化（已完成，2026-10-21）**：posting 随块落盘——
    `[GIN1][section_len]([col_idx][len][payload])*` 追加在列帧后、block_len 定界内
    （CRC 覆盖，consumed 不变）；写侧仅 posting 非空才追加（未标记表字节面零变化）；
    读侧两条块路径（inner/frame_cached）`parse_gin_tail` 统一解析（无节放行 / magic
    不符=帧漂移严格报错 / 缓存命中列只填缺位）；缺节自动兜底重建——**序列化是
    开库时延优化不是正确性依赖**。测试 6（payload roundtrip + 块级 write→read
    往返 + 漂移拒绝）。设计定案全文：`docs/design/json-key-gin-20261021.md`。
  - **CREATE INDEX 语法通道（已完成，2026-10-21）**：`CREATE INDEX ... USING gin (col)` 端到端
    接通——router `handle_create_index` 放行 `IndexType::GIN`（sqlparser 0.62 专用变体）；
    引擎 `create_index_inner` 校验键列类型（Json/Array/**String**——SQL 面 JSON/JSONB 列设计上
    映射为 String 载 JSON 文本，GinPosting 的 Str 通道按文本抽键，方向安全）并在同一 schema_lock
    临界区翻转 `FieldDef.json_gin`（与索引登记同一次 entity_graph 持久化，原子生效）；
    `DROP INDEX` 对称回收标记（无其它 gin 索引覆盖同列才回收）。
    测试：`index_tests` 31/31（含 accept_using_gin_on_json_column 建/删往返锚）。
  - **路由面对齐 C-1（已完成，2026-10-21，复用单一映射）**：router 放行
    GiST/SP-GiST→"fulltext" 登记、BRIN→None（ZoneMap 自动）、未知方法诚实拒绝——
    **直接复用 `sql_compat::ddl::map_pg_index_method`**（pub 化 + root re-export，
    DSQP native 与 router 两通道共用单点防口径漂移）；gin 臂同步改为透传（引擎按
    using=gin 翻转 json_gin，两通道同语义，不再映射 fulltext）。
    复验：pks-sql-compat lib 506 过（4 失败均既有挂账）。
  - **深化三项 + 一个真缺口（已完成，2026-10-21 三轮）**：
    - **delta 尾块行级剪枝**：尾块是 `Compact` 逐值载体无 posting → 新增
      `gin_keys_for_compact` / `gin_row_may_match`（与建侧同键空间，无法判定恒保留），
      `tail_keep_rows` 把行窗+GIN 合成一次重组。测试 `gin_probe_prunes_delta_tail_rows`
      （110 → 55，红绿举证过）。
    - **GIN 节 zstd**：新增 `GINZ` 变体（`[raw_len][comp_len][zstd流]`，512B 阈值负收益回退），
      复用 VAR 段 `with_v5_zstd` 口径；`GIN1` 保持向后兼容。测试 +2。
    - **EXPLAIN 候选率**：`pax_backend::utils::gin_prune`（行级 candidate/pruned 计数，
      放弃剪枝的块与 key_range 剪枝均不混入）+ DF 原生 `PruningMetrics("gin_candidate_pruning")`
      （provider 取扫描前基线；eager 立即回填、lazy 流尽 Once 门回填；无谓词不挂指标）。
      测试 `gin_prune_metrics_tests` 2（pruned=2048/matched=2048；?|`pruned=0`；无谓词指标不存在）。
    - **⚠️ 顺带修的真缺口（写候选率测试时探针计划树发现）**：`json_contains` /
      `jsonb_exists*` 是 ScalarFunction 形态，`try_push_filter` 解析不出三元组 →
      `supports_filters_pushdown` 返 `Unsupported` → optimizer 把谓词挡在
      `TableScan.filters` 外（**与 Like 同款坑**）→ **GIN 探测从未到达存储层，
      整条 C-2 剪枝链路在真实 SQL 面上是死的**（此前所有 GIN 测试都在存储层/
      provider 识别层自造夹具，绕过了 pushdown 声明面）。修：`is_json_gin_udf` 声明
      `Inexact`（UDF 名表与 `InvertedIndexKind::from_udf_name` 同源，不另立名单）。
      **教训**：剪枝类能力的端到端测试必须从 SQL 谓词进（pushdown 声明 → 计划树 → 指标），
      只在执行层测会漏掉「谓词压根没下推」这类断链。
    - **⚠️ 声明面活源性探针（2026-10-21，接上条教训）**：新增
      `pks-provider/prune_aliveness_probes.rs` 把口径固定成测试面——**谓词必须从 SQL 进**
      （pushdown 声明 → optimizer 下推 → `scan(filters)` → 存储层埋点），判据用**存储层真实
      计数器**而非计划树形态（计数为 0 = 该剪枝在 SQL 面上从未生效，无论计划树多像对的）。
      3 例：ZoneMap 范围谓词必须 `checked>0 && skipped>0`（实测活着）；GIN 包含谓词必须
      `cand=4096/pruned=2048`（修复前恒 `(0,0)`）；负向锚「无谓词时两类计数器全 0」
      （快照是全局的，防别查询污染后正向断言全部不可信）。
    - **⚠️ 探针上线当场抓出的两个新问题**：
      1. *夹具真值不自洽*：`{"a": i}` + `json_contains(data, '{"a":1}')` 键空间对半分成立
         （GIN 计数漂亮地给 2048/2048），但真值只在 `i==1` 命中、而 `i==1` 是奇数行
         `{"b":1}` → 真实结果 **0 行**。**必要条件剪枝类测试必须同时断言结果行数**
         （GIN 只管「键在不在」，值对不对是 FilterExec 的事，两者口径不重合）。两处夹具
         统一改 `{"a":1}` / `{"b":1}`。
      2. *`?|` 求值侧与剪枝侧口径分裂（真正确性 bug，非测试问题）*：剪枝侧
         `gin_probes_from_selections::parse_json_string_array` 认 JSON 字符串数组
         `["a","b"]`；求值侧 `jsonb_functions::args_key_list` 只认 PG text-array `{a,b}`，
         其余落「单键」分支 → 整串当键 → 谓词恒 `f`。两头对同一谓词给出相反读法 →
         全键空间查询**返 0 行（错值，不是漏剪）**。修：`args_key_list` 补 JSON 数组文本分支，
         与剪枝侧两函数逐字对齐；非字符串元素判不可解析 → 走各 impl 的 `None` 兜底。
         锚：`exists_family_anchored` +6（含空 `[]` 与单键不回归）。
      **教训二**：谓词的「探测值/键列表怎么解析」在剪枝侧与求值侧各有一份实现时**必然漂移**，
      且漂移方向不对称——剪枝侧解析失败 = 不剪不漏（安全但能力静默为零）；求值侧解析失败 =
      恒 false（**错值，直接错杀查询**）。凡有「剪枝候选」与「终判求值」两个面的谓词，
      解析须共用实现或互为对照测试。
    - 回归：`pks-storage --lib` 1372/0（基线 1328，+44）；`pks-datafusion --lib
      --features sql-compat` **980 passed / 5 failed**（探针 3 + 指标 2 全绿），
      失败集经 stash 同树复跑确认为**既有基线**。
    - 剩余挂账：①eager 共享直出在 keep 在场时整体禁用；②热区 buffer 行（eager shell
      第 3 步）无 posting 不参与 GIN（行量级小）。
    - 设计全文：`docs/design/json-key-gin-20261021.md` §8。

### D. PL/pgSQL 解释器（已完成，2026-10-21）
- 现状（旧）：`procedural.rs` 自研执行器支持 SQL 体函数/过程/触发器/游标，但**无 plpgsql 解释器**
  （探针：建了调不了）。
- 落地（2026-10-21）：新增手写的递归下降 plpgsql 解释器（`parse_plpgsql` 及 `parse_if` /
  `parse_while` / `parse_raise` / `parse_select_into` 等），复用引擎 `eval_scalar` / `eval_cond` /
  `route`，支持 `DECLARE` / `赋值` / `IF` / `WHILE` / `RETURN` / `RAISE` / `SELECT INTO` /
  语句块；UDF 目录 `UDF_CATALOG` 按 `PksDb` 实例（`DbKey`）隔离。router `route` 经
  `try_dispatch_plpgsql_call` 拦截 `SELECT func(args)`（单投影、无 FROM）落到解释执行。
  探针 `pg_docs_audit_negative_semantics_probe` 中 `CREATE FUNCTION neg_pl() ... LANGUAGE plpgsql`
  后 `SELECT neg_pl()` 现返回 `1`（不再 "Invalid function"）。异常/事务块语义、动态 SQL 等
  高级语义按审计原触发条件另有立项空间，但基础解释执行已补齐"建了能调"缺口。

### 收尾复验（2026-10-21，批次 A/B/C 全绿）

- A `rewrite_lateral`：**7/7 单测通过**（含此前红点 `no_lateral_noop`——列名 `lateral` 不再被误剥，
  修复根因 `next_is_table_factor` 仅当后续为 `(` 或带括号的标识符才判定为表因子）。
- B `rewrite_pg_fulltext`：**11/11 单测通过**（含此前红点 `match_operator_qualified_column`——
  多 `@@` 并列场景的 `OR` 连接词保留，修复根因 `is_left_connective` 分支跳到连接词之后而非含连接词）。
- C-1 `map_pg_index_method`：**4/4 单测通过**（btree/hash 透传、gin/gist/spgist 映射 fulltext、
  brin→ZoneMap 自动、未知方法诚实拒绝）。
- 复验命令：`CARGO_TARGET_DIR=/f/datachain/pks-iso-target cargo test -p pks-sql-compat --features sql-compat --lib`
  → 全 crate **501 passed**，仅余 4 个预存在失败，均属本批次外：
  `rewrite_temporal_special::date_ambiguous_forms_left_alone`（同事引入的日期歧义改写）、
  `tests::ddl::test_create_table_unmapped_type_rejected`、
  `translator::tests::test_type_map_enum_and_unsigned_mysql` 与 `test_type_map_mysql_bit_set_family`
  （同事 `Enum` 加 `is_set` 字段后期望未同步）。`math_functions::lock_functions::lock_tests::array_path_per_row`
  此前偶发失败，本次复验通过（非本批次改动面）。
- 结论：按 §七 顺序 A→B→C→D 的四项生态缺口**已全部落地（代码+测试齐绿）**：A `rewrite_lateral`
  / B `rewrite_pg_fulltext` / C-1 `map_pg_index_method` / **C-2 JSONB·数组 包含谓词倒排/ZoneMap
  索引选择接线** / **D PL/pgSQL 解释执行**。对外口径：审计 §七 的 60 项 ✗ 仅代表 PG *表面* 缺席，
  不等于能力缺席；A/B/C/D 已用改写器/兼容层/能力接线/解释器补齐表面，内核能力本身已在仓内。
  - C-2 诚实边界（2026-10-21 更新）：规划器"索引选择"接线 + **存储层 JSON 键 GIN 倒排**
    均已完成并测试（见上文"C-2 最后一公里"）；`@>`/`?`/`?|`/`?&` 现据键 posting 真命中，
    eager 路径/delta 尾块由 FilterExec 兜底（语义无损仅少优化）。剩余可选深化：GIN posting
    序列化进 .pax（当前随列数据重建，已足够）、eager 路径接入、`json_gin` 的 CREATE INDEX
    语法通道。

