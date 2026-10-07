# PG OLAP 差距地图（pg-regress 全量对拍，2026-10-03）

> 口径：用户指定"以标准 SQL 为准"。语料：pg-regress 210 文件（PG 官方回归
> 测试 SLT 转换版，`test_setup.slt` fixture 前置），全量 208 可执行文件、
> 24225 语句、8621 查询、229 秒（WAL 粒度修复后，旧估 8.6h→4min 量级）。
> 台账：`target/slt-ledger/slt-ledger-1791024352.json`（指纹全量计数 18950）。

## 原始数字

- 查询：pass 402 / mismatch 1276 / exec_err 6942 → **表面通过率 4.7%**
- 失败质量 18950 全部归桶（指纹计数，含语句错误）：

| 桶 | 数量 | 标准 SQL 口径 |
|:---|---:|:---|
| PG 专有类型（JSONB/jsonpath/tsvector/multirange） | 1644 | 范围外 |
| PG DDL（POLICY/OPERATOR CLASS 等） | 380 | 范围外 |
| PG 系统目录（pg_class/pg_type/pg_proc…） | 437+ | 范围外 |
| PG 内部函数（f_leak/float4send/pg_input_is_valid…） | 88 | 范围外 |
| PG 测试 helper（check_estimated_rows 等） | 380 | 范围外 |
| dollar-quoted 字符串（PG 扩展语法） | 437 | 范围外（PG 兼容语法可后补） |
| parser 错误（PG 方言/DDL 为主） | 4074 | 大部分范围外 |
| not-implemented（JSONB 等） | 1595 | 大部分范围外 |
| **fixture 级联**（test_setup 的 COPY FROM :psql 变量不支持 →
  onek/tenk1/pg_class 等未建 → 依赖查询级联失败） | 1031+2512 | **harness 问题**（转换器缺口，非产品缺口） |
| **simplify_expressions 折叠崩溃** | **580** | **标准 SQL 内，我们最大单项 bug** |
| 类型强制（Cannot coerce arithmetic/type_coercion） | 406+100 | 标准 SQL 内 |
| 事务语义（SAVEPOINT 无 BEGIN/游标） | 242 | 标准 SQL 内（PG 同样报错但报错面不同） |
| INSERT 列数/长度校验语义 | 231 | 标准 SQL 内 |
| 数值语义（NaN/inf::numeric/Decimal 精度） | ~500（含 simplify 崩溃样本） | 标准 SQL 内 |

## 标准 SQL 口径的结论

- **语法受理面：~90%**。核心分析语法（窗口全套/CTE/GS/ROLLUP/CUBE/FILTER/
  ordered-set/MV/LATERAL）已全覆盖（olap-pg-parity 矩阵 32/32）；parser 缺口
  集中在 PG 专有语法。
- **语义正确性：修正口径 ~30-35%**。标准 SQL 范围内的失败质量 ≈1500-2500
  （18950 中 PG 专有+fixture 占 ~80-85%）。**最大单项是我们自己的
  simplify_expressions 数字折叠 bug（580）**：`'inf'::numeric` 字面量在
  CSE 常量折叠时 Cast 到 Decimal128 panic——PG 14+ 的 numeric ±Infinity
  语义未支持，且失败形态是"优化器崩溃"而非"优雅报错"。
- **执行深度：约 60%**。缺 ANALYZE/统计直方图/CBO 与 EXPLAIN ANALYZE
  （决策文档 ③ 3.25 人月）；分区表刻意降级单表（plan55 裁决）；并行扫描
  有骨架；spill 池有。

## 修复路线图（按性价比）

1. **simplify_expressions 数字折叠崩溃**（580）：folding 遇 `'inf'::numeric`
   等 cast 失败时应跳过折叠保留原表达式（fail-open），而非向上 panic——一行
   防御性改动，收益最大。
2. **numeric ±Infinity 语义**（PG 14+）：Decimal128 编码预留 infinity 哨兵。
3. **类型强制规则**（406+100）：arithmetic 混类型（int4 vs text 等）的
   PG coercion 矩阵。
4. **输出格式**：bool t/f、数组 `{a,b}`（pgwire 格式化层）。
5. **SAVEPOINT/游标报错面对齐**（242）。
6. 每步修复后重跑全量（**229 秒/轮**，增量台账保进度）——标尺已常态化。

## 修复路线①②执行结果（2026-10-03 追加）

- **① simplify fail-open 包装器 → 完成**（context/ctor.rs FailOpenSimplifyExpressions）：
  折叠失败保留原计划，计划期崩溃类别（580）整体消除。通过率 delta ≈0——
  印证预判：同一 Arrow cast 在执行期同样失败。
- **② numeric ±Infinity 降级改写 → 完成**（rewrite_numeric_special.rs，5 单测）：
  '<inf|infinity|nan>'::numeric / CAST(... AS NUMERIC) → double precision。
  语义论证：特殊值无精度可言，Float64 的 inf/NaN 算术天然复现 PG（
  var_pop(Infinity)=NaN 实测复现）。全量复测：**pass 402→408、exec_err
  6942→6919、mismatch +17**——硬失败转语义结果；剩余差距 = PG 的
  "Infinity"文本渲染与 numeric 全精度语义（范围外/深水区，明确挂账）。

## 与组合路线的关系

本轮把"离 PG 多远"从感觉变成了**可复测的数字**（229s/轮的标尺）。决策文档
③（EXPLAIN/统计/CBO，3.25 人月）仍是执行深度差距的主体；SLT 语义层的
"simplify 崩溃 + numeric + 格式"三件估计 1-2 人月内可把标准 SQL 修正口径
从 ~30% 推到 60%+。

## 追加：传统 OLAP 覆盖率清单（2026-10-03，`olap_coverage_extra.rs` 实测）

传统 OLAP 功能清单逐项核验（矩阵 32 项之外补测 11 项，**9/11 过**）：

**已覆盖（有实测锚点）**：
- 分组扩展全家：GROUPING SETS/ROLLUP/CUBE/空组/GROUPING()/ROLLUP+HAVING ✅
- 窗口：排名函数 percent_rank/cume_dist ✅、帧 ROWS/RANGE/GROUPS ✅
- 集合：UNION ALL/INTERSECT/EXCEPT ✅
- TABLESAMPLE（BERNOULLI）✅、EXPLAIN（基础）✅、MERGE（SQL:2003）✅
- 物化视图 CREATE/REFRESH/DROP ✅（手动刷新语义）
- 存储执行：列存/压缩/zone map/bloom 剪枝/向量化/spill 池/并行骨架 ✅、
  COPY/Arrow 批载 ✅、TPC-H SF=300 实证 ✅

**仍缺（传统 OLAP 清单内）**：
1. 窗口帧 **EXCLUDE**（CURRENT ROW/TIES/GROUPS）——parser 不认（sqlparser 0.62/DF）
   → **2026-10-04 文本层差分改写补齐**（`rewrite_frame_exclude.rs`）：NO OTHERS
   剥段免费；CURRENT ROW/TIES/GROUP 限 RANGE/GROUPS 帧+缺省帧（peer 组原子），
   SUM/COUNT/AVG 按 full−peer(+self) 差分（AVG `*1.0` 防 DF 整数截断除；CASE
   守卫保排空帧 SUM/AVG=NULL 语义），双挂点 parse_sql 第四级 + session.sql
   管道；ROWS 帧等其余形态诚实拒绝（原样透传报真实解析错误）。e2e 锚定
   `frame_exclude_e2e_tests.rs`（数值逐 id 对拍含 NULL/排空帧）。
2. 增量物化视图刷新（PG 原生也无，属增值项）；MV WITH NO DATA 未实现
3. **分区表 + 分区裁剪**（PARTITION BY RANGE/LIST/HASH）——刻意降级单表（plan55）
4. **ANALYZE/统计直方图/CBO/EXPLAIN ANALYZE**（决策文档 ③，3.25 人月）
5. PIVOT 子查询/派生表源（直接表源已实现，受限）
6. 语义密度（pg-regress 修正口径 ~30-35%）——非"没有"而是"细节不对"

**覆盖率结论（传统 OLAP 功能清单口径，有/无计数）**：
- SQL 分析语法面：**~95%**（EXCLUDE 一项 + PIVOT 受限）
- 物化与预计算：**~60%**（手动 MV 全有；增量刷新/NO DATA 无）
- 存储与执行深度：**~70%**（列存/压缩/剪枝/向量化/spill 有；分区/CBO/统计无）
- 数据工程：**~85%**（COPY/Arrow/TPC-H SF=300 实证）
- **综合功能覆盖 ≈75-80%**；语义成熟度（对/错口径）另计 ~30-35%。

## 追加二：三件深水区处置结果（2026-10-03 深夜）

**① "Infinity" 文本渲染 → 修复（API 边界数据丢失 bug）**：`arrow_conv/to_json.rs`
的 `json!(f64)` 对 inf/nan 序列化为 **Null**（JSON 无此字面量）——不止对拍，
pgwire/REST 边界直接丢值。修复：f64/f32 非有限值渲染为 PG 文本
`Infinity`/`-Infinity`/`NaN`（字符串）。`df_twocol_groupby.rs::numeric_infinity_end_to_end`
锚定（解析/渲染/传播三段）。

**③ 方差族 inf 传播 → 定性 DF 上游，挂账有据**：探针实测 sum/avg/min/max(inf)=inf
正确；var_pop/var_samp/stddev(inf)=**0.0**（DF 的 sum-of-squares 公式对单值
inf 算 0，未按 PG NaN 传播）。差距在 DF 上游聚合实现，本仓链路无恙；精确
对齐需自定义聚合（pg-regress 中 variance×inf 仅个位数条目，等量证明值得再做）。

**② PG 级 numeric 类型 → 设计边界（周级工程，明确非一夜项）**：
- **现状**：numeric→Decimal128(38,10)（i128 底座），无 ±inf/NaN、精度 38 位。
- **PG 行为**：numeric 无精度上限（131072 位十进制）、inf/NaN/特殊值、
  自定义 scale 舍入（round_half_even 等）。numeric.slt 深水区失败的主源。
- **路线**（做的话）：a) 保留 Decimal128 为快路径；b) 溢出/特殊值检测→
  升级 BigInt 底座慢路径（bignum 十进制，如 rust-decimal 之外自研 i256+）；
  c) 聚合/算术/比较三面语义对拍（pg-regress numeric.slt 234 查询为标尺）；
  d) 存储 enc 帧扩展（变长 numeric 列）。估计 2-3 人月。
- **决策建议**：OLAP 主流负载（TPC-H/TPC-DS）中 numeric 精度超界场景罕见，
  建议挂账至"真实业务提出 numeric 高精度需求"再立项，当前 Float64 降级 +
  渲染已覆盖 inf/NaN 语义面。

**fixture 根修（计划外发现，全量最大 harness 收益）**：
- psql 变量 COPY（`FROM :'filename'`）整块剔除（数据文件不在语料仓，转换器
  未带 PG 源仓 data/）——strip_psql_artifacts 状态机新增 SkipBlock 态 + 单测。
- PG 类型别名：`name`→String / `oid`→I64 / `path`→String（type_map.rs Custom
  分支）——test_setup.slt 建表 42→29 ok（余 13 全是 C 函数/dollar-quote/CREATE
  OPERATOR 等 PG 专有，合理范围外）。

**全量轨迹**：402/4.66%（基线）→ 408（numeric 降级）→ 416/4.83%（COPY 剔除 +
类型别名）。PIVOT 子查询源缺口由 WIP pivot.rs 修复补上（契约 13/13 绿，
覆盖率补测 10/11——仅剩帧 EXCLUDE；2026-10-04 差分改写落地后实测仍 10/11，
唯一 MISS 的探针钉的是 ROWS 帧形态（coverage 清单第 3 项），按设计边界
诚实拒绝——RANGE/GROUPS/缺省帧形态已由 frame_exclude_e2e_tests.rs 数值锚定）。

## 追加三：格式层两波（2026-10-03 深夜二段）

**一波（口径旋钮，+141）**：pg-regress 复测带 `SLT_BOOL_STYLE=tf`（PG pinned
的 t/f 真值文本）+ json_cell 数组 PG 形态 `{a,b}`（嵌套 `{{..}}`、NULL 元素
留空；仅 Tf 模式启用，SQLite 基线 JSON 形态不动）。416→**557**（4.83→6.46%）。

**二波（渲染 bug 修复，+35）**：
- **TimestampNanosecond 落 Debug 兜底**（实锤：`::timestamptz` 整列渲染成
  字符串 "Timestamp(Nanosecond, None)"）——DF 55 默认纳秒精度时间戳无分支。
  补 Nano/Sec/Milli 三分支（Micro 原有），civil 算法同源。
- **nan→NaN（PG 口径）**：sqlite_real_fmt 的 NaN→NULL 是 SQLite 口径，Tf
  模式渲染 NaN（对齐 pg-regress pinned 的 float8 特殊值文本）。
- 557→**592 / 6.87%**。
- **tz 偏移渲染撤回**：DF 解析层 `::timestamptz` 与 `::timestamp` 同为
  `Timestamp(Nanosecond, None)`（tz 信息不保留），无法区分渲染；且 pinned
  期望 `-07`（美西）与本地时区 `+08` 本就不可对——时区渲染需**会话时区**
  概念（挂账：属 SQL 会话层工程，接线点 local_tz_offset_suffix 已留）。

**当日全量轨迹**：402/4.66%（基线）→ 408（numeric 降级）→ 416（fixture
根修）→ 557（格式一波）→ **592/6.87%**（格式二波）。剩余 mismatch 大头
已归因：排序语义（collation，4 ABC vs 1 abc 类）、行数差（fixture 数据
缺失级联）、`0 NULL zero NULL` 形态（标量/数组混合渲染）——属语义层非
格式层。

## 追加四：fixture 数据链打通（2026-10-04 凌晨，592→611/7.09%）

**语料补齐**：pg-regress 转换器当年只转了 .slt 没带 PG 源仓 data/。从
REL_18_STABLE 拉齐 `src/test/regress/data` 全部 18 个 .data（1.3MB，onek/
tenk/agg/person/emp 等）入语料仓 `external/pg-regress/data/`，MANIFEST.toml
的 pg-regress 条目已补登记（pulled_at/files/notes）。road.data 等**构建时
生成式**文件源仓本无——runner 按缺失 skip。

**runner 变量链物化**（replace_data_dir 新增 pg 分支）：`\set filename
:abs_srcdir '/data/x.data'` 解析为 `<语料根>/data/x.data`，`COPY t FROM
:'filename'` 改写为实路径——文件在则 COPY 真执行，缺则置空触发 SkipBlock
剔除。**COPY 引擎实测吃下 PG 文本格式**（tab 分隔 + \N 转义）——aggtest
有数据后 aggregates.slt 16→24 pass，avg(a)=32.666… 实值复现。

**剩余 mismatch 归因（新基线聚类）**：
- 行数不符 0 行类：triggers（17）/encoding（16）——**自定义函数依赖**
  （test_bytea_to_text/触发器），语义层缺口非格式；
- tz 后缀 26：会话时区工程（挂账）；
- nan/0-NULL 类 12：方差族 inf=0（DF 上游，已挂账）；
- collation 排序 9+；
- **float4 精度新上榜**：PG float4 只 7 位有效数字（431.773 vs 我们
  431.77261）——float4 聚合链精度对齐，类型系统工作。

**全量轨迹（当日累计）**：402/4.66% → 408 → 416 → 557 → 592 → **611/7.09%**。
