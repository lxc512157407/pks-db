# BATCH-99：identity/serial fixture 第一层——选项顺序归一 + serial 类型映射

> 2026-10-20 深夜。B98 残差的上游：`CREATE TABLE ... GENERATED ... AS IDENTITY
> (start with 7 increment by 5)` 解析失败 + `serial` 类型未映射。
> identity.slt（HEAD 内容）statement ok **60→85（+25）**。

## 一、缺口 1：identity 括号选项顺序（sqlparser 上游限制）

**现象**：`ParserError("Expected: ), found: increment")`——`(start with 7
increment by 5)` 解析失败。

**根因**：sqlparser 0.62 `parse_create_sequence_options` 是**单遍顺序匹配**
（INCREMENT → MINVALUE → MAXVALUE → START → CACHE → CYCLE，不循环不回溯）。
START 写在 INCREMENT 前 → START 分支消费后 INCREMENT 残留报错。裸
`AS IDENTITY`（无括号）不受影响。

**修法**：解析前置文本归一 `parser/rewrite_identity_options.rs`——
`AS IDENTITY (opts)` 括号块内选项按解析器期望序重排（increment 最前）。
窄化护栏：仅 `AS IDENTITY (` 锚点 + 块内**只含**选项关键字/数字/逗号
（`is_pure_sequence_options` 防误伤含表达式的括号）；引号感知；未命中零扰动。
接线进 `parse_sql` 改写链（第④步）。

**实现教训**：首版数字判定
`t.strip_prefix(['+','-']).map(...).unwrap_or(false)` 把无符号数字判成
非数字（strip 对无前缀串返回 None → false）——`is_num` 恒 false，重排
静默不触发（单测红才发现）。正确写法：`strip_prefix(...).unwrap_or(t)`
再判全数字。**strip_prefix 的 None 分支是"无前缀"不是"不匹配"**。

## 二、缺口 2：serial 类型映射

**现象**：`CREATE TABLE itest5 (a serial, b text)` →
`SQL 类型 'serial' 暂未映射到 PKS-DB FieldType`。

**修法**：`type_map.rs` 加 serial/smallserial/bigserial → `FieldType::I64`
（PG 语义 = 整数 + 隐式自增序列）；router 建表列装配加 serial 文本回查落
`auto_increment`（与 AUTO_INCREMENT 同款兜底，中间不得跨逗号/括号）。

**验证边界（诚实登记）**：`id` 命名的 serial 列全链通过（建表 + 缺列
INSERT 自增回填 + 读回 1/2/...）；**非 id 命名**（如 `a serial`）建表通过
但自增列值回填缺失——`prepare_row_for_insert` 的 auto_increment 回填
（insert_main.rs:347）依赖 entity 的 auto_increment 标志，该标志在
create_table/序列化链上丢失（`INSERT (a,b) VALUES (NULL,'x')` 仍报
"Primary key 'a' cannot be NULL" = is_auto 判定失败实锚）。丢点定位在
create_table → register_entity/persist 链，本批未收口，登记为**挂起项**。
probe_serial 系列探针钉住当前行为边界。

## 三、验证

- 单测：`rewrite_identity_options` 4/4（重排/裸 identity 零扰动/非
  identity 括号零扰动/引号字面量零扰动）；parser 全模块 116/116。
- 探针：`probe_identity.slt` 3 条 statement 2 ok（修复前 1 ok——带选项
  identity 建表从 ParserError 转 Ok）；`probe_serial3.slt`（id 命名）
  2/2 statement + 1/1 query（自增 1 回填正确）。
- 语料：identity.slt（HEAD 内容）statement ok **60→85**、err 69→43；
  queries 11 不变（mm 9 / exec_err 2，剩余属 information_schema 列缺失
  （attidentity/is_identity/sequences 表）、`UPDATE SET a = DEFAULT`、
  `OVERRIDING SYSTEM VALUE`、CREATE USER 等独立面）。
- `cargo check -p pks-sql-compat --features sql-compat` 与 runner 构建
  通过。

## 四、残差清单（identity 域，均独立小面）

| 残差 | 类别 | 规模 |
|---|---|---|
| 非 id 命名 serial 的 auto_increment 标志丢失（挂起项，见 §二） | 写路径 | 探针钉住 |
| `information_schema.columns.is_identity/identity_*` 列 + `attidentity` | 信息面 | 小 |
| `information_schema.sequences` 视图缺失（pg 序列目录） | 信息面 | 小 |
| `UPDATE SET col = DEFAULT` | 转译 | 小 |
| `OVERRIDING SYSTEM VALUE` INSERT 前缀 | 解析 | 小 |
| `CREATE USER`（RBAC 语句桥） | 已有归属（BATCH-78 域） | - |

## 五、改动

- `crates/pks-sql-compat/src/parser/rewrite_identity_options.rs`（新）：
  选项顺序归一 + 4 单测。
- `crates/pks-sql-compat/src/parser/mod.rs` / `parse_sql.rs`：挂模块、
  接改写链第④步。
- `crates/pks-sql-compat/src/translator/type_map.rs`：serial 族 → I64。
- `crates/pks-datafusion/src/router/route.rs`：建表 serial 文本回查落
  auto_increment。

## 六、复验

```bash
CARGO_BUILD_JOBS=4 cargo test -p pks-sql-compat --features sql-compat --lib \
  rewrite_identity_options -- --test-threads=2

SLT_BOOL_STYLE=tf SLT_CORPUS_DIR=target/probe_default_files \
SLT_FILES=identity.slt SLT_SHARED_CATALOG=1 \
SLT_LEDGER_DIR=target/slt-ledger-identity-after \
CARGO_BUILD_JOBS=4 cargo test --test slt_corpus_runner --features sql-full \
  -- --test-threads=1 --nocapture
```

## 七、教训

1. **上游解析器的顺序敏感要用前置归一解**：不能等上游修（无时间表），
   也不能改 crate 源；语义等价重排（选项无序）是零风险落点，但必须配
   纯度护栏（只动确认是选项块的括号）。
2. **strip_prefix 陷阱**：`Option` 语义里 None = "无此前缀"，不是"判定
   失败"；数字判定必须 `unwrap_or(t)` 走原串。
3. **同语义多落点要一次对齐**：serial 的类型映射（type_map）、自增标志
   （router 回查）、引擎回填（insert_main）三处，本批只对齐了前两处——
   第三处的标志在 create_table 链上丢失，探针钉住边界比硬塞半吊子修复
   更诚实。
