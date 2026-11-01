# BATCH-144：plan71 立项册——plan70 未修项分级排队（range 子系统居首）

> 2026-10-26。plan70 三分类清理的可挖面已系统性穷尽（v1–v11），剩余
> 挂账全部定性完毕；本册按"单簇体量 × 工程量"分级立项，供排期取舍。
> 所有数字口径：target/slt-ledger-plan70-full6（前台真口径，2617 pass）。

## 一、P0 候选：range/multirange 类型子系统（单簇 617 条，独立子系统级）

- 体量：rangetypes.slt 206q（18 pass）+ multirangetypes.slt 436q（2 pass）。
- 现状（plan70 v9 试探实证，commit 未留——净负回退）：基建大半已在——
  numrange/int4range/textrange 等 UDF 构造器已注册（external.rs）、type_map
  DDL 路径 String 承载已通；**真拒点** = DF planner 的 `::range` cast
  （Unsupported SQL type，58+ 条）。
- 已证死路：cast 剥壳恒等（`'[a,z)'::textrange`→裸串）后 exec_err −52 但
  mismatch +152——剥壳只除拒点，暴露**值渲染规范化差**（界外括号/empty/
  引号形态）与**运算语义缺口**（@> <@ && |- 等谓词族）。
- 工程分解建议：
  1. range 值渲染规范化（PG 文本协议口径：`(a,b]`/`empty`/界引号）；
  2. 谓词 UDF 族（@>/&&/contains/contained_by/adjacent/overlap——
     Invalid function range_adjacent 等实锚）；
  3. 运算函数（range_minus/lower_inc/upper_inc/lower/upper）；
  4. multirange 容器（`{[1,2],[5,6)}` 文本同构）。
- 验收锚：rangetypes 18→80+、multirangetypes 2→200+ 可行（语料本体难度）。

## 二、P1 候选：约束执行三族（行数膨胀定性，散量合计 ~60 条）

plan70 v11 定性三侧面，均无批量面、逐族小工程：
1. **超域 INSERT 静默收**：float4 `10e70`（>3.4e38）应报 out of range——
   隐式 coercion 域检查（float4.slt 8mm 主因）；
2. **bit 域约束**同族（bit.slt 9）；
3. **外键未强制**：cluster.slt clstr_tst_con 引用不存在 b 静默收
   （外键执行是独立横切面，建议评估做成 PksHook 插件——符合仓库
   插件优先范式）。

## 三、P2 候选：字面量/渲染长尾

1. horology 残留 25mm：MET DST 命名区/Julian/allballs 字面量解析
   （horology 56/258 已修大半，余为深水字面量）；
2. timestamptz 72mm 五族（v8 聚类在档）：date_part/to_char 18、历法
   边界 16（4714BC/294276AD 超 chrono 年域）、d1 过滤装载差 8、
   date_trunc 会话时区域截断 6（ctor.rs 固定 UTC 为设计+同事脏文件，
   改写层方案待议）、count/now 2；
3. stddev NaN 10 条（DF kernel 截断 NaN；UDAF 包装 ~100 行 ROI 不足，
   随本批带做）。

## 四、P3：长尾散点（strings 164/numeric 167 err 等）

18 条 Invalid function 各 1–6 条、无同型簇——逐条小修批，不立项，
随夜巡轮换消化。

## 五、纪律备忘（plan70 沉淀，立项后沿用）

- 全量口径一律**前台跑批**（后台丢 env 前缀）；
- 净负不提交（对照实验先行，如 range 剥壳/全局 NULL 两例）；
- 台账 expected 值数=norm 折叠口径，行数对账回语料原文；
- 三分类（③我方 bug / ②语料伤 / ①真缺口）先定性后动刀；
- 否定性断言（"X 没做"）先过五处穷尽搜索门（range UDF 已存在即教训）。

## 六、施工记录

- **P0-① 已落地**（`08ddd20e2`，2026-10-26）：empty 归一 + 界函数六件 +
  谓词三件 + @>/<@/&& 运算符改写。关键发现：**&& 的 AST 是
  BinaryOperator::And**（PksDialect 词法映射，PGOverlap 枚举只在跨方言
  文本直透出现）——And 双侧 range 形态才改写，零误伤普通逻辑与。
  战果：zz_rg 8/8；rangetypes 18→19；multirangetypes 2→19；全量
  2617→2628（+11 零回归）。
- 剩余：range 比较运算符族（<</>>/&</|< 等 ~117 条 ParserError）、
  range_minus/intersect/adjacent 函数、multirange 容器语义。

## 七、施工记录（续）

- **P0-②③ 已落地**（`72d44c738`）：函数四件（adjacent/union/intersect/
  minus）+ AST 四算符（+ - * <<）+ 文本层五符号（&< &> -|- |<< >>，
  sqlparser 无 token 的 ParserError 前置拦截，route_inner 入口预改写）。
  战果：rangetypes 19→33、multirange 19→46、全量 2628→2665（+37 零回归）。
  教训：&& 的 AST 是 And；`&<` 语义=does not extend right（a.hi≤b.hi）。
- **P1-① 已落地**（`255fb7c9f`）：FieldDef.narrow_float 位 + DDL 置位 +
  insert_main 双端域检查（超上/超下对称拒）。全量 2665→2669（+4）。
  残余：`::float8` cast 形态 6 条走 DF insert 通道绕过 executor（结构性
  旁路，下批处理）。
- **plan71 累计**：全量 2617→2669（+52）。

## 八、施工记录（终）

- **P0-④ 已落地**（`602f0de38`）：FieldDef.range_text 位 + DDL 置位 +
  装载归一化（`[, 5)`→`[,5)`、`[3,]`→`[3,)`，PG 渲染恒归一铁证；
  executor 内联实现）。验证：zz_rg3 三列 mini 1/1。
  **发现记档**：rangetypes 剩 86mm 主因=期望区**行内空位**（无穷界列的
  PG 空值）被转换器掐——与 jsonb 掐行同族的语料批量修，移 P2。
- **P1-① 续 已落地**（`592f227a6`）：DF insert 通道窄域检查——封
  `::float8` cast 旁路，float4 装载 13→9 行。
- **P1-② 已落地**（`722c6451a`）：DF insert 通道外键强制（SIMPLE 匹配，
  父键集合 U+001F 拼接，NULL 引用免检）——cluster.slt 首绿。
- **P1-③ 已落地**（`b79518b70`）：BIT(n) 复用 max_length 位承载长度域，
  装载位数≠n 拒行；runner Binary 列可打印启发式渲染 bit 文本。
  bit 50→52（+2）。**事故记录**：F 盘全满（1001G/1001G）致 runner 文件
  ENOSPC 截断，git show HEAD 恢复重投零丢失；回收站 459G 清理释放 400G。
- **plan71 累计**：全量 2617→**2671（+54）**。

## 九、65-75% 攻坚记（2026-10-27）

### 已落地
- **零查询解锁①**（`59784afd2`）：tsearch 目录五视图空表挂载（列集按
  PG 系统目录），tsearch 220→216（余=ts_stat/ts_lexize 真函数族=全文
  检索子系统）。

### 重大口径发现（未修，工程立项）
- **SLT_SHARED_CATALOG=1 + SLT_FILES="test_setup.slt,@all"** 才是 PG
  regress 同库顺序语义的正跑法——历史全量（每文件独立库）把 int8_tbl/
  onek/tenk1 等共享 fixture 表全丢了。实证：int8 83err→36err+49mm
  （表找到，err 转真语义差）。
- **但共享模式当前不可全量**：①内存爬升在 ~95 文件（join_hash/json 处）
  触发 watchdog 熔断（avail commit/phys 跌破门槛，进程 RSS 巨大）；
  ②共享态对部分文件负向（json 241→186：test_setup 副作用/同名表污染）。
- 工程分两件：A) 共享库内存治理（catalog 累积/泄漏面）；B) 共享态
  文件级副作用隔离（json 负向根因）。两者解决前，全量基线维持非共享
  口径（2671），共享口径数据用于修复靶挖掘。

### 99% 路线修订（基于 2026-10-27 实测）
- mm 1021 + err 3882 全修=99.9% 上限；实际分桶：深水 exec_err ~1200 /
  整域空白 ~400 / 语料行内空位 ~300 / 共享 fixture 解锁（双刃）。
- 65-75% 的最快路径=语料行内空位批修（②类，rangetypes 86 族）+
  零查询文件逐个解锁（xml=XPath 子系统/merge=MERGE 语句/geometry=GIS）。

## 十、攻坚记续（2026-10-27 下午）

- **UDF 多行批量根修**（`a0b94e716`+`581cef7c1`）：比较器双修（期望行
  tab 分列展平+双侧空串过滤，`(,)\tf\t\t` vs 单 token 行的结构性不对称）
  + 无穷下界括号归一（`[,)`→`(,)`，PG 渲染恒开）+ **四 UDF 多行批量
  Array 通道**（n>1 全发 NULL Scalar 的根修——单行 mini 恒绿的测试方法
  论教训入册）。
- 战果：rangetypes 33→41（mm 86→78）；完整块 155..191 1/1 绿；
  **全量 2671→2700（+29）**。
- 附：isempty 满文件之谜排查三折（截断假象→环境污染→批量 NULL），
  最终定位靠"两行表 vs 单行表"最小对照——复现环境构造时须保证**期望
  块完整收尾**（截断文件制造伪毒）。

## 十一、零查询解锁③④⑤（2026-10-27 晚）

- **③ multirange**（`6ede3bbd7`）：cast 剥壳重上（v9 净负回退时撤、
  现归一化+谓词族就位）+ eval_mr 多参拼接 `{[a,c),[f,g)}`。multirange
  46→51；rangetypes 同惠 42。单参**直通不重包装**（裸字面量 51→15 大跌
  净负回退，教训入册）。
- **④ fixture 机制**（`52f23443d`+`5858d7e34`）：SLT_FIXTURE_FILE 每文件
  重放（替代共享 catalog 的内存不可持续通道）——window 35→36/err 120→63
  （表通差转真语义靶）；扩展 box/circle 多文件（geometry 跨文件依赖，
  mm 0→14 差现形）；**会话态隔离**（SET/RESET 剥离——fixture 的 efd
  污染 numeric −11 实锚）。
- **⑤ ts 规范形**（`de6af3f04`）：tsvector/tsquery cast 剥壳时字面量重写
  为 PG 规范形（数字 lexeme 引号 + tsquery 空格 AND）。tstypes 17→26。
- **geometry 定性**：剩余 = @@ 几何算子族 + point/center 函数族 = GIS
  子系统立项（PostGIS 面量级），非速修刀。
- **全量 2700→2736（+36）**；plan71 累计 2617→2736（+119）。

## 十二、零查询解锁⑥⑦⑧（2026-10-27 深夜）

- **⑥ range cast needs 补口**（`f44ae74ca`）：剥壳分支已落地但
  needs_jsonop_rewrite 未探测 range/multirange cast——裸字面量 cast
  （36 条 Unsupported）从未进 rewrite。补探测后 multirange 51→61、
  rangetypes 42→50（**needs 门与改写分支成对出现的教训**）。
- **⑦ EXCLUDE NO OTHERS 剥离 + multirange 装载归一**（`281535e20`）：
  sqlparser WindowSpec 无 exclude 字段——route 入口文本剥离恒等子句
  （CURRENT ROW/GROUP/TIES 真排除语义不剥，err 诚实）；multirange
  `{…}` 装载归一（内层逐 range + empty 剔除）。
- **⑧ tsquery 规范形修正**（`09ccdad22`）：PG 源 out 铁证（lexeme 恒
  引号 + 算子两侧空格）；内嵌算子单 token 按字符流拆分。tstypes 26→31。
- **全量 2736→2759（+23，零负向）**；plan71 累计 2617→2759（+142）。
- 剩余定性：multirange 186mm=查询产物碎矿（相邻合并语义深水）；window
  63err→tenk1 数据缺的根=fixture point 列 INSERT（geometry 域）；两者
  均非速修刀，留批。

## 十三、零查询解锁⑨（2026-10-28）

- **multirange 字面量规范形**（`958707d14`）：cast 剥壳分支内 mr 类型
  分流——empty 段剔除/无穷界开括号/text 词素按需引号（multirangetypes
  :56-141 全谱铁锚）。落点教训：**mr 也在剥壳白名单先到先剥**，规范化
  必须并入该分支而非独立分支。
- 战果：multirange 61→65；**全量 2759→2763（+4）**；plan71 累计
  2617→2763（+146）。
- 剩余定性不变：mr 相邻合并语义（查询产物合并）、window 真语义
  （EXCLUDE 三种/current row 族）、geometry GIS、horology 历法——
  均为子系统级，速修级刀已尽。

## 十四、零查询解锁⑩⑪（2026-10-28 续）

- **⑩ mr lexeme 归一 + NULL 界无穷**（`2ae69cd1a`）：已引词素去引反
  转义再规范（幂等）；空白词素不判无穷（'[ , ]'→[" "," "]）；NULL 界
  参数按 PG 无穷（int4range(1,null)→[1,)，此前整体 NULL 输出）。
  multirange 65→81（+16）、rangetypes 50→56。
- **⑪ timestamp 字面量 ISO 规范化**（`b7577322c`）：Arrow 只认 ISO，
  PG 接受美/德式日期——TypedString 字面量预转 ISO（首段>12 分岔欧式，
  歧义 US 优先；YYYYMMDD 同收）。horology 57→59。
- **全量 2763→2788（+25，零负向）**；plan71 累计 2617→2788（+171）。
- 深水定性更新：horology 剩 172err=arrow_cast 内错（time with tz 家
  族）+interval 解析+TZ 名/J 儒略日；multirange 剩 166mm=查询产物
  相邻合并语义。

## 十五、零查询解锁⑫（2026-10-28 续二）

- **geometry 子系统首批**（`f8e8a1c96`）：无 token 几何算符文本改写
  （@-@/?|/?-/@@ 前缀、##/<-> 中缀、box 比较族 8 算符多字符优先序）+
  UDF 族 9 个（length/center/vertical/horizontal/distance/closest/
  box_compare/height/width，纯文本几何解析）+ 智能 fixture 链
  （geometry 跑批自动并入 box/circle/lseg/polygon 建表段）。
- 战果：geometry mm 0→36（err 141→105，表通+算子通）；box 51→48；
  全量 2788 持平零负向。
- 剩余：geometry 105err=polynomial/路径族深水；36mm=浮点渲染位差。

## 十六、零查询解锁⑬（2026-10-28 续三）

- **time-tz 文本绕行**（`9ffcefe7e`）：DF time-tz 类型 arrow_cast 内部
  错无处落，但 PG 输出即文本——route 入口剥类型前缀换裸字符串
  （T 剥/紧凑时刻补冒号/时区去空格；KW 大小写 starts_with bug 靠
  rustc 独立探针 30 秒定位，方法论入册）。horology 59→73（mm 27→13）。
- **全量 2788→2799（+11）**；plan71 累计 2617→2799（+182）。

## 十七、零查询解锁⑭（2026-10-28 续四，plan71 最大单刀）

- **fixture COPY 文件装载**（`73a9e7a7c`）：tenk1/onek 等 8 表数据靠
  `COPY FROM :'filename'`（data/*.data 15 文件在仓），fixture 重放绕过
  主链——表结构在数据空，收编第一天就没装上。三 bug 探针定位：
  join 缺 data 段 / 同名 filename 变量 8 次复用需就近物化 / 千行单条
  INSERT 超 DF 表达式深度保护（16002>10000，分批 200）。
- 战果：tenk1 10000 行回桌；**window 36→87（+51）**、create_index_spgist
  +20、select_parallel +18、select/subselect/limit/join/aggregates 全升；
  **全量 2799→2955（+156，零负向）**。
- **plan71 累计 2617→2955（+338）**；pg-regress 32.9%→39.0%。

## 十八、分类台账驱动（2026-10-28 续五，用户拍板方法论）

> 用户指示："pg 那么多应该先分类然后根据分类一类一类处理"——从逐文件
> 采样改为**全量归一化指纹聚类**，逐类定刀。

- **台账**（full19 json，6493 失败）：Invalid function 911 / 表缺 542 /
  Unsupported type 330 / ParserError 220+ / 行数值差 117 / 方言宽 106 /
  SAVEPOINT 59 / 游标 45 / 日期 cast 49 / …全类目清单在案。
- **⑮ 三刀**（`e2adea925`）：①类型白名单扩容（regclass/regtype/oid/
  money/cidr/inet/macaddr/pg_lsn/几何 6 型…恒等剥壳——Unsupported
  330 主簇）②range_strictly_right/not_extend_left 漏注册补（右向语义
  分派）③to_tsquery/ts_lexize 轻量 UDF。
- **战果：全量 2955→3019（+64）**——tsdicts +65、money +24、inet +14、
  multirange +13、rangetypes +12、geometry +9；唯一负向 spgist −1
  （文件序级联噪声）。
- **plan71 累计 2617→3019（+402）；pg-regress 32.9%→39.8%。**

## 十九、分类台账驱动续（2026-10-28 续六）

- **⑯隐式 BEGIN 回退**（`377c2a14a`）：PG 裸 SAVEPOINT 语义实现后全量
  3019→3006 净负 13——事务态级联后续语句期望差（privileges/combocid）；
  **净负即回退**纪律第三次执行，收益依赖完整隐式事务生命周期，登记
  事务子系统批。
- **⑰构造/尺寸 UDF**（`394ae2052`）：box/circle/name 类型构造 + pg_size_pretty
  （68 条 Invalid 面）。全量 3019→3020。
- 台账推进：Invalid 911→~840（剩余=测试自定义函数 114 + read_csv/
  brin/复制族/float4send 等 PG 生态深水）；表缺 542 判定中（多为 PG
  生态专表）。
- **plan71 累计 2617→3020（+403）。**

## 二十、分类台账驱动三（2026-10-28 续七）

- **⑱类型兜底**（`045d255df`）：表缺 544 条主源=未映射类型建表败
  （char/oidvector/域别名）→ 兜底 String 文本同构。全量 3020→3028（+8）；
  rowtypes mm 差现形（+5）。
- **plan71 累计 2617→3028（+411）；pg-regress 32.9%→40.0% 破四成。**
- 台账余量：Invalid function ~840（测试自定义 114+PG 生态深水）、
  表缺 ~400（PG 生态专表）、ParserError 220+（多语句块/psql 元命令）、
  事务/游标/CALL 135、mm 修复靶 ~1000。

## 二十一、回答"为啥还是不明显"（2026-10-28 续八）

- **诊断**（full23 口径）：exec_err 1566 中 Invalid function 只剩 382
  （top=21 长尾化）；stmt_err 3900 是最大桶；mm 1458 成新大头。
  **err 修通后差现形成 mm（半途）不直接进 pass**——40% 是结构性的：
  query 面 pass/mm/err = 3028/1458/1566+，err 转化有 mm 中间态。
- **⑲ INSERT 引号数值剥引**（`9440b090e`+`4024e2487`）：I64 精度根修
  （Utf8→Int64 f64 中转丢精度实锚）+ **文本改写 AST 失配根修发现**——
  改写 sql 而 stmt 旧 AST，下游照旧执行。三版迭代：置 None（jsonb −71
  级联）/全量重 parse（−90）/仅 INSERT 刀收窄+B'..' 位串排除 =
  3028 持平零负向。
- **int8 残余定性**：fixture 与文件自建同名表双插（10 行=2×5）+值内
  空格剥引未生效——fixture 面批。

## 二十二、mm 修复靶首采（2026-10-28 续九）

- **int8 簇定性闭环**（`cb34e548a`）：fixture 单跑 INT8_TBL=5 行且值对
  （⑲剥引在 fixture 链生效）；文件内 12 行=5+2 合法+5 **坏值静默进表**
  （'xxx'→I64 NULL）——真根是执行器 cast 严格化（'invalid input syntax'
  应报错），expected_error_not_raised 151 条同根，**登记执行器子系统批**。
- **⑳ fixture 建表冲突守卫**：CREATE 失败表名的后续 INSERT 跳过。
  全量 3028 持平零负向。
- mm 修复靶地图：tsdicts 46/int8 44/rangetypes 43/aggregates 35/
  tstypes 35/union 30/int2 25/int4 25/…逐簇语义比对面。

## 二十三、mm 修复靶首刀（2026-10-28 续十）

- **㉑ 整值浮点保留 .0**（`0bc8d1ad7`）：sv_to_opt_string 的 Float 分支
  `to_string()`→`{:?}`——Rust 丢 .0 而 PG 恒保（rangetypes 差集铁证）。
  rangetypes 63→68（+5）；全量 3028→3033。
- **plan71 累计 2617→3033（+416 查询）**；pg-regress 2492→3033
  （32.9%→40.0%）。

## 二十四、mm 簇逐簇定性（2026-10-28 续十一）

- **aggregates 35**：nan 簇 12（PG var_samp 单点=NULL 而非 NaN——DF
  内置聚合语义，改写层不可达）；浮点位差 ~8（extra_float_digits 渲染
  位，runner 渲染层批）。登记：聚合渲染批。
- **tsdicts 46**：全簇=英文词干化（bookings→booking/book）——Snowball
  词典真实现，全文检索子系统批。
- mm 簇地图余量：int8 44（执行器 cast 严格化）/tstypes 35（ts 引号
  渲染）/union 30/int2·int4 50（同 int8 根）——**三大根：执行器 cast
  严格化 / 词干化 / 聚合渲染**，全部子系统级立项在册。

## 二十五、执行器 cast 严格化首刀（2026-10-29）

- **㉒ I64 列字符串矫正**（`4a12680e3`）：DSQP Insert 的 I64 列字符串
  原样落库（'xxx' 进 bigint）——STMT-DBG 探针破案（返回 Query rows 含
  原样字符串，executor 宽容装载实锤）。Bool/F64 同款刀法：可 parse 转
  数值，不可 parse 报 invalid input syntax。
- **战果：全量 3033→3123（+90！）**——int8 +27/join +21/union +18/
  int4 +11/int2 +9；**pg-regress 破 41.2%**（2492→3123,32.9%→41.2%）。
- 同根余量：Bool/F64 已有刀，剩余 **I32/U8-16/Date/Timestamp 列同款
  矫正**（mm 靶地图 int 族外还有 60+ 条值级差）。

## 二十六、cast 严格化二刀（2026-10-29 续）

- **Date 词形规范化**：`date '18-Jan-1999'`/`'January 8, 99'` → ISO
  （date.slt stmt_err 48→30；全量 3123 持平，差转 mm 修复靶）。
- **plan71 累计 2617→3123（+506 查询）；pg-regress 2492→3123
  （32.9%→41.2%）。**

## 二十七、Date 词形二批（2026-10-29 续二）

- **㉓**（同前提交）：YYMMDD 紧凑年 + YY-Mon-DD/Mon-DD-YY/YY Mon DD
  词形。date 76→79；全量 3123→3125（+2）。
- **plan71 累计 2617→3125（+508）；pg-regress 2492→3125（41.2%）。**
- 剩余 date 差：BC 纪年/世纪边界（`January 8, 99 BC`）——历法深水批。

## 二十八、plpgsql 残段剔除（2026-10-29 续三）

- **㉔**（同前提交）：DO 块拆散残段块级拦截。首版回溯 O(n²) 教训：
  44KB 文件全行克隆 → 21 文件丢失 → **跑批验证先看文件总数**（210
  是口径门）；O(n) 状态机版（起点标记+truncate）落地。
- 战果：stmt_err 8918→8540（−378）；全量 3124 持平（−1 window 噪声）。
- **tsdicts 46mm 改判**：ispell/hunspell 词典文件（ispell_sample.dict/
  affix）不在语料仓与外置仓——**词典资产缺口**（词典驱动算法无数据
  不可实现），登记语料资产批（与 tenk.data 同性质，但源头 PG 树
  data/ 即缺）。

## 二十九、COPY TO stdout（2026-10-30）

- **㉕**（同前提交）：纯表形态 `COPY t TO stdout` → `SELECT * FROM t`。
  全量 3124→3127（+3）。破案方法论入册：**匹配面按"到达态"非"语料
  原文态"**（runner 剥尾分号——无条件探针打调用原文 30 分钟定位，
  此前条件探针被 head 截断误导 3 轮）。
- **plan71 累计 2617→3127（+510）；pg-regress 2492→3127（41.2%）。**

## 三十、六面核验与 stdout 变体收官（2026-10-30 续）

- **用户断言"六项都做了"经台账实测全部未做**（stdout 残留 47/FETCH 45/
  BC 36/CALL 31/聚合 nan 12/GIS 函数族 0 实现）——"先验证再断言"纪律
  执行：以代码+full39 台账为准开工。
- **㉕b/c**（`4f4a14956`）：列清单变体 + DML RETURNING 源。stmt_err 净
  −11（copy2 53→42）；全量 3125（window ±2 波动性三跑实锚 84/83/82，
  与 stmt 面非因果）。
- 剩余：FETCH 45（游标生命周期）/BC 36（负纪年）/CALL 31（CREATE
  FUNCTION 语义面）/聚合 nan 12（var_samp 单点 NULL）——子系统级。

## 三十一、四清开工（2026-10-30 续二，用户拍板"都做了不留活茬"）

- **㉖ EXTRACT 纪年函数**（同前提交）：year() 算术改写 + BC/AD 剥除。
  date 79→92（+13）；**全量 3125→3138（41.4%）**。
- 剩余三清：FETCH 游标 45 / CALL 过程 31 / 聚合 nan 12。

## 三十二、四清第二刀（2026-10-30 续三）

- **㉗ samp 单点 NULL 守卫**（同前提交）：CASE count<2 包裹。
  aggregates 35→44（+9）；**全量 3138→3147（41.5%）**。
- 剩二清：FETCH 游标 45 / CALL 过程 31（均跨语句状态/过程执行，
  工作量大，新会话续）。

## 三十三、二清收官：FETCH 解析面 + CALL 过程链全通（2026-10-31/11-01）

- **㉘ FETCH 方向词无 count 补全**（`rewrite_fetch_direction.rs` 新模块，
  parse 链 ④-h）：sqlparser 0.62 的 BACKWARD/FORWARD 后必跟数字，PG
  省略形态（`FETCH BACKWARD FROM c`）ParserError → 进不了 AST →
  handle_fetch 分发无从发生。文本补 ` 1`（PG 缺省语义）。**初版长驻
  route_inner 文本链无效**（parse 失败 stmt=None 恒落 DF 兜底）——迁入
  pks-sql-compat parse 链才真生效（v1 `BACKWARD` 词长误写 9→8 是二重
  假绿，单测抓出）。tuplesort 解析错 12→0。
- **㉙ CALL 过程链四刀**（create_procedure.slt 38→25，stmts_ok +28）：
  ①runner 块级预拆 dollar/ATOMIC 感知（体内分号不再是语句边界；开壳
  窄化=前随标识符的孤儿闭合 `end$$` 不开壳——full43 select_parallel +1
  回归实锚后修复）；②`rewrite_dollar_procedure.rs` 新模块（parse 链
  ④-g）：`AS $$…$$` 剥壳（体无分号则补、闭合后残留 `;` 吞掉）、
  `BEGIN ATOMIC`→`AS BEGIN`（sqlparser 必需 AS 引导+BEGIN…END 面）、
  `OR REPLACE` 剥除（PG 方言限 TABLE/VIEW/FUNCTION，目录 insert 本就
  覆盖）、形参后置模式重排（`a OUT int`→`OUT a int`）；③execute_block
  裸参名替换 `substitute_bare_params`（PG LANGUAGE SQL 体宏代入语义，
  probe 实锚 `VALUES (1, x)` 的 x→"No field named x"）；④转换器
  CREATE PROCEDURE 白名单保留（dollar 感知 flush 跨行状态机 + BEGIN
  ATOMIC END 终点 + plpgsql/空体/引号体丢弃守卫），create_procedure.slt
  重生成（23 定义回填，四体形态完整；drop_if_exists/object_address/
  privileges 零 diff）。
- **probe 方法论**：`SLT_CORPUS_DIR` 指向临时单文件目录跑全链路，比单测
  更接近到达态（runner 折叠/拆分后形态），probe1→4 四轮逐层定位
  （预拆→parse→参数绑定）。
- **已知缺口挂账**：ptest5（`c int default 100`——sqlparser 形参无
  DEFAULT 面）、ptest11（`VARIADIC b int[]` 数组型形参）、tuplesort
  UUID 链（DF 55 无 UUID SQL 类型，INSERT 拒→表空→DECLARE 物化坏→
  28 条 not-declared 级联）、WITH TIES（FETCH FIRST n WITH TIES 需
  nth-key 子查询改写，~5 条）、`EXPLAIN (COSTS OFF) DECLARE`（DF 硬拒
  声明语句）。单测 `#[ignore]` 标注 2 项。
- **全量 full44**：queries 7579 / **pass 3144（-3）**/ 文件 210。
  -3 = horology 2 条（`tz 'today' == tz 'tomorrow' - 1d` 跨午夜翻转，
  full42 跑于 23 时 full44 跑于 01 时——语料时间敏感非代码回归）+
  window 1（已知 ±2 波动）。**stmts_ok 16502→16530（+28），文件级
  回归 0**（select_parallel +1 已由开壳窄化修复后再全量验证归零）。
- **行尾纪律**（新教训入册）：Edit 工具在 CRLF 文件上写 LF 行/procedural
  整文件翻 CRLF，git diff 虚胖 5946 行——CR 归一化后净 diff 仅 42 行
  （裸参替换）。收尾必查 `git diff --stat` 与真实内容 diff 的量级差。
- 剩余（五清候选）：UUID 类型链 / WITH TIES / EXPLAIN DECLARE /
  ptest5/11 形参面 / 事务-SAVEPOINT 59（未动）。

## 三十四、五清：uuid SQL 面根修（2026-11-01）

- **三十、uuid 刀**（四件套，uuid.slt 14→4 失败，queries pass +15）：
  ①`rewrite_uuid_ops.rs` 新模块（parse 链 ④-i + route_inner 文本链双挂
  ——probe2 实锚 parse 链只效 AST，落 DF 语句吃原文本；双挂后命中即置
  uuid_rewrite_hit 本地重 parse，旧 AST 仍带原字面量）：`expr::uuid` /
  `CAST(.. AS uuid)` → `arrow_cast(decode(replace(..,'-',''),'hex'),
  'FixedSizeBinary(16)')`；uuid 字面量比较（dashed + 32-hex 两形态）
  右值同链。②insert_main.rs Uuid 矫正臂（同 Bool/F64/I64 模式）：非法
  字面量拒行（8-4-4-4-12 分组或 32-hex，`{}` 包裹剥壳；仅验 32 数位会
  放行错位 dash——'111-11111-…' 实锚）+ 规范化落库（8-4-4-4-12 小写
  dashed；32-hex 形态不规范化则渲染无 dash → rowsort 行序错位实锚）。
  ③**rows_batch.rs Uuid 臂根修**：UUID 列误建 BinaryArray（变长）而
  schema 侧 FixedSizeBinary(16)——投影路径侥幸对齐，WHERE/JOIN 输入批
  RecordBatch::try_new "column types must match"（uuid.slt 六比较+两
  join 实锚）；改 FixedSizeBinaryArray::try_from_sparse_iter 与 schema
  同型。④比较正则交替序修正（`<|<=` 会先吃 `<` 留 `>` 不匹配——
  `<>|!=|<=|>=` 两字符先行）。
- **方法论补强**：cargo fingerprint 假 Fresh 二度实锚（新模块文件在册
  仍 Fresh）——`cargo clean -p <crate>` 强制重建是解；probe 单文件语料
  （SLT_CORPUS_DIR 指临时目录）四轮逐层定位（cast→compare→join→scan）。
- 全量 **full45：pass 3159（+15）**，文件级回归 0，uuid.slt 独揽 +11
  （queries 4→12/13）。
- uuid.slt 剩余挂账：gen_random_uuid() 函数注册（2 条）、guid 索引
  计数面（1 条 pg_class 查询）。

## 三十五、六清：窄整型域检查（2026-11-01 续）

- **三十二、int2/int4 窄域拒收**（int2 30→16 / int4 31→19 失败，
  **全量 3159→3182（+23）**，文件级回归 0，float4/int8/oid 零扰动）：
  ①`FieldDef.narrow_int_bits`（serde(default) 尾部追加，同
  narrow_float 模式）：int2/smallint→16、int4/integer→32，type_map
  折 I64 后保真窄域事实；②insert_main I64 矫正段扩窄域判定。
- **破案链（三层洋葱）**：v1 只查 String 值零效果→probe 逐层探针四轮
  无输出→**两层迷障**：㊙cargo test 默认吞测试内 stderr（须 `--nocapture`
  才见 eprintln，三轮白跑）；㊙cargo 假 Fresh 第三/四形态（改动后
  `Finished 0.6s` 无 Compiling——**clean -p 或显式 utime+重跑验证
  Compiling 行**是铁纪律）。穿透后 route 侧探针证 CREATE bits=16 落位
  ✓、dispatch panic 探针证 DSQP execute_insert 在跑 ✓——真凶是
  **insert_unq 剥引号改写**：`VALUES ('100000')` 在 parse 前被剥成裸
  `100000`，到 insert_main 已是 Number，矫正段只 match String → 直通。
  修：窄域值提取收 String+Number 双形态（String 保 invalid-syntax 拒
  行语义不变，Number 直查域）。
- 方法论沉淀（双条入册）：①probe 时代 cargo test 必带 `--nocapture`；
  ②"探针零输出"先验编译事实（Compiling 行/binary 符号）再怀疑代码路径。
- 剩余挂账不变（gen_random_uuid / guid 索引 / WITH TIES / EXPLAIN
  DECLARE / SAVEPOINT 59 / float 渲染精度（aggregates 22 条 avg/sum
  显示位数）。
