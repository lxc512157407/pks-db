# BATCH-21 审计登记册（MySQL 日期时间抽取/拼合函数族 time/date/timestamp，2026-09-22）

- 基线 commit: 工作区（plan55 外部语料战役线第十一批，接续 BATCH-20）
- 触发: B19 台账 `Invalid function 'time'/'timestamp'/'date'` 合计 17 条
  （func_sapdb.slt 为主）。BATCH-19 曾挂账"渲染口径需对拍"——本批核证
  plan54 P0 两项（D2 TIME→FieldType::Time、D4 微秒+UTC）已落地，渲染底座
  就绪，解锁实施。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|---|---|---|---|---|---|
| 21-🟡-1 | 🟡 | crates/pks-sql-compat/src/date_functions.rs `time_of`/`date_of`/`timestamp_of`（新，mysql_date_family 模块内） | MySQL 日期时间抽取/拼合函数 DF 不内置 → `Invalid function`（time 9 / timestamp 6 / date 2） | 三枚 UDF 挂既有 MysqlDateFamilyUdf 族框架（BATCH-13 建立的按名分发主体），复用 parse_dt/parse_hms_micros/target_days_to_ymd 精确历法辅助 | time_extract_family_tests 5 组（含语料全形态：`time("1997-12-31 23:59:59.000001")`→抽时间、`25:59:59`→NULL、`-73:42:12`±838h 宽时分秒原样、`timestamp("2001-13-01",…)`→NULL、date-only 补 `00:00:00`） |
| 21-🟡-2 | 🟡 | crates/pks-sql-compat/src/functions.rs + crates/pks-datafusion/src/context.rs | 新 UDF 未注册进 DataFusion 上下文 | 三工厂 + 覆盖测试清单（29→32 厂）+ context 三注册 | all_udf_factories_construct_with_names（32 厂） |

## MySQL 语义口径（标准行为对照，全部按语料 pinned）

- `time(x)`：datetime 形态取时间部分（小时>23 → NULL，MySQL warning 语义）；
  纯时间字面量可负、±838h 宽时分秒（MySQL TIME 域）校验后原样；date-only
  → `00:00:00`
- `date(x)`：取日期部分；time-only → NULL；非法日期（月 13）→ NULL
- `timestamp(d[,t])`：双参 date+time 拼合（日期/时间分别校验）；单参 datetime
  校验后归一化，date-only 补 ` 00:00:00`

## 战果（mysql-mtr-10pct 101 文件全景）

- **B20g 基线 12461 ok / 1252 err（90.3%）→ B21 终验 12483 ok / 1230 err
  （90.5%）**：+22 ok / -22 err
- `Invalid function 'time'/'timestamp'/'date'` 17 → **0**（func_sapdb.slt
  主体）
- **对 BATCH-13 基线 82.7% 累计 +7.8pp**

## 回归验证

- pks-sql-compat **204/204**（+5 time_extract_family）；`cargo check --lib` 零错误
- pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**（零误伤）
- 台账：target/slt-ledger-b21/ + b21-pks/ + b21-slt/

## 方法论：plan54 解锁链

本批是 plan54 规格反哺语料战役的首例：BATCH-19 挂账理由"渲染口径需对拍"，
核证 plan54 §4.1 D2/D4 两项已落地（translator.rs:75 / arrow_conv.rs:42 修复
标记）后确认底座就绪——**挂账项要定期对照规格的修复状态复审，别让过时挂账
挡住可做的收益**。
