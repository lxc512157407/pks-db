# BATCH-27 审计登记册（err 金矿资产化——1145 条矿脉图 + 立项优先级队列，2026-09-22）

- 基线 commit: 工作区（B26 终验台账 target/slt-ledger-b26b/，12679 ok / 1145 err）
- 触发: 用户裁决"越是 err 越是财富是金矿——不仅不忽略，还要作为与 MySQL 差距的语义表述资产；
  适配层（sqlparser+datafusion）要做语义等价转换"。本批**不修源码**，产出 = 矿脉图资产 +
  立项优先级队列 + 两个 PKS 自身 bug 的发现登记。

## 一、台账口径实锤（本批方法论发现）

- 全局 `kind_counts.stmt_error = 1145` 才是全量；`entries` 里 stmt_error 只有 935——
  runner 台账每文件明细上限 `SLT_MAX_ENTRIES_PER_FILE=50`（tests/slt_corpus_runner.rs:2296），
  超出只计数。5 个重灾文件被截：gis-rtree(-102)/regular_expressions_func(-49)/
  type_bit_myisam(-35)/join_nested(-14)/archive(-10)。
- **教训**：拿 entries 直接分桶会把 210 条（18%）按有偏样本归类。矿脉图脚本对被截文件
  按已录域分布加权外推，凑齐全量口径（外推后总和自洽 = 1145）。

## 二、矿脉图（1145 条全量口径，2026-09-22 时点）

常驻资产：`scripts/slt_err_mine_map.py`（跑批后对任意 ledger 生成，用法 `py scripts/slt_err_mine_map.py <ledger.json>`）。

| 域 | 条数 | 占比 | 性质判定 | 依据（核证） |
|---|---|---|---|---|
| 其他-未分类 | 186 | 16.2% | 长尾混合（每签名 <6 条的散错） | 签名 top15 人工过目：多为隐式类型强制/GROUP BY 严格模式的变体 |
| 空间函数-ST_* | 152 | 13.3% | **引擎立项（从零）** | 全仓 grep ST_GeomFromText 零命中；pks-spatial 仅 rtree(278 行)；主体 gis-rtree.slt |
| ParserError-方言 | 121 | 10.6% | 混合：CTE 族/双 ON 嵌套/RENAME 旧语法 | join_nested 25、with_non_recursive_bugs 15、func_sapdb 10 |
| 缺表-级联/残骸 | 82 | 7.2% | **级联，源头可修** | ctype_like_range 25 条源头=CREATE VIEW 体含 LIKE_RANGE_MIN/MAX 缺函数（CREATE VIEW 本身 DF 原生支持）；etag 14、heap_hash 9 |
| DF优化器-常量折叠cast | 81 | 7.1% | DF 深水区（B19 已挂账） | regular_expressions_func 34 主体 |
| 隐式类型强制-coerce | 68 | 5.9% | **MySQL 隐式转换语义 vs DF 严格类型**（设计哲学差） | type_bit_myisam 33、archive like "25050%" 数字列字符串比较 |
| auto_increment(NOT NULL) | 55 | 4.8% | 引擎立项（已评估：建表识别+分配器+持久化三件套） | archive.slt t5 = `a int NOT NULL auto_increment`（corpus:3779 实锤） |
| 缺列-级联/残骸 | 46 | 4.0% | 级联（上游建表/ALTER 失败） | join_nested 12、partition_column 11 |
| charset前缀-_utf16 | 33 | 2.9% | **适配层便宜活**：B16 已剥过 `_ucs2 x'..'` hex 形态，`_utf16 x'..'` 同族漏网（regular_expressions_func 16+ctype_recoding） | 报 Prefixed AST；**DF55 原生有 regexp_like**（registry regex/regexplike.rs 实锤）——剥前缀即解锁函数 |
| non-nullable声明违背 | 32 | 2.8% | **PKS 自身 bug（数据正确性）** | round.slt：`tinyint not null` 列 INSERT `'127.5'` 超范围——写路径静默 NULL 化、INSERT 报 ok、SELECT 崩 "declared as non-nullable but contains null"。MySQL 语义：严格模式拒、非严格截断；静默 NULL 是最坏路径 |
| info_schema-MySQL专有表 | 31 | 2.7% | 引擎立项（B26 挂账：自研 MySQL 兼容视图） | statistics/key_column_usage 等 DF information_schema 无此表 |
| already exists级联 | 29 | 2.5% | 级联（分区违规 DDL 意外成功残留，B18 定案挂账） | partition_column 5、join_nested 3 |
| 全文索引-MATCH AGAINST | 28 | 2.4% | **引擎立项（半成品：算法层已在仓）** | pks-fulltext 已有 bm25 index/rrf/predictor + tokenizer；缺 sqltorel MatchAgainst AST 接线 + SQL 层 |
| auto_increment(PK NULL) | 24 | 2.1% | 同 NOT NULL 族 | key_cache 12 |
| etag函数族 | 24 | 2.1% | **适配层便宜活：纯 UDF** | etag.slt 全部 statement ok 块（无 pinned 期望，只求不报错）；HeatWave 专有函数，确定性哈希 UDF 即收编 |
| 语料残骸-csv数据流 | 22 | 1.9% | **语料/转换器问题（非引擎账）** | csv.slt CSV 数据行漏成 SQL 语句（TokenizerError）；ps_type_deduction 7 |
| join条件空-B25残余 | 21 | 1.8% | 转换器漏改写形态 | join_nested 族混合 JOIN 链 B25 只改了一种形态 |
| BIT算术 | 21 | 1.8% | 已裁决接受（B11 回退教训：BIT→I64 触发 fast_scan panic） | type_bit_myisam |
| 隐式类型强制-比较 | 18 | 1.6% | 同 coerce 族 | partition_datatype Timestamp=Int64 等 |
| info_schema-MySQL扩展列 | 12 | 1.0% | 引擎立项（B26 已登记：table_comment 等） | |
| 隐式类型强制-布尔AND/OR | 11 | 1.0% | 同 coerce 族（`WHERE a AND 1` 数字真值） | |
| INSERT DEFAULT VALUES | 9 | 0.8% | 小立项（DF "Inserts without a source not supported"） | csv.slt |
| CONVERT-字符集 | 7 | 0.6% | 真能力差距（B16 定案不动项） | |
| **Time64-µs/ns不匹配** | 7 | 0.6% | **PKS 自身 bug（类型系统不一致）** | `WHERE pk = TIME'01:00:01'`：列侧 Time64(µs)（plan54 D2 落地）vs 字面量侧 Time64(ns)（DF 默认）——**字面量解析没跟 plan54 对齐**；range_types/func_in_none |
| 存储过程-CALL | 5 | 0.4% | 真能力差距（含 mtr.add_suppression 测试专有） | |
| GROUP BY严格模式 | 5 | 0.4% | MySQL ONLY_FULL_GROUP_BY 宽容面 vs 标准严格 | |
| 投影重名 | 5 | 0.4% | 同族散错 | |
| auto_increment(LAST_INSERT_ID) | 5 | 0.4% | auto_increment 族伴生函数 | |
| 触发器 | 3 | 0.3% | 真能力差距 | |
| IS TRUE/FALSE族 | 2 | 0.2% | 散错 | |

## 三、域归并 → 立项优先级队列（ROI 排序）

### P0：PKS 自身正确性 bug（不是兼容性问题，优先修）

| 编号 | 定级 | 位置 | 现象 | 处置建议 |
|---|---|---|---|---|
| 27-🔴-1 | 🔴 | TIME 字面量解析（pks-datafusion sqltorel 侧，plan54 D2/D4 落账遗漏面） | 列 Time64(µs) vs `TIME'..'` 字面量 Time64(ns)，比较/IN 直接报错（7 条 + 可能未爆的隐患面） | 字面量侧对齐 µs；回归锚点 range_types.slt |
| 27-🔴-2 | 🔴 | 写路径数值转换（executor/DSQP validation 链） | 超范围数值 INSERT 静默 NULL 化：INSERT ok + SELECT 崩 non-nullable（round.slt 32 条；MySQL 严格拒/非严格截断，静默 NULL 最坏） | 按 MySQL 语义二选一（建议非严格截断，语料 statement ok 块兼容）；写路径范围校验 |

### P1：适配层便宜活（纯 UDF / 纯改写，不碰引擎核心，预期 ~100 条）

| 编号 | 定级 | 内容 | 预期收益 |
|---|---|---|---|
| 27-🟡-3 | 🟡 | `_utf16`/`_utf8` 前缀剥离（B16 `_ucs2` 同族扩面，改写层） | 33 条直接 + 解锁 DF 原生 regexp_like（另见与常量折叠 81 条的交集） |
| 27-🟡-4 | 🟡 | `ETAG(...)` 确定性 UDF（语料全 statement ok 块，无 pinned 期望） | 24 条 + etag.slt 缺表级联 14 条 |
| 27-🟡-5 | 🟡 | `LIKE_RANGE_MIN/MAX` UDF（MySQL 内部函数，确定性区间） | ctype_like_range 25 条级联（CREATE VIEW 本身 DF 支持，只缺函数） |
| 27-🟡-6 | 🟡 | join 条件空 B25 残余形态补全（混合 JOIN 链第二种形态） | 21 条 |

### P2：引擎功能立项（正经项目，按性价比排序）

| 立项 | 条数 | 已有地基 | 缺口 |
|---|---|---|---|
| auto_increment 全族 | 84（55+24+5） | 已立项评估（建表识别/Serial 分配器/计数器持久化） | 全部 |
| 空间函数 ST_* | 152 | pks-spatial 仅 rtree | WKB + ST_GeomFromText/ST_Contains 等函数族（最大单一簇） |
| 全文索引 MATCH AGAINST | 28 | **bm25 算法层已在仓**（pks-fulltext：index/rrf/predictor + tokenizer） | sqltorel MatchAgainst AST 接线 + SQL 层 + 索引挂载 |
| info_schema MySQL 视图 | 43（31+12） | DF information_schema 已开（B26） | statistics 等专有表 + 扩展列自研视图 |
| 隐式类型强制族 | 97（68+18+11） | 无 | MySQL 数字↔字符串隐式转换（设计哲学差，可做 session 级 sql_mode 开关降级） |

### P3：挂账/接受（已有裁决，不重复立项）

DF 常量折叠 cast 81（B19 挂账）、BIT 算术 21（B11 裁决接受）、CONVERT 7（B16 不动项）、
CALL/触发器 8（真能力差距）、语料残骸 csv 22（转换器 CSV 数据流，另案）。

## 四、与用户"金矿"诉求的对表

1. **"当别人想知道我们和 MySQL 的差距"** → 矿脉图即查询面：30 域 ×（条数/性质/依据/处置），
   每批跑批后重新生成，兼容性工作分母（plan55 支柱四）从此有**结构化的分子口径**。
2. **"适配层要做语义等价转换"** → P1 三项就是：剥前缀（_utf16→裸字面量）、补 UDF
   （ETAG/LIKE_RANGE→确定性实现）、改写（JOIN 链→标准嵌套）。纪律沿用 plan55 方言转换登记表：
   每条转换记录退役条件。
3. **"越是 err 越是财富"** → 本批从 err 里挖出 **2 个 PKS 自身正确性 bug**（27-🔴-1/2，
   合计 39 条受累）——这类不是"和 MySQL 的差距"，是"我们自己的错"，混在兼容性账里会污染
   差距表述，必须先剥离。

## 五、验算

- 矿脉图 30 域总和 = 1145 = kind_counts.stmt_error ✓（外推取整后自洽）
- P0 39 + P1 ~103 + P2 ~404 + P3 ~139 + 长尾其他 186 + ParserError/级联混合 274 ≈ 1145
  （P2/P3 边界有交集：缺表级联 82 的源头分属 P1 函数缺与 P2 立项，归并去重后余量在长尾）

## 六、回归锚点

- 本批零源码改动（纯分析+脚本入库）；`scripts/slt_err_mine_map.py` 对 B26 台账复跑输出与册内数字一致
- 后续每批跑批后：`py scripts/slt_err_mine_map.py target/slt-ledger-<批>/slt-ledger-latest.json`
  生成当批矿脉图，入册对比（域迁移 = 兼容性工作的可见进度）
