# plan63：pg-regress 语料收编——共享 catalog 根修 + 类型/函数分批

> 状态：**进行中**（2026-10-12 立项；批 A 共享 catalog 已收口=pgregress-v13 现行口径；批 B pg_catalog 接线 WIP 见工作区 pg_catalog_ext.rs；批 C ENUM 臂 WIP 见工作区 enum_functions.rs；**权限臂已收口——CREATE/DROP POLICY 语句桥全链路落地 BATCH-78（2026-10-16），router 9 项+engine 钩子链 5 项测试全绿**，§四.115 行"RBAC/对象体系不为语料分改产品"语义不变：本批按产品需要立项，非为语料分）
> 基线：v6 全量账本（2026-10-10，208 文件 / 187.3s，`target/slt-ledger-v5-pg-regress/`，unix 1791624259——**目录名带 v5 但内容即 plan60 §9.3.12 的 v6 口径**，命名错位防迷路注记）：
> queries 8,621 → pass 429 = **4.98%** / mismatch 1,318 / exec_err 6,873；statements 22,487 → ok 11,768 / err 10,623。
> 上游：plan60 §9.3.12（"维持诚实低分不动"结论）、plan62 F-01（JSONB 族已立项）。本计划 = 该结论的修正与展开，与 plan62 分工边界见 §二批 C。

## 〇、立项依据：v6 归因对账（Top30 印象 → fingerprints 全量聚类）

plan60 §9.3.12 归因"主体 = PG 专有类型面 + 系统表 + 专有函数族"。本次（2026-10-12）对同一账本
fingerprints **全量**（17,496 条 err 指纹 = stmt_error 10,623 + query_exec_error 6,873，非 Top30 抽样）
按能力域重新聚类，**修正一处：最大单项杠杆不是类型面，而是 fixture 级联**——runner 会话模型与语料语义相反。

| 能力域 | err 指纹量 | 占比 | 备注 |
|---|---|---|---|
| fixture 级联（用户表 not found 2,143 + UDTF not found 761） | 2,904 | 16.6% | 259 唯一表：tenk1 308 / int8_tbl 207 / int4_tbl 113 / onek 80 / inet_tbl 66…；UDTF：check_estimated_rows 380 / pg_input_error_info 103 |
| 解析/DDL 面 | 4,659 | 26.6% | 见 §一批 E 细分 |
| 函数面（Invalid function，426 唯一） | 2,619 | 15.0% | FTS 350 / jsonb_path 族 250 / jsonb 其他 258 / pg_catalog 系 229 / range 构造 186 / pg_input 115 / 长尾 1,202 |
| 类型面（Unsupported SQL type） | 1,257 | 7.2% | JSON/JSONB 族 542 / jsonpath 182 / FTS 110 / range·multirange 107 / REGCLASS 52 / TIME 40 / money 38 / 散类型 ~286 |
| 系统表 pg_* not found | 640 | 3.7% | pg_class 320 / pg_proc 129 / pg_type 58 / pg_authid 38… |
| 语义/执行杂项 | ~5,417 | 31.0% | 已识别 DML 缺口 1,149（列数不匹配 105 / Inconsistent length 91 / SAVEPOINT 88 / No field 74 / Inserts without source 66 / type_coercion 62 / Insert-on 52）+ regex 编译 66 + timezone 40 + 长尾 |

mismatch 1,318 另计（非 err 指纹；entries 可见 676 条 = 50 条/文件截断口径）：
**bool t/f 渲染 236**（全量外推 ~460）/ **行数膨胀 261**（多与 fixture 级联同根——重复建表插数）/ NaN 30 / collate ~45 / 其他 149。

复算口径（fingerprint 键正则）：`table 'datafusion.public.(X)' not found`、`table function 'X' not found`、
`Unsupported SQL type X`、`Invalid function 'X'`、ParserError/TokenizerError 前缀归类。数字出自 2026-10-12
会话聚类，账本 JSON 与聚类脚本快照在 target/（临时产物，不复存；正则口径足以复现）。

## 一、根因分层（实证锚点）

**A. runner 会话模型与语料语义相反（最大杠杆）**
- `tests/slt_corpus_runner.rs`：`run_file` 每文件 `Runner::new(PksSltDb::new())`，`PksSltDb::new` 每次 `PksDb::open_memory()` 新开内存库。
- PG regress 原生语义 = serial_schedule 全部 .sql **同库顺序执行**；`corpus/pg-regress-slt-norm/00_test_setup.slt`（`00_` 前缀 = 转换器已做字母序置顶）建的 tenk1/onek/int8_tbl/int4_tbl 供后续 200+ 文件共用。
- 现状：文件结束库即丢弃 → 2,143 条用户表 not found + float4/float8_tbl 类行数膨胀 mismatch（17 行 vs 期望 5 行 = 多文件重复建插）。
- 与 mysql-mtr 是**镜像问题**：mtr 语料按"每文件独立会话"设计、我们批跑共享（残留冲突，用户矩阵已识别）；pg-regress 按同库设计、我们隔离。两侧都要**语料根级开关**，不是二选一。

**B. 类型面（"硬骨头"主体，分三层）**
- 建表层已通：`crates/pks-sql-compat/src/translator/type_map.rs` 已映射 JSON/JSONB → FieldType::String（含 name/oid/path/GEOMETRY 族先例）——CREATE TABLE 含 jsonb 列不炸。
- 查询层被拦：DF `convert_data_type` 对 Custom 类型落 "Unsupported SQL type" 兜底（`crates/pks-datafusion/src/router/route.rs` vectorop 段注释实证），`::jsonb` cast 在规划层拒绝 → 542 条。
- 函数层：`crates/pks-sql-compat/src/jsonb_functions.rs` 已 7 UDF；jsonb_set/jsonb_insert 已入 functions.rs 注册表 + `crates/pks-datafusion/src/context/external.rs` 挂载，**但 v6 账本仍报 Invalid function 42 条**——jsonb.slt 语料全是 `'...'::jsonb` cast 前置形态，cast 拒绝先于函数解析（或 v6 exe 水位早于注册），批 C 首验点。
- 既定收编模式 = **AST 改写 + UDF**（route.rs 改写链 df_compat → df_jsonop → df_vectorop → df_decorrelate → df_view_dml），不是引擎原生类型。

**C. FTS**：`crates/pks-fulltext` crate 已存在；语料面 tsearch(357) + tsdicts(77) + tstypes(230) 三文件全灭 + FTS 函数 350 条 + TSVECTOR/TSQUERY 类型 110 条 ≈ 764 query err。

**D. 系统表**：`crates/pks-pgwire/src/pg_catalog.rs` `PgCatalogSnapshot` 已从 entity_graph 构建 pg_type/pg_class/pg_attribute/pg_namespace/pg_operator/pg_proc（sqlsmith 与 show_gateway 在用），**DF 查询路径未注册**（`crates/pks-datafusion/src/context/information_schema_ext.rs` 头注释明示边界："pgwire 路径有独立 pg_catalog 快照"）→ 640 条 pg_* not found。接线问题，非新建。

**E. 解析/DDL 细分**：其余 ParserError 长尾 3,232 / Unsupported statement 474（CREATE POLICY 98 / ROLE 66…）/ CREATE INDEX 表达式形态 393 / DROP 形态受限 210 / ALTER·DROP 扩展 121 / `$$` 函数体 TokenizerError 119 / **CREATE FUNCTION 尸块 110（语料转换器缺陷**：statement ok 块只剩 RETURNS 片段，`00_test_setup.slt` 可见，修在转换器不在引擎）。

## 二、批次设计

### 批 A（P0）：SLT_SHARED_CATALOG 共享 catalog 模式 —— 预估 1-2 天

runner 加**语料根级**开关（env `SLT_SHARED_CATALOG=1`）：共享模式把 PksSltDb 提到 sweep 循环外单实例贯穿全部文件；默认关——mysql/sqlite 线行为零变化。

- 风险与对策：
  1. 表残留冲突（mysql-mtr 镜像问题反向出现）——pg-regress 语料本身按共享设计，DROP/ALTER 即原生语义；真冲突靠台账逐文件对拍暴露后进 SLT_SKIP_FILES，**pg-regress skip 清单独立维护**（runbook 纪律：SLT_SKIP_FILES 按文件名匹配，跨库同名误伤）。
  2. 文件顺序：字母序 + `00_` 置顶已近似 serial_schedule；残余跨文件依赖（ALTER/DROP 时序）复跑对拍兜底。
  3. 内存：208 文件同库累积——起跑过 Cargo 双门内存核算（AGENTS.md），`SLT_BOUNDARY_STATS=1` 盯 free 曲线。
  4. `SLT_RESUME` 断点续跑与共享态的兼容（续跑=新库重放，fixture 文件需强制重跑）——实现时明确语义。
- 验收（v7 全量复跑）：用户表 not found 2,143 → **<300**（残余 = 真缺的表）；exec_err 6,873 → **≤5,500**；pass 429 → **≥800**。

### 批 B（P0）：pg_catalog 系统表接线 —— 预估 2-3 天

PgCatalogSnapshot（或同构轻量版，pgwire 依赖不反向引入则内联构建）注册进 DF 查询路径，覆盖高频表
pg_class/pg_proc/pg_type/pg_attribute/pg_authid/pg_index 的语料查询列。快照新鲜度：共享 catalog 模式下
DDL 后失效重建（批 A 地基正好提供）。

- 验收：pg_* not found 640 → **<200**；sysviews/opr_sanity 类文件不再全灭。

### 批 C（P1）：JSONB/jsonpath 面 —— 预估 1-2 周，与 plan62 F-01 协同

- 首验（半小时）：jsonb_set 42 条悬案——单文件重跑 `corpus/pg-regress-slt-norm/jsonb.slt` 定性（cast 先炸 or exe 水位）。
- cast 改写：`::jsonb` / `::json` → 文本透传（存储层本就 String），df_jsonop 同款 AST 改写扩展；TIME/TIMETZ/money 等散类型同链评估。
- 函数：jsonb_path_query 族 250 条先行（jsonpath 语法子集：.key / [n] / 浅层通配；深谓词 `@.a > 1` 挂账——宁报错不误值）。
- **分工边界：plan62 F-01 管 UDF 本体与 mysql 侧收益；本计划管 pg-regress 侧 cast/类型面与语料验证**。不重复立项。
- 验收：JSONB 族 Unsupported type 542 → **<100**；jsonb.slt（598 query）文件 pass ≥200。

### 批 D（P1）：FTS 对拍评估 → 收编或诚实拒绝 —— 评估 2 天后定

pks-fulltext 能力对拍 PG 英文 FTS 语义（to_tsvector('english',...) 的 stop word / stemming / 位姿）：

- 对得上 → to_tsvector / to_tsquery / websearch_to_tsquery / ts_lexize 四函数收编（350 条大头）；
- 对不上 → 登记诚实拒绝。**先量化再决策**：FTS 三文件 764 query 占总分母 8.9%，拒绝要付出这个代价，写清再拍板。

### 批 E（P2）：解析长尾零碎 —— 按需

CREATE INDEX 表达式形态 393 / DROP 形态 210 / `$$` 函数体 119 / SAVEPOINT 88。CREATE FUNCTION 尸块
110 条登记**语料转换器缺陷清单**（修复在转换器重转语料，不在引擎）。

## 三、里程碑与预期管理

| 批 | 时长 | 累计预期（query pass 率） |
|---|---|---|
| A + B | ~1 周 | **≥15%**（not found 大头消除） |
| C | +1-2 周 | **≥25%** |
| D（若收编） | +1-2 周 | ≥30% |
| 终态诚实预期 | — | **40-60% 封顶**：不收编面（§五）构成硬下限 |

**防"修了没涨分"误判**：批 A 后 not found 消失 ≠ pass 等量涨——查询从"快速报错"变"真值比对"，一部分
转 mismatch（真缺陷暴露，float4/float8 行数膨胀族即前兆）。进度口径看三元组联动（pass↑ / exec_err↓ /
mm 涨后回落），不只看 pass 率。mysql-mtr catalog 修复同款经验。

## 四、风险

1. **共享 catalog 跨文件副作用**（DROP 后重建时序）——台账逐文件对拍定位；skip 清单独立维护。
2. **内存**（208 文件同库累积）——双门核算 + SLT_BOUNDARY_STATS；watchdog 熔断已有台账。
3. **同事 WIP 冲突**——动 runner / pg_catalog.rs 前查 `git status --short` + tasklist（plan25 所有权分区表对照）；本计划开工时同事 pks-vector 测试在跑，纯文档立项零接触。
4. **jsonb_path 深谓词半吊子语义**——浅层子集先行，深层登记诚实拒绝（plan62 §四同款铁律 10）。
5. **账本目录名错位**（slt-ledger-v5-pg-regress 实为 v6）——引用一律带 unix 时间戳锚定，防未来再错位。

## 五、明确不做（勿再入清单）

- **range/multirange 原生类型**（类型 107 + 函数 186 ≈ 293 条）：PG 专有语义深水区，维持 plan60"性价比低"结论；批 A-C 落地后若仍是大头再重评。
- **CREATE POLICY / ROLE / RULE / PUBLICATION 等 Unsupported statement**（474 条）：RBAC/对象体系是独立产品决策，不为语料分改产品。
- **用户自定义类型级联**（testtype1 / rainbow / fullname / testdomain…，依赖 CREATE TYPE ... AS）：DDL 深水区。
- **布尔 t/f 渲染口径**（可见 236 / 外推 ~460 条 mismatch）：SLT 期望是 PG 文本口径（t/f），PKS 按 1/0 是 SQL 标准口径；修 = 渲染层方言开关，波及全部语料线期望对拍——单独立项决策，不夹带。
- **collate / win1252 locale 排序**（~45 可见）：依赖 ICU collation，挂账同 plan60 G-16。
- **大对象 / xml / 几何函数族**：语料低频，收益不抵手。

## 六、执行日志

### 2026-10-12 批 A 落地：SLT_SHARED_CATALOG 共享 catalog 模式

**代码**（`tests/slt_corpus_runner.rs`，编译绿，默认关零行为变化）：
- `PksSltDb::with_db(Arc<PksDb>)` 新构造器；`run_file` 加 `shared_db: Option<&Arc<PksDb>>` 参数，工厂闭包单闭包内分流（两臂各自 `Runner::new` 会 E0308——闭包匿名类型不同）。
- sweep 级 `SLT_SHARED_CATALOG=1` 开关：单实例 PksDb 贯穿全部文件；每文件仍新建 router/DF 会话（表真身在 entity_graph DashMap，`register_all` 会话启动时重拉——catalog 共享、会话态隔离）。与 `SLT_RESUME` 互斥（同设 panic——续跑=新库重放，共享语义下后半段必然大面积 not found 坏账）。
- 小规模 A/B（setup+int8+boolean 三文件）：`int8_tbl` not found 70→**0**，pass 14→40（9.0%→25.6%）。机制实证。

**v7 全量（208 文件，两段拼接）**：
- 段1：131/208 后**内存 watchdog 熔断**（free 6.1GB < 8192MB 门）。曲线：1→50 文件 ~150MB/文件平稳累积（预期），60→70 间 **gin.slt 瞬态尖峰 10.7GB**（20.4→9.7GB，次文件回升——非永久泄漏）。gin.slt 疑点：`select count(*) from t_gin_test_tbl where j @> array[50]` 类数组包含查询在共享模式下真执行（v6 因表缺失快速失败），执行内存失控——**引擎 bug 候选，单独立案**。
- 段2：00_test_setup + 剩余 77 文件独立重跑（fixture 重建，独立新库），78/78 无熔断（free 全程 28GB 级——反证段1 低水位是 gin 尖峰后遗而非持续累积）。

**合并验收（判据三项，诚实判读）**：

| 指标 | v6 | v7 合并 | 判据 | 结果 |
|---|---|---|---|---|
| 用户表 not found | 2,143 | **1,281** | <300 | ❌ 未达（残余构成变了，见下） |
| exec_err | 6,873 | 6,114 | ≤5,500 | ❌ 未达 |
| pass | 429 | **547**（4.98→6.35%） | ≥800 | ❌ 未达 |
| mismatch | 1,318 | 1,958 | （预期会涨） | +640 = 真缺陷按计划暴露 |
| not found 总量 | 2,783 | 1,921 | — | -862；120/304 表完全消失 |

**未达原因（预估偏差，非机制失效）**：立项时把 2,143 用户 not found 全记给 fixture 级联；实际修复后残余 1,281 的主体是**各文件自建表因类型缺口 CREATE 失败**（inet_tbl 66 / money_data 55 / circle·lseg·box·path·polygon·line_tbl ~130 / macaddr_data 17 / enumtest 21 / xmltest 17——`type_map.rs` 无 inet/money/网络几何族/enum/xml 的 Custom 臂 → 建表失败 → 本文件级联）。这恰是批 C 范围的**精确矿位清单**（每加一个类型臂解锁一个文件的全部查询）。另：`ONLY` 关键字被解析成表名（44 条）。
- fixture 级联修复的实锤：int8 12→38 pass、jsonpath 0→32、jsonb 7→31、tstypes 1→4（+55mm）——原 v6 全灭文件开始真跑。
- **跨文件同名冲突实锤**（计划 §四风险 1）：collate.windows.win1252.slt 17→1 pass（-16，mm+22）——其 collate_test1/2/3 与 collate.slt 撞名，共享模式下 CREATE 被 DF `table_exist` 守卫跳过（schema 不同）。处置候选：语料侧改表名 / runner 侧 schema 命名空间，进批 A 后续小批。
- partition_prune.slt 被 oom_guard 中断于 3377 行（statement 级守卫，非 watchdog），该文件账不完整（-3 pass 噪声）。

**判据修订**（下一轮 v8 起）：not found 主口径拆双指标——fixture 级联残余（应趋 0）与类型缺口级联（划归批 C 验收）；pass/mismatch 联动看（批 C 每解锁一个类型臂，pass 与 mm 同涨属预期）。

**结论**：批 A 机制目标达成（fixture 级联消除、120 表复活、+118 pass、+640 真缺陷暴露）；预估阈值两项未达系立项归因颗粒度不足（把类型缺口级联预记给了 fixture 级联）。批 C 提前获得精确矿位清单，排序不变。

### 2026-10-12 批 C-1 落地：type_map.rs PG 专有类型臂第一波

**代码**（`crates/pks-sql-compat/src/translator/type_map.rs`，编译绿 + sql-compat lib 59/59 绿）：
新增 Custom 臂（存储语义全走"文本同构"，同 `path`→String 先例纪律；深语义不夹带）：
- String：inet/cidr/macaddr/macaddr8/money/box/circle/lseg/line/polygon/xml/tsvector/tsquery/pg_lsn/regclass
- I64：tid/xid/xid8
- 依据：v7 矿位清单逐表 grep 建表语句实证（inet_tbl 66 / money_data 55 / 几何五族 ~130 / macaddr 25 / xmltest 17 / test_tsvector 140 级联）。

**14 文件 A/B（共享模式，对拍 v7 同文件）**：pass 4→16、exec_err 1,006→847、mm 56→203。表建起来了，
mm 涨是渲染口径（inet expand() 投影序 / money t-f 布尔渲染，§五已列不做）+ tsearch/tstypes 的 FTS 语义差
（84 条，批 D 范围），值语义未坏。

**v8 全量（五段拼图：identity.slt / privileges.slt 两处单文件内存炸弹熔断 + stats_ext.slt 上下文相关
无声 crash（单文件复跑不复现，堆损坏/深层状态嫌疑），分段补全 208/208）**：

| 指标 | v6 | v7 | v8 | 归因 |
|---|---|---|---|---|
| pass | 429 | 547 | **566** | 4.98→6.61% |
| mm | 1,318 | 1,958 | 2,139 | 真缺陷持续暴露（预期方向） |
| exec_err | 6,873 | 6,114 | **5,858** | |
| 用户表 not found | 2,143 | 1,281 | 958（表数 259→222） | -323；含分段伪影 ~100（见下） |
| pg_* not found | 640 | 640 | 610 | 批 B |

**分段伪影（诚实口径注记）**：五段各带 setup 重建，段边界处"建表文件在上一段"的跨文件依赖断供
（path_tbl/lseg_tbl/polygon_tbl 等本应被类型臂救活仍报 not found ~100 条）——是跑批方式的记账伪影非
类型臂失效（14 文件同段 A/B 已证明该族消除）。单段跑全量无此问题，但内存炸弹未修前单段跑不完。
**v8=6.61% 应视为下界**；类型臂纯净收益以 v7→v8 同文件 A/B（pass +12、exec_err -159、mm +147）为准。

**内存炸弹族登记（独立专项，不阻塞本计划；四案全部"共享模式首次真执行暴露"）**：
1. gin.slt：`j @> array[50]` 类数组包含查询，瞬态 10.7GB（v7 段1 实测；v8 复跑时未复现同位置——起点内存更低改变了触发路径，更支持"执行内存失控"定性）；
2. identity.slt：GENERATED/IDENTITY 列相关语句，12.1GB→208MB（v8 段1，文件中断于 itest16 建表前）；
3. privileges.slt:501：多语句粘连块含 `INSERT INTO atest1 SELECT 1, b FROM atest1`（自引用 INSERT SELECT，自读自写无限循环嫌疑），14.8GB→631MB（v8 段2）；
4. stats_ext.slt：v8 段3 于 31/68 处进程无声退出（exit 1，无 panic 文本，free 全程 26GB 平稳），**单文件复跑干净**——上下文相关（长链路共享库累积态），堆损坏/深层状态候选。
共性：这些语句在 v6（每文件新库、表缺失快速失败）从未真执行过；共享 catalog 让它们第一次跑进执行器。
watchdog/oom_guard 双守卫全部按设计工作（保住了机器，无黑屏）。

**复现定性补充（2026-10-12 深夜，四轮最小复现）**：privileges.slt:501 块的逐形态最小化（自引用
INSERT SELECT / UPDATE 自引用 / IN 子查询 / FOR UPDATE / COPY FROM stdin 带 \. 终结符）**单独全不炸**
——且自引用 INSERT 语句快照语义正确（3+3=6，无 Halloween 问题）；带 setup 的 privileges 单文件复跑也
3.1s 干净。**定性修正：privileges 与 stats_ext 同属"跨文件累积态触发"**（需多文件组合复现，单语句无罪）；
gin/identity 仍倾向单文件可复现方向。累积态二分成本高（每轮 5-10min × 多轮），登记收案不阻塞主线。
（最小复现脚本已清理；五形态与期望值记录于本段，足以重建。）

### 2026-10-12 批 B 落地：pg_catalog 裸名接线（8 实体表 + 25 空表族）

**代码**（新增 `crates/pks-datafusion/src/context/pg_catalog_ext.rs`；挂点 `session.rs::register_all` 每条 SQL 前；`context/mod.rs` 声明。编译绿）：
- **裸名注册**：语料查询全是 `FROM pg_class` 形态（无 pg_catalog. 前缀，v8 报错前缀 `datafusion.public.pg_class` 实证），直接以裸名 MemTable 注册进 catalog。不做 search_path 半吊子（schemas.rs 作用域边界纪律）。
- **每 SQL 现算重建**：register_table 替换语义强制新鲜，共享 catalog 下 DDL 后目录自动对齐；entity_graph 规模（数百行）重建毫秒级。
- **oid 文本同构**：oid/attrelid/indrelid 等用 Utf8 载实体名——语料 join `pg_class.oid = pg_attribute.attrelid` 与谓词 `attrelid = 'tbl'::regclass` 在文本域同时成立（数值域两头接不上）。牺牲"oid 是整数"细节换 join/谓词语义保真。
- **8 张实体表**（pg_class/pg_attribute/pg_namespace/pg_type/pg_proc/pg_index/pg_constraint/pg_authid）：从 entity_graph 现算；列集按语料实际查询列 grep 实证（smoke 缺列清单二轮补齐 proargtypes/typelem/typinput 等 17 列）。pg_proc/pg_authid 空表（无函数/用户目录——诚实 0 行）。
- **25 张空表族**：join 型目录（pg_cast/pg_am/pg_range/pg_depend…）空表保 join 不炸；sysviews 运行时视图（pg_locks/pg_settings/pg_timezone_abbrevs…）空表使 `select count(*) >= 0` 断言成立。

**v9 两段全量（208/208，v8 需五段 → v9 两段，分段伪影相应缩小）**：

| 指标 | v6 | v8（五段） | v9（两段） |
|---|---|---|---|
| pass | 429 | 566 | 563（6.61% 持平） |
| mm | 1,318 | 2,139 | 2,134 |
| exec_err | 6,873 | 5,858 | 5,821 |
| 用户表 not found | 2,143 | 958 | 956 |
| **pg_* not found** | 640 | 610 | **124（-80%）** |

- pass 持平的解读：目录查询从"报错"换挡到"真值比对"（mismatch 口径），符合批 B 定位——它是后续语义收编的**前置地基**（表名能解析，语义面才轮得到被修）。
- 残余 pg_* Top：pg_indexes 17 / pg_amop 14 / pg_trigger 10 / pg_enum 8 / pg_opclass 8 / pg_roles 8——下波候选（视图类 pg_indexes/pg_views/pg_roles 需索引/视图元数据投影；amop/opclass 是 AM 子目录，语料低频可挂"收编性价比低"）。

### 2026-10-12 批 E-1 落地：check_estimated_rows UDTF（最大单项 380→0）

**代码**（新增 `crates/pks-datafusion/src/check_estimated_rows_table_fn.rs`；`lib.rs` 声明 + `ctor.rs` UDTF 注册链接入。编译绿）：
- PG 语义：输入 SQL 字符串返回 (estimated, actual) 行数对拍。PKS 无扩展统计估算器——**恒等估算器口径**（estimated≡actual）：语料期望估算==实际的 37 对直接通过；测统计改进效果的 309 对诚实转 mismatch（actual 列真实，好于整条报错）。
- 子查询执行：`args.session()` 拿 SessionState → 独立线程 + current_thread runtime `block_on`（read_arrow 同款纪律，tokio worker 嵌套 block_on 非法）→ `SessionContext::new_with_state` 包装后 `.sql()`（SessionState 无便捷 sql；execute_logical_plan 在 DF55 是 2 参签名且仓内无先例，包装法最稳）。内层 `ONLY` 剥除（继承表限定符，同批 C 外层处理口径）。
- **v10 四段全量**：`check_estimated_rows` 指纹 380→**0**；stats_ext.slt statement ok 141（此前全灭）。
- **连带发现（$$ 尸块毒化链）**：stats_ext:541 起 `$$;` 尸块（plpgsql DO 块被转换器切碎的残片）TokenizerError 毒化整个粘连块 → ndistinct 表建不出（91 条 not found）→ UDTF 内层查空 → got[0 0]。**归语料转换器缺陷**（与 CREATE FUNCTION 尸块 110 条同族，§一批 E 登记过）——修在转换器重转语料，不在引擎。
- v10 总账：pass 557（6.52%，与 v9 持平——收益在 stmt 口径与 exec_err 降，query pass 释放被 $$ 尸块卡住）；exec_err 5,821→5,780；mm 2,134→2,211（97 条为 got[0 0] 尸块级联）。
- **fast_default.slt 新瞬态尖峰**（19.4→11.0GB，次文件回升）：与 gin/identity 同族但**跨 v 版触发点漂移**（v7@gin、v8@identity/privileges、v10@fast_default）——修正炸弹族定性：不是确定性单文件炸弹，是**低水位下随机文件触发的大额瞬态分配**（分配器/DF 内存池行为），专项排查应从"复现单文件"转向"内存水位监控 + 分配溯源"。

### 2026-10-12 批 E-2 落地：$$ 尸块吞吐 + 粘连块拆离（runner 预处理）

**代码**（`tests/slt_corpus_runner.rs`，编译绿）：
- `is_dollar_quote_corpse` / `strip_dollar_quote_corpse` / `split_top_level_statements`（引号/注释感知顶层分号状态机）：纯尸块（闭合式 `$$ body $$ language...` / 开放式只剩收尾符）整块 skip 不计分母；粘连真语句剥 `$$;` 前缀后按顶层分号拆多条，克隆原 Statement 记录（expected/conditions/loc 继承）**插队执行**。
- **消费顺序教训**：`rec_iter.next() or_else(queue)` 的迭代器优先序让拆出 DDL 滞后于后续原语料查询（corpse_split_test.slt 最小复现：corpse_tmp not found）——修正为 **queue 优先**（拆出语句必须紧跟母语句位次，后续语句才看得见其 DDL 副作用）。
- 预处理位置在 `match rec` 循环头（孤儿条件剥离之后），顶级 SQL 永不以 `$$` 开头——误伤面为零。

**v11 四段全量（208/208）**：

| 指标 | v6 | v10 | v11 |
|---|---|---|---|
| pass | 429 | 557 | 562 |
| mm | 1,318 | 2,211 | 2,308 |
| exec_err | 6,873 | 5,780 | **5,701** |
| stmt_ok | 11,768 | 12,509 | **12,509** |
| TokenizerError 残余 | 119 | 119 | **58** |
| ndistinct not found | 91 | 91 | **0** |
| 用户表 not found | 2,143 | 1,060 | **985** |

- 机制计数：split 7（粘连拆分）/ stripped 2（剥前缀单语句）/ skip 13（纯尸块吞吐）——smoke8 口径；ndistinct 级联全消（91→0），stats_ext exec_err 250→160（-90），代价是 90 条转 mm（估算对拍真跑出 actual 值）。
- TokenizerError 残余 58 条：`$$` 尸块在 statement 块**中间**（前导真语句+尸块尾）的形态不进预处理（is_dollar_quote_corpse 只判块头）——下一波可扩"块内 dollar-quote 段剥除"，与"块级预拆真实拆分"（上注：块级预拆拼回仍是整条喂 router）一并评估。
- **方法论注记**：尸块根修在语料转换器（重转），runner 预处理是消费侧兜底——两层都值得做（转换器修后 runner 兜底自然空转，无害）。

### 2026-10-12 批 E-2b 落地：多语句粘连块逐条隔离执行（"一条拒整块死"根修）

**背景**：run() 块级预拆只过滤吞口目标（SET/PRAGMA），其余**拼回整条**喂 router——粘连块内一条不支持语句（如 `DROP FOREIGN DATA WRAPPER`）ParserError → 整块死，同块后续 DDL 全部陪葬（join_hash.slt 实锤：v10 stmt ok 仅 35）。

**代码**（`tests/slt_corpus_runner.rs`，编译绿）：块级预拆产出 ≥2 条时置 `glue_parts` 标记，执行段改**逐条隔离执行**——每条单独走 `router.execute`，首错记录返回（台账定位直指根因）但**先执行完剩余再返回**，DDL 副作用保留；全过则取末条结果形态（SLT 比对的是块尾 SELECT）。

**A/B**：privileges stmt ok 239→243（+4）；join_hash 35→157（**+122**，多语句粘连重灾文件复活）；stats_ext 零变化（其粘连块全被批 E-2 预处理拆走，符合预期）。

**v12 四段全量（208/208）**：

| 指标 | v11 | v12 |
|---|---|---|
| pass | 562 / 6.56% | **577 / 6.69%** |
| stmt_ok | 12,509 | **12,818（+309）** |
| exec_err | 5,701 | 5,663 |
| 用户表 not found | 985 | 959 |

**会话累计（v6→v12）**：pass 429→577（**4.98%→6.69%，+34.5%**）、exec_err 6,873→5,663（-17.6%）、stmt_ok 11,768→12,818、用户表 not found 2,143→959（-55%）、pg_* not found 640→134（-79%）。

**Top 榜位移（下波矿位）**：SAVEPOINT "no active transaction" 121 条浮出（transaction.slt 系粘连块里的 BEGIN 被 SET 吞口吃掉后 SAVEPOINT 裸奔——**吞口副作用**，收窄吞口或粘连块内保留 TRANSACTION 语义可解）；CREATE INDEX ParserError 397 / DROP 形态 218 / jsonb_path_query 137 / functional_dependencies not found 116（stats_ext 又一毒化链）仍是大头。

### 2026-10-12 批 E-2c：slt_ext 子串误杀根修（FUNCTIONAL 表名被吞）

**SAVEPOINT 121 条定性（挂账不修）**：combocid.slt 等文件头**没有 BEGIN**——PG 回归 .sql 按 psql -1（单事务模式）跑，隐式事务包裹全文件，转换器没转出。SAVEPOINT 在无事务时报错是引擎**故意的产品语义**（dispatch_txn_route_tests.rs:271 测试契约断言），不能为语料分硬改（"测试是产品行为的契约"纪律）。根修 = 语料转换器补 BEGIN/COMMIT 壳，与 `$$` 尸块同入转换器缺陷清单。

**functional_dependencies 116 条根修（落地）**：`tests/slt_ext/mod.rs::is_duckdb_dialect_ddl` 的裸 `contains(" FUNCTION")` 把 `CREATE TABLE functional_dependencies` 误判成 `CREATE FUNCTION`（子串匹配 ` FUNCTIONAL` 前缀）→ 吞成 no-op → 116 条 table not found 级联 + INSERT/索引全灭（stats_ext:1179 实锤）。修为**词边界匹配**（`contains_kw_word`：` FUNCTION` 后须空白/`(`/`;`/行尾）。A/B：fd 错误 118→**0**，stats_ext exec_err 160→46（-114）、pass 0→6、mm 187→295（估算对拍继续释放真值）。DuckDB 回归抽查（test_simple_macro 等 3 文件）：真 MACRO 仍吞、无新增失败形态。新增 2 个回归锚测试（`functional_dependencies_table_not_swallowed` / `create_macro_and_function_still_swallowed`——防收窄过度与防误杀双向钉死）。slt_ext 12+2 单测绿（注：末轮全量编译被同事 pitr.rs 中间态 E0308 暂挡，单元级已验证）。

### 2026-10-12 批 E-2d：继承表 ONLY 限定剥除（表名 'only' 全消）

**根因**：PG `FROM ONLY t` = 只扫父表（继承语义）；sqlparser 0.62 TableFactor **无 ONLY 变体**——不剥则 ONLY 被解析成**表名**（v12 残余 not found Top1 表名 `'only'` 50 条实锤；create_index.slt 的 ihighway/shighway INSERT 级联同根）。PKS 无表继承，`ONLY t` ≡ `t`（降级无损）。

**代码**（`tests/slt_corpus_runner.rs` run() 文本层，MTR `}` 剥离同层）：保守形态表正则——只剥 FROM/JOIN/TABLE/UPDATE/INTO 五**动词后**的 ONLY（大小写不敏感、空白自适应、保留原词与换行）；字符串字面量内的 ONLY 不在动词位不命中。AST 层不做的理由：sqlparser 无 ONLY 变体，改写无从下手，文本层是唯一合理挂点。

**v13 四段全量（208/208）**：

| 指标 | v6 | v12 | v13 |
|---|---|---|---|
| pass | 429 / 4.98% | 577 / 6.69% | **581 / 6.78%** |
| exec_err | 6,873 | 5,663 | **5,497（破 5.5k）** |
| 用户表 not found | 2,143 | 959 | **868** |
| 表名 'only' not found | ~50 | 50 | **0** |
| mm | 1,318 | 2,380 | 2,487（真值释放） |

**会话累计（v6→v13）**：pass **+35.9%**（4.98→6.78%）、exec_err **-20%**、用户表 not found **-59.5%**、pg_* not found **-79%**、表名 only **-100%**。

**ALTER INDEX ATTACH 定性（挂账）**：create_index.slt 的"397 条 CREATE INDEX ParserError"主体实为 `ALTER INDEX ... ATTACH PARTITION`（DF 只支持 RENAME；全语料 49 处：indexing.slt 34 / partition_info.slt 6 / create_index.slt 4 / tablespace.slt 4 / insert_conflict.slt 1）——分区索引挂接是 PG 分区体系深水区（我们分区索引本就未收编），**登记不修**，与 DROP 形态 218 条同入"解析面缺口"清单。下波大头确认为：CREATE INDEX 表达式形态、jsonb_path_query（批 C）、SAVEPOINT（转换器补 BEGIN 壳）。
