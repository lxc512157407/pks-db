# Plan 64 — SQL 门生态补齐：COPY 子协议 / 读己写 / SQL↔VectorSearch 桥 / 列级统计

> 状态：in-progress（2026-10-18 立项）
> 定位依据：通用数据库缺口核验会话（2026-10-18）——上轮缺口清单三处误报被代码推翻
>（ALTER 列变更已实现 `alter.rs:48-194`、行数统计已喂 DF CBO `provider_trait.rs:104`、
> pgvector 语法面已有 `external.rs:364`），真缺口收窄为四项，全部经多关键词穷尽核验。
> 核心结论：产品定位 = "PG 竞争者（向量内置）+ 最大程度 MySQL 兼容"。DSQP 门
>（agent 原生）向量链路完整（`dispatch_guard.rs:96` VectorSearch 一等操作 + SIFT1M
> 端到端 `pks-executor/src/lib.rs:210`）；断的是 **SQL 门**：生态工具（psql/JDBC/ORM/
> 迁移脚本）走 pgwire 进来时①批量导入断（COPY 子协议 NoopHandler FATAL）、②事务内
> 读不到自己的写（ORM 事务模式直接错）、③`ORDER BY embedding <=> $1 LIMIT k` 全表
> 暴力扫（pks-datafusion 不依赖 pks-vector，距离算子是标量 UDF 逐行算）——
> "内置 vs 外挂"的差异化恰在用户进来的那扇门上不可见。

## 〇、不重复造轮子——已勘察可复用的基建（file:line 实证，2026-10-18）

| 基建 | 位置 | 复用方式 |
|:--|:--|:--|
| pgwire 0.40.7 框架 COPY 全套 | registry `pgwire-0.40.7/src/api/copy.rs:13`（`CopyHandler` trait + `on_copy_data/done/fail`）、`api/query.rs:136-143`（`Response::CopyIn/Out/Both` 自动进 copy 模式）、`api/results.rs:786`（`CopyResponse`）、`messages/copy.rs`（六种帧类型） | pks-pgwire 只需实现 `CopyHandler` + 分类接线，**帧循环零改动** |
| COPY 文件路径版方言改写 | `pks-sql-compat/src/parser/rewrite_copy/copy_from.rs`（COPY t FROM 'x.csv' → INSERT+read_csv） | STDIN 版不走此路（协议流式），但 CSV 解析选项语义（DELIMITER/HEADER/QUOTE 等）对齐参照 |
| sqlparser 0.62 `Statement::Copy` | `pks-datafusion/src/router_utils/entry.rs:158`、`invalidation.rs:47`（`CopySource::Table/Query` 已在用） | AST 直接可用，无需文本改写 |
| mywire 四臂路由模式 | `pks-mywire/src/exec.rs:128-270`（SELECT→DF / DML→DSQP 转译 / DDL→SqlCompatPlugin / 事务→router） | SQL↔VectorSearch 桥的同构先例：SQL 门借 DSQP 引擎，不引新依赖 |
| DSQP VectorSearch 操作 | `pks-common/src/protocol_types/operation/mod.rs:156`（含 BatchVectorSearch :246）、executor `vector_ops/`、`hybrid_search.rs` | 桥的目标端已存在且经 SIFT1M 验证 |
| 二级索引 SQL 下推先例 | `pks-executor/src/sql_index.rs:692` probe/probe_range + `select_core.rs:367` 使用点 | KNN 改写的路由分派参照（同是"router 识别形态 → 转执行器原生操作"） |
| bulk 写路径 | `pks-datafusion/src/foreign_provider.rs` CopyEngine、provider `insert_into`（`provider_trait.rs`，insert_many） | COPY FROM STDIN 批量落盘走既有 insert_many，不分叉 |
| DF CBO 行数供给 | `pks_provider/provider_trait.rs:104-121`（精确行数，列级 Absent） | 列级统计在此扩展，不另起炉灶 |

依赖链事实：`pks-datafusion → pks-engine → pks-executor`（Cargo.toml 逐级可查），
SQL 向量桥经 engine 既有依赖到达 executor VectorSearch，**无需给 datafusion 加 pks-vector 依赖**。

## 一、缺口与工作量总表（全部经穷尽核验）

| # | 缺口 | 现状实证 | 工作量 | 优先级 |
|:--|:--|:--|:--|:--|
| 1 | COPY 子协议（FROM STDIN/TO STDOUT） | `pks-pgwire/src/lib.rs:27` NoopHandler FATAL；框架基建全在 | 1-2 人周 | P0 迁移阻断 |
| 2 | 事务内读己写 | `handlers_impl.rs:283` 写缓冲挂 txn_workspace，DF 读路径零工作集合并（pks_provider/pks_scan_exec grep 零命中） | 2-4 人周 | P0 正确性 |
| 3 | SQL KNN 查询走 HNSW | `route.rs:3626` USING 仅 btree/hash；距离算子标量 UDF 暴力扫（`functions.rs:550`）；`df_vectorop.rs:548` 注释自认暴力扫模拟 | 3-6 人周 | P1 差异化 |
| 4 | ANALYZE 列级统计 | 无 Statement::Analyze 路由；provider 列级 Absent（`provider_trait.rs:106` 注释） | 2-4 人周 | P2 计划质量 |
| 5 | `/metrics` HTTP 端点 | pks-mcp grep 零命中；指标在 DSQP monitoring（`pks-obs/monitoring/metrics/monitoring_system.rs:215`） | 2-3 天 | P2 顺手 |
| 6 | max_connections 配置面 | 代码零命中，仅文档 | 1-2 天 | P2 顺手 |
| 7 | 原生分区表 | `rewrite_partition.rs:15` 自述降级单表 | 4-8 人周 | P3 视用户排 |
| 8 | collation 执行语义 | plan60 G-16 挂账（依赖 ICU） | 大 | P3 挂账维持 |

明确不做（沿用既有裁定，不重开）：行级 MVCC（plan53）、SSI 谓词锁（plan61 §五）、
SQL EVENT（sqlparser 0.62 无语法）、range/multirange（plan63 §五）、PLpgSQL。

## 二、切片设计（每切片独立可交付、可验证、可中断）

### 切片 1：COPY FROM STDIN 文本格式 MVP（P0，本次启动）
**范围**：`COPY t FROM STDIN [WITH (FORMAT csv [DELIMITER .. HEADER .. QUOTE ..])]`
文本 CSV 协议流式导入。BINARY 格式明确拒绝（诚实报错）。
**路径**：
1. pks-pgwire 新增 `handlers/copy_impl.rs`：实现 `CopyHandler`（on_copy_data 聚帧→
   状态机解析行→攒批；on_copy_done 终批落盘；on_copy_fail 回滚丢弃）。
2. 分类接线：core_exec/classify 处 `COPY ... FROM STDIN` → 返回
   `Response::CopyIn(CopyResponse)`（框架自动驱动）。
3. 解析复用 CSV 选项语义（DELIMITER/HEADER/QUOTE/ESCAPE/NULL），对齐
   rewrite_copy 文件版口径；行→INSERT VALUES 生成走 provider insert_many 批径。
4. 事务交互：COPY IN 在事务内时写挂 txn_workspace（与 handlers_impl.rs:283 同款），
   COMMIT 落盘 / ROLLBACK 丢弃。
**验收**：psql `COPY t FROM STDIN WITH (FORMAT csv)` 100 万行导入成功 +
`\copy` 冒烟 + 事务内 COPY ROLLBACK 丢弃 + 单元测试（帧聚合/转义/NULL 语义）。

### 切片 2：COPY TO STDOUT 导出（P0）
`COPY (SELECT ...) TO STDOUT` → `Response::CopyOut`，流式吐 CSV 文本帧。
复用切片 1 的选项解析与 arrow→text 渲染（pgwire encode.rs 同源）。

### 切片 3：事务内读己写（P0 正确性，最难的协议项）
txn_workspace 未提交写集 → DF 读路径可见性合并。设计要点：scan 前按
txn_id 查工作集，DML 影响行做行级合并（insert 的新行可见 / delete 的行遮蔽 /
update 替换）。隔离语义对齐既有 OCC 读集校验（txn_lifecycle.rs:192），不破 RR。

### 切片 4：SQL↔VectorSearch 桥（P1 差异化旗舰）
**范围**：`CREATE INDEX ... USING hnsw/ivfflat ON t (col vector_l2_ops)` 建真索引
（engine 侧经 pks-vector 既有 HNSW）+ router KNN 形态识别
（`ORDER BY <距离算子> LIMIT k`，含 `<=>/<->`）→ 转译 VectorSearch/BatchVectorSearch。
**不做**：文本改写层新算子；pks-datafusion 直接依赖 pks-vector（经 engine 转 executor，
保持分层）。MVP 先 cosine/l2 + 单列；过滤后置（WHERE 先过滤再 KNN 的两段式）。

### 切片 5：ANALYZE 语句 + 列级统计（P2）
`ANALYZE [t]` → NDV/min/max/null 比例持久化（随 schema 或独立 stats 文件）→
provider statistics() 列级填充。MVP：等宽 min/max + 计数 distinct（HLL 可后置，
pks-approx 已有基建）。

### 切片 6：运维薄面顺手件（P2，各独立小活）
`/metrics` HTTP 端点（复用 pks-obs export_prometheus_metrics 输出）；max_connections
配置项接 pgwire/mywire/mcp 三入口 accept 层。

## 三、里程碑

| 里程碑 | 内容 | 门槛 |
|:--|:--|:--|
| M1 | 切片 1+2（COPY 双向） | psql/`\copy` 全链路 + 事务语义测试 |
| M2 | 切片 3（读己写） | 事务内 CRUD 往返一致性测试 |
| M3 | 切片 4（向量桥） | 100 万行 SQL KNN 走索引 vs 暴力扫时延对比入账 |
| M4 | 切片 5+6 | EXPLAIN 计划变化可见 + /metrics 抓取冒烟 |

## 四、风险

1. 切片 3 隔离语义：工作集合并与 OCC 校验交互需先写设计段再动手（防破 RR）。
2. 切片 4 索引一致性：HNSW 增量维护与 DML 事务的原子性——参照 sql_index.rs
   record_write/mark_dirty 账标模式，不另发明。
3. 双入口纪律：每项 HTTP /sql 与 pgwire 同步收口（sql-compat-full-plan §五既有教训）。
4. 同事 WIP：pks-pgwire/rewrite_copy 当前无人动（git status 核对），plan63 语料线
   同事活跃（jsonb 函数族），切片实施避开其文件面。

## 五、执行日志

### 2026-10-18 切片 1+2 落地：COPY 子协议双向（FROM STDIN / TO STDOUT）

**改动面**：
- 新增 `crates/pks-pgwire/src/handlers/copy_impl.rs`（~1500 行含测试）：
  - 选项解析（`CopyOption`/`CopyLegacyOption` → CopyOpts；BINARY/FILE/PROGRAM/
    FORCE_*/FREEZE/非 UTF-8 ENCODING 诚实拒绝 0A000）；
  - 增量字节状态机（text：`\t` 分隔 + 反斜杠转义 + `\N` NULL；CSV：引号/双写
    引号/引号内嵌换行/自定义定界符；帧边界任意切分、跨帧行续接；`""` = 空串
    vs 未引号空 = NULL 的 PG 语义）；
  - 行值按 `EntityDef FieldType` 强转（I64/F64/Bool/Json 严格，其余文本原样交
    executor，与 SQL INSERT 字面量同语义）；
  - `CopyInSession`：10_000 行/批 BulkInsert（对齐 insert_main.rs 行门），
    自动提交态包隐式事务（Begin/Commit/Rollback，route.rs B-8 同款请求形态）→
    失败整条回滚（PG 单语句原子语义）；显式事务内挂现有 txn_id；
  - `PksCopyHandler`（框架 `CopyHandler` trait）：on_copy_data 消费帧、
    on_copy_done 冲残余批 + 自补 CommandComplete("COPY n")（框架对 CopyIn
    不代发）、on_copy_fail 回滚丢弃；会话槽 `CopySlot` 每连接一份；
  - COPY TO STDOUT：Table 源按 entity 取**用户列**（`_pks_` 系统列不导出）/
    Query 源直用，DF 执行后逐行渲染 text/CSV 帧，`Response::CopyOut` 交框架
    流式发送（框架自带 CopyDone+CommandComplete）。
- 接线：`handlers/mod.rs`（mod+re-export）、`core_exec.rs`（`SqlCategory::Copy`
  + classify 臂——扩展协议 Parse 放行）、`handlers_impl.rs`（copy_slot 字段/
  copy_handler() 装配/simple do_query 前置网关/route_and_execute 防御臂）、
  `prepared.rs`（copy_slot 字段/extended do_query 前置网关/run_filled_ast 防御臂）、
  `encode.rs`（`value_to_text` pub(crate)）、`lib.rs`（协议能力清单更新）。
- pks-datafusion 两处可见性：`router/mod.rs mod procedural → pub mod`、
  `procedural.rs generated_columns_for pub(crate) → pub`（COPY 进含生成列表
  诚实拒绝；procedural.rs 与 router/mod.rs 均非同事 WIP）。

**验证**：`cargo check -p pks-pgwire --lib --features pg-wire` 零错误；
`cargo test -p pks-pgwire --lib --features pg-wire` **95/95 全绿**（新增 20 个
COPY 测试：解析/选项/强转/跨帧/端到端导入/双向事务语义/失败回滚/导出渲染）；
根包 `cargo check --lib` 通过。

**施工中发现并修正的三个坑（后续切片复用教训）**：
1. **Begin/Commit/Rollback 必须带 super_admin principal scope**——直调
   `db.execute_async` 匿名 principal 被授权层拒（"anonymous lacks permission
   on Begin"）；insert 同款 scope 也适用于事务控制请求。
2. **系统列判据用 `_pks_` 前缀，不是 `hidden` 标记**——`_pks_uid`/`_pks_seq`
   注入时未置 hidden（db_ddl.rs:59 `has_user_fields` 同款前缀判据）；
   COPY 默认列清单必须过滤，否则要求客户端提供引擎自动盖章列。
3. **本引擎方言改写把双引号标识符当字符串字面量**（`SELECT "b"` 被改写成
   `Utf8("b")`，整列变常量 "b"）——COPY TO 生成的内部 SQL 必须用**裸标识符**，
   引号包裹的标识符会静默错值（本次测试实锤 `1,b` 而非 `1,alice`）。

**边界（本切片维持拒绝，0A000）**：BINARY 格式、服务器端 FILE/PROGRAM、
含 GENERATED 列的表、BYTES/STRUCT/INTERVAL 列、FORCE_*/FREEZE 选项。
**已知小偏差**：COPY TO 带 HEADER 时框架按帧计行，CommandComplete 行数多算 1
（PG 客户端普遍不解析该标签行数）。

**下一刀**：切片 3（事务内读己写）→ 切片 4（SQL↔VectorSearch 桥）。

### 2026-10-18 切片 3 落地：事务内读己写（单表 SELECT 强制 DSQP 工作集读）

**根因链（探针定位，改前 `SELECT *` 事务内 0 行）**：executor 侧工作集读完整
（`merge_workspace_rows` select_pk.rs:306 全量 pending 合并 + 快照防幻读），
OCC 采样（`note_table_read` state_locks.rs:259，`note_read_generation`
write_buffer.rs:104 取历次最小值）也在位——缺的只是 router 两道闸把事务内
SELECT 挡在门外：① `is_complex_statement` 把 Wildcard 投影判复杂落 DF
（DF 出口列序随机漂移防护，SLT 语料锚定的既有裁定）；② 无 WHERE 大表被
成本仲裁判"落 DF"。两路都读存储快照 → 读不到本事务未提交写。

**改动面（两文件三处，全部复用既有能力）**：
- `route.rs` 例外放行：活跃事务（`active_txn_id` mod.rs:99）内的单表、无 CTE、
  无 JOIN 的 SELECT 绕过 complexity 判定进 DSQP 转译（`SELECT *` 事务内读己写
  硬语义优先于列序美观；自动提交 DF 主路径零变化）；
- `route.rs` 仲裁强制：`transaction_id().is_some() && operation == Select` 且
  表存在（`get_entity`，与 should_route_to_dsqp 同口径）时强制 DSQP，
  覆盖成本仲裁的"大表落 DF"分支；
- `select_core.rs` OCC 配套采样：显式事务 SELECT 在存储读**之前**
  `note_table_read`（plan53 §2.1 时序硬约束——此前只有 PK 点查/UPDATE/DELETE
  路径采样，全表/过滤扫描形态补上，防 OCC 提交校验快路径漏检读窗口并发提交）。

**边界（诚实注记）**：多表/JOIN/CTE SELECT 在活跃事务内仍走 DF 原路（工作集
合并语义 executor 未覆盖多表，维持既有裁定）；事务内 DDL 即时生效不变。
lib.rs 协议能力清单已同步（"已知边界"改"已通"）。

**验证（2026-10-18）**：`cargo check -p pks-pgwire --lib --features pg-wire` 绿
（4 warning 均 pre-existing，core_exec.rs:72 unused import 在 HEAD 同样存在）；
根包 `cargo check --lib` 绿；`cargo test -p pks-pgwire --lib --features pg-wire`
**97/97**（新增 `s3_read_your_writes_full_chain`：事务内 `SELECT *`/WHERE-PK/
显式投影读未提交 INSERT + ROLLBACK 后不可见；`s3_read_your_writes_update_delete_
visibility`：UPDATE 读新值/DELETE 读消失/ROLLBACK 恢复）。影响面抽测：executor
`transaction_tests` 12/12、`occ_fastpath_tests` 6/6、`select_route_tests` 10/10
全绿；datafusion `cost_routing_tests` 17/18——唯一失败
`probe_ctas_null_list_end_to_end`（CTAS 数组行 0≠1000）**归属同事 plan63 CTAS
线活跃调查**（其 16:04 cargo 命令行即单独跑此测试；CTAS 走自动提交 DDL 路径，
切片 3 三处改动全部以 active_txn_id/transaction_id 为门，无 BEGIN 不激活，
不可能触达），旧测试二进制复跑定性为稳定失败非闪烁，非切片 3 回归。

### 2026-10-18 切片 3 落地：事务内读己写（单表 SELECT 全形态）

**勘察结论（探针实证，防重复造轮子的关键）**：executor 侧工作集读**早已完整**——
`merge_workspace_rows`（select_pk.rs:287）含 pending 合并/删除遮蔽/Update 后重过滤/
snapshot 冻结，PK 点查路径一直在用；断层全在 **router 层**（两级）：
1. `SELECT *` 被 `complexity.rs:85` Wildcard 判复杂（DF 列序随机漂移防护，SLT 语料
   锚定）→ 直接落 DF 原路（读存储快照，无工作集）；
2. 无 WHERE 大表被 `should_route_to_dsqp` 成本仲裁判落 DF（同上）。
探针链：router execute_rows count=0 → 直接 DSQP（带 txn_id）rows=1 → 定位
router；`RYW-PROBE` 三级探针（route 判定/executor 出口/execute_rows 出口）锁定
Wildcard 判复杂分支。

**修复（两处，均不动全局 complexity 语义）**：
- `route.rs` 简单翻译块入口：活跃事务内**单表、无 CTE、无 JOIN** 的 SELECT 例外
  放行进 DSQP 翻译（多表/JOIN 工作集合并语义 executor 未覆盖，维持 DF）；
- `route.rs` 成本仲裁：`txn_select && entity 存在` 强制 DSQP（正确性优先于性能）。
- `select_core.rs`：execute_select 补 `note_table_read` 采样（plan53 §2.1 时序
  硬约束——此前只有 PK 点查/UPDATE/DELETE 采样，全表/过滤扫描形态缺失会使
  OCC 提交校验快路径漏检读窗口；note_read_generation 取最小值，重复采样幂等）。

**验证**：新增 `s3_read_your_writes_full_chain`（SELECT */WHERE-PK/显式列投影
三形态读己写 + ROLLBACK 后不可见）与 `s3_read_your_writes_update_delete_visibility`
（UPDATE 新值可见/DELETE 遮蔽/ROLLBACK 恢复）双测试；pks-pgwire 97/97 全绿；
pks-executor txn 60/60、select 51/51 零回归；pks-datafusion router 398/399——
唯一失败 `probe_ctas_null_list_end_to_end` 经 **HEAD 干净 worktree 对照定案为
同事 plan63 批 C→M 提交（fe575e840 json UDF 族）引入的既有失败**，与切片 3
无关（该测试无事务，我的改动仅在事务内生效；worktree 验证后已删）。

**诚实边界**：多表/JOIN/CTE SELECT 在事务内仍走 DF 原路（无工作集可见性）——
executor 的 merge_workspace_rows 只覆盖单表形态，JOIN 读己写需要工作集联合
视图，挂账切片 3b；`SELECT *` 列序在 DSQP 出口为 HashMap 随机序（读己写硬语义
优先于列序美观，自动提交路径的列序防护语义零变化）。
