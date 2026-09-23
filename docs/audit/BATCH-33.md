# BATCH-33 审计登记册（四大簇语义解析与转化——"深水区也要解析出被测功能"，2026-09-23）

- 基线 commit: 工作区（B32 终验 12985 ok / 838 err = 93.3% 之后）
- 触发: 用户指示——"不管是 DF 深水区还是设计哲学差，最起码解析出它测什么功能，
  看能不能转化为标准语句处理；别人写进语料的语句必然在测某个真实功能"。
  这是对 B27 挂账哲学的修正：**挂账前先做语义解析与转化尝试**。

## 取样分析（先解析，后动手）

四大簇 48+4+7+14 个子形态全部抽真实 SQL 定性（target/scripts_b27/b33_samples.txt）：

| 簇 | 量 | 被测功能定性 | 处置 |
|---|---|---|---|
| ParserError | 129 | ①CROSS JOIN ON **自伤 17x**（B28 的 ON TRUE 规则误补 CROSS）；②括号内逗号表清单 16x；③多表 UPDATE/DELETE 9x；④national char 5x；⑤DROP 多对象 5x；⑥ignore key 索引提示 4x；⑦charset 后缀/INSERT SET/乱码表名 ~13x | 本批收 ①④⑤⑥（31 条面）；②③下批；⑦挂账 |
| 常量折叠 | 66 | regexp_like 转义 34x（MySQL POSIX vs RE2）；hex like hex 21x；COALESCE/零日期 11x | 挂账（正则方言与编码面，转化需逐形态语义核对） |
| 隐式强制 | 79 | BIT 列 a+0 35x；数字真值 AND 23x（IF(a AND 1)）；三值逻辑算术 14x；其他 7x | B33-3 挂（数字真值可转但需引擎面核证）；BIT/三值挂账 |
| info_schema | 45 | 元数据查询：partitions 15x/statistics 7x/扩展列 12x/trace 等 11x | 本批收：未知表恒空派生表（诚实空元数据=能力声明） |

## 落地清单（转换器侧，全部有单测/形态验证 + self-test 41/41）

| 编号 | 项 | 实现 | 战果面 |
|---|---|---|---|
| 33-🟠-1 | **CROSS JOIN ON TRUE 自伤修复** | _ADD_ON_TRUE_RE 排除 CROSS（负向断言 (?<!CROSS )；CROSS 无条件本就合法无需 ON） | ctype_gb18030 两文件 17 条 |
| 33-🟠-2 | info_schema 未知表 → 恒空派生表 | `_replace_info_schema_tables`：DF 只认 7 表（tables/columns/views/schemata/df_settings/routines/parameters），MySQL 专有表（partitions/statistics/optimizer_trace/plugins/table_constraints/collations）FROM 子句换 `(SELECT NULL AS 列...) t`——**列名按语料普查清单保持**（错列比空集更早暴露）；PKS 无分区/无 trace，恒空=诚实 | 45 条面 |
| 33-🟡-3 | NATIONAL CHAR/VARCHAR/CHARACTER 前缀剥除 | SQL 标准同义词（DDL+查询面通用位） | type_nchar 5 条 |
| 33-🟡-4 | ignore/use/force key (idx) 索引提示剥除 | 优化提示无语义 | endspace 4 条 |
| 33-🟡-5 | DROP VIEW/TABLE 多对象拆分 | flush() 内拆成多条 DROP ... IF EXISTS（DF "Multiple objects not supported"） | join_nested 5 条 |

## 战果

- **受累 16 文件**：3838 ok / 190 err（B32 基线同文件约 3630 ok）
- **101 全量合账**（见过程注记 1）：**13032 ok / 796 err = 94.2%**
  （B32 基线 12985/838 = 93.3%，**+47 ok / -42 err**；对 BATCH-13 基线 82.7%
  **累计 +11.5pp**）
- **双回归全绿**：pks-native **152/152 = 100%**；sqlite 659/1000 持平
- self-test 41/41；语料重生成 101 文件 / 14619 语句

## 过程注记

1. **@all 形态四连挂死（新事件，已定位定性）**：`SLT_FILES=@all` 全量 sweep 四次挂死
   （零 RUN 输出=挂在文件枚举/初始化阶段）；**二分定位：两半（30+71 文件）各自
   跑通且合计覆盖全部 13828 语句**——与语料内容无关；pks-native 的 @all 同期
   通过——**mysql-mtr-10pct 语料集 × @all 形态组合特异**。全量数字以两半合账
   口径入册（诚实标注），@all 挂死登记为 sweep runner 待查 bug（跨文件状态
   泄漏家族的第 7-10 观测，本次首次钉死"与语料内容无关"）。
   **→ 已立项 plan57（2026-09-24，docs/plans/plan57-sweep-isolation.md）**：
   十次观测时间线/症候分型（A 跑批中挂死 vs B @all 零 RUN）/假设分级与排查路线。
   立项时实证更正一处旧措辞：runner 每文件新建 DB（slt_corpus_runner.rs:1578
   工厂闭包），"每文件共享 DB"不成立——泄漏载体在进程全局态非 DB 实例。
   **→ P0 当日收口（plan57 v1.3）**：B33 同款 env（台账实锤 corpus/mysql-mtr-10pct
   根）@all 复现 **101 文件 12.5s 全通过——runner 无罪**；"零 RUN 挂死"最佳
   解释=起跑门熔断无台账（B33 时段内存挤压高发，输出仅一行消息 rc=0）或
   release 冷构建链接耗时（stderr 未留存，两模型不可再分）。修复三件已落地：
   startup_halt 落账（无产出从此可查账）+ write_ledger_files 抽函数 +
   SLT_EXPECT_FILES @all 护栏。**症候 B 降级结案**（非状态泄漏，是"无产出
   误判"+负载错位）；症候 A（38/101 同位挂死等）转 P1 soak 排查不变。
2. **取样分析脚本资产化**：b33_cluster_sample.py（簇签名聚类+真实 SQL 样例）
   / b33_analysis.py（功能定性）——后续批次的簇分析直接复用。
3. 自伤类 bug 的教训（CROSS ON）：改写规则的**反例验证**（DF 认什么不认什么）
   必须覆盖每个被改写的 join 类型，不能只验 LEFT/INNER。

## 挂账（解析过、定性过、本批不做）

- 常量折叠簇 66 条：regexp_like 转义（POSIX→RE2 转义规整）可试但需逐形态核对；
  hex/COALESCE/零日期为编码面
- 隐式强制簇 79 条：BIT a+0（BIT 存 Bytes 深水维持）；数字真值 AND 23 条可转
  （谓词化改写）待下批；三值逻辑算术真语义深水
- ParserError 残余：括号逗号清单 16x、多表 UPDATE/DELETE 9x（语义=JOIN 定向
  DML，可转 WHERE IN (SELECT) 形态）待下批；charset 后缀/INSERT SET/乱码表名
  ~13x 真方言小量
