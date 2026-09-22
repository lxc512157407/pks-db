# BATCH-31 审计登记册（AUTO_INCREMENT 引擎实现——B27 P2 队列第二项，2026-09-23/24）

- 基线 commit: 工作区（B30 终验 12791 ok / 1033 err = 91.9% 之后）
- 触发: 用户"继续"——P2 队列 auto_increment 立项（84 条 + B30 fulltext 暴露的 15 条素材）。
  B27 立项评估"三件套"（建表识别+分配器+持久化）经链路实证后**地基比预想厚**：
  next_auto_id per-table 计数器（state.rs:811）+ F1 撞键自愈 + auto_id.dat 持久化全部已在，
  缺的只是**列位语义接线**。

## 根因链（探针五轮钉死，比立项预想深两层）

1. **DDL 识别断点**：`AUTO_INCREMENT` 在 sqlparser 0.62 里是 `ColumnOption::DialectSpecific`
   （仅 MySQL dialect 产出）。router 三处建表循环此前全丢该 option。
2. **PksDialect 吞词根因**（探针 ai5/ai6 + diag_sp_ast2 双实锤）：router 生产 parse 链
   首选 PksDialect（PG 系）——大写标准形态 `a INT NOT NULL AUTO_INCREMENT`（archive.slt
   :4123 型）在 PksDialect 一级**解析成功但 AUTO_INCREMENT 被静默吞掉**（options 空）；
   反引号/int(11)/小写形态（key_cache 型）PksDialect 拒收落 MySQL 级，DialectSpecific
   保留。同语义 DDL 两种命运。
3. **表级 PRIMARY KEY 回填缺失**（独立旧 bug）：router 从不读 `ct.constraints`——
   `PRIMARY KEY (a)` 表级约束从未写入列位（t5 实测 a(pk=false)）。
4. **key 与列值不同步**：key 分配面（next_auto_id）早已工作，但显式 NULL/缺列时
   列值落 NULL → NOT NULL 校验拒（executor 校验循环）或读侧 non-nullable 崩。

## 落地清单

| 编号 | 定级 | 根因 | 修复 | 落点 | 状态 |
|---|---|---|---|---|---|
| 31-🟠-1 | 🟠 | FieldDef 无 auto_increment 标记 | 字段尾部追加 + serde(default)（entity_graph 持久化是 JSON 自描述，旧 schema 兼容；postcard 面 schema.rs 自述"项目无旧数据"） | pks-common/entity/field.rs | ✅ |
| 31-🟠-2 | 🟠 | DDL 识别丢失（DialectSpecific 无人消费） | 三处建表循环（router.rs CREATE 主循环 / ALTER ADD COLUMN / sql-compat lib.rs）识别 AUTO_INCREMENT token 置位 + 隐含 NOT NULL | router.rs / lib.rs | ✅ |
| 31-🟠-3 | 🟠 | **PksDialect 吞词**（大写标准形态 options 空） | 文本回查兜底：options 无标记且 sql_upper 含 AUTO_INCREMENT 时，列名后无逗号/闭括号跨越即置位（词边界形态由 DDL 语法定义保证） | router.rs CREATE 循环 | ✅ 探针 t7 型归零 |
| 31-🟠-4 | 🟠 | **表级 PRIMARY KEY 不回填列位**（独立旧 bug，B31 顺带修） | 预扫描 `ct.constraints` 的 `TableConstraint::PrimaryKey(PrimaryKeyConstraint{columns: Vec<IndexColumn>})`，回填列位 primary_key+not null（IndexColumn.column 是 OrderByExpr，取 expr 文本+引号风格归一） | router.rs CREATE 循环 | ✅ SCHEMA 直查 a(pk=true) |
| 31-🟠-5 | 🟠 | 自增列显式 NULL = PK NULL 拒（"Primary key 'pk1' cannot be NULL" 20 条） | prepare_row_for_insert 的 PK NULL 检查对 auto_increment 列放行（MySQL 语义=NULL 请求分配） | pks-executor/insert.rs | ✅ |
| 31-🟠-6 | 🟠 | 自增列显式 NULL/缺列时列值不同步 | values 组装段回填循环：PK 自增→key，非 PK 自增→next_auto_id 另行分配；NOT NULL 校验对自增列放行（双保险） | pks-executor/insert.rs | ✅ |
| 31-🟡-7 | 🟡 | 137 处 FieldDef 字面量缺新字段 | 机械批量补（scripts/b31_add_auto_increment.py，花括号配平多行感知）+ 2 处手补（无尾逗号形态） | 全仓 | ✅ 全 target 编译零错 |

## 战果

- **受累六文件（archive/fulltext_order_by/key_cache/heap_hash/archive_bitfield/subselect_innodb）**：
  1811/68 → **1824/55，NOT NULL + PK NULL 拒 25→0（全归零）**，+13 ok
- **101 全量（target/slt-ledger-b31/）**：**12829 ok / 994 err = 92.2%**
  （B30 基线 12791/1033 = 91.9%，+38 ok / -39 err；对 BATCH-13 基线 82.7% **累计 +9.5pp**；
  err 首次破千 → **三位数在望**）
- **双回归全绿**：pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**
- 模块回归：pks-executor insert 100/100；pks-common entity 242/242（含新增 serde 往返断言）
- 探针资产：examples/diag_auto_increment.rs（t5 PK 自增/t6 非 PK 自增/t7 无 PK 自增三形态
  + SCHEMA 直查，常驻）；scripts/b31_add_auto_increment.py（机械补丁工具）

## 已知边界（登记不追）

- 显式值不推高计数器：`INSERT (5,'x')` 后计数器从已用序号续（MySQL 会推高到显式值+1）——
  语料全 ok 块只求单调无 NULL，逐位对账非本批目标（auto_id.dat 恢复面已有 fetch_max 自愈）
- PksDialect 吞词的**治本**（dialect 层把 AUTO_INCREMENT 纳入保留词）影响面大，文本回查
  兜底已覆盖语义面，治本挂账

## 过程注记

1. **schema 直查法**（SCHEMA dump 注入探针）：比继续黑盒 INSERT/SELECT 快一个量级——
   t7"未注册"假象（dump 在建表前）差点误导，双确认后定性 dump 时序。
2. **两根因叠加**是本批深挖主因：PksDialect 吞词（方言层）×表级 PK 不回填（router 层）
   交叉，单修任一都探针半绿。
3. 同事 bench/build 与 pks-resp WIP 中间态三次打断编译/探针，排队窗口轮询收口。
