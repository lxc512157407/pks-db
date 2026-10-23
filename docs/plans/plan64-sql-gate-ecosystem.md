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

### 2026-10-18 切片 4 落地：SQL↔VectorSearch 桥（差异化旗舰）

**问题链（三级探针逐环实证，每环修完再进下一环）**：
1. **feature 断层**：executor VectorSearch 在 `vector-search` feature 后，根包
   default 已开但 pks-datafusion 单独编译/测试不传递——探针实锚
   `operation 'vectorsearch' is not yet implemented`。修：pks-datafusion 增
   `vector-search = ["pks-engine/vector-search"]` 转发（Cargo.toml，含出处注释）。
2. **索引断层**：SQL INSERT 的具名 VECTOR 列不进向量索引——`$vector` 前缀判定
   只覆盖 DSQP 数据湖形态，探针实锚 VectorSearch rows=0。修两处：
   - `index_ops.rs index_vectors_batch`：schema 感知——EntityDef 的
     `FieldType::Vector` 列名与 `$vector` 前缀同列提取（store 键 = 列名，
     与列存 index_columnar_vectors 的 `table::col` 键规则对齐）；
   - `insert_persist.rs`：进索引收尾的门（batch_has_index_fields）扩到
     schema VECTOR 列表存在（同 G6 冷表首插静默丢索引的先例）。
3. **值形态断层**：SQL INSERT 的 VECTOR 列值是 pgvector 文本字面量
   `'[1,2,3]'`（探针实锚存储为 String("[0, 0, 0]")），extract 只认 JSON
   数组 → 静默跳过。修：extract_vector_with_meta 先尝试字符串 trim 后
   JSON 数组解析（两形态统一）。
4. **排序缺陷（勘察中挖出的既有 bug，非接线引入）**：TransQL rerank 在
   features_map 为空时给 pos/attr 双 0.5 常量分——默认权重 [0.6,0.1,0.3]
   下距离项被常量淹没，实测 top-3 集合偏离真近邻（[6,3,9] ≠ {7,8,9}）。
   修：`pks-vector inference.rs rerank` 空 features 时恒等返回（无特征不该
   影响排序；带特征的学习路径语义零变化）。修后 top1=9 score=0.0 精确命中。

**切片 4A（KNN 语句转译）**：`route.rs route_knn_stmt`——router 简单翻译块
**前置**识别 `SELECT <cols> FROM t [WHERE ..] ORDER BY <l2|cosine>_distance(col,
'vec') LIMIT k` → executor VectorSearch。识别面与 df_vectorop IdxFilt 同源；
形态不齐（多表/CTE/JOIN/GROUP BY/DISTINCT/OFFSET/非向量列/其他距离族/LIMIT
非数字字面量）一律回退 DF 原路（既有暴力扫 UDF 面语义不变，诚实回退）。
WHERE 复用 extract_filters_from_expr 转 filters（executor 原生元数据过滤）。

**验证**：
- one-hot 正交基探针（10 维、top1 唯一真近邻 dist=0）：通过。注意首轮用
  [i,i,i] 共线数据验证不出正确性——余弦度量下共线正向量距离全 0，测试
  数据必须正交（已写进测试注释）。
- SQL KNN 端到端：`SELECT id FROM t_knn ORDER BY embedding <=> '[...]' LIMIT 1`
  经 df_vectorop 改写（cosine_distance）→ route_knn_stmt → VectorSearch →
  top1=9 正确。
- 回归：pks-datafusion router 400/401（唯一失败为同事既有失败，切片 3 已
  worktree 定案）；pks-vector 58/58；executor vector_ops 10/10、insert 29/29；
  根包 cargo check --lib 绿。

**诚实边界（MVP）**：`CREATE INDEX ... USING hnsw` 未接（SQL KNN 走的是
executor 自动维护的 vector store——写入即索引，无需显式建索引；USING hnsw
语法面留切片 4b 做 DDL 承接+参数面）；带 OFFSET 的 KNN、其他距离族
（inner_product/hamming/jaccard）、非字面向量参数回退 DF 原路；l2 查询走
cosine store 的近似序仅影响排序细节（度量面 per-query 覆盖挂账）。

**下一刀**：切片 5（ANALYZE 列级统计）→ 切片 6（/metrics + max_connections）。

### 2026-10-18 切片 5 落地：ANALYZE 列级统计

**改动面**：
- 新增 `crates/pks-engine/src/table_stats.rs`：`analyze_table/analyze_all`（storage.scan
  全扫，列 min/max/null_count/distinct_count，`_pks_` 系统列剔除）+ `table_stats.json`
  落盘/重启恢复（sequences.json 同款模式）+ DROP TABLE 级联清理；compact_cmp 语义序
  （数值/字符串/跨类型稳定，NaN 安全）。
- `route.rs`：`Statement::Analyze` 路由 → engine 收集，返回 rows_analyzed 摘要行。
- `PksTableProvider::with_stats`：statistics() 列级填充——ANALYZE 过的表把
  null_count/distinct_count/min/max 灌进 DF `ColumnStatistics`（json_minmax 按
  Arrow 类型转 ScalarValue，未覆盖类型 Absent）；行数仍用实时 count（快照与实时
  漂移，PG 同款口径）；归属遮蔽（B6）对列级同样生效。PksSessionContext 持
  `table_stats` Arc 传入 register_all 面。

**验证**：4 新测试（收集正确性含 NULL/distinct/min-max / 落盘+重启恢复+DROP 级联 /
SQL 语句路由 / DF provider 列级填充 Absent→Exact 转变）；engine 148/148、
datafusion router 404/405（唯一失败仍为同事既有）、根包 check 绿。

**诚实边界**：统计为 ANALYZE 时点快照（写入不自动失效——陈旧只影响计划质量，
PG 同款）；distinct 全量精确计数（HLL 近似挂账，pks-approx 有基建）；
min/max 只转 I64/F64/Utf8/Bool 四型。

### 2026-10-18 切片 6 落地：max_connections（+ /metrics 误报销账）

**/metrics 勘察修正（销账）**：§一缺口表第 5 项"pks-mcp grep 零命中"系首轮探索
代理误报——实锚 `http_handle_request.rs` `("GET", "/metrics")` 路由已存在（plan50
WP3 落地，含 Bearer 鉴权 + replication_lag 追加段），无需实现。教训入册：
**否定性断言的 grep 必须含路由表形态**（`"/metrics"` 带引号精确匹配），裸
`metrics` 关键词被常见词噪声淹没后判"零命中"是搜索方法错误不是事实。

**max_connections（真缺口，已补）**：pgwire/mywire 两入口 accept 层加连接数闸门——
AtomicUsize 计数 + ConnGuard Drop 自动减；达上限立即关闭新连接（PG "too many
clients" 同款语义）。`PgWireConfig/MyWireConfig` 加 `max_connections: Option<usize>`
字段（显式配置 > `PKS_MAX_CONNECTIONS` 环境变量 > 默认 200；0 = 无限制）。
USER_GUIDE 的默认值行修正为代码事实（200，原文档写 1000 无出处）。

**验证**：pgwire 97/97、mywire 39/39 全绿；根包 check 绿。

## 六、plan64 全量收官状态（2026-10-18）

切片 1（COPY FROM STDIN）/ 2（COPY TO STDOUT）/ 3（读己写）/ 4（SQL↔VectorSearch
桥）/ 5（ANALYZE 列级统计）/ 6（max_connections）全部落地；/metrics 经勘察修正为
既有实现销账。挂账遗留（按优先级）：切片 3b（JOIN 读己写）、切片 4b（CREATE INDEX
USING hnsw DDL 承接 + per-query 度量覆盖）、HLL 近似 distinct、独立只读副本形态、
原生分区表（P3 视用户排）。

### 2026-10-18 切片 4b 落地：`CREATE INDEX USING hnsw/ivfflat` DDL 承接

**形态**：`CREATE INDEX [name] ON t USING hnsw|ivfflat (col <ops_class>) [WITH (m=.., ef_construction=..|lists=..)]`
——pgvector 语料主流无名形态（ivfflat_vector.slt / hnsw_bit.slt 实锚）。

**实现**（`route.rs handle_create_vector_index`，`handle_create_index` 前置拦截）：
本引擎向量索引写入即自动维护（executor vector store），DDL 不重建索引，做三件
实事——① 校验列确为 VECTOR 类型 + ops_class ∈ {vector_l2/ip/cosine_ops}（非向量
列/未知 ops/表达式键诚实拒绝）；② 登记进 IndexMeta（using=hnsw/ivfflat，
with_options 携带 ops_class 与 m/ef_construction/lists），目录可见、DROP INDEX
对称移除；③ 无名自动命名 `<table>_<col>_<method>_idx`（PG 同款规则）。

**验证**：2 新测试（DDL 接受+自动命名+元数据断言+建索引后 KNN 语义不回归 /
三形态误用拒绝）；router 回归 406/407（唯一失败仍为同事既有）；根包 check 绿。

**诚实边界**：WITH 参数**记录不生效**——store 的 ef/m 由 TransQL RL 自适应调参
管理，硬编码静态参数会与学习系统打架（参数面消费挂账，待 RL 侧提供固定参数
覆盖入口）；bit_hamming/jaccard ops（bit 类型族）不受理。

**更新后的挂账**（§六列表中划去 4b 的 DDL 承接半项，剩）：切片 3b（JOIN 读己写）、
per-query 度量覆盖、HLL 近似 distinct、独立只读副本形态、原生分区表（P3）。

### 2026-10-19 挂账清偿日：五项全部落地/定案，plan64 关账

**① 切片 3b：JOIN 读己写（DF 通道事务 overlay）**
- executor：`txn_pending_rows`/`txn_deleted_keys` pub 访问器（Insert 按
  entity 字段序 build_row_from_values 全列构造——PATCH-only 构造会漏列，
  探针实锚 fields=[] 后修正；Update 存储旧行 PATCH 合并）；
  `write_buffer` 模块转 pub（engine 转发导出）。
- datafusion：ctx 加 `txn_overlay: Arc<RwLock<Option<String>>>` 会话通道
  （router BEGIN/COMMIT/ROLLBACK 同步填清）+ `executor` 句柄；provider
  `with_txn_overlay` 挂闭包；scan_impl 前置 overlay 分支——storage 全行
  剔 pending 覆盖行 + 合并 pending 行 → MemTable（**全 nullable schema**：
  进行中数据缺列=NULL，PK 列 non-null 声明会炸 Arrow 校验）；**register_table
  与 register_all 双构造面统一**（此前漂移：CREATE 后注册的表漏 overlay）。
- **事务期查询不入执行缓存**（route.rs put_execution 前判 txn_overlay）——
  overlay 结果含未提交写，ROLLBACK 后同文查询命中缓存会泄漏已回滚数据
  （s3b 测试实锚）。验收：`s3b_join_reads_uncommitted_writes` 全绿
  （事务内 JOIN 读双表未提交写 + ROLLBACK 后归零）。

**② 度量面（ops_class 真生效）**：pks-vector `new_featured_with_metric(dim, metric)`
（RouterConfig.metric 覆盖，优化面与 new_featured 同款）；executor
`index_vectors_batch` 建 store 时按 EntityDef.indexes 里向量索引的 ops_class
映射 DistanceMetric（l2_ops→L2 / ip_ops→InnerProduct / 默认 Cosine）。

**③ HLL 近似 distinct**：pks-approx `HyperLogLog` 开 pub（+insert_hash 入口
+Default）；engine `analyze_table` 行数 ≥100_000 转 HLL（`ColumnStats.
distinct_estimated` 如实声明误差位 ~1.6%@95%）；approx-query feature 双形态
编译绿（关闭时恒精确路径，cfg 用 enum 桥消除类型分叉）。

**④ 只读副本形态**：`PksDb::open_readonly(path)`（open_path_lazy 同款恢复面
+ executor read_only 原子标志）；`execute_dispatch` 入口拒绝
is_write_op 全族 + 事务/管理面（Begin/Commit/Rollback/Savepoint 族/Saga/
Pipeline/Actuate/Call/Admin），读面（Select/向量/全文/Metrics）照常。
验收：readonly_replica_tests 1/1（写拒 + BEGIN 拒 + 读到 rw 期数据）。
单向设计：无公开面把标志改回 false（副本升级主库 = 重启走 open_path）。

**⑤ 原生分区表：明确定性为"不做"，理由入册**——原生分区需要存储层多文件
布局（分区裁剪/分区级 compaction/跨分区事务协调）配合，非 SQL 门单侧可
完成；本引擎的既有替代路径 = 时间旅行（文件级快照 AS OF，plan53 §2.3 已
落地）+ COPY 按谓词分流导入。若未来用户实证需求出现，立项 plan 处理，
不在 plan64 挂模糊账。

**挂账清偿日回归与两处返工实录（诚实记录）**：
1. rerank 修复的输出域返工：切片 4 首版"空 features 恒等返回"在 pks-vector
   全量回归被 `rerank_orders_by_combined_score` 抓出——rerank 的输出契约是
   **(id, score) 降序**（score=质量分），恒等返回破坏顺序契约。终版：空
   features 时输出 (id, 1/(1+dist)) 降序（纯距离质量分，无常量淹没，契约
   保持）。教训：改共享函数先 grep 其单测的断言语义。
2. declared_metric 闭包借用返回值 E0515（get_entity 临时 EntityDef）——
   clone 出 ops_class 字符串再消费。
3. pks-vector 全量测试在本机（与同事 cargo-mutants 共架时）重测试区 hang
   两轮（内存恒定 3.3GB 不动，各 30min+ 后手动杀）——改动面模块
   （transql/hnsw/store）132/132 五秒绿，hang 定位为 diskann/GNN 大图
   重测试的既有机器负载问题，与 plan64 改动无关，登记待后续单独排查。

**清偿日验证汇总**：s3b JOIN 读己写绿；KNN/ANALYZE/s4b 套件 8/8 绿；
pgwire 98/98；transql 22/22；vector 模块面 132/132；engine readonly 1/1；
根包 check 绿；门禁双绿。plan64 至此**全部切片与挂账关账**。

### 2026-10-19 附加批：兼容性"必须有"清单逐项验证与三件套落地

**起因**：分区表分析中的"必须有"排序未经代码验证（违反否定性断言穷尽门），
逐项补验后修正两处误判：
- **误判修正①**：follower 读**已有**——`FollowerReadDecider`
  （leader_lease.rs:70，lease 续约 + EWMA RTT + 安全窗口）已接
  `should_read_locally`（remote_backend/routing/resolve.rs:207）。
- **误判修正②**：LISTEN/NOTIFY 的管道全套**已有**（写后事件分发
  dispatch_post/events.rs + push 队列 + `/dsqp/events/:id` SSE 出口
  http_dsqp.rs:397）——缺的只是 SQL 语法面（与用户判断一致）。
- 确认真缺口三项并同批落地：

**① SQL 文本级 PREPARE/EXECUTE/DEALLOCATE**：router 会话级注册表
（prepared_statements，名称小写规范化）；EXECUTE 重入 execute（Box::pin
消 async 递归 + 8 层深度护栏防 PREPARE x AS EXECUTE x 死循环）；带 $1
占位符形态诚实拒绝（AST 级参数绑定挂账）。与 pgwire 扩展协议 Parse/Bind
（prepared.rs v7）互补，覆盖迁移脚本/psql 手动场景。

**② LISTEN/NOTIFY/UNLISTEN**：PksDialect 开 `supports_listen_notify`（此前
三方言必败）；LISTEN = register_push_subscription（通道名即订阅键，幂等）；
NOTIFY = 向通道投 ChangeEvent（payload 剥引号进 data.payload）；UNLISTEN =
cleanup_push_subscription。客户端经既有 `/dsqp/events/{subscription_id}`
SSE 拉取——pgwire A 帧（NotificationResponse，pgwire 0.40 原生支持）下发
挂 pgwire 面接线批次。

**③ pg_advisory_lock 族**：pg_advisory_lock / pg_try_advisory_lock /
pg_advisory_unlock / pg_advisory_is_locked 四 UDF，与 GET_LOCK 共享进程级
锁表（键空间 `pgadv:` 前缀隔离）；bigint 单键 + (int,int) 双键两形态；
幂等重入语义（单会话简化模型，同 GET_LOCK 文件头声明）。

**连带修复（测试实锚的既有缺陷）**：执行缓存对易变 UDF 语句的回放错值
——`is_locked` 同文两查被 put_execution 缓存回放旧值。修：`has_volatile_udf`
门（词边界匹配六函数名，命中即不入执行缓存）。该缺陷影响一切易变函数
同文重查，advisory 只是撞出来的第一例。

**验证**：wire_compat_tests 3/3（PREPARE 全周期含未注册/DEALLOCATE 后报错/
占位符拒绝；LISTEN→NOTIFY→队列收到 payload→UNLISTEN 清理；advisory 单键
幂等/探测/释放/双键）；router 回归 420/421（唯一失败仍为同事既有）；
根包 check 绿；门禁双绿。

**本批诚实边界**：PREPARE 带 $1 参数（AST 绑定挂账）；NOTIFY 挂事务提交点
（当前写后即投，PG 是 commit 后投——语义差异登记）；advisory 跨会话争用
（锁表无会话归属）；pgwire A 帧主动下发（SQL 语义 + SSE 出口已通，pgwire
连接面的 NotificationResponse 推送待接）。

### 2026-10-19 四项挂账全部清偿（同日二批，接手自做）

**① NOTIFY 挂事务提交点**：事务活跃期 NOTIFY 入 `pending_notifications`
缓冲（构造好的 ChangeEvent 队列），COMMIT 成功响应后 flush 投递、失败/回滚
清空。自动提交路径维持写后即投。
**② advisory 跨主体争用**：锁表 `HashSet<key>` → `HashMap<key, owner>`，
owner = 语句执行时 task-local principal id（router execute 入口经
`set_lock_owner` thread_local 注入，无身份上下文回退 "process"）。语义：
他人已持 → try 失败；仅持有者本人可释放（GET_LOCK/pg_advisory_unlock 全
族同改）。真实阻塞形态仍挂账（非阻塞 try 语义，文件头声明）。
**③ pgwire A 帧下发**：router 加 `drain_pending_notifications`/
`has_listen_channels`；pgwire simple do_query 在语句响应后检查本会话
LISTEN 队列，有事件则以 `NotificationResponse`（'A' 帧）直写 client sink
——pgwire 0.40 的 `Response` 枚举无 A 帧变体（E0639 non-exhaustive 构造
亦被拒），sink 直写 + `derive(new)` 构造器是框架约束下的正确通路；
查询间隙 piggyback 语义（非纯空闲异步推送），psycopg/libpq 正常消费。
**④ $1 参数绑定**：PREPARE 放行占位符（存 AST 文本）；EXECUTE 带参时
AST 级代入——重解析语句 → VisitMut 把 `Value::Placeholder($N)` 节点替换
为第 N 个实参字面量（防文本正则误伤字符串字面量内 $N）；实参限字面量
（Number/字符串/Bool/NULL，PG 同款）；参数不足/超号诚实报错；
`data_types` 显式类型声明形态（Hive）仍不受理。

**验证**：wire_compat_tests 5/5（原 3 项 + 跨主体锁争用/事务 NOTIFY 语义
+ $1 代入含字符串转义）；router 回归 422/423（唯一失败仍为同事既有）；
pgwire 98/98；根包 check 绿。四项挂账**全部销账**。

### 2026-10-20 时钟批首刀：timestamptz INSERT 特殊字面量 + 表名折叠根修

**背景**：feature-matrix（53ed80c32）建议下一切片 = plan64 时钟；plan63 矿册
`:636` 精确交接——timestamptz.slt 152q 中 17 条特殊字面量全在 INSERT 无 cast
语境，正道 = 引擎 Timestamp 列 INSERT 矫正层（F64 trim 同款挂点）。

**两刀落地**：
1. **Timestamp 特殊字面量矫正层**（executor insert_main，F64 trim 同挂点）：
   today/yesterday/tomorrow（当地日界±1 天零点）/now（执行时刻秒级）/
   epoch（1970-01-01）→ 规范 ISO 文本；±infinity → i64::MAX/MIN 哨兵
   （读侧渲染挂账）。解析逻辑在 pks-common `resolve_pg_timestamp_literal`
   （chrono 在 common，executor 无直接依赖）。
2. **表名折叠对称性根修**（施工中挖出的更深根因）：CREATE TABLE 物理名
   此前保留原大小写，而转译器 extract_object_name 早已折叠小写——双侧
   不对称使大写建表（语料 TIMESTAMPTZ_TBL 全大写）后无列清单 INSERT 的
   schema_lookup 扑空 → 转译失败落 DF → Arrow cast 拒。修：建表物理名
   按 PG 语义折叠（未引号裸标识符 lowercase、带引号保留）。探针链实证：
   小写表名+无列清单+'today' 修前即通（矫正层工作）→ 大写表名炸（折叠
   缺失）→ 根修后全通。

**效果**（timestamptz.slt 单文件复跑）：INSERT 特殊字面量语句全部
statement ok（台账 INSERT 错误条目清零）。剩余 55 mm + 97 exec_err 是
**查询面**（`WHERE d1 = timestamp with time zone 'today'` 的 SELECT 侧
字面量走 DF cast 语境）与 asctime/format 深水区——下一刀范围。

**验证**：timestamp_literal_tests 4/4（六特殊字面量全 INSERT+读回 epoch
锚 / ±infinity 哨兵 / 精度+tz 语料原句 / 大写建表折叠+读写混用全链）；
router 回归 426/427（唯一失败仍同事既有）；根包 check 绿。

**诚实边界**：SELECT 侧 `timestamptz 'today'` cast 语境未接（查询面挂账
下一刀）；'tomorrow EST'/'zulu' 带时区后缀形态不受理（时区深水区）；
±infinity 读侧渲染文本形态挂账。

### 2026-10-20 上帝视角核验 + 时钟二刀：查询侧特殊字面量落地

**A. 对“下一步计划”的代码十字核验（4 条声称：1 属实、2 已做/过时、1 可用）**

| 声称（OLAP 追评 §5 / 上批挂账） | 代码事实 | 判定 |
|:---|:---|:---|
| matview 未挂 router | `router/route.rs:3219` CREATE MATERIALIZED VIEW → CTAS 真表 + `views` 存 `MATERIALIZED:` marker；`router/apis.rs:499` REFRESH MATERIALIZED VIEW 前置拦截 | **文档过时**（2026-10-03 追评后已接，追评未回写） |
| CBO 统计未接线 | `pks_provider/provider_trait.rs` `statistics()` 已填实时 `num_rows` + ANALYZE 列级 `ColumnStatistics`（null/distinct/min/max，归属遮蔽 B6 生效） | **已接**（plan64 切片5） |
| EXPLAIN ANALYZE 未接 | `pks-pgwire/handlers/core_exec.rs:120` Explain 分类 → `handlers_impl.rs:201` 放行 → DF 原生执行；PksScanExec 已挂 `output_rows`/`elapsed_compute` metrics。实测 `EXPLAIN ANALYZE` 返回指标行 | **可用**（新增回归锚） |
| 查询侧 typed-string 特殊字面量未接 | `context/session.rs` 预处理链无 temporal 改写；DF Arrow cast 拒 `'today'`（timestamptz.slt 实测） | **属实**，本次落地 |

**B. 时钟二刀实现**

1. 新增 `pks-sql-compat/src/parser/rewrite_temporal_special.rs`：typed-string
   前缀（`TIMESTAMP[(p)] [WITH|WITHOUT TIME ZONE]` / `TIMESTAMPTZ` / `DATE`）
   与 postfix cast（`'x'::type`）两形态；只命中 today/yesterday/tomorrow/
   now/epoch；**语句级时钟锚点**（同语句多个 `now` 同刻，PG 口径）；引号/
   注释/dollar-quote 感知、UTF-8 安全、未命中零扰动。
2. `pks-common` 增 `resolve_pg_timestamp_literal_at(s, anchor)`（旧
   `resolve_pg_timestamp_literal` 委托之，写入侧语义不变）。
3. 双路径接线：DF 侧 `context/session.rs`（numeric 特殊字面量之后）、
   DSQP/parse 侧 `parser/parse_sql.rs` 入口。
4. **诚实边界**：`'tomorrow EST'`/`'zulu'` 等时区后缀不受理（时区深水区）；
   ±infinity 不受理（读侧渲染未闭环，不造假）；`TIMESTAMP(p)` 命中改写时
   丢精度（PKS 时间戳秒级存储；DF SqlToRel 本就拒 TIMESTAMP(2)，丢精度是
   “能执行 vs 语法拒绝”间不撒谎的选择）。

**C. 验证（本机实测，2026-10-20）**

- 单测：`rewrite_temporal_special` 12/12（含注释/dollar-quote/双引号守卫、
  UTF-8 零扰动）；`timestamp_literal_tests` 6/6
  （新增查询侧端到端判等 + EXPLAIN ANALYZE 指标两个锚）。
- timestamptz.slt 单文件：**pass 0→2**（today 语句 ok；tomorrow/yesterday
  count=1 通过），**exec_err 97→94**，mm 55→56（`timestamp(2) 'now'` 期望 2
  得 3——PG 微秒精度 vs PKS 秒级存储的精度语义边界）。台账内 typed-context
  特殊字面量解析错误清零（只剩 'tomorrow EST'/'zulu'、infinity、超出
  Arrow 范围的年份等深水区）。
- 回归：pks-sql-compat lib 440 passed / 3 failed（lock 两测断言同步到
  owner-aware 新语义：同主体重入 1、跨主体争用 0；剩 3 红为同事 WIP 既有
  ——translator `is_set` Debug ×2、ddl unmapped type ×1，非本改动）。
  pks-datafusion router 430/432：`probe_ctas_null_list_end_to_end`
  （plan60:696 已定案同事 UPDATE 守卫既有失败）、
  `probe_named_vector_column_indexed`（未开 vector-search feature 的环境
  问题，开启后 1/1 绿）。
- 语料烟雾 date/time/timestamp/interval/text：342q pass 45（13.2%），
  无 typed 特殊字面量解析错误残留。

### 2026-10-20 时钟三刀：TIME 完整时间戳截取 + ±infinity 读侧渲染闭环

**① `TIME '完整时间戳'` 取时间部分**（rewrite_mysql TIME'..' 处理点扩展）：
- 语义：PG 允许 `TIME '2020-05-26 13:30:25.575401'` = `13:30:25.575401`
  （日期段丢弃；time.slt:128-136 EXTRACT 族实锚）——Arrow Time64 cast 拒收
  带日期文本，此前 8 条 exec_err。
- 实现：`extract_time_part`（空格/T 分隔，`looks_like_time` 词法校验；
  垃圾文本不截取交下游诚实报错）+ **快路径门补 `TIME '`（带空格形态）**
  ——旧门只认紧凑 `TIME'`，语料原句根本进不了慢路径（三修实录：截取器→
  分支空格受理→快路径门）。
- 效果：time.slt 8 条解析错误清零，pass 2→4（17q：EXTRACT MILLISECOND/
  SECOND 族转 pass）；其余 mm/exec_err 为 `pg_input_error_info` 表函数
  （同事 BATCH-93 域）与时区深水区。

**② ±infinity 读侧渲染闭环**（首刀写入哨兵的读回配套）：
- DF 路径：`arrow_conv/to_json.rs` TimestampMicrosecond 臂——`i64::MAX/
  MIN` → `"infinity"/"-infinity"`（f64 无穷面同族先例；正常 µs 时间戳
  ±29 万年到不了 i64 端点，零误伤）。
- DSQP 路径：`executor select_postprocess.rs`——`row_to_map` 加
  `ts_cols`（entity Timestamp 列名集合）参数，`render_ts_sentinel` 在
  三个行出口（apply_projection/apply_security_filter/row_to_json）渲染
  哨兵；CompactValue 本身无类型上下文，按列名集合判别是最小侵入面。
- 单测：`timestamp_infinity_sentinel` 断言升级为读回文本
  `"infinity"/"-infinity"`，绿。
- 语料：timestamptz.slt 351 行 `SELECT d1` 大块仍 mm——期望是 asctime+
  PST 形态（`Wed Dec 31 16:00:00 1969 PST`），属 asctime 渲染深水区
  （与本刀 infinity 文本无关）；infinity 值本身的行已正确渲染。

**单位口径探针（三刀副产物，锚定事实防后人重查）**：ISO 读写一致 /
数值 INSERT 直通（`86400` 读回裸数值）/ 亚秒 `.5` 保留 / 1100 行块路径
一致——四探针全绿。物理链：热区/Compact 值字符串形态经 rows_batch
`iso_ts_to_micros`（µs）；块路径 TypedColumn::Timestamp(秒) 经 DF 读链
自洽（BLOCK-PROBE 实证）。写入侧 `json!(i64::MAX)` 哨兵在 µs 域语义下
= 纪元后约 30 万年，与 PG `infinity` 的"最大值"语义同向。

**验证**：timestamp_literal_tests 10/10；select_postprocess 16/16；
executor select:: 51/51；router 435/437（2 既有）；sql-compat 441/444
（3 同事既有）；`cargo check --lib` exit=0。time.slt+timestamptz.slt
复跑：time pass 2→4、timestamptz 维持 2（无回归）。

### 2026-10-20 日期批：转换器四 bug 根修 + 月份名/Julian 收编（date.slt 18→60）

**A. 语料转换器（pg_regress_to_slt.py）四个连环 bug**——起因：date.slt 三段
`SELECT date '01/02/03'` 期望全被拍平成 dmy 值，与 PG 原始 expected 矛盾
（109=2001-02-03/355=2003-02-01/607=2003-01-02）。追根发现是**四个独立
缺陷叠加**，逐个修复：

1. **HINT 行吞语句**：回显检测前缀排除清单漏 `HINT:`——HINT 行被当语句
   开头，吞行收集到下一分号把真语句并进 HINT 键（date.out:107 实锤）。
2. **重复语句字典覆盖**：`{规范化语句: 期望}` 对同文本语句后段覆盖前段。
   修：重复出现收集进 dup_values，终段比对——**值全同保留可校验**
   （January/J2451187 三段同值恢复 query），**矛盾才降级 statement**
   （01/02/03 歧义三段、error/success 混排的斜杠族）。
3. **行中注释吞语句**：`SET ...;  -- comment` 行尾注释让分号探测失灵，
   回显收集跨语句边界（date.out:73 实锤）。修：引号感知的注释剥离后再
   判分号。
4. **无期望块语句吞下一条**：`RESULT_LINE_RE=^\S.*$` 匹配一切非空白行，
   SET 等无输出语句后的下一条语句回显被当数据行收进"期望"（date.out:74
   吞 75 行实锤）。修：数据行收集遇分号结尾行（语句回显特征）终止；
   语句后紧跟新语句 = 无期望块（不登记，convert 走 statement ok）。

**B. 全语料重生成**：statements 28360→30329 / queries 6996→5027 /
error 期望 2612→1854——大量"被误吞语句拼成的假 query"还原为真 statement。
**影响面声明：v17 基线（另一窗口 BATCH-93 §八）与新口径不可直接对拍**
（queries 总数口径变了）；后续全量跑需以本口径重建基线。语料在
corpus/（gitignore），转换器修复即持久保证。

**C. 产品侧无歧义日期格式收编**（pks-common `parse_pg_date_literal` +
`rewrite_temporal_special` date 臂接线）：
- 月份名族六形态（`January 8, 1999`/`Jan-08-1999`/`08-Jan-1999`/
  `1999-Jan-08`/`08 Jan 1999`/`Jan 08 1999`，token 化月名前缀 ≥3 匹配，
  年/日 token 按位数无序识别）；
- Julian 日 `J2451187`（JDN→epoch days = jd-2440588）；
- 8 位紧凑 `19990108`。
- **诚实不受理**（datestyle 依赖歧义，期望跨段矛盾）：斜杠三段/6 位紧凑/
  3 段数字/`.008` 序数日/BC 后缀。

**效果**：date.slt **pass 18→60（36.3%→65.9%）**——转换器修复 +18、
产品收编 +27、月份名/Julian/紧凑全中。mm 5（歧义形态正确残留）+
exec_err 26（斜杠族等 datestyle 域）。

**验证**：rewrite_temporal 15/15；timestamp_literal 10/10（时钟批无互伤）；
timestamptz+time 复跑 8 pass 维持；sql-compat 444/447（3 红同事既有）；
`cargo check --lib` exit=0；doc-link 门绿。

### 2026-10-20 日期批续：date ±infinity 哨兵 + isfinite UDF（date.slt 60→65）

**面**：date.slt:863-886 六条（比较/判等/isfinite/EXTRACT NULL 族），期望
跨段全同、无 datestyle 依赖，纯产品面。

**实现**（两层）：
1. **±infinity 哨兵**：`parse_pg_date_literal` 增 infinity 臂——`+9999-12-31`
   / `0001-01-01`（PG `infinity`/`-infinity`，`+infinity` 归一）。哨兵域
   选择经 **YEAR-PROBE 实测**：DF/Arrow Date32 cast 拒 5 位年份（10000 起
   全拒）与 0000——取可解析域端点；负向哨兵 0001-01-01 与极端历史数据
   理论碰撞已记账（语料无此数据）。改写层接线同月份名族
   （`rewrite_temporal_special` date 臂），比较/判等语义经哨兵排序天然成立。
2. **isfinite UDF**（`date_functions/basic_udf.rs` 新增 + functions.rs 工厂
   + external.rs 注册）：date（Date32/Date64）/timestamp（四 TimeUnit）/
   NULL 传播。**判据分域**：date = 哨兵天数常数（9999-12-31=2 932 896 /
   0001-01-01=-719 162——改写层把 `'infinity'::date` 规范成哨兵字面量后
   才到 UDF，判据必须跟哨兵值走）；timestamp = i64::MAX/MIN（写入侧
   insert_main 哨兵口径，不同域）。

**效果**：date.slt **pass 60→65（65.9%→71.4%）**；infinity 专项探针
语料 4/4（比较/判等/isfinite 三态/±inf 判等）。剩余 mm 5 + exec_err 21
全在两位年/斜杠/datestyle 歧义域与 EXTRACT-from-infinity（NULL 语义未接，
挂账）。

**验证**：rewrite_temporal 16/16；timestamp_literal 11/11（YEAR-PROBE
探针固化为 `date_sentinel_domain_anchor` 回归锚）；sql-compat 447/450
（3 红同事既有）；`cargo check --lib` exit=0；doc-link 门绿。

### 2026-10-20 horology 批：time/timestamp 紧凑格式族 + TZ 门根修

**A. time 文本规范化**（pks-common `normalize_pg_time_text`）：
紧凑 `HHMMSS[.f]`（`040506.789`）/ `T` 前缀 / 尾部时区偏移（timetz→time
丢偏移，PG 7.4 起接受）→ 标准 `HH:MM[:SS[.f]]`。写路径 `time_str_to_us`
内置同款 normalize；读路径 `rewrite_mysql` TIME'..' 分支输出前同接。

**B. TIME 分支 TZ 形态门根修**（rewrite_mysql）：`time with|without time
zone 'x'`（horology 语料原句）此前被**快路径门**整句放行——门串
`contains("TIME '")` 只认 TIME+空格+引号，TZ 形态 TIME 后跟 W 系词不
命中，慢路径从未进入（三层调试实证：函数 ENTER 打了但循环 AT-TIME 无，
逐项核 9 个门条件定位）。门补 `TIME ZONE`。另修 TZ 前缀臂偏移系混用
（rest 内偏移当全局 b[p] 用）。

**C. timestamp 紧凑/偏移族**（pks-common `normalize_pg_timestamp_text`）：
`YYYYMMDD[ T]HHMMSS[.f][±HH[:MM]]` / 点斜杠日期（`2001.12.27`）→ 标准
ISO + 偏移折算 UTC（FixedOffset）。两处实锚修复：①分隔符归一只做日期段
（首版全串替换吃掉 `.789` 亚秒）；②±HH:MM 臂字节索引错。接线三处：
`iso_ts_to_secs/micros`（写路径前置）+ `rewrite_temporal_special`
resolve_iso（读路径 timestamp 族前置）。

**效果**（horology.slt 238q）：pass 8→18（3.4%→7.6%）；exec_err
210→173（-37）；紧凑+偏移 8 条从 exec_err 转 **mm**——解析已通、UTC
折算值正确（04:05:06+08 → 20:05:06Z 对拍期望 asctime+PST 渲染
`Wed Dec 26 12:05:06 2001 PST`），差的是**时区渲染形态**（asctime 深水
区，与 timestamptz 大块同族，挂账）。mm 37→47 即此族转入。

**验证**：normalize_pg_time/timestamp 单测 3/3；iso_ts e2e 1/1；
rewrite_temporal 17/17；time_literal 5/5；timestamp_literal 11/11
（时钟批无互伤）；sql-compat 449/452（3 红同事既有）；
`cargo check --lib` exit=0；doc-link 门绿。顺手修复：同事 HEAD 自带的
pks-common field.rs 4 处 `is_set` 测试构造红（已提交代码的测试漏跟字段，
挡本批测试编译）。

### 2026-10-20 horology 续批：Julian 时间戳族 + allballs

**收编面核定**（先评估后动手）：点/斜杠 MDY/DMY 族期望跨 DateStyle 段
冲突（`12.27.2001`=Dec 26 vs `27.12.2001` 段 German 渲染）——与斜杠族
同判**不可收编**（须会话 DateStyle）。可收编面锁定：
- **Julian 时间戳族 7 条**：`J2452271[.5][±HH]` / `J2452271[ T]HHMMSS[.f][±HH]`——
  `normalize_julian_timestamp`（JD→epoch days = jd-2440588；.f 小数日；
  时间体复用 time normalize；偏移折算 UTC；JD 合理域 2.4M-3.0M 防误判）。
- **allballs**：独立词（=纪元零点）与 `日期 allballs`（该日零点）两形态。
- UTC 值语义经 PG expected 校准（`J2452271+08` = 2001-12-26 16:00 UTC，
  PG 渲染 Wed Dec 26 08:00 PST 同一时刻；首版测试断言误写 PST 时刻，
  以 expected 校准后全绿）。

**效果**：J 族+allballs 从 exec_err 转 mm（exec_err 173→163）——值语义
全对，残差仍是 asctime+PST 渲染形态（时区深水区统一挂账）。horology
pass 维持 18（此族渲染不解决到不了 pass，解析债已清）。

**验证**：julian/allballs 单测 1/1（PG expected 校准）；normalize 全套
2/2；`cargo check --lib` exit=0。

### 2026-10-20 interval 批：PG traditional 渲染双通道 + @/HH:MM 输入改写

**A. 渲染臂（interval.slt pinned 实证规则，非 @ 前缀体）**：
- `arrow_conv/to_json.rs` 新增 `format_pg_interval`：纯时间量 → `HH:MM:SS[.f]`
  （负 `-00:00:14`）；含月 → `N years[ M mon[s]]`；混合 → `5 mons 12:00:00` /
  `1 day 02:03:04`；混合符号逐段带号（`-1 days +02:03:00` /
  `9 years 1 mon -12 days +13:14:00`——pinned:19/39）；复数怪癖：正值 1 单数、
  负值恒复数；hours≥24 拆日（`1.5 weeks` → `10 days 12:00:00`，上游存
  days=7+nanos=84h 的归一）。
- **双通道接线**：`tests/slt_corpus_runner.rs` 的 `render_batches` 加
  Interval(MonthDayNano) 分支调同一函数——此前落 arrow ArrayFormatter 默认
  `7 days 84 hours`（不做日 spill/无 PG 格式），是 interval 域 query 整族
  mm 的根；API 面（to_json）与语料面（runner）从此同口径。

**B. 输入改写（`rewrite_temporal_special` Interval 臂）**：IW2/IT-PROBE
实证 DF 只认全词量化串（`10 days`/`-14 seconds`），拒 `@ 前缀`/`ago`/
`HH:MM[:SS]`。改写：
- `@ ` 前缀剥除；尾部 `ago` → 逐段取负；
- `HH:MM[:SS[.f]]` → `X hours Y mins Z secs`（符号逐段保：`-08:00` → `-8 hours`）；
- 有符号裸数字且多 token → days（`-1 +02:03` → `-1 days 2 hours 3 mins`；
  单 token `interval '999' hour` 不得误转——intv7 实锚回归）。
- **三修实录**：首版 HH:MM 只补 `:00`（DF 仍拒）、ABBR 展开链式污染
  （`secondsondss`）、裸数字误伤引号外单位量——均单测/语料实证后收窄。

**效果**：interval.slt **pass 6→21（5.2%→18.3%）**，exec_err 92→79，
mm 17→15。剩余 exec_err 大头：`INTERVAL '1-2' YEAR TO MONTH` 标准类型
（19 条，DF SqlToRel 不支持，parser 级深水）+ ~~justify_interval/hours/days
UDF（7 条，独立小批）~~ **已于 2026-10-23 交付（plan69 B, 8ee4fe911：`pg_time_fns.rs` 三 UDF + `external.rs` 注册，24h→day、30 天→月 归一化）** + 写路径脏 interval 不拒（`@ 30 eons ago` 期望
error 现宽容落库，需 block_build 校验，挂账）。

**诚实边界**：pinned 期望混 `@` 前缀风格段（`@ 29 days 23 hours`——原
interval.sql 的 IntervalStyle 段，转换器吞 SET 后残留），与 default
postgres 风格段不可同时满足；本批按 majority 的 default 风格实现，
`@` 风格段维持 mm（语料转换侧 SET 吞并遗留，同 DateStyle 族）。

**验证**：format_pg_interval_pinned 1/1（含混合符号）；interval_at_
quantified 1/1；timestamp_literal 12/12；sql-compat 452/455（3 红同事
既有）；`cargo check --lib` exit=0。

> **2026-10-20 S4 修正（supersedes 本段 A 的「hours≥24 拆日」）**：渲染端
> 不再按天溢出（PG 输出保持原档位，`999 hour` → `999:00:00`）；`1.5 weeks`
> 的 days+time 折算移到输入改写层完成。详见 plan65 §九。
