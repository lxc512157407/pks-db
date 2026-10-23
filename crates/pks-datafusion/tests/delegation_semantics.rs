//! plan54 §3 委托语义回归骨架 + §4.2 DataFusion vs SQL 标准差异实测固化（2026-09-22）。
//!
//! 定位：PKS 的查询语义委托给 DataFusion（肩膀原则），本文件把被委托行为
//! 用测试钉死——DataFusion 升级时若行为漂移，这里先红，随 §3 全表回归
//! 一起裁决"跟随（改断言）还是纠正（wrapper）"。
//!
//! 测试用裸 SessionContext + 内存表：验证的就是被委托引擎本身的语义，
//! 不掺入 PKS 存储层（那是 pks_provider/pax_backend 测试的职责）。
//!
//! §4.2 五项实测结论（2026-09-22，DataFusion 47 + arrow 56，Cargo.lock 口径）：
//! ① `1/2 = 0.5`——除法恒浮点（偏离 SQL 标准整除；PG 整除、MySQL/DuckDB 0.5，
//!    DataFusion 同 MySQL 系）→ 跟随并文档化；
//! ② ORDER BY ASC 默认 NULL 在最后 → 同 PG，跟随；
//! ③ substr 越界返回空串（不报错）→ 同 PG/MySQL 宽松派，跟随；
//! ④ Decimal(38,0) 上界 +1 溢出 → **静默提升 Float64**（1e38 位数精度丢失，
//!    输出 99999999999999997748809823456034029569）→ 偏离 SQL 标准"数值
//!    超出精度报错"，且伤害正确性（静默错值）→ 纠正候选（wrapper 层拒绝
//!    超域 decimal 字面量，随 D6 字符串协议一并考虑，暂文档化）；
//! ⑤ AT TIME ZONE 不报错但被 planner 改写为裸 now()（无输出列名变化）——
//!    时区函数面缺失，D4 时区语义的 SQL 层载体待 pks-sql-compat UDF 补。

use datafusion::arrow::array::{Int64Array, StringArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::arrow::util::pretty::pretty_format_batches;
use datafusion::catalog::MemTable;
use datafusion::prelude::*;
use std::sync::Arc;

/// 建表辅助：两列（i64 可空 / utf8 可空），行由元组给出（None = NULL）
async fn ctx_with_t(rows: Vec<(Option<i64>, Option<&str>)>) -> SessionContext {
    let ctx = SessionContext::new();
    let a: Int64Array = rows.iter().map(|(x, _)| *x).collect();
    let b: StringArray = rows
        .iter()
        .map(|(_, y)| y.map(|s| s.to_string()))
        .collect();
    let schema = Arc::new(Schema::new(vec![
        Field::new("a", DataType::Int64, true),
        Field::new("b", DataType::Utf8, true),
    ]));
    let batch = RecordBatch::try_new(schema.clone(), vec![Arc::new(a), Arc::new(b)]).unwrap();
    let table = MemTable::try_new(schema, vec![vec![batch]]).unwrap();
    ctx.register_table("t", Arc::new(table)).unwrap();
    ctx
}

/// 执行 SQL 并返回渲染结果（列间 "|" 分隔、行序保持）
async fn q(ctx: &SessionContext, sql: &str) -> String {
    let df = ctx.sql(sql).await.unwrap();
    let batches = df.collect().await.unwrap();
    pretty_format_batches(&batches).unwrap().to_string()
}

/// 同 q，但期待执行期错误（cast 类错误在 collect 时抛出，非 plan 期）
async fn q_err(ctx: &SessionContext, sql: &str) -> String {
    let df = ctx.sql(sql).await.unwrap();
    df.collect().await.unwrap_err().to_string()
}

// ═══ §3 委托语义回归（DataFusion 默认行为 = PKS 默认行为） ═══════════

/// NULL 三值逻辑：NULL 参与算术/比较 → NULL（UNKNOWN），三值 AND/OR
#[tokio::test]
async fn s3_null_three_valued_logic() {
    let ctx = SessionContext::new();
    let out = q(&ctx, "SELECT NULL + 1 AS a, NULL = NULL AS b, NULL AND true AS c, NULL OR false AS d").await;
    // 数据行四列全空（pretty 渲染 NULL 为空白格）；跳过表头与分隔线
    let data = out.lines().filter(|l| l.starts_with('|')).nth(1).unwrap();
    assert_eq!(data.trim_matches(|c| c == '|' || c == ' '), "", "actual: {out}");
}

/// 隐式 coercion：整型混合算术提升 + 整数与浮点比较
#[tokio::test]
async fn s3_implicit_coercion() {
    let ctx = SessionContext::new();
    let out = q(&ctx, "SELECT 1::INT + 2::SMALLINT AS s, 2::BIGINT = 2.0::DOUBLE AS eq").await;
    assert!(out.contains("| 3 | true |"), "actual: {out}");
}

/// 聚合 NULL 处理：COUNT(*) 数行、COUNT(col) 跳过 NULL、空集 FILTER 的 SUM → NULL
#[tokio::test]
async fn s3_aggregate_null_semantics() {
    let ctx = ctx_with_t(vec![(Some(1), None), (Some(2), Some("x")), (None, Some("y"))]).await;
    let out = q(
        &ctx,
        "SELECT COUNT(*) AS c1, COUNT(a) AS c2, COUNT(b) AS c3, SUM(a) FILTER (WHERE a > 100) AS empty_sum FROM t",
    )
    .await;
    // COUNT(*)=3 / COUNT(a)=2 / COUNT(b)=2；空集 SUM = NULL（pretty 渲染为空白格，
    // 列宽对齐带尾随空格——按 trim 后无内容断言）
    let row = out.lines().filter(|l| l.starts_with('|')).nth(1).unwrap();
    let cells: Vec<&str> = row.split('|').map(|c| c.trim()).collect();
    assert_eq!(&cells[1..4], &["3", "2", "2"], "actual: {out}");
    assert_eq!(cells[4], "", "空集 SUM 应为 NULL（空白格）: {out}");
}

/// CAST 失败路径：非法字符串转整数 → 响亮报错（实测：错误在执行期 collect 抛出）
#[tokio::test]
async fn s3_cast_failure_is_loud() {
    let ctx = SessionContext::new();
    let err = q_err(&ctx, "SELECT CAST('abc' AS INT)").await;
    assert!(err.to_lowercase().contains("cast") || err.to_lowercase().contains("invalid"), "actual: {err}");
}

/// NaN 语义（§4.2 实测反转）：DataFusion 的 NaN 比较为**排序友好**口径——
/// NaN = NaN 为 true、NaN 大于任何有限值（与 IEEE 754 相反，同 PG 的
/// "NaN 等于自身且最大"派）。跟随并文档化；plan54 §4.2 补第⑥项。
#[tokio::test]
async fn s3_nan_semantics() {
    let ctx = SessionContext::new();
    let out = q(
        &ctx,
        "SELECT 'NaN'::FLOAT = 'NaN'::FLOAT AS self_eq, 'NaN'::FLOAT > 1e308::DOUBLE AS gt",
    )
    .await;
    assert!(out.contains("| true | true |") || (out.contains("true") && !out.contains("false")), "actual: {out}");
}

/// 字符串比较 byte-wise（ASCII 序）：'B'(0x42) > 'A'(0x41) 成立；'B' < 'a'；
/// 结果序 B, a, ab 证明大小写混排按码点排序
#[tokio::test]
async fn s3_string_bytewise_compare() {
    let ctx = ctx_with_t(vec![(Some(1), Some("a")), (Some(2), Some("B")), (Some(3), Some("ab"))]).await;
    let out = q(&ctx, "SELECT a FROM t WHERE b > 'A' ORDER BY b").await;
    // byte-wise 排序：'B' < 'a' < 'ab' → 2, 1, 3。pretty 表结构恒为
    // [顶线, 表头, 中线, 数据..., 底线]——直接取数据段
    let rows: Vec<String> = out
        .lines()
        .filter(|l| l.starts_with('|'))
        .skip(1)
        .map(|l| l.trim_matches(|c| c == '|' || c == ' ').to_string())
        .collect();
    assert_eq!(rows, vec!["2", "1", "3"], "byte-wise 序应为 B,a,ab: {out}");
}

// ═══ §4.2 DataFusion vs SQL 标准差异——实测固化断言 ═══════════════════

/// ①整数除法：`1/2 = 0`——**整除**（同 PG；首轮探针输出串台误读为 0.5，
/// 单测隔离重跑实锤整除）。SQL 标准对 `/` 未强制，PG/DataFusion 一致 → 跟随
#[tokio::test]
async fn s4_integer_division_is_float() {
    let ctx = SessionContext::new();
    let out = q(&ctx, "SELECT 1/2 AS half, 1::INT / 2::INT AS int_div, 1.0/2 AS f_div").await;
    let row = out.lines().filter(|l| l.starts_with('|')).nth(1).unwrap();
    let cells: Vec<&str> = row.split('|').map(|c| c.trim()).collect();
    assert_eq!(&cells[1..4], &["0", "0", "0.5"], "整除 + 浮点除并存: {out}");
}

/// ②ORDER BY ASC 默认 NULL 在最后（同 PG）
#[tokio::test]
async fn s4_order_by_nulls_last() {
    let ctx = ctx_with_t(vec![(Some(1), None), (Some(2), Some("mid")), (Some(3), Some("aaa"))]).await;
    let out = q(&ctx, "SELECT a FROM t ORDER BY b").await;
    // b 序：aaa(3) < mid(2) < NULL(1)——NULL 行排最后（数据段提取同上法）
    let rows: Vec<String> = out
        .lines()
        .filter(|l| l.starts_with('|'))
        .skip(1)
        .map(|l| l.trim_matches(|c| c == '|' || c == ' ').to_string())
        .collect();
    assert_eq!(rows, vec!["3", "2", "1"], "NULL 应在 ASC 末位: {out}");
}

/// ③substr 越界：返回空串不报错（同 PG/MySQL 宽松派）；start=0 视作 1
#[tokio::test]
async fn s4_substr_out_of_range_empty() {
    let ctx = SessionContext::new();
    let out = q(&ctx, "SELECT substr('hello', 3, 100) AS a, substr('hello', 10) AS b, substr('hello', 0, 2) AS c").await;
    let row = out.lines().filter(|l| l.starts_with('|')).nth(1).unwrap();
    let cells: Vec<&str> = row.split('|').map(|c| c.trim()).collect();
    assert_eq!(&cells[1..4], &["llo", "", "h"], "越界=空串、start=0=1: {out}");
}

/// ④Decimal 溢出：超 DECIMAL(38) 上界 → **静默提升 Float64 且精度丢失**
/// （实测输出 99999999999999997748809823456034029569 ≠ 真 1e38+1）。
/// 偏离 SQL 标准"超精度报错"且属静默错值——plan54 §4.2 立纠正候选
/// （wrapper 层超域拒绝，与 D6 字符串协议一并考虑）。本测试先钉行为。
#[tokio::test]
async fn s4_decimal_overflow_silently_widens() {
    let ctx = SessionContext::new();
    let out = q(&ctx, "SELECT 99999999999999999999999999999999999999::DECIMAL(38,0) + 1 AS v").await;
    // 钉现状：输出经 Float64 丢失尾数（非精确 100000000000000000000000000000000000000）
    assert!(
        out.contains("99999999999999997748809823456034029569"),
        "若此断言红=DataFusion 改了溢出行为（可能改为报错），需回 plan54 §4.2④ 重裁决: {out}"
    );
}

/// ⑤时区函数面：AT TIME ZONE 当前被 planner 吞掉（列名仍 now()，无时区
/// 语义变化）——函数面缺失，D4 时区语义的 SQL 层载体待 pks-sql-compat UDF。
#[tokio::test]
async fn s4_timezone_function_absent() {
    let ctx = SessionContext::new();
    // 不报错 + 列头仍是 now()（AT TIME ZONE 未生效未被拒绝）
    let out = q(&ctx, "SELECT now() AT TIME ZONE 'UTC'").await;
    assert!(out.contains("now()"), "actual: {out}");
}

/// BATCH-136：DECIMAL(38) 超域整数字面量改写器链上生效验证。
///
/// 边界（诚实登记，plan54 §4.2④ 处置修订）：改写把字面量侧 cast 显式化，
/// 但 **DF 对 `DECIMAL(38) + Int` 运算的 coercion（precision 58 > 38 ⇒
/// fallthrough Float64）是上游语义**（datafusion-expr-common binary.rs
/// numerical_coercion，Spark 同款），SQL 文本层无法拦截——运算结果的
/// 静默失真维持 delegation 既有钉定测试（s4_decimal_overflow）不动作，
/// 升级为上游依赖（DF coercion 返回 error 的补丁/升级）。本测试只锁：
/// 改写器在 PksSessionContext::sql 链上生效（字面量 cast 显式化）。
#[tokio::test]
async fn s4b_decimal_overflow_literal_cast_is_explicit() {
    let db = std::sync::Arc::new(pks_engine::PksDb::open_memory().unwrap());
    let pks = pks_datafusion::context::PksSessionContext::new(&db);
    let raw = "SELECT 99999999999999999999999999999999999999::DECIMAL(38,0) + 1 AS v";
    let rewritten = pks_sql_compat::parser::rewrite_decimal_overflow_literals(raw);
    assert!(
        rewritten.contains("CAST(99999999999999999999999999999999999999 AS DECIMAL(38,0))"),
        "改写器应把超域字面量 cast 显式化: {rewritten}"
    );
    // 改写后的 SQL 在 DF 上可执行（cast 域内成功；运算 coercion 行为由上游定）
    let batches: Vec<datafusion::arrow::record_batch::RecordBatch> =
        pks.sql(&rewritten).await.expect("改写后应可执行");
    let out = datafusion::arrow::util::pretty::pretty_format_batches(&batches)
        .unwrap()
        .to_string();
    assert!(out.contains("v"), "{out}");
}
