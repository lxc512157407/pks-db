# BATCH-98：INSERT DEFAULT 族——`DEFAULT VALUES` + 显式 `DEFAULT` 关键字

> 2026-10-20 深夜。BATCH-97 之后 fixture 缺省语义第二层：`INSERT ... DEFAULT
> VALUES`（B94 指纹 "Inserts without a source" 73 处）与 `VALUES (DEFAULT, ...)`
> 显式默认关键字。修复后 HEAD 语料探针（bit/identity/stats/truncate）query
> pass **15→25（+10，bit.slt 7→17）**、statement ok **246→272（+26）**。

## 一、缺口 1：`INSERT INTO t DEFAULT VALUES`

**现象**：DF 报 `Error during planning: Inserts without a source not supported`。

**根因**：sqlparser 对 `DEFAULT VALUES` 的 `Insert.source` 为 `None`；translator
在 entry.rs 直接 `ok_or_else("INSERT missing VALUES source")` → 转译失败 →
router 回落 DF → DF 不支持无 source 的 INSERT。

**修法**：`translate_insert` 接受 `Option<Query>`；`None` 时构造
**单元素空对象数组** `[{}]`。注意不能用空对象 `{}`——`DsqpRequest::data_array()`
对空对象返回零行（`Value::Object(map) if !map.is_empty()` 守卫），会导致
"语句成功但一行未插入"（探针首版实测）。`[{}]` 表示一行零显式列，引擎
`insert_main` 的 DEFAULT 填充层补齐全部列。

## 二、缺口 2：`VALUES (DEFAULT)` 显式关键字

**现象**：DF 报 `Schema error: No field named default`——`DEFAULT` 被当列引用。

**根因**：sqlparser 把表达式位置的裸 `DEFAULT` 解析为
`Expr::Identifier("default")`（无独立 Value 变体）；translator 的
`extract_values_from_query` 只接受常量表达式，Identifier 触发
"non-constant expressions" 拒绝 → 回落 DF，DF 把 default 当列名。

**修法**：VALUES 单元格引入内部枚举 `InsertValue::{Value, Default}`：
- 裸 `DEFAULT`（未引号）→ `Default`；带引号 `"default"` 仍是列名引用；
- 构建行 map 时 `Default` 列**跳过不写** → 引擎按缺列填该列默认值；
- 显式 `NULL` 仍是 `Value(null)` → 走显式 NULL 路径（与 DEFAULT 语义区分，
  单测钉住）。

## 三、验证

- 单测：translator insert 族 **15/15**（新增
  `test_insert_default_values_row`、`test_insert_explicit_default_keyword_omits_column`）；
  全 translator 51 passed / 2 failed（`test_type_map_enum_and_unsigned_mysql`、
  `test_type_map_mysql_bit_set_family` 为同事 `FieldType::Enum.is_set` 改动的
  既有断言红，与本次无关）。
- 独立探针 `probe_default_family.slt`：4/4 statement、1/1 query
  （DEFAULT VALUES → (NULL,42)、`(1,DEFAULT)` → (1,42)、`(2,DEFAULT)` → (2,42)）。
- HEAD 语料探针（bit/identity/stats/truncate，与 B94 同内容）：
  - aggregate：queries 150、pass **15→25**、exec_err 不变；statement ok
    **246→272**、err **314→288**；
  - 单文件：**bit.slt pass 7→17（+10）**——`INSERT INTO bit_defaults DEFAULT
    VALUES` 填充夹具后，依赖该表的 10 条查询全部转绿；
    truncate.slt stmt_err 65→58（-7）；identity.slt stmt_err 69→51（-18）。
- `cargo check --lib` exit=0。

## 四、残差（登记不追）

探针内仍有 36 条 `Inserts without a source`：全部是**表不存在**场景
（identity.slt 的 `itest3`、truncate.slt 的 `trunc_stats_test*` 等，前置
CREATE 因 identity/分区语法未收编而失败）。router 的成本仲裁
`should_route_to_dsqp` 对不存在的表判 false → 仍回落 DF → 报 DF 的
误导性文案。这是**上层 fixture 缺口**（CREATE TABLE identity 族/分区族），
非 DEFAULT 语义本身；错误文案改进可后续单独做（"table not found" 优先于
DF 规划错）。

## 五、改动

- `crates/pks-sql-compat/src/translator/entry.rs`：INSERT source 改为
  `Option` 透传。
- `crates/pks-sql-compat/src/translator/translate_dml.rs`：source=None →
  `[{}]`；`InsertValue` 枚举 + `is_default_keyword`；两处行 map 构建跳过
  Default 列。
- `crates/pks-sql-compat/src/translator/tests.rs`：+2 单测。

## 六、复验

```bash
CARGO_BUILD_JOBS=4 cargo test -p pks-sql-compat --features sql-compat --lib \
  translator::tests::test_insert -- --test-threads=2

SLT_BOOL_STYLE=tf SLT_CORPUS_DIR=target SLT_FILES=probe_default_family.slt \
SLT_SHARED_CATALOG=1 SLT_LEDGER_DIR=target/slt-ledger-probe-default-family3 \
CARGO_BUILD_JOBS=4 cargo test --test slt_corpus_runner --features sql-full \
  -- --test-threads=1 --nocapture
```

## 七、教训

1. **协议层的"空"有方向**：`{}` 在 `data_array()` 里是零行、`[{}]` 才是一行
   零列。表达"DEFAULT 整行"必须用后者；首版用 `{}` 得到"成功但零插入"，
   探针的 SELECT 才发现。
2. **关键字与标识符同形**：sqlparser 把 DEFAULT 解析成 Identifier，常量
   白名单必须显式接纳它；带引号形态要排除（列名引用）。
3. **DEFAULT ≠ NULL**：省略列走默认值、显式 NULL 走 NULL，两条路径必须在
   translator 层就分开，否则引擎无从判断意图。
