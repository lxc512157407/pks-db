# BATCH-24 审计登记册（复合 ALTER 动作子句拆分——语义等同预处理续，2026-09-22 深夜）

- 基线 commit: 工作区（plan55 外部语料战役线第十四批，接续 BATCH-23）
- 触发: B23 首轮放行复合 ALTER 失败（`add column x, add key ..., drop key ...`
  后随不支持子句整条报错 → 保守化整条跳 → heap_btree/hash 的 new_col 级联
  仍在）。用户方向"语义相同就预处理"的完成态。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|---|---|---|---|---|---|
| 24-🟡-1 | 🟡 | scripts/mysql_mtr_to_slt.py `_strip_compound_alter`（新函数） | 复合 ALTER 整条失败或整条跳过 → ADD COLUMN 语义丢失 → new_col 缺列级联（heap_btree:214 / heap_hash:184） | **顶层逗号拆分（括号/字符串感知）+ 逐子句过滤**：保留 ADD [COLUMN]（列定义形态）与 RENAME（TO/COLUMN），丢弃索引/约束/分区子句（ADD KEY/INDEX/PRIMARY/UNIQUE/FOREIGN/PARTITION、DROP、CHANGE、MODIFY 等）——与 CREATE 表内联索引剥离同一语义决策（PKS 无二级索引对象，建表时已剥，ALTER 增删索引同理无对象可动）。无可保留子句或本就无丢弃子句 → 原样交还（runner 分流处理） | 6 形态测试全过；self-test 38/38（+2）；语料重生成 heap 两文件 add column new_col 各 1 条 |

## 战果

- **B23b 基线 12660 ok / 1157 err → B24 终验 12669 ok / 1155 err**：+9 ok / -2 err
  （heap_btree +2、heap_hash +3、myisam +2 及零星）
- **对 BATCH-13 基线 82.7% 累计 +8.4pp**（当日累计 BATCH-21~24 净 +211 ok）

## 回归验证

- self-test **38/38**（+2）；runner 19/19；pks-native **152/152 = 100%**；
  sqlite select1 **659/1000 持平**
- 过程注记：跑批首撞同事 pks-storage WIP 瞬态编译错（E0005 refutable
  pattern，pax_table_write.rs:328）——**未动同事文件**，等待其稳定后重试
  通过。同事 batch-3a 向量链在途，本批不与其冲突面交叉

## 剩余错误簇可动性评估（收尾盘点）

| 簇 | 量 | 可动性 |
|---|---|---|
| table not found | 135 | top = ctype_like_range 25（like_range_min 内部函数，不值得）、etag 16（扩展函数）、comment_column2 15（information_schema 扩展列）——**函数/schema 能力缺，非语料侧可消** |
| Cannot coerce 54 | — | BIT 算术 45（plan54 已裁决接受）+ 零星——**接受代价** |
| simplify_expressions 50 | — | hex 常量折叠 non-UTF8（DF 侧深水区） |
| NOT NULL(auto_inc) 46 | — | auto_increment 列语义，引擎功能立项 |
| No field named 38 | — | SELECT 位双引号（MySQL/标准冲突面，B17 保护）+ stale provider |
| st_geomfromtext 33 + etag 25 + 空间族 | ~60 | 空间函数族大立项 |
| MATCH AGAINST 28 | — | 全文索引引擎立项 |
| already exists 28 | — | 分区 pinned 语义（B20 处理过，残量为 5.x 冲突面） |
| ParserError 残 | ~45 | 16 条 `,` 括号表清单 + 10 条双 ON 嵌套 + 零星 |
| Prefixed{17} / Convert{7} / CALL mtr{5} | 29 | MySQL 专有 AST（CONVERT USING charset 可做但量小；mtr 存储过程非 SQL） |

**结论：语料侧低垂果实已全部摘完**——剩余错误 90%+ 是引擎功能立项（空间/全文/
auto_increment/information_schema 扩展）或 DF 深水区（常量折叠 cast），语料/
转换器/注册层面无可再消的错误簇。后续收益必须来自引擎侧立项。
