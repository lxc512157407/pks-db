# BATCH-20 审计登记册（MySQL 分区 DDL 语义校验 + 转换器分区 KEY 保护，2026-09-21 深夜~22 日）

- 基线 commit: 工作区（plan55 外部语料战役线第十批，接续 BATCH-19）
- 触发: B19 剩余 1252 err 中分区语义双簇 = expected_error_not_raised 87 +
  already exists 31。根因链：`--error ER_FIELD_TYPE...` pinned 的分区违规 DDL 在
  PKS 分区降级单表后**建表意外成功** → 期望错误未 raise + 表残留 → 后续
  CREATE 撞已存在。BATCH-18 曾裁定"引擎深水区挂账"，本批按用户"按具体原因 +
  标准行为对照处理"指示重新攻。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|---|---|---|---|---|---|
| 20-🔴-1 | 🔴 | scripts/mysql_mtr_to_slt.py `_INLINE_INDEX_RE` | **转换器分区 KEY 误吃（新发现真 bug）**：`PARTITION BY KEY (a)` / `SUBPARTITION BY KEY (a)` / `SUBPARTITION BY LINEAR KEY (d,c)` 的 KEY 被内联索引剥离器当索引吃光，残留残缺 `partition by;`（partition_datatype.slt 全部 51 条 key 分区语句实锤，原始 .test 全貌 `partition by key (a)`）。此前一直靠 Rust 侧 strip_partition_clause 兜底掩盖 | 加 `(?<!BY )(?<!LINEAR )` 前导保护——紧跟 BY/LINEAR 的 KEY 是分区键声明不剥 | self-test 29/29（+3 分区 KEY 保护用例）；语料重生成 51 条修复 |
| 20-🟠-2 | 🟠 | crates/pks-sql-compat/src/parser.rs `mysql_partition_violation`（新函数，~200 行） | **分区违规 DDL 建表意外成功**（87 expected_error + 31 already exists 根因） | 建表执行点（router.rs CreateTable 分支）词法级校验，违规 → Err（不建表 = pinned 行为）。八类规则：①禁型键（FLOAT/DOUBLE/DECIMAL/NUMERIC/TEXT 族/BLOB 族/BIT/ENUM/SET/TIME/JSON/GEOMETRY）；②重复键；③MAXVALUE 后跟非 MAXVALUE（LESS THAN）；④LESS THAN 值数≠键数；⑤VALUES IN 含 MAXVALUE；⑥多键 VALUES IN 裸标量/元组值数≠键数；⑦空 PARTITION BY；⑧LESS THAN 含 NULL | partition_violation_tests 7 + extended 6 = 13 测（sql-compat 196/196 全绿） |

## 分层决策记录（首轮放错层的修正）

首轮把校验放在 `parse_sql` 入口 → 立即被跑批证伪（ok -7）：**parse_sql 失败会让
route 落 DataFusion 兜底，而 DF 方言同样接受分区语法、照样建表**——校验形同
虚设。修正：撤 parse_sql 门，校验移到 router 的 CreateTable 分支（有原始 SQL
文本 + 建表前 + 单语句 AST 保证）。教训：**"拒绝建表"语义必须挂在建表执行点，
parser 层的拒绝会被兜底路径吞掉**。

## 两轮误伤与修正（纪律：语料 pinned 行为是唯一仲裁）

| 误伤 | 现象 | 修正 |
|---|---|---|
| 禁表加 TIMESTAMP/DATETIME | partition_pruning.slt:2356 `RANGE COLUMNS(f1)`（f1 DATETIME）在 **ok 块**被拒 → t1 不建 → 3 条级联（Δok -3） | 撤禁——MySQL 8.0 允许日期时间族作 COLUMNS 键，语料有合法用例；partition_column 的 TIMESTAMP error 块是 5.x pinned 行为，两版本冲突时**合法面优先**（误伤成本 > 挂账成本），转挂账 |
| VALUES IN 含 NULL 判拒 | 语料 217/238/313 行 ok 块实证 `values in (1,3,5,7,9,NULL)` 合法（MySQL LIST 语义允许 NULL 入列） | NULL 禁规则收窄到仅 VALUES LESS THAN（RANGE 边界禁 NULL），IN 放行 |

## 战果（mysql-mtr-10pct 101 文件全景）

- **B19 基线 12458 ok / 1252 err（90.3%）→ B20 终验 12461 ok / 1252 err（90.3%）**：
  净 +3 ok（err 持平）；expected_error_not_raised 87→**86**、already exists
  31→**27**（-4）
- partition_column.slt：ok +10 / err -6（目标文件主收益）
- partition_datatype.slt：转换器 KEY 保护修复 51 条残缺语句（此前靠 Rust 兜底
  掩盖，语料形态恢复正确）
- 确定性验证：B20e/B20f/B20g 三轮全量数字完全一致（无抖动）

##  honest 备注（收益被抵消的归因）

全局净收益仅 +3 ok 的原因：目标簇修复（+10/-6/-4）被**预存跨文件状态泄漏**
抵消——gis-rtree/opt_hints 两文件的全景跑数字受前文件脏状态影响（单隔离跑
与 B19 全景不可比，opt_hints 实证 flaky 4/5↔7/2）。该泄漏是既有问题非本批
引入，单独立项排查（sweep 每文件共享 DB 的状态隔离）。
**→ plan57 终裁（2026-09-24）**："每文件共享 DB"措辞证伪（runner 每文件
新建 DB，slt_corpus_runner.rs:1578 工厂闭包）；数字漂移/flaky 家族经
soak38 + B30 复跑未复现，定性为环境窗口事件（内存挤压/WIP 中间态编译
产物），非进程内状态泄漏。本条是家族首命名处，十次观测至此全部收口。

## 回归验证

- pks-sql-compat **196/196**（+13 分区校验测试）；转换器 self-test **29/29**（+3）
- runner 19/19；pks-native / sqlite：待回填（本批只跑 mysql 全景）
- 台账：target/slt-ledger-b20g/（终验）、b20e/b20f（复跑确认）

## 挂账登记（含 plan54 关联）

- BIT 列算术 `Cannot coerce Binary+Int`（53 条，type_bit_myisam 45 为主）：
  **plan54 §2.1 已裁决**——BIT→Bytes 是 fast_scan panic 事故后钉死决策，
  算术链路断是接受代价，非待修项
- simplify_expressions non-UTF8 cast（34 条）：hex 字面量字符串上下文是标准
  MySQL 行为，DF 常量折叠 Binary→Utf8 失败——plan54 §4.2 裁决准则下属
  "偏离标准且伤害正确性"的真差距，DF 侧处置，挂账
- time/timestamp/date 函数族（17 条）：**BATCH-21 已解锁**——plan54 D2/D4
  落地下渲染底座就绪
