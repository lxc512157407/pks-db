# plan62：SQL 快速兼容优化与缺口收编——实施方案

> 日期：2026-10-10（依据 2026-10-09/10 调研轮 + 逐锚点代码核验）
> 状态：**实施中**（2026-10-11 六批 + 回退验证：M1 全清 + M2 全清（含 X'FF'/runner 预拆/MySQL CAST 面三追加根修）+ M3 F-04①/F-05 落地 + F-02 余量三轮归因收口 + decorrelate 协作缺口根修（select1 95.8% 回收闭环）+ COLLATE 面剥除；详见 §六 收编进展）
> 关联：plan60（SQL 标准缺口收编，主战场）/ plan61（通用残缺补充，长尾归类）/ architecture.md SQL 兼容章节 / AUDIT-SOP
> 基线来源：plan60/plan61 状态行 + 本会话逐文件实证（`df_decorrelate.rs` / `information_schema_ext.rs` / `jsonb_functions.rs` / pgwire handlers / Cargo.toml 版本锚）+ 2026 顶会官网抓取实录（SIGMOD/VLDB 官方 accepted papers 与 program 页，PG 官方协议文档）

---

## 〇、立项依据：上轮建议 vs 现状对账（先修正，防拿过时缺口立项）

本方案源自"roadmap + 2026 顶论 + 架构"调研轮提出的 8 项建议。立项前逐条对账代码现状，**2 项已被先行实现、1 项需修正口径**，修正账如下（凭记忆立项必错，先对账再写方案）：

| 调研轮建议 | 现状核验（file:line 实证） | 处置 |
|---|---|---|
| ① 相关标量子查询 decorrelation（预估 ~4900 条 SLT） | **已落地**：`pks-datafusion/src/router/df_decorrelate.rs`（2026-10-05，AST 级 CTE+LEFT JOIN 改写），select1/2/3 从 659/654/2124 → 918/943/3070（**+1618 条**），全量预期 99.9%（plan60 §9.3.4） | **从方案除名**；剩余长尾（118 条 WHERE 含子查询、31 条多位置 ORDER BY type_coercion）并入 F-02 长尾池 |
| ② information_schema 系统表（ORM/BI 准入） | **已落地**：`pks-datafusion/src/context/information_schema_ext.rs`（plan60 G-06，11 张表 = 原生 7 张 1:1 + 4 张约束视图，含 column_statistics ⑤ 2026-10-08 收编；`columns.data_type` 已规范 SQL 记法） | **从方案除名**；pgwire 侧另有 pg_catalog 快照双保险 |
| ③ JSONB/jsonpath 函数族 | **部分**：`jsonb_functions.rs` 仅 5 UDF（json_get/json_get_text/json_path_get/json_path_get_text/json_contains）；pg-regress v5 mismatch Top 族 **jsonb(86)/partition_join(71)/aggregates(69)/arrays(67)** 仍以 PG 专有类型面为主体 | **保留立项 → F-01** |
| ④ pgwire 连接级会话模型 | **部分**：G-17 ①事务已收口（per-connection PksSqlRouter 委托，txn_semantics_tests 9 测试）；剩余读己写（DsqpResponse 无 schema 硬伤）/ ②SCRAM·TLS / ③per-user 挂账 | 读己写保留 → F-06；②③ 维持评估挂账（触发条件见 plan60 §10.4） |
| ⑤ 方言翻译正规化（文本手术 → DF 扩展点） | **仍缺**：全仓 ExprPlanner/TypePlanner/RelationPlanner **零使用**（grep 实证）；pgvector 操作符靠 `rewrite_pgvector_ops` 文本手术挂 parse 前置（session.rs / df_vectorop.rs / vector_sql_functions.rs 三处） | **保留立项 → F-04** |
| ⑥ MySQL 专有函数收编 | **已归类未收编**：plan61 P1.2 长尾三分 A 可收编 **3262 条**（Invalid function 1580 / sqltorel-ast 507 / 位运算 246 / string_agg 229 / 日期函数 89），登记册 `docs/design/sql-compat-longtail-registry-20261008.md` | **保留立项 → F-02** |
| ⑦ 免 SortExec / row-group pruning | **部分**：免 SortExec 已收口（plan61 P0.3，`PksScanExec::with_pk_ordering`）；DF 55 运行时 row-group pruning 未实测利用 | 并入 F-02 附带项 |
| ⑧ EPSC 式等价语句对测试 | **仍缺**：现有改写（decorrelation / 无名子查询撞名 / pgvector 手术）靠手工 probe + 红绿举证，无系统性等价语料 | **保留立项 → F-05** |

---

## 一、2026 顶会依据（每项工作的外部背书，一句话带过）

- **SQL↔SQL 翻译成独立论文簇**（VLDB 2026）：DialectEvo（执行引导方言桥接）/ SQL-Exchange（跨 schema 查询结构映射）/ QueryBrew（系统无关 SQL-to-SQL 优化，TUM）/ Dial（方言知识库 NL2SQL）+ SIGMOD 2026 Dialect-Agnostic SQL Parsing——佐证 F-04"边缘翻译、内核统一"方向。
- **DataFusion 官方扩展点方法论**（datafusion.apache.org 2026-01-12 博客）：按查询失败位置选扩展点——DFParser 包装 / ExprPlanner（PG `->`·`->>`）/ TypePlanner（MySQL `DATETIME`）/ RelationPlanner（52 版起，TABLESAMPLE/PIVOT/UNPIVOT）/ ExtensionPlanner（物理算子）；原则"优先改写为标准算子"。F-04 直接照此路线。
- **等价性验证**（CIDR 2026 Verified LLM-Based Query Rewriting + SIGMOD 2026 EPSC 等价 prepared statement 构造）：改写后用等价执行对拍验证语义不变——F-05 方法论。
- **兼容参照库差分**（VLDB 2026 Detecting Data-Type-Related Logic Bugs via Compatible Database Construction）：与我们 wire_compare 对拍 / SLT 语料同构，可作对拍面扩展依据。
- **DataFusion 版本红利**：锁定 datafusion 55（`pks-datafusion/Cargo.toml:27`，sqlparser 0.62 同文件）已是最新线（55.2.0，2026-10-07）；54 加 LATERAL/lambda、55 加 MERGE INTO/range partitioning/运行时 row-group pruning——**PIVOT/UNPIVOT 的 RelationPlanner 上游已就绪**（plan60 G-11 原判"等上游"可提前解）。

---

## 二、工作项

> 编号 F-xx（Fast-compat）；每项格式：优先级 / 现状证据 / 方案 / 涉及文件 / 验收 / 难度。

### F-01 JSONB/jsonpath/数组函数族收编 —— P0

- **现状证据**：`pks-sql-compat/src/jsonb_functions.rs`（647 行，5 UDF）；pg-regress v5 mismatch Top15 = jsonb(86)/partition_join(71)/aggregates(69)/arrays(67)（plan60 §9.3.7 v5 归因），主体为 PG 专有类型面（JSONB/jsonpath/nummultirange/pg_input_*）。
- **方案**：
  1. 从 `slt-ledger-pgregress-v5` 台账按指纹提取 jsonb/arrays 族失败清单（具体函数/操作符逐条列名），按族裁定"实现 or 诚实拒绝"——不盲收，PG 专有怪癖（jsonpath 谓词/`jsonb_set` 路径语法）无语料压力的维持诚实拒绝；
  2. 操作符 `->`/`->>`/`#>`/`#>>`/`@>` 等走 **ExprPlanner**（F-04 第一步）而非再写文本手术；数组 `unnest`/`array_agg`/下标扩展按清单补 UDF；
  3. 期望值生成**必须来自 PG 真库或手工锚定**，严禁用被测代码生成期望（铁律 10 同构陷阱）。
- **涉及文件**：`pks-sql-compat/src/jsonb_functions.rs`、`array_enum_uuid_functions.rs`、`translator/`（操作符接线）、pg-regress 语料台账。
- **验收**：jsonb 族 mismatch 86 → <20；新增 UDF 各带值级断言测试；全量回归 `pks-sql-compat --lib` 不回退。
- **难度**：中（族内多数是纯函数映射，难点在 jsonpath 子集裁定）。

### F-02 A 类长尾函数批量收编 —— P0

- **现状证据**：plan61 P1.2 已完成全量归类（5648 → A 可收编 3262 / B 合理拒绝 1211 / C 语料摩擦 553），登记册 `docs/design/sql-compat-longtail-registry-20261008.md`；收编样板 = math_functions 16 处批量模式（已被 plan61 认可）。mysql-mtr 基线 75.9%（语句级，plan60 §9.3.6 v5）。
- **方案**（按族批量，不逐条点修）：
  1. **位运算 246 条**：`&|^~<</>>` → DF 原生 bitwise 函数映射（最高性价比，纯映射）；
  2. **string_agg 229 条 + 日期函数 89 条**：照 math_functions 批量模式补 UDF；
  3. **Invalid function 1580 条**：按指纹聚类出 Top 函数名清单（登记册已有归类底），每族先裁定再收编；MySQL 专有（get_lock/release_lock 之流）按 B 类合理拒绝维持，不收；
  4. **sqltorel-ast 507 条**：AST 翻译缺口，逐族评估并入 F-04 或独立小改写；
  5. **附带项**：DF 55 row-group pruning 实测（大表过滤扫对比，收益进 wire_compare 挂账栏）；decorrelation 剩余长尾（WHERE 含子查询 118 条）评估补改写形态。
- **涉及文件**：`pks-sql-compat/src/math_functions/`、`date_functions/`、`functions.rs`、登记册、`slt_err_tail_classify.py`。
- **验收**：mysql-mtr 语句级 75.9% → **≥80%**（A 类清一半即 +2% 起）；每族红绿举证（停用实现 → 对应语料红）；长尾登记册逐条翻状态。
- **难度**：低-中（批量模式已验证，量大但机械）。

### F-03 语义小件速修包 —— P0（一周内快赢）

- **现状证据**（plan60 §10.4 挂账①② + pgwire 三处拒绝）：
  - UPDATE 0 行命中报错 vs SQL no-op 语义（`update_main.rs:213` OrphanResurrection 契约 vs PG/SQLite no-op 成功）；
  - UPDATE 未知列静默成功（`update_write.rs:92` merge_patch_row 无 schema 校验）；
  - EXPLAIN/SHOW 被 pgwire classify 拒绝（`handlers_impl.rs:162` / `core_exec.rs:114` / `prepared.rs:32`）；route.rs 无 Explain 分支（grep 实证）。
- **方案**：
  1. UPDATE 0 行：**SQL 翻译层吞错转 success+rows_affected=0**（只动 SQL 面，引擎 OrphanResurrection 契约不动——裁定选项一）；
  2. UPDATE 未知列：router + plugin 双路径加 EntityDef 列存在性校验（对齐 SQLite 拒绝语义）；
  3. EXPLAIN/SHOW 放行：SHOW 走已有 pg_catalog 网关；EXPLAIN 评估 DF 兜底穿透（`Statement::Explain` 是否可达 DF SessionState 需实测；不可达则最小实现=返回逻辑计划文本）。**MVP 只放行自动提交路径**，事务内 EXPLAIN 边界维持拒绝。
- **涉及文件**：`pks-datafusion/src/router/route.rs`、`pks-sql-compat/src/lib_impl/`（update/translate）、`pks-pgwire/src/handlers/`（classify 放行面）。
- **验收**：psql `\d` 系列探查可用；JDBC 连接探测不报错；UPDATE 0 行 no-op 测试 + 未知列拒绝测试（双路径各 1）。
- **难度**：低（三件均量小，独立可并行）。

### F-04 方言重写正规化：文本手术 → DataFusion 扩展点 —— P1（架构性）

- **现状证据**：ExprPlanner/TypePlanner/RelationPlanner 全仓零使用；`rewrite_pgvector_ops` 文本手术挂 parse_sql 前置（含"slice 算术下溢 panic 修复"维护史，plan60 §9.3.7 二波）；`ARRAY[...]`→`make_array` 同为文本改写。
- **方案**（按官方博客分三步，每步独立可验收）：
  1. **ExprPlanner**：pgvector 四操作符 `<#>/<+>/<~>/<%>` + PG `->`/`->>`/`#>`/`#>>`（消 F-01 操作符的文本手术需求）——sqlparser 0.62 无 Token 映射的部分保留 parse 前置薄改写，表达式级求值全部走 ExprPlanner；
  2. **TypePlanner**：MySQL 专有类型映射（DATETIME/TINYINT 族）；
  3. **RelationPlanner**：PIVOT/UNPIVOT（G-11 原判"等上游"，DF 55 RelationPlanner 已就绪，评估接通）。
  - 迁移纪律：文本手术保留为 fallback 一个版本周期再删；每步迁移后 pgvector 二波回归（`359/361` 水位）零回退。
- **涉及文件**：`pks-datafusion/src/context/session.rs`、`router/df_vectorop.rs`、`pks-sql-compat/src/vector_sql_functions.rs`、`translator/`；新增 ExprPlanner/TypePlanner 注册点。
- **验收**：pgvector 二波语料零回退；PIVOT 探针语料通过；文本手术代码量减半（grep 规模对拍）。
- **难度**：中-高（DF 扩展点 API 学习曲线 + 55→56 API 变动风险，锁 55 不追新）。

### F-05 等价性测试基建（EPSC 式语句对 + 改写对拍）—— P1（方法论落地）

- **现状证据**：现有改写类功能（decorrelation / 无名子查询撞名 / pgvector 手术）靠手工 probe + 红绿举证，无系统性等价语料；wire_compare 三线对拍（pgbench 958.6 vs 930.2 TPS 反超基线）已验证差分方法论有效。
- **方案**：
  1. **EPSC 式等价语句对**：同一逻辑查询的等价形态对（字面量 vs 参数化 vs prepared vs 改写后）编成 SLT 风格语料进 `tests/slt_corpus_runner.rs`，覆盖 pgwire extended（Bind→AST 回填）/ mywire / router 三路径——直接加固 pgbench extended +83% 那条路径；
  2. **改写对拍器**：decorrelation 等 AST 改写前后对同一随机数据集执行 diff（CIDR 2026 verified rewriting 思路），挂 CI 可选档；
  3. 期望值来源纪律：PG 真库 / 手工锚定，禁止被测代码生成期望。
- **涉及文件**：`tests/slt_corpus_runner.rs`、新增 `tests/sql_equiv_corpus/`（或语料目录按 runner 既有布局）、CI workflow（可选档）。
- **验收**：等价对语料 ≥100 对进 runner 全绿；对拍器对历史 bug 重放（ORDER BY 位置引用类）能抓出。
- **难度**：中（语料生成是主要工作量，runner 机制现成）。

### F-06 pgwire 读己写（事务内 SELECT 可见性）—— P2（会话深水区）

- **现状证据**：`pks-pgwire/src/lib.rs:25` 注记"事务内 SELECT 走 DataFusion 读存储快照，读不到本事务未提交写（读己写挂账）"；硬伤 = DsqpResponse 无 schema 信息。
- **方案**（两路评估，MVP 倾向路 A）：
  - **路 A**：事务内 SELECT 改走 DSQP 直译带 `via.transaction_id`（executor 读路径已见 txn_workspace pending），功能等价、性能换语义；
  - **路 B**：DsqpResponse 补 schema 元数据后走列序管线（协议内部结构变更，面大）。
- **涉及文件**：`pks-pgwire/src/handlers/`、`pks-executor/src`（txn_workspace 读合并点）。
- **验收**：JDBC 事务内 INSERT 后 SELECT 可见、ROLLBACK 后消失；txn_semantics_tests 扩展 2 项。
- **难度**：高（列序/类型管线或读路径改道）。**触发条件**：传统应用直连事务场景验收受阻时启动。

### F-07 多结果集（RouteResult 协议 v2）—— P2（挂账引用）

- **现状证据**：plan60 G-09 挂账——RouteResult 单结果集形态涉及 HTTP API/pgwire/缓存协议层扩展，待协议 v2。
- **方案**：不重复立项；本计划仅登记触发条件（存储过程多结果集商业需求出现 / 协议 v2 设计稿启动时并入）。设计稿需覆盖：RouteResult 多集形态、pgwire 多 portal、缓存键语义。
- **难度**：高（协议面）。

### F-08 会话级临时表 + DEFERRED 提交时点校验 —— P2（挂账引用，同会话地基）

- **现状证据**：G-15 完整版 TEMP（隔离命名空间+断连清理）与 G-13 DEFERRED（事务提交时点约束校验，需事务缓冲重放）均挂账"依赖连接级会话模型"。
- **方案**：与 F-06 共享会话地基设计，三项排期联动（先 F-06 打通读己写，会话状态模型定型后 TEMP/DEFERRED 接续）。COLLATE（G-16）维持评估挂账不动（触发条件未满足）。
- **难度**：高（会话地基一次付清）。

---

## 三、里程碑与执行顺序

| 里程碑 | 内容 | 预估工期 | 交付标志 |
|---|---|---|---|
| **M1 速赢** | F-03 三小件 | ~1 周 | psql/JDBC 探查可用；UPDATE 语义对齐 |
| **M2 语料收编** | F-01 + F-02 | ~2-3 人周 | mysql-mtr ≥80%；jsonb mismatch <20 |
| **M3 架构正规化** | F-04 + F-05 | ~3-4 人周 | 扩展点三步迁移；等价语料 100+ 对 |
| **M4 深水区**（独立排期） | F-06 → F-08 联动；F-07 待协议 v2 | 按触发条件 | 事务内读己写验收 |

关键路径：M1 可立即开工零依赖；M2 内 F-01 操作符部分依赖 F-04 第一步（先用现有 UDF 出量，操作符等 ExprPlanner 就位）；M3 两件可并行；M4 不占本期资源。

**量化预期**（出处口径：语句级跑批，非查询级）：
- mysql-mtr：75.9% → **80%+**（A 类 3262 清一半即 +2%，位运算/string_agg/日期三族先行）
- pg-regress query 面：mismatch 1310 中 jsonb+arrays 族 153 条 → **<40**
- wire_compare：pgwire extended 路径由 F-05 等价语料守护 +83% 成果不回退

## 四、跨项风险

1. **DF 扩展点 API 演进**（RelationPlanner 52 才引入，55/56 边界变动）——锁 55 不追新，迁移后 API 升级单独评估；
2. **期望值同构陷阱**（铁律 10）——F-01/F-05 的期望值一律 PG 真库或手工锚定，代码评审必查项；
3. **双入口一致性**——每项须同时在 router（`route.rs`）与 plugin（`lib_impl/`）收口（plan60 双路径教训）；
4. **修订者新 bug**（记忆沉淀）——每批修完跑机械终检：语料红绿举证 + 全量回归 + 长尾登记册翻状态，禁止只跑增量。

## 五、明确不做（勿再入清单）

- **完整 SQL:2016 / PG 平替**（plan61 §五裁定；75.9% 即诚实基线，mysql-mtr 大量 err 属合理拒绝）；
- **COLLATE 执行语义**（G-16 触发条件未满足：语料无 mismatch 簇 + DF 上游 collation 不完整）；
- **FK MATCH PARTIAL**（业界无实现，PG 同拒）；
- **SCRAM/TLS + per-user**（G-17②③，产品配置面触发时立独立子计划）；
- **CREATE TYPE/DOMAIN 深语义**（G-12 挂账子计划，无语料压力）；
- **DECORRELATION 重立项**（已落地 +1618 条，除名项勿凭旧账复活）。

---

## 六、收编进展（实施日志）

### 2026-10-10 首批：M1 全清 + M2 半清

**F-03 语义小件速修包（M1，三件全清）**：

1. **UPDATE 0 行命中 no-op**（F-03①）：引擎 `update_main.rs` OrphanResurrection
   契约不动（`status=error+NotFound` 保留）；翻转在 SQL 消费面单点判定
   `is_no_match_update_response`（`pks-sql-compat/src/lib_impl/update_semantics.rs`，
   三重锚定 operation/status/error_code），四消费面接入：router（`route.rs`
   DSQP 臂翻转 success+total=0）/ plugin（`plugin.rs` SqlResponse success）/
   pgwire（`core_exec.rs` `Tag::with_rows(0)`）/ mywire（`exec.rs` affected=0）。
   测试：`update_zero_matched_rows_is_noop_success` 等 4 项（sql_compat_integration_tests）。
2. **UPDATE 未知列拒绝**（F-03②）：translator 单点校验
   `validate_update_columns`（entry.rs UPDATE 分支，schema 列集大小写不敏感
   比对，`_pks_` 系统列豁免）+ dml_enh 表达式路径同语义。router 路径拒绝者
   是 DF 兜底（转译 Err→落 DF→Schema error），plugin 路径拒绝者是 translator
   精准消息（"unknown column"）——两形态均拒绝，行为契约一致。
   测试：`update_unknown_set_column_rejected` + translator 单测。
3. **EXPLAIN/SHOW 放行**（F-03③）：classify 新增 `SqlCategory::Explain`
   （simple `handlers_impl.rs` + 骨架 `prepared.rs` 双路），MVP 只放自动提交
   （事务内 EXPLAIN 维持 0A000 拒绝——可见性边界未定义），执行走 DF 原生
   EXPLAIN 计划直出。SHOW 走目录网关新增 `show_gateway.rs`
   （TABLES→pg_class 快照 / VIEWS→诚实空集 / SCHEMAS→pg_namespace /
   `<variable>`→单行宽放），Parse 阶段同步放行。classify 两个旧测试随契约
   更新（`EXPLAIN SELECT 1` Unsupported→Explain；SHOW 在 classify 层仍
   Unsupported——网关在 classify 之前拦截）。

**F-02 A 类长尾批量收编（M2，①②完成）**：

1. **位运算族（F-02①，登记册 246 条域）**：
   - `<<`/`>>` 移位：`PksDialect::supports_bitwise_shift_operators` 开启
     （sqlparser 映射 PGBitwiseShift*，DF 55 binary_op 有臂）——此前 PG 基座
     方言默认关，`1 << 2` 解析即炸；
   - `~` 位非：DF 55 无 BitwiseNot 一元（15 条 "Unsupported SQL unary
     operator"）→ 文本桥新规则 ③''/③'''（`bit_arith_rewrite.rs`）改写
     `~atom` → `bit_not(n)`（整数域）/ `bytes_bitnot(hex(col))`（Bytes 列域），
     两 UDF 落 `mysql_type_bridge/bytes_bitop.rs`；
   - **49R bytes_bitop 死代码修复（三处叠加）**：①`Signature::uniform(3,
     [Utf8,Utf8,Int64])` 是"三参同型"语义，混合型永不匹配 → 规划期常量折叠
     折成 NULL（EXPLAIN `Utf8(NULL)` 实锤；49R 首版只断言改写文本未跑执行）
     → 改 Exact 签名；②invoke 标量-only，`hex(col)` 列形态直出 NULL → 补
     Array 逐行；③hex 文本出参被外层 HEX() 再编码（`hex(a&b)`="30303036"
     双重编码实锤）→ 出参改 Binary 字节串（MySQL VARBINARY 语义）。值级
     断言补齐：`bitwise_shift_and_not_end_to_end`（1<<3=8、5^3=6、~5=-6、
     bit_count(7)=3 手工锚定）+ `bytes_bitnot_end_to_end`（~0x0F=0xF0）。
   - 挂账：X'FF' 十六进制字面量落库 Utf8 文本形态（`hex(b)="4646"` 双重
     编码实锤；X'0F' 落 Binary 两形态并存）——insert 侧缺口，下批收。
2. **string_agg SEPARATOR + 日期族（F-02②，登记册 229+89 条域）**：
   - GROUP_CONCAT SEPARATOR 42 条：DF 55 sql 层对 Separator 子句硬
     not_impl → `df_compat.rs` AST 改写（SEPARATOR 摘出折 string_agg 第二参
     字面量；ORDER BY 子句面维持诚实报错不丢排序语义）；needs 前置检查同步；
   - **LargeUtf8 显示兜底修复**（顺手）：`arrow_conv/to_json.rs` 无
     LargeStringArray 分支，string_agg 输出整列渲染类型名 "LargeUtf8"
     字符串——补分支直出文本；
   - 日期族 9 函数（~76 条指纹面）：dayname/dayname 周名、dayofweek（ODBC
     Sun=1）、dayofyear、weekday（Mon=0）、monthname、quarter、last_day、
     time_to_sec、period_add——走 `MysqlDateFamilyUdf` 骨架批量注册
     （family_entries/family_name/mysql_family 三处臂 + external.rs 注册），
     值级断言 4 组全手工锚定（2026-10-10=Saturday、1970-01-01=Thursday、
     PERIOD_ADD(202610,3)=202701）。

**验收对账**：pks-datafusion lib 全量 825 绿（2 失败为基线对拍确认的
pre-existing：`date_wide_window_no_false_pruning` / `probe_ctas_null_list`，
与本批改动无关）；pks-pgwire 75 绿；pks-sql-compat 352 绿；pks-mywire 26 绿。

### 2026-10-10 第二批：M2 全清 + M3 首两项（F-02③ / F-01 / F-05 / F-04①）

**挂账① X'FF' 落库形态（F-02 挂账，insert 侧）**：根因 `decode_hex_literal`
的 `String::from_utf8` 猜测——X'0F' 解码出 U+000F（合法 UTF-8）保真、X'FF'
非法回退文本 "FF"，同列形态分裂（曾实测 hex(b)="4644" 双重编码——
X'FF' 文本化后 hex 再编码的旧行为）。修：**Latin-1 映射往返**（字节 →
同码位字符，JSON/UTF-8 全域保真）——写侧 `bytes → b as char`、读侧
`rows_batch.rs` Bytes 列含 latin1 高半区字符时逐字符转回字节。验收
`hex_literal_bytes_roundtrip`（hex(X'FF')='FF'、~X'FF'=0x00 手工锚定）。

**F-02③ Invalid function A 类批量（~280 条指纹面）**：
- 聚合别名：`std`→stddev_udaf / `variance`→var_samp_udaf（with_aliases 零包装）；
- 标量族 11 函数（`plan62_fn_batch.rs`）：strcmp/space/quote/to_base64/
  from_base64/sha2/is_uuid/week/timestampdiff/time_format/convert_tz——
  值语义 MySQL 手册/官方示例/NIST 向量锚定（WEEK('2008-02-20',3)=8 ISO
  公历、TIMESTAMPDIFF(QUARTER,'2002-05-01','2001-01-01')=-5 向零截断、
  SHA2(x'FF',224) NIST 向量 func_digest.slt:2）；
- 日期残余：curtime/utc_date（fn_tail 批量组）。
- 修复教训：14 位数字日期位权差一位（10^10 非 10^11）、timestampdiff
  div_euclid 向负无穷 vs MySQL 向零截断、is_uuid hex 校验误含连字符、
  quote 断言字面量转义——四坑均靠值级锚定测试抓出。

**F-01 JSONB 类型面收编（373 条 Unsupported SQL type 指纹面）**：
- `df_jsonop.rs` 扩展 **JSON 家族 cast 剥除**（`::jsonb`/`::json`/
  `::jsonpath`/`::tsvector` → 剥内层表达式；JSON 文本即存储终态恒等语义）；
- `jsonb_set`/`jsonb_insert` UDF（20+21 条指纹，PG 口径 create_missing/
  键存在不覆盖）值级锚定；jsonpath 族按计划维持诚实拒绝。

**F-05 等价语料基建（M3 首项落地）**：
- `tests/sql_equiv_corpus.rs`：17 族等价语句对 ≥100 对（交换律/谓词等价类/
  一元+剥除/撞名投影/JSON 操作符/GROUP_CONCAT SEPARATOR/子查询/ORDER BY
  位置/聚合面/BETWEEN 边界/LIKE 冗余），4 测试全绿；
- **对拍器抓出真 bug 并修复**：SQL 三值 NULL 逻辑缺口——`<>`/`NOT IN`/
  `NOT LIKE`/`NOT (expr)` 对 NULL 行错放（引擎 `$ne`/`$not` Mongo 语义含
  NULL，SQL 应排除）。修 SQL 翻译层（`translator_filters/entry.rs`）：
  负谓词 merge_filter 加 `$is_null:false` 护栏 + `NOT` 叶子取反下推互补
  比较（`>`→`<=`，德摩根到叶子）；AND/OR 组合 fail-closed 回退 DF；
- **挂账（上游）**：DF 55 `negate_clause`（expr_simplifier.rs:1429）德摩根
  变形对三值 NULL 不保真（NOT(A AND B)→(NOT A) OR (NOT B) 在 NULL 参与时
  语义分裂；EXPLAIN 计划泄露 + 最小集三行复现，BATCH-57 57-🟠-2）——
  NOT(AND/OR) 对拍面整体排除，等 DF 上游修正后重新纳入。

**F-04 第一步：JSON 操作符 ExprPlanner 迁移（P1 架构性启动）**：
- `router/pks_expr_planner.rs`：`PksExprPlanner::plan_binary_op` 拦截
  `->`/`->>`/`#>`/`#>>`/`@>`/`<@` 六算子 → jsonb UDF 调用（官方扩展点路线）；
- 注册：`SessionStateBuilder::with_expr_planners`（取默认列表+追加）；
- **迁移纪律**：df_jsonop AST 文本改写保留为 fallback 一个版本周期，
  planner 与 fallback 幂等共存（改写产物同形），df_jsonop 13 测试零回退。

**验收对账（第二批）**：pks-datafusion lib 831 绿（2 pre-existing 同首批）；
pks-sql-compat 366 绿；pks-pgwire 75 绿（一次 flaky 疑似共享 target 干扰，
重跑 2 次稳定）；pks-mywire 26 绿；sql_equiv_corpus 4 绿；文档门禁过。

**下批入口**（M3 余量 + M4）：
- F-04 第二三步：TypePlanner（DATETIME/TINYINT 映射）+ RelationPlanner
  （PIVOT/UNPIVOT 接通，DF 55 上游就绪）；df_jsonop fallback 观察期后删除；
- F-02 余量：sqltorel-ast 507 / 物理算子 67 / 窗口 RESPECT NULLS 52——
  按点名逐族评估；
- F-05 余量：改写对拍器（decorrelation 前后对拍挂 CI 可选档）；
- M4（F-06/07/08）按触发条件，不占本期。

### 2026-10-10 第三批：F-02 余量 sqltorel-ast 507 归因 + runner 块级预拆（57-🟡-5）

**归因终判（台账时点对拍，防旧账立项）**：507 条指纹的主体 = 501 条
"The context currently only supports a single SQL statement"。夜巡台账
生成于 **09-25**，而 router 多语句拆分逻辑 **09-30**（3e7ad0d3c）才引入
——该指纹是**已修缺陷的旧账快照**。当前代码单文件复跑（aggregates.slt）
实证：拆分正常工作，同 SQL 报的是新形态 "could not find config namespace
for key \"extra_float_digits\""（DF 不认 PG GUC）。**归因纪律：对台账
指纹立项前先查台账 generated_unix vs 相关修复 commit 日期**——本批立项
时即翻车一次（先按"拆分缺失"假设走了半程复现）。

**真活账与修复（57-🟡-5）**：runner 的 SET/RESET/PRAGMA 吞口只看**块首词**
——pgregress norm 语料的 statement ok 块常含多条语句（`\getenv` 替换产物
`SELECT ...;` 与 `SET extra_float_digits = 0;` 同块），SET 在第二位时
吞不到，透传 DF 报 config namespace 错。修：run() 块级预拆——顶层分号
切分（引号/行注释/块注释感知），逐段过同款吞口（SET 非事务 + vector GUC
收窄口径原样保留）后拼回执行。验收：aggregates + 00_test_setup 复跑
single-statement 残留 0、SET GUC 残留 0；runner 25 测试全绿。

**残余移交（语料治理面）**：`COPY aggtest FROM :'filename'`（psql 变量
插值 `:'var'`）——SET filename 已被吞吐，报错推进到 COPY 段。这属
normalizer 预处理层职责（`:'var'` 替换为实际路径），与 runner 吞口
无关，登记为 F-02 B 类语料治理，不在本批范围。

**验收对账（第三批）**：slt_corpus_runner 25 绿（含默认冒烟 sweep）；
probe 探针文件与临时台账目录已清；BATCH-57 增 57-🟡-5。

### 2026-10-11 第四批：F-02 余量收口——decorrelate × df_compat 协作缺口（57-🟠-6）

**归因终判（两族指纹对时点后仅剩活账）**：plan62 §〇 的"物理算子 67"与
"窗口 RESPECT NULLS 52"旧口径对账——全台账扫描（10-10 sqlite 权威台账
phy=81 / RESPECT 面 0）：RESPECT NULLS 52 **已消**（零命中）；phy=81 全部
ScalarSubquery、全部 select1.test。分步探针（has 四形态全 true /
rewrite 单独跑 true）钉死根因不在约束判定而在**改写器协作**：

- df_compat 的撞名改写跑在 decorrelate 之前——select1 语料无名标量子查询
  投影 ≥2 时第 2 个起加 `__pks_dupN` 别名，decorrelate 主体只认裸
  `UnnamedExpr(Subquery)`，别名项原样保留 → 子查询残留 → DF 物理不支持；
- 次生坑：别名回填进投影文本后，ORDER BY 位置引用展开（`ORDER BY 3,5,4,1,2`
  → proj_texts[idx-1]）把含 `AS __pks_dup0` 的整段搬进 ORDER BY → 产物
  parse 失败（打点实锤）。

**修复（decorrelate 协作重构）**：has 判定 + rewrite 循环兼容
`ExprWithAlias{Subquery}` 形态（别名回填改写投影）；投影产物拆
`(表达式, Option<别名>)` 两元组——SELECT 拼 `expr AS alias`，ORDER BY
位置引用**只取表达式**（别名进 ORDER BY 是语法错误）。清理首批遗留
6 处 DECORR-FALSE 临时打点。

**验收对账（第四批）**：select1 232 形态端到端 route OK（此前必报
ScalarSubquery）；pks-datafusion lib 837 绿（2 pre-existing 同前两批）；
decorr 值级锚点 + jsonop 13 + sql_compat 集成 97 全绿。BATCH-57 增
57-🟠-6（协作缺口，已修复）。

### 2026-10-11 第五批：COPY 变量块治理 + MySQL CAST 类型面收编

**COPY 变量块治理（F-02 B 类语料面，normalizer T7）**：pgregress norm
语料 32 行 `COPY t FROM :'var'` 分布 12 文件——psql 会话变量插值与 COPY
FROM 文件加载在本引擎均无对应物，引号嵌套产物对任何方言不可解析。处置：
normalizer T7 整块删除 + 注释（T4 同款原则：无等价物删比留干净——留 ok
期望必报错=假失败；转 error 期望会被 runner 吞口吞成"无报错"同假失败，
两形态都不可锚）。验收：`FROM :'` 残留零、T7 块 32、受影响 4 文件复跑绿。

**MySQL CAST 类型面收编（57-🟡-7，mtr v5 ~40 条 Unsupported SQL type）**：
三档语义——
1. `SIGNED`/`UNSIGNED` → `CAST(x AS BIGINT)` 纯映射（df_compat 改写器
   rewrite_mysql_cast_types）；
2. `BINARY` → `arrow_cast(x, 'Binary')`——含 `binary '12'` TypedString
   形态（PksDialect supports_binary_kw_as_cast=false 落 TypedString 而非
   Cast，首版漏 TypedString 臂——visitor 解构两轮修正：TypedString 是
   Box 单元变体 + value 是 ValueWithSpan→Value 双层嵌套）；
3. `DATETIME(p)`/`TIME(p)` → `cast_datetime_mysql`/`cast_time_mysql` UDF
   （plan62_fn_batch）——MySQL 数值日期**位长分档解析**（14/12/8/6 位，
   非epoch cast；12 位双年 49→2049/71→1971），精度**截断**非四舍五入、
   恒定补零（.456 AS TIME(6) → .789000）、TIME 上限 838 超限 NULL。

**验收对账（第五批）**：mtr v5 四文件复跑 Unsupported SQL type 残留零
（JSON 9 条维持文本承载面登记不扩）；pks-datafusion lib 837 绿（2
pre-existing）；plan62_cast 锚定 15 全绿。BATCH-57 增 57-🟡-7。

### 2026-10-11 第六批：COLLATE 面两形态剥除（57-🟢-8）

**归因**：pgregress 09-25 夜巡台账 26 条 "Unsupported ast node in
sqltorel: Collate"（表达式面）+ 8 条列定义形态——DF sql crate 对
`Expr::Collate` 无处理臂（expr/mod.rs default not_impl）。本引擎无
collation 语义（文本承载 + binary 默认序），剥除是诚实等价（json 家族
cast 剥除同款套路）。

**实施**：`rewrite_strip_collate`（df_compat 链新成员）——表达式面
visitor pre_visit_expr 内层顶替；列定义面 CREATE TABLE / ALTER TABLE ADD
COLUMN 摘 `ColumnOption::Collation`（visitor 无 ColumnOption 钩子，DDL
手动扫）+ CreateDomain.collation 置空。needs 前置 `has_collate` 双形态
判定。边界声明：collate.slt 的 ORDER BY result_mismatch（C/POSIX locale
序 vs 引擎 binary 序）是语料期望面，不在剥除回收面。

**验收**：collate_strip_tests 4 锚定绿（剥除/幂等/needs 双形态）；
两文件复验 `sqltorel: Collate` 残留零、通过 9→12 / 17→20；全量 842 绿
（2 pre-existing）。代码与登记随同事代提交管线入库（ec8fbcf39 /
f105dc634——HEAD 竞争时暂存被吸收）。

**过程翻车两笔（留档）**：①pre-commit 钩子被安装器 GBK 转码损坏
（中文消息损引号）阻断提交——同事 f105dc634 已根修（安装器去中文），
本批诊断（安装器幂等重装恢复）与之吻合；②门禁 python 探测在 bash 会
话 PATH 无 WindowsApps 时误报"找不到 python"——本机 python 3.13 在
WindowsApps 目录，会话 PATH 环境件非脚本缺陷。

**下批入口（M3 余量 + M4）**：
- ~~select1 全量回退验证~~ **已完成（2026-10-11 晨砸下）**：1000 查 958 过
  （95.8%），ScalarSubquery 残留 81→42，42 条终判零真漏（CASE 内 25 +
  WHERE 含子查询/EXISTS 17 = 改写器显式放弃面），57-🟠-6 回收闭环
  （BATCH-57 已补账）；
- F-04 第二三步按观察期推进（JSON 列类型面 9 条评估）；
- F-05 改写对拍器 CI 可选档；
- M4（F-06/07/08）按触发条件。
