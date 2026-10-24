# plan70 — pg-regress 全量存量三分类清偿

> 状态：**前哨定性已完成，等编译窗口开探针验证**。
> 触发：2026-10-24 全局水位快照（`docs/reports/corpus-global-waterline-20261024.md`）
> pg-regress @all 首次全量曝光 query 面 2492/7579=32.9%，挂账 5077 条。
> **核心纪律（用户 2026-10-24 拍板）**：错误不都是兼容性缺口——必须三分类
> ①功能缺口（语法/函数不支持）②语料转换器损伤 ③**我方执行/渲染 bug**。
> "挂账"只能给①；②走语料修正；③是产品 bug 必须修源码。禁止不分青红皂白
> 一笔"存量挂账"——plan68 的 json_agg 分隔符/pretty 换行当初看着都像缺口，
> 挖下去全是我方 bug。

## 1. 前哨抽样定性（2026-10-24，@all 台账 + 静态追踪 + 隔离验证）

| 簇 | 条数（top） | 定性 | 根因/性质 |
|---|---|---|---|
| horology.slt | 41 | ②混合① | expected PST got GMT——语料按 PST 机器生成 + 我方缺 `SET timezone` 语义（pg 文件级时区设定） |
| **boolean.slt** | 18 | **③我方 bug** | `INSERT bool 'True'` 语句 ok 但值静默变 NULL（BOOLTBL1 3 行全 NULL，WHERE 过滤 0 行）——**不报错不吱声，最危险类**。根因静态定案：TypedString{Boolean} 无剥壳先例（json 族有 strip_json_typed_string，bool 没有），落到 DF cast Utf8→Boolean 只认小写 true/false，PG 认 t/f/True/yes/1/0 等全谱 |
| aggregates.slt | 38 | ③②混合 | sum/avg 空：隔离跑证实 62 条 tenk1 not found（跨文件依赖，建表在别的文件）——**@all 也有空结果的要单独验**；any_value 数组 expected {hello,world} got [hello, world] = ③我方渲染（PG 数组文本 `{}` vs DF `[]`，json_agg 分隔符同族）；stddev('nan')→0 = ③NaN 语义缺口 |
| cluster/btree_index 等 | ~20 | ① | 索引/系统目录 DDL 面 |
| 长尾（exec_err 4091 为主） | ~4900 | ①为主待聚类 | Invalid function（aggfns/pg_get_viewdef/rank）= 函数面缺口 |

## 2. 已实锤的③类（第一批修复目标）

1. **bool 字面量剥壳/全谱 cast**（boolean.slt 18 条 + 全语料 bool 'x' 面）：
   `strip_bool_typed_string`（仿 strip_json_typed_string）+ cast 链 PG 全谱
   t/f/true/false/True/TRUE/y/n/yes/no/on/off/1/0。修改写层+cast 层，双覆盖。
2. **PG 数组文本渲染 `{a,b}`**（any_value/array 输出面）：List 值 → PG `{}`
   文本（逗号无空格、引号规则）。涉及结果渲染链。
3. **stddev NaN 语义**（aggregates.slt:220）：PG stddev_pop(nan)=nan，我方 0。

## 3. 待探针验证（编译窗口开即跑，tests/plan70_probe.rs 已就位）

- sum(a)/avg(a) 在 @all（有 tenk1/aggtest 全前置）下是否真空——若真空 =
  聚合器 bug 深挖；若 @all 隔离口径差异 = 台账汇总口径问题。
- bool 'True' INSERT 后 f1 的实际值（验证静默 NULL 链）。
- timestamptz '...+08' 渲染（PST/GMT 时区链）。

## 4. 实施序（windowed，不碰同事域）

1. 探针验证 §3 三案（等 route.rs 窗口）。
2. bool 剥壳 + 全谱 cast（df_jsonop 同层落 strip_bool_typed_string；
   cast 面独立文件避免撞 route.rs）。
3. 数组渲染 `{}`（arrow_conv 结果渲染层）。
4. horology `SET timezone` 文件级语义（pg-regress 语料头部 SET 时区是
   PG 惯例，runner 层落 SET 语义即可解 41 条）。
5. 长尾聚类（exec_err Invalid function 族按函数名分桶，逐桶修 UDF 面）。

## 5. 长尾 exec_err 分桶（2026-10-24 17:40 实测补全，分文件表口径）

exec_err 共 ~4091（明细 md 只列 topN，分文件表才是全量）。桶分布：

| 桶 | 条数 | 定性 |
|---|---|---|
| **range/multirange 类型族** | **617**（multirange428+range186+函数族5） | ①最大簇：int4range/numrange/nummultirange 等构造函数 + `<` ParserError（区间比较语法）——PG range 是完整类型子系统（构造/运算符/函数/索引），一个域解锁 600+，独立子系统级工程 |
| 时间族（horology/tstypes） | 297 | ②①：PKS_TIMEZONE 注入已落（第三刀），177 条 horology 中相当部分应随窗口验证转绿 |
| numeric | 167 | ①：numeric 精度/函数面 |
| strings | 164 | ①：字符串函数族（含 55 条 `Expected: expression found: <` 解析器拒收形态） |
| geometry | 141 | ①：PostGIS 面（spatial crate 域） |
| arrays | 139 | ①：数组函数/构造族（与第二刀渲染互补的函数面） |
| window | 120 | ①：窗口函数族（rank 等 Invalid function） |
| 其余长尾 | ~2000 | 待逐桶 |

## 版本行

v1（2026-10-24）：立项 + 前哨三分类定性（horology 41=②①、boolean 18=③
静默 NULL、aggregates 38=③②混合、长尾 ~4900=①待聚类）；三案根因静态
定案；探针件就位等窗口。
v2（2026-10-24 17:40）：三刀落地——①bool 强转（`3dbdd5c9e`，③类首修）
②数组 `{}` 渲染（`8d1674db4`）③PKS_TIMEZONE=PST8PDT 注入（`847a990ac`，
②①环境对齐）；stddev NaN 降先级记档；长尾 exec_err 分桶补全（range 族
617 条=最大簇，独立子系统级）。
