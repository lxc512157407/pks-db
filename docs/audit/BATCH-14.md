# BATCH-14 审计登记册（CREATE 方言族级联歼灭：转换器括号 bug + 表选项/列属性剥离 + 类型映射兜底，2026-09-21）

- 基线 commit: 工作区（plan55 外部语料战役线第五批，接续 BATCH-11/12/13）
- 触发: 用户裁决"外部语料 ok 率继续往上打"。18:27 轮台账（12090 ok / 1982 err ≈85.4%）
  错误分布：table not found 级联 456 条为最大头——根因不是引用语句，是上游
  CREATE TABLE 因方言形态失败（149 条失败 CREATE 溯源六族根因）。
- 方法: 级联溯源（CREATE 失败 → 同文件 table not found 计数）+ 原始 .test 语料
  对照（区分"语料原生破碎" vs "转换器制造"）。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|------|------|-----------|------|------|-----------|
| 14-🔴-1 | 🔴 | scripts/mysql_mtr_to_slt.py `_INLINE_INDEX_RE` | **转换器括号配平 bug（嵌套列清单截断）**：前缀索引 `key(t1(250))` / `KEY key_a(a(3))` / `index (b))` 的列清单正则 `[^)]*` 在嵌套括号处提前终止——吃掉内层 `)` 留下外层 `)` 残留 → CREATE 括号不配平 ParserError → 表建不出 → 全文件 table not found 级联。myisam.slt:1208 / ctype_mb.slt:23 / partition_order.slt:428,470 三处实锤（对照原始 .test 证实是转换器制造，非语料原生） | 列清单改一层嵌套感知 `\((?:[^()]|\([^()]*\))*\)`（`_COL_LIST`）；捕获组改命名 g1/g2/g3 | self-test 25/25（含 `key(t1(250))` 三形态 + 括号配平断言） |
| 14-🟠-2 | 🟠 | 同文件 `strip_mysql_tail` + `_TABLE_OPTS_TAIL_RE` | **表选项链漏剥**：`TAIL_OPTIONS` 常量是死代码（定义未接线）；内联版只认"`)` 后紧贴单选项"——`) engine=heap comment="..." avg_row_length=100 min_rows=1 max_rows=100;` 多选项链 / 双引号 COMMENT / 数值选项全漏 → heap_btree 等文件 CREATE 失败 | 新 `_TABLE_OPT` 选项清单（ENGINE/AUTO_INCREMENT/CHARSET/COLLATE/ROW_FORMAT/COMMENT 双引号/AVG_ROW_LENGTH/MIN_ROWS/MAX_ROWS/KEY_BLOCK_SIZE/CHECKSUM/DELAY_KEY_WRITE/PACK_KEYS/INSERT_METHOD/STATS_*/STORAGE/TABLESPACE/DIRECTORY）+ 链式 tail 正则 + DDL 门（防误伤 SELECT）；`\)\s*\)` 双括号残留一并归一 | self-test + heap_btree/myisam 语料重生成后 CREATE 全通 |
| 14-🟠-3 | 🟠 | 同文件 `_COL_CHARSET_RE` / `_COL_UNICODE_RE` / `_COL_SRID_RE` | **列级字符集/SRID 属性漏剥**：`CHAR(4) CHARACTER SET utf8mb3` / `TEXT CHARSET ucs2 COLLATE ucs2_unicode_ci` / `char(10) unicode` / `GEOMETRY NOT NULL SRID 0` → DF ParserError "Expected: ',' or ')' after column definition" → ctype_mb/ctype_ucs_myisam/gis-rtree 级联 | 三条剥离规则：列级 charset/collate 后缀（值断言防吞 NOT NULL——初版把 `unicode not null` 吃成 `null` 的教训）；unicode 别名形态；SRID 数值修饰 | self-test（utf16/SRID 用例按新契约更新） |
| 14-🟡-4 | 🟡 | 同文件 `normalize_mysql_expressions`（新函数） | **CTAS 无 AS + 字符集前缀字面量**：`CREATE TABLE t1 SELECT _utf8mb3'test'` → DF "Unsupported ast node: PrefixedString"。AS 判定若整条搜会被 SELECT 列表里的 `as c1` 短路（调试实录） | 表名↔SELECT 窗口内判 AS；前缀 `_utf8mb4/_latin1/...` 剥前缀保字符串本体；括号+SELECT 混合形态（1 行）降级纯 CTAS | 语料重生成 ctype_mb/ctype_recoding CREATE 通 |
| 14-🟡-5 | 🟡 | 同文件 `_UNIQUE_USING_RE` | `UNIQUE USING BTREE(c1)`（USING 在括号前）`_UNIQUE_KEY_RE` 只认括号后形态 → heap_btree "Expected: a list of columns" | 补前缀形态 → `UNIQUE (c1)` | self-test |
| 14-🟠-6 | 🟠 | crates/pks-sql-compat/src/translator.rs sql_data_type_to_field_type | **GEOMETRY 族 / FIXED 类型未映射**：sqlparser 解析为 Custom，落 `_ => Err`（"暂未映射"）→ gis-rtree（50 错/文件）/ fk_datatypes / etag 全文件 table not found 级联 | GEOMETRY/POINT/LINESTRING/POLYGON/MULTI* 族 → Bytes（WKB 原始字节）；FIXED（MySQL NUMERIC 同义词）→ String。未知 Custom 仍显式报错（兜底门不开） | translator::tests::test_type_map_geometry_fixed_custom（170/170 绿） |
| 14-🟡-7 | 🟡 | scripts/mysql_mtr_to_slt.py `_TYPE_COL_DEF_AHEAD` | **列名恰叫 KEY/INDEX 的误剥回归**：`key varchar(10), index int`（myisam 列定义）与命名索引 `KEY text (text)`（索引名恰与类型词同名）需要判别 | 判别键 = KEY/INDEX 后"名+类型词"复合前瞻：名字后直接跟类型词 → 列定义不剥；名字后跟括号（内容为标识符清单）→ 索引剥（`_TYPE_MODIFIER_RE` 内容层双保险仍在） | self-test（`key varchar(10), index int` 保留 + `KEY text (text)` 剥除） |

## 正则调试实录（方法论沉淀）

1. **Python 正则 `|` 优先级陷阱**：`(?:\s+OPT1|OPT2)+` 拼接多分支清单时，`|` 把
   "\s+OPT1" 与 "OPT2…" 切成并列——第二段起不再要求前导空格，链式配对必断
   （表选项链剥除静默失效的最小复现：`(?:\s+(?:ENGINE…|AVG…))+` 只配末段）。
   解药：分支清单整体再包一层 `(?:)`。
2. **可选段贪婪吞界**：类型捕获组 `\s*(?:\(...\))?` 的 `\s*` 贪婪吞掉后随空格，
   charset 后缀段接不上（TEXT CHARSET 漏剥根因）；值段 `[^\s,)]+` 会把下一列
   属性词吞进（`unicode not null` → `null`，反向制造语义破坏）。解药：断言收口
   （`(?=\s*[,);]|$)` / 关键词白名单前瞻）。
3. **单行正则判不了语义角色**：`KEY text (text)` 索引名与类型词同名——纯词法
   黑名单必有一侧误伤。最终判据回到"结构形态"（名后是否跟括号 + 括号内容
   是否标识符清单 vs 纯数字修饰符），与 AUDIT-SOP"枚举变量名=字面量匹配
   代替语义匹配"教训同构。
4. **stale 模块缓存假阴性**：py heredoc 内 importlib 重载同路径模块，正则已
   修但 sub 结果看似未变——逐段 `re.search` 单测才区分"正则不匹配"与"门没进"。

## 战果（mysql-mtr-10pct 101 文件全景，2026-09-21 晚终验）

- **基线 12090 ok / 1982 err（85.4%）→ 终验 12442 ok / 1628 err（88.4%）**：
  +352 ok / -354 err / 通过率 +3.0pp；语句总数 14161（分母含跳过口径与 BATCH-13 一致）
- 根因歼灭映射（修复前 → 后 err）：
  - partition_order.slt：36 → **1**（级联全灭）
  - myisam.slt：49 → **2**（级联全灭）
  - lead_lag_explain.slt：50 → **3**
  - archive.slt：~80 → **65**（闭括号修复释放 1397 ok）
  - heap_btree.slt：50 → 28（engine=heap 表选项链剥除生效）
  - gis-rtree.slt：50 → 152（err 数上升=语料面展开：GEOMETRY 表建起后，
    ST_* 空间函数族 152 条 exec error 诚实入账——从"级联不可见"到"能力差距可见"）
  - etag.slt：50 → 48（`Invalid function 'etag'` 25 条=真方言差，另案）
  - ctype_like_range.slt：27 → 27（`like_range_min/max` 函数族缺口，另案候选）
- 剩余 top 错误（下一批候选）：NOT NULL 约束插入语义 188、
  information_schema.schemata 48、Unsupported ast node 72+26、
  simplify_expressions 49、Cannot coerce 49

## 回归验证

- pks-sql-compat 170/170（+1 test_type_map_geometry_fixed_custom）
- 转换器 self-test 25/25（3 条用例按新契约更新：utf16 剥除 / SRID 剥除 / KEY text 剥除）
- pks-native 全量 sweep：152/152 = 100%（0 mismatch 0 exec_err，零破坏）
- 跑批台账：target/slt-ledger-b14-v2/（mysql）+ target/slt-ledger-b14-pks/（pks-native）

## 过程注记（两次跑批被打断的排障）

1. 第一次：LNK1104/os error 5 `pks-resp-server.exe` 文件占用——15:29 同事会话
   拉起的服务，RESP PING 探活 3.5h 无响应，确认挂死后 taskkill。
2. 第二次：同款占用复发（19:03 拉起、父进程已退出、PING 无响应）——同一
   拉起链的第二次尝试。清理后第三次起跑成功。
3. **教训固化**：`target/debug/pks-resp-server.exe` 是 resp-server 的默认编译
   产物路径，服务挂死时 exe 文件锁会打断全部全量编译。起跑前双查建议扩为
   三查：`tasklist | grep -iE "cargo|rustc|resp-server"` + PING 探活 7640。
