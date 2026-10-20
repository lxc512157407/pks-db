# BATCH-97：pg-regress fixture 三连根修——INSERT 缺列默认值 + DROP/FK 标识符折叠 + FK 缺省主键

> 2026-10-20 深夜。从 B94 台账 statement_error 指纹逆查 fixture 阻塞链：
> `Inconsistent data length across values list`（209）不是 DF 限制，而是三处
> 产品语义缺口叠加。逐级修复后 **foreign_key.slt（HEAD 内容）statement ok
> 408→527（+119）/ err 423→287（-136）**；6 文件 HEAD 探针 query pass
> 1→4、statement 成功率显著抬升；fast_default.slt 的 28 条同指纹清零。

## 一、缺口 1：无列清单 INSERT 的尾部缺列不取 DEFAULT

**现象**：`CREATE TABLE T(pk INT PRIMARY KEY, c_int INT DEFAULT 1)` +
`INSERT INTO T VALUES (1)` → `DataFusion ... Inconsistent data length across
values list`。

**根因**：`translator/translate_dml.rs::translate_insert` 对无列清单 INSERT
要求 `schema 用户列数 == VALUES 宽度`，不等即转译报错 → router 回落 DF；
DF 的 INSERT planner 不补列默认值 → 规划期报列数不符。引擎侧
（`insert_main.rs` 366-401）本就有缺列 DEFAULT 填充层，只是转译器不放行。

**修法**：`row_width < 用户列数` 时只对位前 N 列（`take(row_width)`），缺列
留给引擎 DEFAULT 层；`row_width > 用户列数` 仍报错（多于目标列）。

**验证**：新单测 `test_insert_no_columns_trailing_columns_take_defaults`
（单行 + 多行）；探针 `probe_ins_default.slt` 3/3 statement + 1/1 query
（c_int 读出默认值 1）；fast_default.slt `Inconsistent data length`
**28→0**（statement ok 49→63）。

## 二、缺口 2：DROP TABLE 标识符不折叠（与 CREATE 不对称）

**现象**：`CREATE TABLE CaseT` 成功后 `DROP TABLE CaseT` 报
`table not found: CaseT`；共享 catalog 下后续同名 CREATE 报
`already exists`，表 schema 不更新 → INSERT 全线级联失败
（foreign_key.slt：`already exists` 27+25、`not found: FKTABLE` 13）。

**根因**：日期批"表名折叠对称性修复"只改了 **CREATE 侧**
（裸标识符 `to_ascii_lowercase`）；DROP 与插件路径仍用不折叠的
`leaf_name` / `extract_object_name`。

**修法**：
- 新增 `router_utils::folded_leaf_name`（裸标识符小写、带引号保留，
  与 CREATE/translator 同口径），接 router 的 DROP TABLE 分支；
- `lib_impl/ddl.rs`（plugin/pgwire 路径）DROP TABLE 同款折叠。

**验证**：`probe_case.slt` 6/6 statement（修复前 4/6，两条失败正是
`DROP TABLE CaseT` 与随后 `CREATE` 的 already exists）。

## 三、缺口 3：FK 引用表名不折叠 + 缺省引用列不取父表主键

**现象 A**：`CREATE TABLE FKTABLE (... REFERENCES PKTABLE ...)` 后 INSERT
子表报 `FOREIGN KEY ... references table 'PKTABLE' which does not exist`
（父表实际以 `pktable` 存储）。

**现象 B**：引用表名修好后报
`value (1) not found in parent table 'pktable' ()`——`ref_columns` 为空。

**根因**：
- FK 构造三处用 `leaf_name(&fk.foreign_table)`（不折叠），与父表的小写
  存储名不一致；
- `REFERENCES parent` 未写列清单时 PG 语义 = 引用父表**主键列**，实现
  原样保留空 `ref_columns` → 执行期父键集合恒空（每个父行产出空键），
  子行键永不命中。

**修法**：
- 三处 FK 构造改用 `folded_leaf_name`；
- 建表装配 pending_fks 时，`ref_columns` 为空则从父实体解析主键字段
  （`fields.filter(primary_key)`）；父表后建场景保留空列；
- `select_core::enforce_foreign_keys` 加懒解析兜底（父表后建/旧 schema
  实体），并用解析后的列清单构造父键与错误消息。

**验证**：`probe_comp_fk.slt`（复合 PK + 复合 FK + MATCH FULL）4/4
statement + 1/1 query；foreign_key HEAD 探针 `references ... does not
exist` 指纹清零，statement ok 476→497→**527**。

## 四、净效果（foreign_key.slt HEAD 内容，单文件共享 catalog）

| 口径 | 修复前 | 修复后 |
|---|---|---|
| statements ok / err | 408 / 423 | **527 / 287** |
| queries pass / mm / exec_err | 3 / 35 / 13 | 3 / 35 / 13（未变） |

剩余 287 条 statement err 的主类是分区表/事务/SAVEPOINT 与更深的
CREATE 冲突残留（`already exists` 13、`SAVEPOINT requires BEGIN` 9、
分区父表缺失等），已超出本批（fixture 前两层）范围，登记后续。

6 文件 HEAD 探针（generated/triggers/insert_conflict/returning/inherit/
truncate，与 B94 同内容）：query pass **1→4**（generated 0→3）、
statement ok 显著抬升（2143 条中 1213 ok）。

## 五、口径声明

- 当前工作区语料是日期批重转版（queries 6,996→5,027），fast_default /
  foreign_key 等文件 queries 已被转成 statement——**query pass 的全量
  收益须待语料口径落定后按新基线复测**。本批验证全部用 `git show
  HEAD:` 内容抽出的独立探针（`target/probe_*.slt`，不入库）。
- 标识符折叠只对**裸标识符**生效；带引号表名保持大小写敏感（SQL 标准）。
  视图路径未改（CREATE VIEW/DROP VIEW 均不折叠，双侧对称）。

## 六、改动

- `crates/pks-sql-compat/src/translator/translate_dml.rs`：无列清单
  INSERT 尾部缺列对位。
- `crates/pks-sql-compat/src/translator/tests.rs`：+1 单测（单行/多行）。
- `crates/pks-datafusion/src/router_utils/entry.rs`：新增
  `folded_leaf_name`。
- `crates/pks-datafusion/src/router/route.rs`：DROP TABLE 折叠；FK 三处
  ref_table 折叠；pending_fks 装配时缺省引用列取父表主键。
- `crates/pks-sql-compat/src/lib_impl/ddl.rs`：plugin 路径 DROP TABLE 折叠。
- `crates/pks-executor/src/select/select_core.rs`：FK 引用列懒解析兜底。

## 七、复验

```bash
CARGO_BUILD_JOBS=4 cargo test -p pks-sql-compat --features sql-compat --lib \
  translator::tests::test_insert -- --test-threads=2

SLT_BOOL_STYLE=tf SLT_CORPUS_DIR=target SLT_FILES=probe_fk_head.slt \
SLT_SHARED_CATALOG=1 SLT_LEDGER_DIR=target/slt-ledger-fk-head-fold3 \
CARGO_BUILD_JOBS=4 cargo test --test slt_corpus_runner --features sql-full \
  -- --test-threads=1 --nocapture
```

## 八、教训

1. **同一语义的多路径必须同口径**：建表折叠/删表不折叠这种"半修"比不修
   更隐蔽——单条语句各自"成功"，级联到 INSERT/SELECT 才爆。改标识符语义
   时 grep 全部同名消费点（CREATE/DROP/ALTER/外键引用/临时表）。
2. **PG 约束声明有缺省语义**：`REFERENCES parent` 省略列 = 父表主键；
   `INSERT` 省略尾部列 = 列默认值。转译器只做"字面对位"会把缺省语义
   留给下游，而下游不一定知道。
3. **statement 级修复的价值在解锁 fixture**：本轮 query pass 增益小
   （+3），但 statement ok +119 是后续查询能跑起来的前置；台账要同时
   看两条曲线，别只看通过率。
