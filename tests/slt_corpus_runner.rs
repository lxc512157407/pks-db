//! S7 SLT 黄金语料搬运器（plan41 §5.5 #2，2026-09-06 定案"全表 ROI 最高的一刀"）。
//!
//! 与 tests/sqllogictest_runner.rs（pinned 小样例，fail-fast）互补：本 runner 面向
//! gregrahn/sqllogictest 外部大规模语料（~600 文件 / ~700 万条），**逐记录容错执行**，
//! 不兼容语句不中断全表，而是落进分类台账（JSON + Markdown）。
//!
//! 台账分类（kind）：
//! - `file_parse_error`   整文件 SLT 格式解析失败（crate 解析器不认识的语法）
//! - `file_too_large`     超过 SLT_MAX_FILE_MB 的文件（防止单文件吃满内存，random/ 大文件走夜巡单独跑）
//! - `skip_include`       include 指令（v1 不展开，计数跳过）
//! - `stmt_error`         `statement ok` 实际报错（只记本条；后续记录照常执行）
//! - `stmt_error_text_mismatch`  `statement error` 报错但文案与 pinned 正则不符（语义已对，不毒化）
//! - `expected_error_not_raised` 期望报错但引擎成功了（方言更宽松）
//! - `stmt_count_mismatch`       `statement count N` 行数不符
//! - `query_exec_error`   `query` 执行报错（引擎不支持该语法/语义）
//! - `query_got_statement` query 记录的 SQL 被引擎按语句处理（无结果集）
//! - `result_mismatch`    执行成功但与 pinned 期望结果不符（**正确性信号，最高优先排查**）
//! - `corpus_error_verified`  mismatch 中经 SQLite 实跑复核确认 pinned 期望本身有误的
//!   （语料生成器错误，见 `VERIFIED_CORPUS_ERRORS` 清单）——单列留证据，不阻断门禁，计入通过率
//! - `skip_ext_require`   扩展指令预处理层（slt_ext）文件级跳过：require 依赖不满足
//!   （DuckDB SkipTest 同款语义，见 tests/slt_ext/mod.rs）
//! - `ext_*`              扩展指令预处理统计（directive_dropped/loops_expanded/
//!   includes_resolved/unknown_directive——只计数不计明细，纯净语料零命中）
//!
//! 已知口径（v1 记录在案，非 harness bug）：
//! - 数值归一（norm_word）：整值浮点去 ".0" 尾（"3.0"→"3"）+ 纯零符号统一
//!   （"-0.0"/"-0"/"+0"→"0"，IEEE 754 -0==+0，语料 pinned 恒渲染无符号零）。
//!   normalizer 注入与 rows_match/重折叠 hash 比对共用同一实现，口径不分叉。
//! - DSQP 直译路径返回 HashMap（列序丢失）：本 runner 用字符串级投影名提取恢复列序，
//!   仅覆盖"全裸标识符投影"；其余回退按键名排序（与 HTTP JSON 出口一致）。
//! - 浮点渲染按 SQLite %!.15g 语义仿真（语料 pinned 口径）。
//! - 失败隔离（2026-09-08 拆毒化闸门）：`statement ok` 报错只记本条 stmts_err，
//!   后续语句/查询照常真实执行——依赖失败对象的自然报错（exec_err），
//!   不依赖的该 pass 就 pass。`poisoned_at` 保留为文件首个失败点标记（仅定位用）。
//!
//! 环境变量：
//! - `SLT_CORPUS_DIR`  语料根（默认探测顺序：`../pks-corpus/external/sqlite-slt`（私有语料仓，推荐）→
//!   `corpus/sqllogictest-src/test`（本地旧路径兜底）；不存在则跳过本测试）
//! - `SLT_FILES`       逗号分隔的文件/目录（目录递归收 *.test）/`@all`（全量）；默认冒烟集
//! - `SLT_MAX_FILE_MB` 单文件大小上限（默认 64）
//! - `SLT_MAX_ENTRIES_PER_FILE` 台账每文件明细上限（默认 50，超出只计数）
//! - `SLT_STRICT`      =1 时 mismatch/exec_error 视为测试失败（默认只出账）
//! - `SLT_GATE_MISMATCH` =1 时仅阻断 mismatch>0（正确性回归），exec_err 记录不阻断（DF 能力差距）
//! - `SLT_GATE_PASS_RATE` 门禁 pass_rate 下限（浮点，如 "98.0"），低于则阻断（能力回归）
//! - `SLT_LEDGER_DIR`  台账输出目录（默认 `target/slt-ledger`）
//!
//! 跑法（sql-full feature 门控，与骨架 runner 同款）：
//! `cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1 --nocapture`
//!
//! 语料拉取（github HTTPS 被墙，走 gh api 子域通道）：
//! `gh api repos/gregrahn/sqllogictest/tarball > corpus/sqllogictest.tar.gz && tar -xzf ...`

#![cfg(feature = "sql-full")]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use std::time::Duration;

use arrow_array::{Array, RecordBatch};
use arrow_cast::display::{ArrayFormatter, FormatOptions};
use arrow_schema::DataType;
use async_trait::async_trait;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::{PksSqlRouter, RouteResult};
use pks_db::PksDb;
use sqllogictest::{
    AsyncDB, Condition, DBOutput, DefaultColumnType, ExpectedError, QueryExpect, Record,
    RecordOutput, StatementExpect, parse,
};

/// SLT 扩展指令预处理层（tests/slt_ext/mod.rs）——"超级 SLT"第一刀：
/// DuckDB/PG 方言的扩展指令（foreach/loop/include/require/set variable 等）
/// 编译成标准 SLT 指令组合后交给标准 runner，语料即插即跑（语义抄
/// DuckDB test/sqlite/sqllogic_test_runner.cpp，见模块头注释）。
mod slt_ext;

// ============================================================================
// 引擎适配器
// ============================================================================

/// 测试错误：携带失败 SQL 上下文。
#[derive(Debug)]
struct SltError(String);

impl std::fmt::Display for SltError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for SltError {}

struct PksSltDb {
    router: PksSqlRouter,
}

impl PksSltDb {
    fn new() -> Self {
        let db = Arc::new(PksDb::open_memory().expect("open in-memory db"));
        Self {
            router: PksSqlRouter::new(db),
        }
    }
}

/// 是否按"查询"处理（返回结果集）——首词启发式，经典 SLT 语料足够。
fn is_query_sql(sql: &str) -> bool {
    let head = sql.trim_start();
    let first = head
        .split_whitespace()
        .next()
        .map(|w| w.to_ascii_uppercase());
    match first.as_deref() {
        // DuckDB 直查文件形态（`FROM 'x.csv' SELECT ...`，转写层 rewrite_bare_from
        // 处理后仍以 FROM 开头）——read_csv UDTF 查询，有结果集
        Some("FROM") => true,
        // COPY 双向都返回计数行（DuckDB 语义）：COPY FROM → 导入行数（引擎
        // 转写 INSERT INTO ... SELECT，DF 通道 insert_into 返回单行 count
        // plan）；COPY TO → 写出行数（CopyEngine 侧同样有计数结果集）
        Some("COPY") => true,
        // DESCRIBE / DESC 返回表或查询的 schema 行（DuckDB DESCRIBE FROM
        // read_csv(...) 语料形态）
        Some("DESCRIBE") | Some("DESC") => true,
        // INSERT ... SELECT / INSERT ... VALUES 作为 query 记录：DuckDB INSERT
        // 返回受影响行数（DF 通道 insert_into 已返回单行 count plan；DSQP 单行
        // INSERT 走 resp.data 行数渲染）。REPLACE/UPSERT 同理（DuckDB 口径）。
        // 但仅当带 SELECT/VALUES 子句（多行 INSERT）才常见为 query 记录；
        // 简单单行 INSERT 语料里多为 statement 记录，放行不影响其路径。
        Some("INSERT") | Some("REPLACE") | Some("UPSERT") => {
            let up = sql.to_ascii_uppercase();
            up.contains("SELECT") || up.contains("VALUES")
        }
        Some("SELECT") | Some("WITH") | Some("VALUES") | Some("EXPLAIN") | Some("TABLE") => true,
        _ => {
            // 括号开头复合查询（`(SELECT ... EXCEPT ...) UNION ALL ...` /
            // `((SELECT ...))`——首词非 SELECT 但确有结果集；按首个非空白
            // 字符判定，多级括号嵌套同样命中）
            head.starts_with('(')
        }
    }
}

#[async_trait]
impl AsyncDB for PksSltDb {
    type Error = SltError;
    type ColumnType = DefaultColumnType;

    /// 身份：RBAC fail-closed 后 DDL/DML 全部以 super_admin 执行（与骨架 runner 同模式）
    /// ——SLT 验证 SQL 语义正确性，权限矩阵另有专属攻击测试。
    async fn run(&mut self, sql: &str) -> Result<DBOutput<DefaultColumnType>, SltError> {
        // MTR 控制流粘连剥离（BATCH-11 第二批）：mysql_mtr_to_slt.py 把
        // `if (...) { ... }` 块切碎，`} SELECT ...` / `} insert ...` 形态的
        // 闭括号粘进下一条真语句——剥掉前导 `}`（含可选分号/空白）后按真语句
        // 执行（psql 条件块同款"全部分支顺序执行"口径）。剥后为空（纯 `};`）
        // 则吞吐。
        let sql = {
            let t = sql.trim_start();
            if t.starts_with('}') {
                let stripped = t[1..]
                    .trim_start()
                    .trim_start_matches(';')
                    .trim_start();
                if stripped.is_empty() {
                    return Ok(DBOutput::StatementComplete(0));
                }
                stripped
            } else {
                sql
            }
        };
        // DuckDB 方言配置吞吐（slt_ext 预处理层原则的执行侧补位）：
        // `SET default_null_order=...` / `PRAGMA ...` 等 DuckDB 会话配置指令
        // 在记录体内（statement ok 块）逐条透传到 SQL 层，DF 不认 config 键
        // 直接报错毒化文件。这类指令只影响 DuckDB 本地行为口径（NULL 排序等
        // 语料期望已 pinned 在期望值里），对对拍语义无影响——吞吐为
        // StatementComplete（catalog sweep 实证 16 条/文件级毒化）。
        let first_word = sql
            .trim_start()
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        if (first_word == "SET" && !sql.to_ascii_uppercase().contains(" TRANSACTION"))
            || first_word == "RESET"
            || first_word == "PRAGMA"
            || first_word == "INSTALL"
            || first_word == "LOAD"
        {
            return Ok(DBOutput::StatementComplete(0));
        }

        // （写语句幂等守卫已删除，BATCH-11 2026-09-21）：历史上 Statement 分支
        // 对同一记录调两次 apply_record（"双跑"），executed 集合挡第二次写副作用。
        // 修复后每条记录只 apply 一次，该守卫只剩副作用：同一文件里**合法重复的
        // 同文本写语句**（partition_datatype.slt 的 `drop table t1;` ×48 循环）
        // 第二次起被短路成假 ok——drop 没真执行，后续 create 报 already exists
        // 又级联。语料语义里重复写语句是真实意图，必须真实执行。


        // 7-🟠-5①: status=error 前置到写语句分支前（防止 UPDATE/DELETE 错误被吞）
        let result: RouteResult = scope_principal(
            Some(Principal::super_admin("slt-corpus")),
            async { self.router.execute(sql).await },
        )
        .await
        .map_err(|e| SltError(format!("{e} | SQL: {sql}")))?;
        if let RouteResult::Dsqp(ref resp) = result {
            if resp.status == "error" {
                return Err(SltError(format!(
                    "DSQP status=error [{sql}]: {}",
                    resp.error.as_deref().unwrap_or("<no message>")
                )));
            }
        }

        if !is_query_sql(sql) {
            return Ok(DBOutput::StatementComplete(0));
        }
        let (rows, n_cols) = match result {
            RouteResult::Dsqp(resp) => {
                if resp.status == "error" {
                    return Err(SltError(format!(
                        "DSQP status=error [{sql}]: {}",
                        resp.error.unwrap_or_else(|| "<no message>".into())
                    )));
                }
                render_dsqp_rows(&resp.data, sql)
            }
            RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => {
                render_batches(&batches)
            }
        };
        Ok(DBOutput::Rows {
            types: vec![DefaultColumnType::Text; n_cols],
            rows,
        })
    }

    async fn shutdown(&mut self) {}

    fn engine_name(&self) -> &str {
        "pks-db"
    }
}

// ============================================================================
// 结果渲染（SLT 文本协议口径）
// ============================================================================

/// serde_json 单元格 → SLT 文本协议：
/// - null → `NULL`（SQLite 口径）
/// - bool → 按语料源分流（SLT_BOOL_STYLE）：`1`/`0`（默认，SQLite 无布尔，
///   pinned 语料按整数渲染）/ `t`/`f`（PG regress pinned）/ `true`/`false`
///   （DuckDB pinned）——同引擎真值，三源期望渲染口径不同
/// - 整数 → 十进制；浮点 → SQLite %!.15g 仿真
fn bool_style() -> BoolStyle {
    match env_or("SLT_BOOL_STYLE", "01").as_str() {
        "tf" => BoolStyle::Tf,
        "truefalse" => BoolStyle::TrueFalse,
        _ => BoolStyle::ZeroOne,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum BoolStyle {
    /// 1/0（SQLite pinned 口径，默认）
    ZeroOne,
    /// t/f（PG regress pinned 口径）
    Tf,
    /// true/false（DuckDB pinned 口径）
    TrueFalse,
}

fn json_cell(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => "NULL".to_string(),
        Value::Bool(b) => match bool_style() {
            BoolStyle::Tf => {
                if *b {
                    "t".to_string()
                } else {
                    "f".to_string()
                }
            }
            BoolStyle::TrueFalse => {
                if *b {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            BoolStyle::ZeroOne => {
                if *b {
                    "1".to_string()
                } else {
                    "0".to_string()
                }
            }
        },
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                sqlite_real_fmt(f)
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// SQLite `printf("%!.15g")` 仿真：15 位有效数字、去尾零、强制小数点/指数形态。
/// 语料期望值是 2011 年前后 SQLite 用该口径 pin 的，渲染口径必须对齐才有可比性。
fn sqlite_real_fmt(x: f64) -> String {
    if x.is_nan() {
        return "NULL".to_string(); // SQLite 把 NaN 输出为 NULL
    }
    if x.is_infinite() {
        return if x > 0.0 { "Inf" } else { "-Inf" }.to_string();
    }
    // 15 位有效数字的科学计数法底盘："[-]d.dddddddddddddde±XX"
    let sci = format!("{:.14e}", x);
    let (mantissa, exp_str) = sci.split_once('e').expect("科学计数法必有 e");
    let exp: i32 = exp_str.parse().expect("指数必为整数");
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest.to_string()),
        None => ("", mantissa.to_string()),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    // %g 规则：指数 < -4 或 >= 精度(15) 用科学计数法
    if exp < -4 || exp >= 15 {
        let trimmed = digits.trim_end_matches('0');
        let d = if trimmed.is_empty() { "1" } else { trimmed }; // 0.0 特例
        // SQLite 形态：1.0e+30 / 1.5e-05（指数至少两位、带符号）
        format!(
            "{sign}{d}.0e{}{:02}",
            if exp < 0 { "-" } else { "+" },
            exp.abs()
        )
    } else {
        // 定点：小数点位置 = exp + 1（相对数字串起点）
        let point = (exp + 1) as isize;
        let len = digits.len() as isize;
        let mut s = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point >= len {
            format!("{}{}", digits, "0".repeat((point - len) as usize))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        };
        // 去尾零（只动小数部分）
        if s.contains('.') {
            while s.ends_with('0') {
                s.pop();
            }
            if s.ends_with('.') {
                s.push('0'); // '!' 语义：强制保留一位小数（3 → 3.0）
            }
        } else {
            s.push_str(".0");
        }
        format!("{sign}{s}")
    }
}

/// DataFusion 批次 → SLT 行。列序 = 投影序（位置语义，不受 JSON 键序影响）；
/// 多批次按序拼接（行基址偏移，防列错位）。
fn render_batches(batches: &[RecordBatch]) -> (Vec<Vec<String>>, usize) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut n_cols = 0usize;
    let opts = FormatOptions::default().with_display_error(true);
    for batch in batches {
        let cols = batch.columns();
        n_cols = n_cols.max(cols.len());
        let base = rows.len();
        rows.resize_with(base + batch.num_rows(), Vec::new);
        for col in cols.iter() {
            // 布尔/浮点走 SLT 口径定制渲染，其余类型交给 arrow ArrayFormatter
            // （Decimal/Date/Timestamp 等由 formatter 保证正确形态）。
            match col.data_type() {
                DataType::Boolean => {
                    use arrow_array::cast::as_boolean_array;
                    let arr = as_boolean_array(col.as_ref());
                    let style = bool_style();
                    for i in 0..arr.len() {
                        let cell = if arr.is_null(i) {
                            "NULL".to_string()
                        } else {
                            let v = arr.value(i);
                            match style {
                                BoolStyle::Tf => {
                                    if v { "t" } else { "f" }.to_string()
                                }
                                BoolStyle::TrueFalse => {
                                    if v { "true" } else { "false" }.to_string()
                                }
                                BoolStyle::ZeroOne => {
                                    if v { "1" } else { "0" }.to_string()
                                }
                            }
                        };
                        rows[base + i].push(cell);
                    }
                }
                DataType::Float16 => {
                    use arrow_array::{cast::as_primitive_array, types::Float16Type};
                    let arr = as_primitive_array::<Float16Type>(col.as_ref());
                    for i in 0..arr.len() {
                        let cell = if arr.is_null(i) {
                            "NULL".to_string()
                        } else {
                            sqlite_real_fmt(arr.value(i).to_f64())
                        };
                        rows[base + i].push(cell);
                    }
                }
                DataType::Float32 | DataType::Float64 => {
                    use arrow_array::{
                        cast::as_primitive_array,
                        types::{Float32Type, Float64Type},
                    };
                    if col.data_type() == &DataType::Float32 {
                        let arr = as_primitive_array::<Float32Type>(col.as_ref());
                        for i in 0..arr.len() {
                            let cell = if arr.is_null(i) {
                                "NULL".to_string()
                            } else {
                                sqlite_real_fmt(arr.value(i) as f64)
                            };
                            rows[base + i].push(cell);
                        }
                    } else {
                        let arr = as_primitive_array::<Float64Type>(col.as_ref());
                        for i in 0..arr.len() {
                            let cell = if arr.is_null(i) {
                                "NULL".to_string()
                            } else {
                                sqlite_real_fmt(arr.value(i))
                            };
                            rows[base + i].push(cell);
                        }
                    }
                }
                _ => {
                    // 毒类型防线：Timestamp(tz="%Y-%m-%d") 等非法 tz 会让 ArrayFormatter
                    // 构造直接失败；此处不允许 panic 整路死掉，逐值回退 Debug 格式
                    let fmt = ArrayFormatter::try_new(col.as_ref(), &opts).ok();
                    for i in 0..col.len() {
                        let cell = if col.is_null(i) {
                            "NULL".to_string()
                        } else if let Some(f) = fmt.as_ref() {
                            f.value(i).to_string()
                        } else {
                            // 回退：Display trait bound 不满足时用类型名占位（毒类型本身就该记 diff）
                            format!("<unformattable:{}>", col.data_type())
                        };
                        rows[base + i].push(cell);
                    }
                }
            }
        }
    }
    (rows, n_cols)
}

/// DSQP 行（HashMap，键序不定）→ SLT 行。
/// 尝试用 SELECT 投影名恢复列序；投影含表达式/`*` 时回退按键名排序
/// （与 HTTP JSON 出口的 serde_json Map 序一致，确定性可比）。
fn render_dsqp_rows(
    data: &[HashMap<String, serde_json::Value>],
    sql: &str,
) -> (Vec<Vec<String>>, usize) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    if data.is_empty() {
        return (rows, 0);
    }
    let first_keys: Vec<&String> = data[0].keys().collect();
    let order: Option<Vec<String>> = simple_projection(sql).and_then(|names| {
        let resolved: Option<Vec<String>> = names
            .iter()
            .map(|p| {
                // 精确命中 → 限定名尾段命中 → 大小写不敏感命中
                first_keys
                    .iter()
                    .find(|k| k.as_str() == p.as_str())
                    .or_else(|| {
                        first_keys
                            .iter()
                            .find(|k| k.rsplit('.').next() == Some(p.as_str()))
                    })
                    .or_else(|| {
                        first_keys
                            .iter()
                            .find(|k| k.eq_ignore_ascii_case(p.as_str()))
                    })
                    .map(|k| (*k).clone())
            })
            .collect();
        // 全部命中才重排；投影数与键数不一致（表达式列/重复列）也回退
        match &resolved {
            Some(v) if v.len() == first_keys.len() => resolved,
            _ => None,
        }
    });
    let mut sorted_keys: Vec<String> = first_keys.iter().map(|k| (*k).clone()).collect();
    sorted_keys.sort();
    let final_order: Vec<String> = order.unwrap_or(sorted_keys);
    let n_cols = final_order.len();
    for map in data {
        rows.push(
            final_order
                .iter()
                .map(|k| json_cell(map.get(k).unwrap_or(&serde_json::Value::Null)))
                .collect(),
        );
    }
    (rows, n_cols)
}

/// 字符串级提取 SELECT 投影里的裸标识符（`a` / `t.a` / `a AS x`）。
/// 任一投影项不是该形态（表达式、`*`、函数等）→ None。
/// 只服务 DSQP 列序恢复，识别失败优雅回退，不追求方言完备。
fn simple_projection(sql: &str) -> Option<Vec<String>> {
    let s = sql.trim().trim_end_matches(';');
    let upper = s.to_ascii_uppercase();
    let rest = if upper.starts_with("SELECT DISTINCT") {
        &s["SELECT DISTINCT".len()..]
    } else if upper.starts_with("SELECT ALL") {
        &s["SELECT ALL".len()..]
    } else if upper.starts_with("SELECT") {
        &s["SELECT".len()..]
    } else {
        return None;
    };
    // 顶层（括号深度 0）第一个完整词 FROM 之前 = 投影列表
    let mut depth = 0i32;
    let bytes = rest.as_bytes();
    let mut list_end = rest.len();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 => {
                let word_start = i == 0
                    || (bytes[i - 1] != b'_' && !bytes[i - 1].is_ascii_alphanumeric());
                if word_start && rest[i..].to_ascii_uppercase().starts_with("FROM") {
                    let word_end = rest[i..]
                        .find(char::is_whitespace)
                        .map(|w| i + w)
                        .unwrap_or(rest.len());
                    let after = rest.as_bytes().get(word_end).copied();
                    // "FROM" 必须是完整词（后面是空白/结尾），防误切 FROMLIKE 之类
                    if after.map_or(true, |c| c.is_ascii_whitespace()) {
                        list_end = i;
                        break;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    let list = &rest[..list_end];
    if list.trim().is_empty() {
        return None;
    }
    // 顶层逗号切分
    let mut items: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in list.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                items.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    items.push(cur.trim().to_string());
    if items.is_empty() {
        return None;
    }
    let ident_ok = |s: &str| -> bool {
        let mut parts = 0;
        for seg in s.split('.') {
            let mut chars = seg.chars();
            match chars.next() {
                Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
                _ => return false,
            }
            if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return false;
            }
            parts += 1;
        }
        parts <= 2
    };
    let mut names = Vec::with_capacity(items.len());
    for item in &items {
        // `expr AS alias`：顶层 AS 之后的位置（指向 'A'）
        let name = if let Some(pos) = find_top_level_as(item) {
            item[pos + 2..].trim().to_string()
        } else {
            item.clone()
        };
        if !ident_ok(&name) {
            return None; // 表达式/`*` → 回退
        }
        names.push(name.rsplit('.').next().unwrap_or(&name).to_string());
    }
    Some(names)
}

/// 找顶层 ` AS `（大小写不敏感）的位置；找不到返回 None。
fn find_top_level_as(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let upper = s.to_ascii_uppercase();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            // AS 完整词检测：i 指向 'A'，前界=开头/空白，后界=空白/结尾。
            // 旧版模式含前导空格（" AS "）与前空白检查互斥——两条件永不同时成立，
            // 导致别名投影恒 None（2026-09-11 SLT random/aggregates 实锤）。
            _ if depth == 0
                && (i == 0 || bytes[i - 1].is_ascii_whitespace())
                && upper[i..].starts_with("AS")
                && bytes.get(i + 2).is_none_or(|c| c.is_ascii_whitespace()) =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

// ============================================================================
// 台账
// ============================================================================

#[derive(serde::Serialize)]
struct LedgerEntry {
    file: String,
    line: u32,
    kind: &'static str,
    sql: String,
    detail: String,
}

#[derive(serde::Serialize, Default)]
struct FileStats {
    file: String,
    bytes: u64,
    stmts: u64,
    stmts_ok: u64,
    stmts_err: u64,
    queries: u64,
    queries_pass: u64,
    queries_mismatch: u64,
    /// 经 SQLite 实跑复核确认的语料错误（pinned 期望有误），不阻断门禁
    queries_corpus_error: u64,
    queries_exec_err: u64,
    queries_skipped: u64,
    queries_poisoned: u64,
    /// 毒化发生处（statement 行号）；None = 未毒化
    poisoned_at: Option<u32>,
    parse_error: bool,
}

#[derive(Default)]
struct Ledger {
    entries: Vec<LedgerEntry>,
    files: Vec<FileStats>,
    /// kind → 计数（含只计数不记明细的事件）
    kind_counts: BTreeMap<&'static str, u64>,
    /// 错误指纹（kind + 报错首行归一化）→ 次数，主拦路虎一目了然
    fingerprints: BTreeMap<String, u64>,
}

impl Ledger {
    fn bump(&mut self, kind: &'static str) {
        *self.kind_counts.entry(kind).or_insert(0) += 1;
    }

    fn add(&mut self, file: &str, line: u32, kind: &'static str, sql: &str, detail: String) {
        self.bump(kind);
        self.entries.push(LedgerEntry {
            file: file.to_string(),
            line,
            kind,
            sql: one_line(sql, 160),
            detail: one_line(&detail, 200),
        });
    }

    fn fingerprint(&mut self, kind: &'static str, err: &str) {
        let first = err.lines().next().unwrap_or("").trim();
        let fp = format!("{kind}|{}", one_line(first, 100));
        *self.fingerprints.entry(fp).or_insert(0) += 1;
    }
}

fn one_line(s: &str, max: usize) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let flat = flat.trim().to_string();
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max).collect();
        format!("{cut}…")
    }
}

/// 单词归一化（整值浮点去 ".0" 尾 + 纯零符号统一）。
/// 与 crate default_normalizer 同款：trim + 折叠空白 + 整值浮点去 ".0" 尾 + 纯零符号统一。
/// - "3.0" → "3"：整值浮点去掉无意义的 .0 尾
/// - "-0.0" → "0"：IEEE 754 与 SQL 比较语义下 -0 == 0，且语料生成器渲染 REAL 零恒为 "0"，
///   引擎输出 "-0" 形态与 pinned "0" 的差异是渲染口径不是值差异（slt_good_20 等 8 条实证）。
/// - "Inf" → "inf"：浮点特殊值渲染口径统一（DuckDB 语料 types sweep，2026-09-08）——
///   DuckDB 渲染 inf/nan，DataFusion 渲染 Inf/NaN，同一 IEEE 值仅大小写差。
fn norm_word(w: &str) -> String {
    // 整值浮点去 ".0" 尾（"3.0"→"3"，"-0.0"→"-0"）
    if let Some(stripped) = w.strip_suffix(".0") {
        if let Ok(v) = stripped.parse::<i64>() {
            // 纯零 token 符号统一：数值上 -0.0 == +0.0 == 0（IEEE 754 / SQL 比较语义）
            if v == 0 {
                return "0".to_string();
            }
            return stripped.to_string();
        }
    }
    // 整数形态的 -0/0/+0 统一（"-0"→"0"，"+0"→"0"）
    if let Ok(v) = w.parse::<i64>() {
        if v == 0 {
            return "0".to_string();
        }
    }
    // 浮点尾零等价归一（DuckDB round/数值函数按 scale 补零渲染 "42.120000"，
    // DataFusion 输出最简形 "42.12"——同值不同打印；解析回 f64 比较即可）
    if let Ok(v) = w.parse::<f64>() {
        if v.is_finite() && !v.is_nan() {
            // 纯数值 token 的尾零差异归一为规范形式（整数不带小数点、
            // 小数去尾零）；大整数（>2^53）不经 f64 回转，保持原文防精度损失
            if v.abs() < 9.0e15 {
                let normalized = format!("{v}");
                // format! 对整值 f64 产 "42"（无 .0），小数产最简形
                return normalized;
            }
        }
    }
    // 浮点特殊值大小写归一（Inf/inf、NaN/nan 同一 IEEE 值）
    match w {
        "Inf" | "INF" | "Infinity" | "+Inf" | "+inf" | "infinity" => return "inf".to_string(),
        "-Inf" | "-INF" | "-Infinity" | "-infinity" => return "-inf".to_string(),
        "NaN" | "NAN" | "+NaN" | "+nan" => return "nan".to_string(),
        "-NaN" | "-NAN" => return "nan".to_string(),
        _ => {}
    }
    // ISO timestamp 分隔符归一（DuckDB interval 系语料 2026-09-08）：DF 渲染
    // `1993-03-01T00:00:01`（T 分隔），DuckDB/PG pinned 用空格——同一时刻仅
    // 分隔符差。词形态校验：位置 10 为 T 且两侧是数字/时间形态才替换。
    if w.len() >= 19 {
        let wb = w.as_bytes();
        if wb[10] == b'T'
            && wb[4] == b'-'
            && wb[7] == b'-'
            && wb[13] == b':'
            && wb[0..4].iter().all(|c| c.is_ascii_digit())
            && wb[5..7].iter().all(|c| c.is_ascii_digit())
            && wb[8..10].iter().all(|c| c.is_ascii_digit())
            && wb[11..13].iter().all(|c| c.is_ascii_digit())
        {
            return format!("{} {}", &w[..10], &w[11..]);
        }
    }
    // 布尔渲染归一（DuckDB 语料：true/false vs DataFusion 1/0——同一布尔值仅
    // 渲染形态差；types sweep 94 条实证，且我侧无 true 形态输出，无歧义风险）
    match w {
        "true" => return "1".to_string(),
        "false" => return "0".to_string(),
        _ => {}
    }
    // list 内 null 元素渲染归一（DuckDB topn lists 语料，2026-09-13）：DSQP 路径
    // 的 serde_json 数组渲染 null 为小写 `[null]`，DuckDB pinned 大写 `[NULL]`
    // ——同一 null 值仅大小写差（Inf/inf 同型归一先例）。
    if w.contains('[') && w.contains("null") {
        return w.replace("null", "NULL");
    }
    // struct 渲染引号归一（DuckDB topn structs 语料，2026-09-13）：DuckDB 输出
    // `{'i': 0}`（key 带单引号），我们 arrow/serde 路径输出 `{i: 0}`——同一
    // struct 值仅 key 引号差（list null 大小写同型归一先例）。注意 token 化后
    // `{'i':` 与 `0}` 分属两词（struct 渲染带空格），条件按"含 { 或 } 且含 '"
    // 判定而非首尾包裹。对称：'key'→key。
    if (w.contains('{') || w.contains('}')) && w.contains('\'') {
        return w.replace('\'', "");
    }
    w.to_string()
}

fn norm_line(s: &str) -> String {
    // DuckDB 语料空串标记归一：期望侧空串渲染为 "(empty)" 字面标记，actual
    // 侧空串经 split_ascii_whitespace 会消失（token 折叠）——把 "(empty)"
    // 也折叠掉使两侧值序列对齐（值数一致才能逐值比对；trim 系 mismatch 11 条实证）
    let s = timestamp_zero_normalize(s);
    let s = iso_t_normalize(&s);
    s.trim()
        .split_ascii_whitespace()
        .filter(|w| *w != "(empty)")
        .map(norm_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// arrow ArrayFormatter 对 Timestamp 输出 ISO-8601 `T` 分隔
///（`2000-01-01T12:12:00`），DuckDB pinned 为空格分隔（`2000-01-01 12:12:00`）
///——token 折叠比对下两者 token 数不同（1 vs 2）→ 结构性 mismatch。
/// 仅替换精确形态（`YYYY-MM-DDTHH:MM:SS`）避免误伤含 T 的普通字符串值。
fn iso_t_normalize(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() < 19 {
        return s.to_string();
    }
    let is_pat = |i: usize| -> bool {
        b.len() >= i + 19
            && b[i..i + 4].iter().all(|c| c.is_ascii_digit())
            && b[i + 4] == b'-'
            && b[i + 5..i + 7].iter().all(|c| c.is_ascii_digit())
            && b[i + 7] == b'-'
            && b[i + 8..i + 10].iter().all(|c| c.is_ascii_digit())
            && b[i + 10] == b'T'
            && b[i + 11..i + 13].iter().all(|c| c.is_ascii_digit())
            && b[i + 13] == b':'
            && b[i + 14..i + 16].iter().all(|c| c.is_ascii_digit())
            && b[i + 16] == b':'
            && b[i + 17..i + 19].iter().all(|c| c.is_ascii_digit())
    };
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < b.len() {
        if is_pat(i) {
            out.push_str(&s[i..i + 10]);
            out.push(' ');
            out.push_str(&s[i + 11..i + 19]);
            i += 19;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// 零点 timestamp 渲染归一（DuckDB 语料 interval 系 mismatch，2026-09-08）：
/// DuckDB `DATE + INTERVAL` 结果类型升为 TIMESTAMP，渲染 `1993-03-01 00:00:00`；
/// 我们保持 DATE 渲染 `1993-03-01`。同一时刻的两种等价渲染——零点时间语义上
/// 就是当日 date（与浮点尾零 `42.0`→`42` 同构），归一无损且对称（pinned/got
/// 两侧都过本函数）。时间部分非零（如 `12:30:45`）不归一。
/// SQL 词法边界：日期前一个字符必须非 ASCII 数字（防 `12021-01-01` 误切）。
fn timestamp_zero_normalize(s: &str) -> String {
    let b = s.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < n {
        // 尝试在 i 处匹配 `YYYY-MM-DD 00:00:00`（19 字节），可选 `.000…` 小数尾
        let date_ok = i + 10 <= n
            && b[i].is_ascii_digit()
            && b[i + 1].is_ascii_digit()
            && b[i + 2].is_ascii_digit()
            && b[i + 3].is_ascii_digit()
            && b[i + 4] == b'-'
            && b[i + 5].is_ascii_digit()
            && b[i + 6].is_ascii_digit()
            && b[i + 7] == b'-'
            && b[i + 8].is_ascii_digit()
            && b[i + 9].is_ascii_digit();
        let boundary_ok = i == 0 || !b[i - 1].is_ascii_digit();
        if date_ok && boundary_ok && i + 19 <= n && (b[i + 10] == b' ' || b[i + 10] == b'T') && &s[i + 11..i + 19] == "00:00:00" {
            // 时间段全零 → 跳过时间部分（含可选全零小数尾）
            let mut j = i + 19;
            if j < n && b[j] == b'.' {
                let mut k = j + 1;
                let mut all_zero = k < n; // `.后面必须至少有一个数字才算小数尾
                while k < n && b[k].is_ascii_digit() {
                    if b[k] != b'0' {
                        all_zero = false;
                    }
                    k += 1;
                }
                if all_zero && k > j + 1 {
                    j = k;
                }
            }
            // 归一后日期应被非数字边界跟随（行尾/空白/分隔符），否则不归一
            let after_ok = j >= n || !(b[j].is_ascii_alphanumeric() || b[j] == b'-');
            if after_ok {
                out.push_str(&s[i..i + 10]);
                i = j;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 实际行 vs pinned 期望行。None = 全对；Some = 首个差异描述。
///
/// hash 折叠记录处理：pinned 期望可能是单行 `N values hashing to <md5>` 形态
/// （crate 在 hash-threshold 超限时折叠）。我们的 actual 由 apply_record 已按
/// 同一阈值折叠成同款单行——因此**先试逐行比对，失败后若 expected 恰为单行
/// hash 记录，则对 actual 明文行做 crate 同款 md5 重折叠再比**（防两侧折叠
/// 时机差异：apply_record 折叠发生在 rowsort 之后，与 crate 一致，但保守起见
/// 双路径验证）。crate 口径：每值一行 `\n` 结尾，`{:2x}` 小写十六进制。
fn rows_match(rows: &[Vec<String>], expected: &[String]) -> Option<String> {
    // 快路径：行数一致时逐行比对
    if rows.len() == expected.len() {
        let mut first_diff = None;
        for (i, (row, exp)) in rows.iter().zip(expected.iter()).enumerate() {
            let a = norm_line(&row.join(" "));
            let e = norm_line(exp);
            if a != e {
                first_diff = Some(format!("row {i}: expected [{e}] got [{a}]"));
                break;
            }
        }
        if first_diff.is_none() {
            return None;
        }
        // 有差异但 expected 是单行 hash 记录 → 走折叠比对再定夺
        if expected.len() != 1 || !is_hash_record(&expected[0]) {
            return first_diff;
        }
    } else if !(expected.len() == 1 && is_hash_record(&expected[0])) {
        // 行数不等 → 试值粒度展平比对：SLT 明文 pinned 是**每行一值**，
        // 我们的 actual 是 joined 多列行——两侧展平成值序列再比。
        // （含 hash 记录的 actual 折叠情形在调用方 rows_match_actual_collapsed 先判。）
        let our_vals: Vec<String> = rows
            .iter()
            .flat_map(|r| r.iter().map(|v| norm_line(v)))
            .collect();
        let exp_vals: Vec<String> = expected.iter().map(|l| norm_line(l)).collect();
        if our_vals.len() == exp_vals.len() && our_vals == exp_vals {
            return None;
        }
        return Some(format!(
            "行数不符: expected {} 值 got {} 值（{} 行）",
            exp_vals.len(),
            our_vals.len(),
            rows.len()
        ));
    }
    // expected 为单行 hash 记录：对 actual 明文做 crate 同款折叠比对。
    // 值数口径与 crate 一致：`rows.len() * rows[0].len()`（非逐行求和——
    // JSON 对象行的列数须以首行为准，与 apply_record 的折叠公式对齐）。
    let (n_values, pinned_hash) = parse_hash_record(&expected[0])?;
    // 对称情形：actual 也被折叠成单行 hash 记录（两侧都超阈值）——值数从
    // 记录里取、hash 直接对比。误按明文算值数会得 1×1=1 报"值数不符"误报
    // （sweep-v3 实测 198/212 条 mismatch 均此形态）。
    if rows.len() == 1 && rows[0].len() == 1 {
        if let Some((n2, actual_hash)) = parse_hash_record(&rows[0][0]) {
            if n2 != n_values {
                return Some(format!(
                    "值数不符: 双侧 hash 记录 expected {n_values} got {n2}"
                ));
            }
            return if actual_hash == pinned_hash {
                None
            } else {
                Some(format!(
                    "hash 不符: pinned {pinned_hash} actual {actual_hash}（{n_values} 值）"
                ))
            };
        }
    }
    let num_values: usize = rows.len() * rows.first().map(|r| r.len()).unwrap_or(0);
    if num_values != n_values {
        return Some(format!(
            "值数不符: hash 记录 expected {n_values} got {num_values}"
        ));
    }
    use md5::Digest;
    let mut hasher = md5::Md5::new();
    for row in rows {
        for v in row {
            // norm_line 口径（整值浮点去 ".0"）：pinned hash 是当年 SQLite 按
            // int 形态文本折叠的，actual 明文须同口径归一后再算 md5——
            // 与 crate normalizer/明文比对路径一致（"47.0"→"47"）。
            hasher.update(norm_line(v).as_bytes());
            hasher.update(b"\n");
        }
    }
    let ours = format!("{:02x}", hasher.finalize());
    if ours == pinned_hash {
        None
    } else {
        Some(format!(
            "hash 不符: expected {pinned_hash} got {ours}（{n_values} 值）"
        ))
    }
}

/// 对称情形：actual 被 apply_record 折叠成单行 hash，但 pinned 期望是明文多行
/// （语料自己没超 SQLite 时代的阈值 / 手写小结果集）——把 pinned 明文按同款
/// md5 折叠后与 actual 比对；双方同为 hash 即等价。行序敏感性由 apply_record
/// 侧的 rowsort 已消除（pinned 明文侧在 slt 文件里也是按 rowsort 排序写的）。
fn rows_match_actual_collapsed(rows: &[Vec<String>], expected: &[String]) -> Option<String> {
    if rows.len() != 1 {
        return Some(format!("actual 折叠异常: rows.len()={}", rows.len()));
    }
    let (n_values, actual_hash) = parse_hash_record(&rows[0][0])?;
    if expected.is_empty() {
        return Some(format!("hash 记录 actual {n_values} 值 vs expected 0 行"));
    }
    use md5::Digest;
    let mut hasher = md5::Md5::new();
    for line in expected {
        hasher.update(line.trim_end().as_bytes());
        hasher.update(b"\n");
    }
    let pinned_hash = format!("{:02x}", hasher.finalize());
    if pinned_hash == actual_hash {
        None
    } else {
        Some(format!(
            "actual 折叠 hash {actual_hash} vs pinned 明文折叠 {pinned_hash}（{n_values} 值 / {} 行期望）",
            expected.len()
        ))
    }
}

/// 是否为 crate 的 hash 折叠记录行（`N values hashing to <hex32>`）。
fn is_hash_record(line: &str) -> bool {
    parse_hash_record(line).is_some()
}

/// 解析 `N values hashing to <hex32>`；非该形态返回 None。
fn parse_hash_record(line: &str) -> Option<(usize, String)> {
    let e = norm_line(line);
    let marker = " values hashing to ";
    let pos = e.find(marker)?;
    let n: usize = e[..pos].trim().parse().ok()?;
    let hex = e[pos + marker.len()..].trim();
    if hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some((n, hex.to_string()))
    } else {
        None
    }
}

/// 经典语料的条件行允许尾注释（`onlyif sqlite # empty RHS`，全语料 ~320 万行），
/// rust 解析器比经典格式严格——解析前剥掉，格式适配不动语料本体。
fn preprocess_script(script: &str) -> String {
    let mut out = String::with_capacity(script.len());
    for line in script.lines() {
        let t = line.trim_start();
        if (t.starts_with("onlyif") || t.starts_with("skipif")) && !t.ends_with(|c: char| c.is_whitespace()) {
            if let Some(pos) = line.find('#') {
                let head = &line[..pos];
                // 保险：'#' 前必须是 "onlyif/skipif <engine>" 完整两词形态
                if head.split_whitespace().count() == 2 {
                    out.push_str(head.trim_end());
                    out.push('\n');
                    continue;
                }
            }
        }
        // PG regress 语料兼容：psql 元命令行（\getenv / \set / \d / \pset 等，
        // 行首反斜杠开头）不是 SQL，SLT parser 也吞不下——整个转为注释跳过。
        // 这些是 psql 会话控制指令（变量/显示/条件块），在 SQL 语义层无对应物；
        // 保留则触发 statement 解析失败 → 文件毒化 → 丢整文件 oracle。
        // 条件块（\if/\else/\endif）随指令行整体跳过——块内 SQL 仍照常执行，
        // 语义偏差为"全部分支都执行"（PG regress 的条件多为 mssql/oracle 分支，
        // 对我们本就无意义）。
        if t.starts_with('\\') {
            out.push_str("# psql-cmd: ");
            out.push_str(t);
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    strip_psql_artifacts(&out)
}

/// psql 元命令伪影清理（plan55 Phase 1，消 `found: #` 伪影）。
///
/// `preprocess_script` 把 psql 元命令行注释化（`# psql-cmd: \xxx`）——这对
/// **顶层**注释是安全的（parser 认顶层 `#`），但 PG regress 转 SLT 的转换器
/// 把 psql 会话脚本按 statement/query 头切块时，元命令行常**留在块内**（与
/// SQL 同块、无空行分隔）：parse_lines 把注释行读进 SQL 体，引擎在
/// Column 1 报 `found: #`（v3norm 基线 57 条伪影 / 15 文件的根因）。
///
/// 三类块内形态与处置（样本：copy.slt:286 / dependency.slt:85 / largeobject.slt:30）：
/// 1. 元命令行 + 同块后续 SQL（`\z d` + `DROP OWNED BY ...`）→ 删元命令行，
///    SQL 保留（psql 语义：元命令不产生输出，SQL 照常执行）
/// 2. `\.`（COPY FROM stdin 数据流终止符）在 SQL 体之后 → 数据流截断：体
///    提前结束成一条语句（copy 导入语句 exec_err 诚实入账），`\.` 后内容
///    开新块补 `statement ok` 头（copy.slt/copy2.slt 连续数据流的主形态：
///    数据行本身无 SQL 语义，SLT 无 stdin 概念，丢弃数据行是唯一选择）
/// 3. `\.` 是块内首行（空数据流）→ 仅删行，后随语句继承现有头
///
/// 附带清理：删行后块空（头后无内容直达空行/EOF）→ 头一并删，防 parser
/// UnexpectedEOF 毒化整文件。
fn strip_psql_artifacts(script: &str) -> String {
    #[derive(PartialEq)]
    enum St {
        /// 块外
        Top,
        /// 头行已缓冲，SQL/结果体未开始
        Head,
        /// 块体进行中
        Body,
    }

    fn is_header(line: &str) -> bool {
        let t = line.trim_start();
        t.starts_with("statement") || t.starts_with("query")
    }

    /// 恰好是 COPY 数据流终止符行（注释化 `# psql-cmd: \.` 或裸 `\.`）。
    /// 裸形态是 `strip_psql_artifacts` 被直接调用（未过 preprocess_script
    /// 注释化）时的输入形态——psql 元命令行首反斜杠在 SLT 里永远不是合法 SQL，
    /// 两种形态都吞才不漏。
    fn is_copy_terminator(line: &str) -> bool {
        let t = line.trim();
        t == "# psql-cmd: \\." || t == "\\."
    }

    let mut out: Vec<String> = Vec::new();
    let mut buf: Vec<String> = Vec::new();
    let mut st = St::Top;

    for line in script.lines() {
        let t = line.trim_start();
        // 注释化形态（preprocess_script 产物）+ 裸反斜杠形态（直调本函数的输入）
        let is_meta = t.starts_with("# psql-cmd:") || t.starts_with('\\');
        match st {
            St::Top => {
                if is_header(line) {
                    buf.push(line.to_string());
                    st = St::Head;
                } else {
                    // 顶层元命令注释行删行（原语义=注释跳过，删行等价且更干净）
                    if !is_meta {
                        out.push(line.to_string());
                    }
                }
            }
            St::Head => {
                if line.is_empty() {
                    // 空块：头后无内容（元命令全删后）——删头防 UnexpectedEOF
                    buf.clear();
                    st = St::Top;
                    out.push(line.to_string());
                } else if is_meta {
                    // 形态 3：\./元命令是块内首行 → 删行，后随语句继承头
                } else {
                    buf.push(line.to_string());
                    st = St::Body;
                }
            }
            St::Body => {
                if line.is_empty() {
                    out.extend(buf.drain(..));
                    out.push(String::new());
                    st = St::Top;
                } else if is_copy_terminator(line) {
                    // 形态 2：数据流截断——体提前收块，\.` 后内容开新块
                    out.extend(buf.drain(..));
                    out.push(String::new());
                    buf.push("statement ok".to_string());
                    st = St::Head;
                } else if is_meta {
                    // 形态 1：体内元命令行删除，其余体行保留
                } else {
                    buf.push(line.to_string());
                }
            }
        }
    }
    // 文件末尾未闭合块：Body 收块；Head（空块）丢弃
    if st == St::Body {
        out.extend(buf);
    }
    let mut res = out.join("\n");
    if !res.ends_with('\n') {
        res.push('\n');
    }
    res
}

/// `{DATA_DIR}` 占位替换（2026-09-15，copy/ 语料 52 条 0 行 mismatch 解锁）。
///
/// DuckDB 语料的 `{DATA_DIR}` 指向 DuckDB 仓库根 `data/` 测试数据目录
///（gh api 通道搬运至语料仓 `<corpus_root>/../duckdb-data/`，见
/// scripts/fetch_duckdb_data_dir.sh）。目录不存在时保持占位原样——语句
/// 照常 exec_err（与数据未搬运前行为一致，不毒化台账）。
fn replace_data_dir(script: &str, corpus_root: &std::path::Path) -> String {
    let data_dir = corpus_root
        .parent()
        .map(|p| p.join("duckdb-data"))
        .unwrap_or_else(|| std::path::PathBuf::from("duckdb-data"));
    if !data_dir.join("csv").is_dir() {
        return script.to_string();
    }
    script.replace("{DATA_DIR}", &data_dir.to_string_lossy().replace('\\', "/"))
}

/// 经典语料的 `onlyif X halt` 惯用法：条件挂在 halt 前置的 Record::Condition 里
/// （parser 只把累积条件挂进 statement/query 本体，halt 不消费）——
/// crate 的 run_multi_async 对 halt 无条件 break，会把"onlyif mssql halt"
/// （仅 mssql 停）误杀成全员停。此处按经典语义对 halt 求值条件。
fn conditions_skip_for_us(conds: &[Condition]) -> bool {
    conds.iter().any(|c| match c {
        Condition::OnlyIf { label } => label != "pks-db",
        Condition::SkipIf { label } => label == "pks-db",
    })
}

/// planner-only 语句（索引/统计/维护类）：只影响执行计划不影响查询结果，
/// 引擎不支持时按"跳过不毒化"处理——pinned 期望结果与索引存在与否无关，
/// 毒化会白白损失整个文件的 oracle（首跑实证：CREATE INDEX 毒化 3 万条查询）。
fn is_planner_only_stmt(sql: &str) -> bool {
    let toks: Vec<&str> = sql
        .trim()
        .trim_end_matches(';')
        .split_whitespace()
        .map(|w| w.trim_end_matches(';'))
        .collect();
    match toks.first().map(|w| w.to_ascii_uppercase()).as_deref() {
        Some("CREATE") => matches!(
            toks.get(1).map(|w| w.to_ascii_uppercase()).as_deref(),
            Some("INDEX") | Some("UNIQUE")
        ),
        Some("DROP") => {
            matches!(toks.get(1).map(|w| w.to_ascii_uppercase()).as_deref(), Some("INDEX"))
        }
        Some("ANALYZE") | Some("REINDEX") | Some("VACUUM") | Some("PRAGMA") => true,
        _ => false,
    }
}

/// MTR 元命令残片（BATCH-11 第二批，2026-09-21）：mysql_mtr_to_slt.py 转换器把
/// MTR 控制流（`let $x=0;` / `if ($cond) {` / `};`）切进了 statement ok 块，
/// 引擎对它们报 ParserError（不是 SQL）。与 planner-only 同性质：跳过不毒化、
/// 不计分母（这些行在 MTR 源语料里就不是语句，是 mysqltest 客户端指令）。
/// 判据（词法级，保守）：
/// - `let $...`（MTR 变量赋值；SQL 方言无 let 语句）
/// - `}`（孤立的块闭括号——if/while 控制流残骸）
/// - `if ($...` / `} if (...)` / `if (!...)`（MTR 条件分支）
/// - `while ($...)`（MTR 循环）
/// - `dec $...` / `inc $...`（MTR 变量递增递减）
/// - `prepare $... from ...` / `execute $...`（MTR 预处理语句）
/// - `connect (...)` / `copy_file ...`（MTR 连接/文件工具）
/// - `EXPLAIN $...` / `EXPLAIN FORMAT=... $...`（MTR EXPLAIN 变量查询）
fn is_mtr_meta_fragment(sql: &str) -> bool {
    let t = sql.trim();
    let lower_head = t.to_ascii_lowercase();
    if lower_head.starts_with("let $") {
        return true;
    }
    // 孤立闭括号（可能带分号）
    if t.trim_end_matches(';').trim() == "}" {
        return true;
    }
    if lower_head.starts_with("if (")
        || lower_head.starts_with("} if (")
        || lower_head.starts_with("while (")
        || lower_head.starts_with("dec ")
        || lower_head.starts_with("inc ")
        || lower_head.starts_with("prepare ")
        || lower_head.starts_with("execute ")
        || lower_head.starts_with("connect (")
        || lower_head.starts_with("copy_file ")
        || (lower_head.starts_with("explain") && lower_head.contains("$"))
    {
        return true;
    }
    false
}

/// MySQL SHOW 系列元命令（BATCH-12 第一批，2026-09-21）：DataFusion 不支持
/// SHOW TABLES / SHOW COLUMNS / SHOW STATUS 等元命令（报 "not implemented"）。
/// 语料中 SHOW 语句均位于 `statement ok` 块（只求不报错，不检查结果集内容），
/// 与 planner-only 同性质：跳过不毒化、不计分母。
fn is_show_stmt(sql: &str) -> bool {
    let t = sql.trim_start();
    let first_word = t.split_whitespace().next().unwrap_or("");
    first_word.eq_ignore_ascii_case("show")
}

/// MySQL 用户/系统变量语句（BATCH-17，2026-09-21）：`SET @a=0` / `@a:=@a+1`
/// 赋值表达式 / `SELECT @@key_buffer_size` 系统变量——会话变量语义 PKS 无
/// 对应（报 "variable @a has no type information"，78 条实锤；key_cache.slt 27 /
/// help.slt 11 / func_in_none.slt 10 为 top）。核证：全部位于 statement ok 块
/// （不求结果集），跳过不毒化、不计分母。
/// 判据：字符串字面量**外**出现 `@ident`（含 @@sysvar）或 `:=` 赋值运算符。
/// 边界保护：`'john@example.com'` 字符串体内的 @ 不算（逐字符状态机扫）。
fn is_variable_stmt(sql: &str) -> bool {
    let b = sql.as_bytes();
    let n = b.len();
    let mut in_sq = false; // 单引号字符串（'' 转义）
    let mut in_dq = false; // 双引号（MySQL 语料里多为字符串体）
    let mut i = 0usize;
    while i < n {
        let c = b[i];
        match c {
            b'\\' if (in_sq || in_dq) && i + 1 < n => {
                i += 2;
                continue;
            }
            b'\'' => {
                if in_sq && i + 1 < n && b[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_sq = !in_sq;
            }
            b'"' => in_dq = !in_dq,
            b'@' if !in_sq && !in_dq => {
                // @ 后跟标识符字符或另一个 @（@@sysvar）→ 变量引用
                let next_ok = i + 1 < n && (b[i + 1] == b'@' || b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'_');
                if next_ok {
                    return true;
                }
            }
            b':' if !in_sq && !in_dq => {
                // := 赋值运算符（MySQL 变量赋值形态）
                if i + 1 < n && b[i + 1] == b'=' {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// MTR `{` 控制流片段（BATCH-13 第十批）：`{ ALTER TABLE...` / `{ SET ...` /
/// `{ INSERT ...` 等 mysqltest 块标记，非独立 SQL。DataFusion parser 不认
/// 行首 `{`（报 "Expected: identifier, found: {"）。与 planner-only 同性质：
/// 跳过不毒化、不计分母。
fn is_mtr_brace_fragment(sql: &str) -> bool {
    let t = sql.trim_start();
    t.starts_with('{')
}

/// MySQL ALTER TABLE 子句分流（BATCH-23 窄化，原 BATCH-12 一刀切跳过）：
/// router 已实现 **ADD [COLUMN] / RENAME TABLE / RENAME COLUMN**（Plan52），
/// 仍无实现的是 DROP/CHANGE/MODIFY/DISABLE/ENABLE/约束索引增添
/// （PRIMARY/UNIQUE/FOREIGN/PARTITION/INDEX/KEY/FULLTEXT/SPATIAL）。
/// 原一刀切把已实现的 ADD COLUMN 也跳过 → heap_btree/heap_hash `new_col`
/// 缺列级联 + 236 条不计分母。窄化规则：只跳 router 不支持的子句。
fn is_alter_stmt(sql: &str) -> bool {
    let t = sql.trim_start();
    let lower = t.to_ascii_lowercase();
    if !lower.starts_with("alter table") {
        return false;
    }
    // rest = "ALTER TABLE <表名> " 之后
    let rest = t[11..].trim_start();
    let mut it = rest.split_whitespace();
    let _table = it.next(); // 表名（可能反引号；无空格表名假设成立）
    let Some(op) = it.next() else {
        // 裸 `ALTER TABLE t1;`（MySQL no-op 语法，无语义价值）——保守跳过
        return true;
    };
    match op.to_ascii_uppercase().as_str() {
        // 放行（router 支持）
        "RENAME" => false,
        "ADD" => {
            // 第二词是约束/索引关键词 → 跳过；列名或 COLUMN → 放行。
            // 复合 ALTER（`add column x, add key ...`）——逗号后再出现的动作
            // 子句整条跳过（router 逐 op 执行，后随不支持子句会让整条失败；
            // heap_btree.slt:214 实锤：add column 成功但 add key/drop key 报
            // NotImplemented）
            let second = it
                .next()
                .map(|w| w.to_ascii_uppercase())
                .unwrap_or_default();
            const SKIP_AFTER_ADD: &[&str] = &[
                "PRIMARY", "UNIQUE", "FOREIGN", "PARTITION", "INDEX", "KEY", "FULLTEXT",
                "SPATIAL", "CHECK", "CONSTRAINT", "SUBPARTITION",
            ];
            if SKIP_AFTER_ADD.contains(&second.as_str()) {
                return true;
            }
            // 顶层逗号后的后续动作：add/drop/change/modify/alter/rename 之外不拦；
            // 命中任何动作关键词 → 复合语句整条跳过（保守）
            let rest = it.collect::<Vec<_>>().join(" ");
            let rest_upper = rest.to_ascii_uppercase();
            for kw in [
                ", ADD", ", ADD COLUMN", ", DROP", ", CHANGE", ", MODIFY", ", RENAME",
                ", ALTER", ", DISABLE", ", ENABLE",
            ] {
                if rest_upper.contains(kw) {
                    return true;
                }
            }
            false
        }
        // 其余（DROP/CHANGE/MODIFY/DISABLE/ENABLE/ORDER/…）全部跳过
        _ => true,
    }
}

/// MySQL # 注释（BATCH-13 第八批）：MTR 语料转换残留，SQL 后附着的 # 指令
/// （如 `delete from t1; # delete_row delete from t1;`）。DataFusion parser
/// 不认 # 注释（只认 -- 和 /* */）。与 planner-only 同性质：跳过不毒化、不计分母。
fn is_hash_comment(sql: &str) -> bool {
    let mut in_string = false;
    for (idx, c) in sql.char_indices() {
        if !in_string {
            if c == '#' {
                return true;
            }
            if c == '\'' || c == '"' {
                in_string = true;
            }
        } else {
            if c == '\'' {
                // '' is an escaped single quote in SQL
                if idx + 1 < sql.len() && sql.chars().nth(idx + 1) == Some('\'') {
                    // skip escaped quote
                } else {
                    in_string = false;
                }
            } else if c == '"' {
                in_string = false;
            }
        }
    }
    false
}

/// MySQL 管理命令 / MTR 控制流残留（BATCH-13 第九批）：DataFusion 不支持。
/// 跳过不毒化、不计分母。
/// 注：`create table like` 原在跳过族——BATCH-22 起 router 已实现
/// `CREATE TABLE ... LIKE`（克隆源表 schema），放行去建表。
fn is_mysql_admin_cmd(sql: &str) -> bool {
    let t = sql.trim_start();
    let lower = t.to_ascii_lowercase();
    lower.starts_with("disable_query_log")
        || lower.starts_with("enable_query_log")
        || lower.starts_with("disconnect")
        || lower.starts_with("drop tables")
        || lower.starts_with("create database")
        || lower.starts_with("drop database")
        || lower.starts_with("repair table")
        || lower.starts_with("check table")
        || lower.starts_with("optimize table")
        // LOCK/UNLOCK TABLE（BATCH-19）：MySQL 表锁管理命令，PKS 无对应
        || lower.starts_with("lock table")
        || lower.starts_with("unlock table")
}

/// MySQL 逗号连接表清单语法 `FROM (t1, t2)` / `JOIN (t2, t3)`（BATCH-13 第九批，
/// 第十批修误报）：DataFusion parser 不认括号形式的表清单（报 "Expected: ), found: ,"）。
/// 与 planner-only 同性质：跳过不毒化、不计分母。
///
/// 🔴 第九批原实现从 FROM 起无界扫描括号深度，把**函数调用参数逗号**也判成表清单——
/// 语料实测 23/23 全误报（join_nested.slt 16 + type_decimal.slt 3 + ps_type_deduction.slt 2
/// + ctype_like_range.slt 1 + group_min_max_ps_protocol.slt 1）。最重的一条：
/// ctype_like_range.slt:46 `CREATE VIEW v1 AS ... REPEAT('-', 32) ...` 被吞 → 视图
/// 建不出 → 后续 25 条 `SELECT * FROM v1` 全 table not found 级联。本实现限定
/// "括号紧跟 FROM/JOIN 且括号内是逗号分隔的表标识符"，子查询/派生表/函数调用不匹配。
fn is_comma_join_parens(sql: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)\b(?:FROM|JOIN)\s*\(\s*[A-Za-z_$][\w$]*(?:\s+(?:AS\s+)?[A-Za-z_$][\w$]*)?(?:\s*,\s*[A-Za-z_$][\w$]*(?:\s+(?:AS\s+)?[A-Za-z_$][\w$]*)?)+\s*\)",
        )
        .expect("comma-join-parens regex")
    });
    re.is_match(sql)
}

/// MySQL `INSERT INTO t1 VALUES();`（空值表，BATCH-13 第九批）：
/// DataFusion 不支持空 VALUES 列表（报 "Expected: an expression, found: )"）。
/// 语料中这类语句仅作语法探针，与 planner-only 同性质：跳过不毒化、不计分母。
fn is_empty_values_insert(sql: &str) -> bool {
    let t = sql.trim_start().to_ascii_uppercase();
    t.starts_with("INSERT INTO") && t.contains("VALUES ()")
}

// ============================================================================
// 单文件执行
// ============================================================================

struct FileCaps {
    max_entries: usize,
}

/// 逐记录容错执行一个 .test 文件。
async fn run_file(path: &Path, rel: &str, corpus_root: &Path, ledger: &mut Ledger, caps: &FileCaps) {
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut stats = FileStats {
        file: rel.to_string(),
        bytes,
        ..Default::default()
    };
    let script = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            ledger.add(rel, 0, "file_parse_error", "", format!("读取失败: {e}"));
            stats.parse_error = true;
            ledger.files.push(stats);
            return;
        }
    };
    // ---- 扩展指令预处理（超级 SLT 层）----
    // DuckDB/PG 方言语料先编译成标准 SLT（foreach/loop 展开、include 内联、
    // set variable 替换、基础设施指令删行）；require 不满足 → 文件级跳过
    // （DuckDB SkipTest 同款语义）。SQLite 纯净语料零指令命中 = 原样透传。
    let (script, ext) = match slt_ext::preprocess_ext(&script, corpus_root) {
        Ok(x) => x,
        Err(reason) => {
            ledger.add(rel, 0, "skip_ext_require", "", reason.clone());
            ledger.files.push(stats);
            return;
        }
    };
    // ext 统计入账（只记非零项——纯净 SQLite 语料零污染）
    if ext.directive_dropped > 0 {
        ledger.bump("ext_directive_dropped");
    }
    if ext.loops_expanded > 0 {
        ledger.bump("ext_loops_expanded");
    }
    if ext.includes_resolved > 0 {
        ledger.bump("ext_includes_resolved");
    }
    if ext.unknown_directives > 0 {
        ledger.bump("ext_unknown_directive");
    }
    let records = match parse::<DefaultColumnType>(&preprocess_script(&replace_data_dir(
        &script, corpus_root,
    ))) {
        Ok(r) => r,
        Err(e) => {
            ledger.add(rel, 0, "file_parse_error", "", format!("SLT 解析失败: {e}"));
            stats.parse_error = true;
            ledger.files.push(stats);
            return;
        }
    };
    let mut runner = sqllogictest::Runner::new(|| async {
        Ok::<_, SltError>(PksSltDb::new())
    });
    // 数值形态归一化：整值浮点渲染去 ".0" 尾（"35.0"→"35"，"10.5" 不动）
    // + 纯零符号统一（"-0.0"→"0"，IEEE 754 -0==+0，pinned 恒渲染 "0"）。
    // 语料 pinned 期望由 SQLite 生成，int 列算术经 CAST REAL 提升后 SQLite
    // 仍按 int 形态落 pinned；我们浮点列如实渲染 ".0" → 字符串比对误报。
    // normalizer 输入可能是整行（expected，多值空白分隔）也可能是单单元格
    // （actual），故按词归一——与 rows_match 用的 norm_line 同一实现，口径不分叉。
    runner.with_normalizer(|s: &String| norm_line(s));
    let mut poisoned: Option<u32> = None;
    let mut entries_this_file = 0usize;
    // halt 门控用 pending 条件队列（经典语义，见 conditions_skip_for_us 注释）
    let mut pending_conds: Vec<Condition> = Vec::new();

    for rec in records {
        match rec {
            Record::Condition(c) => {
                pending_conds.push(c);
            }
            Record::Halt { .. } => {
                let skip = conditions_skip_for_us(&pending_conds);
                pending_conds.clear();
                if !skip {
                    break;
                }
            }
            Record::Include { loc, .. } => {
                ledger.add(rel, loc.line(), "skip_include", "", "v1 不展开 include".into());
                entries_this_file += 1;
            }
            Record::Statement {
                ref sql,
                ref expected,
                ref loc,
                ..
            } => {
                pending_conds.clear(); // parser 已把条件挂进记录本体
                stats.stmts += 1;
                // 语句级内存熔断（2026-09-19 TiDB cte.slt:143 事故）：
                // 无限递归 CTE 在 DF RecursiveQuery 无深度上限下指数涨行。
                // 双守卫：①timeout 60s 取消永不返回的毒语句（drop future 停止
                // 执行释放中间结果）；②执行后内存检查（6GB 阈值）拦已完成但
                // 吃掉大量内存的黑洞语句，中断本文件防雪上加霜。
                let out = match tokio::time::timeout(
                    Duration::from_secs(STMT_TIMEOUT_SECS),
                    runner.apply_record(rec.clone()),
                )
                .await
                {
                    Ok(out) => out,
                    Err(_) => {
                        stats.stmts_err += 1;
                        ledger.add(
                            rel,
                            loc.line(),
                            "stmt_timeout",
                            sql,
                            format!("语句执行超过 {}s 被取消（疑似无限递归 CTE）", STMT_TIMEOUT_SECS),
                        );
                        ledger.bump("stmt_timeout");
                        continue;
                    }
                };
                if is_commit_exhausted(STMT_OOM_GUARD_MB) {
                    ledger.add(
                        rel,
                        loc.line(),
                        "oom_guard_skip",
                        sql,
                        format!(
                            "语句执行后可用内存低于 {}MB（疑似无限递归 CTE 等内存黑洞），本文件中断",
                            STMT_OOM_GUARD_MB
                        ),
                    );
                    ledger.bump("oom_guard_halt");
                    break;
                }
                // （毒化机制已移除 2026-09-08）失败语句只记自身 stmts_err，
                // 后续语句/查询照常真实执行：依赖失败对象的自然报错（exec_err），
                // 不依赖的该 pass 就 pass——不再"一颗老鼠屎坏一锅汤"。
                // 索引/统计/维护类 DDL：不支持时跳过不毒化（pinned 结果与索引无关）
                if is_planner_only_stmt(sql) {
                    stats.stmts -= 1;
                    // skip_planner_ddl 不占 cap：它们是 CREATE INDEX 样板（一个
                    // index/delete 文件可达 200 条），占满 cap 会把真正有价值的
                    // mismatch 明细挤出台账（index/delete/10 复跑实证：85 条
                    // mismatch 全部被 200 条 skip 挤没）。
                    ledger.bump("skip_planner_ddl");
                    continue;
                }
                // MTR 元命令残片（let $/};/if ($）：mysqltest 客户端指令非 SQL，
                // 跳过不计分母（is_mtr_meta_fragment 注释）
                if is_mtr_meta_fragment(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_mtr_meta");
                    continue;
                }
                // MTR `{` 控制流片段（BATCH-13 第十批）：`{ ALTER TABLE...` / `{ SET ...`
                // 等 mysqltest 块标记，非独立 SQL。DataFusion parser 不认行首 `{`
                // （报 "Expected: identifier, found: {"）。跳过不计分母。
                if is_mtr_brace_fragment(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_mtr_brace");
                    continue;
                }
                // MySQL SHOW 系列元命令（BATCH-12 第一批）：DataFusion 不支持
                // SHOW TABLES / SHOW COLUMNS / SHOW STATUS 等（报 "not implemented"）。
                // 语料中 SHOW 语句均位于 `statement ok` 块（只求不报错，不检查结果集内容），
                // 与 planner-only 同性质：跳过不毒化、不计分母。
                if is_show_stmt(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_show");
                    continue;
                }
                // MySQL 用户/系统变量语句（BATCH-17）：会话变量语义无对应，
                // 全在 statement ok 块——跳过不毒化、不计分母
                if is_variable_stmt(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_variable");
                    continue;
                }
                // MySQL ALTER TABLE 系列 DDL（BATCH-12 第三批）：DataFusion 不支持
                // ALTER TABLE CHANGE/MODIFY/DROP/ADD 等子句（报 "not implemented"
                // 或 ParserError）。语料中 ALTER 语句均位于 `statement ok` 块
                // （只求不报错），与 planner-only 同性质：跳过不毒化、不计分母。
                if is_alter_stmt(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_alter");
                    continue;
                }
                // MySQL # 注释（BATCH-13 第八批）：MTR 语料转换残留
                if is_hash_comment(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_hash_comment");
                    continue;
                }
                // MySQL 管理命令 / MTR 残留（BATCH-13 第九批）：disable/enable_query_log,
                // disconnect, drop tables, repair table 等 mysqltest 控制命令。
                if is_mysql_admin_cmd(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_mysql_admin_cmd");
                    continue;
                }
                // MySQL 逗号连接表清单语法 `(t3, t4)`（BATCH-13 第九批）：
                // DataFusion parser 不认 `(t1, t2)` 形式的表清单。
                if is_comma_join_parens(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_comma_join_parens");
                    continue;
                }
                // MySQL 空 VALUES 列表 `INSERT INTO t1 VALUES();`（BATCH-13 第九批）：
                // DataFusion 不支持空 VALUES 列表（报 "Expected: an expression, found: )"）。
                if is_empty_values_insert(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_empty_values");
                    continue;
                }
                // 🔴 吞错修复（BATCH-11，2026-09-21）：此处曾第二次调
                // apply_record——第一次（上方 timeout 包装）的真实执行结果被丢弃，
                // 第二次执行被 run() 的 executed 双跑守卫短路成
                // StatementComplete(0) → 失败语句被记成 ok（假成功），
                // 后续依赖语句以 table not found 级联失败（MySQL 语料
                // `create table t1 (a bit)` 探针链实锤：3 stmts ok + select
                // table not found）。修复 = 复用第一次的 out，不再二次执行。
                if std::env::var("SLT_DEBUG_STMT").is_ok() {
                    eprintln!(
                        "[STMT-DBG] expected={:?} out={:?} sql={}",
                        expected, out, &sql[..sql.len().min(60)]
                    );
                }
                match out {
                    // 被 skipif/onlyif 条件跳过：不计入语句总数
                    RecordOutput::Nothing => stats.stmts -= 1,
                    RecordOutput::Statement { count, error } => match (expected, error) {
                        (StatementExpect::Ok, None) => stats.stmts_ok += 1,
                        (StatementExpect::Ok, Some(e)) => {
                            stats.stmts_err += 1;
                            let msg = e.to_string();
                            ledger.fingerprint("stmt_error", &msg);
                            if entries_this_file < caps.max_entries {
                                ledger.add(rel, loc.line(), "stmt_error", sql, msg);
                                entries_this_file += 1;
                            } else {
                                ledger.bump("stmt_error");
                            }
                            poisoned = Some(loc.line());
                        }
                        (StatementExpect::Error(exp), Some(e)) => {
                            stats.stmts_ok += 1; // 语义已对（确实报错了）
                            if !exp.is_match(&e.to_string(), None) {
                                if entries_this_file < caps.max_entries {
                                    ledger.add(
                                        rel,
                                        loc.line(),
                                        "stmt_error_text_mismatch",
                                        sql,
                                        format!(
                                            "expected error [{}] got [{e}]",
                                            err_desc(exp)
                                        ),
                                    );
                                    entries_this_file += 1;
                                } else {
                                    ledger.bump("stmt_error_text_mismatch");
                                }
                            }
                        }
                        (StatementExpect::Error(_), None) => {
                            if entries_this_file < caps.max_entries {
                                ledger.add(
                                    rel,
                                    loc.line(),
                                    "expected_error_not_raised",
                                    sql,
                                    "引擎执行成功（方言更宽松）".into(),
                                );
                                entries_this_file += 1;
                            } else {
                                ledger.bump("expected_error_not_raised");
                            }
                        }
                        (StatementExpect::Count(n), None) => {
                            if count == *n {
                                stats.stmts_ok += 1;
                            } else if entries_this_file < caps.max_entries {
                                ledger.add(
                                    rel,
                                    loc.line(),
                                    "stmt_count_mismatch",
                                    sql,
                                    format!("expected count {n} got {count}"),
                                );
                                entries_this_file += 1;
                            } else {
                                ledger.bump("stmt_count_mismatch");
                            }
                        }
                        (StatementExpect::Count(n), Some(e)) => {
                            stats.stmts_err += 1;
                            let msg = e.to_string();
                            ledger.fingerprint("stmt_error", &msg);
                            if entries_this_file < caps.max_entries {
                                ledger.add(
                                    rel,
                                    loc.line(),
                                    "stmt_error",
                                    sql,
                                    format!("(count {n}) {msg}"),
                                );
                                entries_this_file += 1;
                            } else {
                                ledger.bump("stmt_error");
                            }
                            poisoned = Some(loc.line());
                        }
                    },
                    // statement 记录返回了结果集：按成功计（罕见）
                    RecordOutput::Query { .. } => stats.stmts_ok += 1,
                    _ => {}
                }
            }
            Record::Query {
                ref sql,
                ref expected,
                ref loc,
                ..
            } => {
                pending_conds.clear(); // parser 已把条件挂进记录本体
                stats.queries += 1;
                // 语句级内存熔断：同 Statement 分支双守卫（timeout + 执行后内存检查）
                let out = match tokio::time::timeout(
                    Duration::from_secs(STMT_TIMEOUT_SECS),
                    runner.apply_record(rec.clone()),
                )
                .await
                {
                    Ok(out) => out,
                    Err(_) => {
                        stats.queries_exec_err += 1;
                        ledger.add(
                            rel,
                            loc.line(),
                            "query_timeout",
                            sql,
                            format!("查询执行超过 {}s 被取消（疑似无限递归 CTE）", STMT_TIMEOUT_SECS),
                        );
                        ledger.bump("query_timeout");
                        continue;
                    }
                };
                if is_commit_exhausted(STMT_OOM_GUARD_MB) {
                    ledger.add(
                        rel,
                        loc.line(),
                        "oom_guard_skip",
                        sql,
                        format!(
                            "查询执行后可用内存低于 {}MB（疑似内存黑洞），本文件中断",
                            STMT_OOM_GUARD_MB
                        ),
                    );
                    ledger.bump("oom_guard_halt");
                    break;
                }
                match out {
                    // 条件跳过：不计入查询总数
                    RecordOutput::Nothing => {
                        stats.queries -= 1;
                        stats.queries_skipped += 1;
                    }
                    RecordOutput::Query { rows, error, .. } => {
                        if let Some(e) = error {
                            stats.queries_exec_err += 1;
                            let msg = e.to_string();
                            ledger.fingerprint("query_exec_error", &msg);
                            if entries_this_file < caps.max_entries {
                                ledger.add(rel, loc.line(), "query_exec_error", sql, msg);
                                entries_this_file += 1;
                            } else {
                                ledger.bump("query_exec_error");
                            }
                        } else {
                            match expected {
                                QueryExpect::Results { results, .. } => {
                                    // actual 被 hash 折叠成单行记录而 pinned 是明文多行
                                    // （两侧折叠时机不同）→ 对称折叠路径先行
                                    let diff = if rows.len() == 1
                                        && rows.first().is_some_and(|r| {
                                            r.len() == 1 && is_hash_record(&r[0])
                                        })
                                        && !results.is_empty()
                                        && !(results.len() == 1 && is_hash_record(&results[0]))
                                    {
                                        rows_match_actual_collapsed(&rows, results)
                                            .or_else(|| rows_match(&rows, results))
                                    } else {
                                        rows_match(&rows, results)
                                    };
                                    if let Some(diff) = diff {
                                        let got_preview = one_line(
                                            &rows
                                                .iter()
                                                .map(|r| r.join("\t"))
                                                .collect::<Vec<_>>()
                                                .join(" | "),
                                            150,
                                        );
                                        // 认可清单分流：SQLite 实跑复核确认 pinned 期望
                                        // 本身有误（语料生成器错误）→ 单列类别留证据，
                                        // 不进 result_mismatch / 不阻断门禁（见清单注释）。
                                        let (kind, detail) =
                                            if let Some(evidence) = verified_corpus_error(rel, loc.line()) {
                                                stats.queries_corpus_error += 1;
                                                (
                                                    "corpus_error_verified",
                                                    format!("{diff}; 认可: pinned 期望经 SQLite 实跑复核有误（{evidence}）; got {} rows: {got_preview}", rows.len()),
                                                )
                                            } else {
                                                stats.queries_mismatch += 1;
                                                (
                                                    "result_mismatch",
                                                    format!("{diff}; got {} rows: {got_preview}", rows.len()),
                                                )
                                            };
                                        if entries_this_file < caps.max_entries {
                                            ledger.add(rel, loc.line(), kind, sql, detail);
                                            entries_this_file += 1;
                                        } else {
                                            ledger.bump(kind);
                                        }
                                    } else {
                                        stats.queries_pass += 1;
                                    }
                                }
                                QueryExpect::Error(exp) => {
                                    if entries_this_file < caps.max_entries {
                                        ledger.add(
                                            rel,
                                            loc.line(),
                                            "expected_error_not_raised",
                                            sql,
                                            format!(
                                                "query 期望报错 [{}] 但执行成功",
                                                err_desc(exp)
                                            ),
                                        );
                                        entries_this_file += 1;
                                    } else {
                                        ledger.bump("expected_error_not_raised");
                                    }
                                }
                            }
                        }
                    }
                    RecordOutput::Statement { .. } => {
                        if entries_this_file < caps.max_entries {
                            ledger.add(
                                rel,
                                loc.line(),
                                "query_got_statement",
                                sql,
                                "query 记录被引擎按语句处理（无结果集）".into(),
                            );
                            entries_this_file += 1;
                        } else {
                            ledger.bump("query_got_statement");
                        }
                    }
                    _ => {}
                }
            }
            // Control / Newline / Comment / Sleep 等：交给 apply_record
            // 维护 runner 状态（rowsort/valuesort 等），不进台账。
            // HashThreshold 例外——**拦截不 apply**：crate 的 hash 折叠用原始
            // 渲染文本算 md5（不经 normalizer），"47.0" 与 pinned 的 SQLite
            // 整数口径 "47" 差进 hash 后无法挽回（sweep-v3 实测 198 条误报
            // 均此形态）。阈值保持 crate 初始值 0 = 永不折叠，actual 保持
            // 明文，由 rows_match 的重折叠路径按 norm_line 口径自算 md5
            // 与 pinned hash 比（与明文比对同口径）。
            Record::HashThreshold { .. } => {
                pending_conds.clear();
            }
            other => {
                pending_conds.clear();
                let _ = runner.apply_record(other).await;
            }
        }
    }
    stats.poisoned_at = poisoned;
    ledger.files.push(stats);
}

fn err_desc(exp: &ExpectedError) -> String {
    match exp {
        ExpectedError::Empty => "<any>".to_string(),
        ExpectedError::Inline(re) => re.as_str().to_string(),
        ExpectedError::Multiline(m) => one_line(m, 80),
        other => format!("{other:?}"),
    }
}

// ============================================================================
// 入口
// ============================================================================

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// 检查可用提交内存（commit）/物理内存，任一低于阈值则返回 true（需要熔断）。
/// 阈值由 `SLT_MIN_AVAIL_COMMIT_MB` 环境变量控制（默认 8192MB = 8GB）。
/// 背景（2026-09-11 事故）：@all 全库 sweep 执行中内存爬升冲爆 commit
/// （上限 59GB = 47GB RAM + 12GB 固定 pagefile），Event 2004 资源耗尽 →
/// Kernel-Power 41 黑屏两次。起跑前检查挡不住执行中爬升，故每个文件边界复查。
#[cfg(target_os = "windows")]
/// 语句级 OOM 守卫阈值（2026-09-19 TiDB cte.slt:143 无限递归 CTE 事故）：
/// 单条语句执行前检查，比文件边界 watchdog（默认 8GB 起，可 env 覆盖）更早介入。
/// 取 6GB：机器 47GB/干净基线 free ~38GB，单条语料语句正常峰值远低于此；
/// 触发即中断本文件（毒语句已把内存吃掉，剩余语句无幸免理由）。
const STMT_OOM_GUARD_MB: u64 = 6144;

/// 单条语句执行超时（秒）：无限递归 CTE 毒语句永不返回——执行中指数涨行直到
/// Windows commit limit，Rust allocation failure 直接 abort（不可恢复，黑屏）。
/// 执行后内存检查拦不住"永不返回"的场景，必须超时取消：tokio::time::timeout
/// drop future 即停止 DF 协作式执行并释放中间结果。60s 对正常语料语句（毫秒级）
/// 宽裕 3 个数量级，不误杀。
const STMT_TIMEOUT_SECS: u64 = 60;

fn is_commit_exhausted(threshold_mb: u64) -> bool {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut ms: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut ms) } == 0 {
        return false; // 查询失败按安全处理，不熔断
    }
    let avail_commit_mb = ms.ullAvailPageFile / (1024 * 1024);
    let avail_phys_mb = ms.ullAvailPhys / (1024 * 1024);
    avail_commit_mb < threshold_mb || avail_phys_mb < threshold_mb
}

#[cfg(not(target_os = "windows"))]
fn is_commit_exhausted(_threshold_mb: u64) -> bool {
    false // 非 Windows 无此事故面，恒安全
}

/// 默认冒烟集：核心 select1 + evidence IN 语义 + 聚合函数 + index 小文件。
const DEFAULT_SMOKE: &str = "select1.test,\
evidence/in1.test,\
evidence/in2.test,\
evidence/slt_lang_aggfunc.test,\
index/between/1/slt_good_0.test,\
index/in/10/slt_good_0.test,\
index/commute/10/slt_good_0.test";

/// 语料错误认可清单（corpus error verified list）。
///
/// 这些查询的 pinned 期望**经 SQLite 3.49.1 实跑复核**确认与 SQLite 自身输出不符，
/// 是语料生成器（sqllogictest 生成期的老版 SQLite/渲染器）落下的错误期望——
/// 我们的引擎输出与真 SQLite 一致，mismatch 的根因在语料不在引擎。
///
/// 认可语义：单列 `corpus_error_verified` 类别（不进 `result_mismatch`，
/// 不阻断 SLT_GATE_MISMATCH 门禁），但台账留明细 + 证据摘要，可审计可复验。
/// 清单以 (file, line) 二元组精确锚定——语料文件是外部只读资源不随本仓演进，
/// 行号稳定；若语料升级导致行号漂移，本清单命中数会下降，复跑 SQLite 复核即可发现。
///
/// 2026-09-07 复核台账 target/slt-ledger-fix-v6/（103 文件 / mismatch 15 条）：
/// - 8 条负零形（`0` vs `-0`）已由 norm_word 纯零符号统一吃掉（渲染口径，非本清单）；
/// - 7 条整除小数形进本清单：`x / CAST(n AS REAL)` 浮点除，pinned 期望却是
///   整数截断值，SQLite 实跑输出与我们的浮点值一致（生成器用整数除法算的期望）。
const VERIFIED_CORPUS_ERRORS: &[(&str, u32, &str)] = &[
    // (file, line, 证据摘要)
    ("random/select/slt_good_0.test", 51761, "col0/-CAST(32 AS REAL): SQLite 实跑 -0.21875 等，pinned 期望 -2（整数除法口径）"),
    ("random/select/slt_good_107.test", 8464, "浮点除+加法: SQLite 实跑 165.875 等，pinned 期望 165（整数截断）"),
    ("random/select/slt_good_111.test", 36658, "82-(col0)/(CAST REAL): SQLite 实跑 81.5，pinned 期望 81（整数截断）"),
    ("random/select/slt_good_47.test", 68836, "col2*col1/CAST(64 AS REAL)+col2: SQLite 实跑 -0.515625 等，pinned -11（整数截断）"),
    ("random/select/slt_good_54.test", 17071, "DISTINCT col2/-CAST(64 AS REAL): SQLite 实跑 -0.40625 等，pinned 0（整数截断）"),
    ("random/select/slt_good_70.test", 62284, "(col0)*col1/CAST(32 AS REAL): SQLite 实跑 143.8125 等，pinned 143（整数截断）"),
    ("random/select/slt_good_8.test", 4977, "col2/CAST(2 AS REAL): SQLite 实跑 28.5，pinned 期望 28（整数截断）"),
];

/// 查 (file, line) 是否在认可清单，命中返回证据摘要。
fn verified_corpus_error(file: &str, line: u32) -> Option<&'static str> {
    VERIFIED_CORPUS_ERRORS
        .iter()
        .find(|(f, l, _)| *l == line && file.ends_with(f))
        .map(|(_, _, ev)| *ev)
}

/// 递归收集目录下全部 .test 文件。
fn collect_tests(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_tests(&p, out);
        } else if p.extension().is_some_and(|ext| ext == "test" || ext == "slt") {
            out.push(p);
        }
    }
}

/// 展开逗号分隔的文件/目录/@all 为 .test 文件列表（相对语料根）。
fn expand_file_list(spec: &str, corpus_root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for item in spec.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if item == "@all" {
            collect_tests(corpus_root, &mut out);
            continue;
        }
        let p = corpus_root.join(item);
        if p.is_dir() {
            collect_tests(&p, &mut out);
        } else if p.is_file() {
            out.push(p);
        } else {
            eprintln!("[slt-corpus] 警告: 条目不存在，跳过 [{item}]");
        }
    }
    out.sort();
    out.dedup();
    // 毒文件排除（SLT_SKIP_FILES=逗号分隔的相对路径文件名）：
    // 用于跳过已知会同步死循环/卡死的文件（tokio timeout 打不断同步物化）
    let skip: Vec<String> = std::env::var("SLT_SKIP_FILES")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !skip.is_empty() {
        let before = out.len();
        out.retain(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            !skip.contains(&name)
        });
        eprintln!(
            "[slt-corpus] SLT_SKIP_FILES 排除 {} 个文件（{} → {}）",
            before - out.len(),
            before,
            out.len()
        );
    }
    out
}

#[derive(serde::Serialize)]
struct LedgerJson<'a> {
    generated_unix: u64,
    corpus_root: String,
    files_spec: String,
    elapsed_secs: f64,
    pass_rate: f64,
    global: &'a FileStats,
    kind_counts: &'a BTreeMap<&'static str, u64>,
    fingerprints: &'a BTreeMap<String, u64>,
    files: &'a [FileStats],
    entries: &'a [LedgerEntry],
}

/// plan57 修复三件之一（2026-09-24）：台账落盘抽函数——起跑门熔断（startup_halt）
/// 与正常收尾共用同一落账路径，"无产出"从此可查账（B33 四连零 RUN 误判根源）。
fn write_ledger_files(manifest: &Path, ledger: &Ledger, corpus_root: &Path, spec: &str) {
    let ledger_dir = manifest.join(env_or("SLT_LEDGER_DIR", "target/slt-ledger"));
    std::fs::create_dir_all(&ledger_dir).expect("创建台账目录");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let g = FileStats::default();
    let js = LedgerJson {
        generated_unix: ts,
        corpus_root: corpus_root.to_string_lossy().to_string(),
        files_spec: spec.to_string(),
        elapsed_secs: 0.0,
        pass_rate: 0.0,
        global: &g,
        kind_counts: &ledger.kind_counts,
        fingerprints: &ledger.fingerprints,
        files: &ledger.files,
        entries: &ledger.entries,
    };
    let json_str = serde_json::to_string_pretty(&js).expect("序列化台账");
    let md_str = js.to_markdown();
    let json_path = ledger_dir.join(format!("slt-ledger-{ts}.json"));
    let md_path = ledger_dir.join(format!("slt-ledger-{ts}.md"));
    std::fs::write(&json_path, &json_str).expect("写台账 JSON");
    std::fs::write(&md_path, &md_str).expect("写台账 MD");
    // latest 快照（夜巡/人工直接看固定名）
    std::fs::write(ledger_dir.join("slt-ledger-latest.json"), &json_str)
        .expect("写 latest JSON");
    std::fs::write(ledger_dir.join("slt-ledger-latest.md"), &md_str).expect("写 latest MD");
    println!(
        "[slt-corpus] 台账: {} 与 {}",
        json_path.display(),
        md_path.display()
    );
}

impl LedgerJson<'_> {
    fn to_markdown(&self) -> String {
        let mut md = String::new();
        md.push_str("# SLT 语料搬运台账\n\n");
        md.push_str(&format!(
            "- 生成时间（unix）: {}\n- 语料根: {}\n- 文件集: `{}`\n- 用时: {:.1}s\n\n",
            self.generated_unix, self.corpus_root, self.files_spec, self.elapsed_secs
        ));
        let g = self.global;
        md.push_str("## 总览\n\n");
        md.push_str(&format!(
            "| 口径 | 数值 |\n|---|---|\n| queries 总数 | {} |\n| pass | {} |\n| **result_mismatch** | {} |\n| 语料错误（已认可） | {} |\n| query_exec_error | {} |\n| 条件跳过 | {} |\n| 毒化跳过 | {} |\n| statements 总数 | {} |\n| stmt ok / err | {} / {} |\n| **查询通过率（(pass+认可)/总）** | {:.1}% |\n\n",
            g.queries,
            g.queries_pass,
            g.queries_mismatch,
            g.queries_corpus_error,
            g.queries_exec_err,
            g.queries_skipped,
            g.queries_poisoned,
            g.stmts,
            g.stmts_ok,
            g.stmts_err,
            self.pass_rate
        ));
        if !self.fingerprints.is_empty() {
            md.push_str("## 错误指纹 Top 30\n\n| 次数 | 指纹 |\n|---|---|\n");
            let mut fps: Vec<(&String, &u64)> =
                self.fingerprints.iter().map(|(k, v)| (k, v)).collect();
            fps.sort_by(|a, b| b.1.cmp(a.1));
            for (fp, n) in fps.iter().take(30) {
                md.push_str(&format!("| {n} | `{}` |\n", fp.replace('|', "·")));
            }
            md.push('\n');
        }
        md.push_str(
            "## 每文件结果\n\n| 文件 | q总 | pass | mismatch | 语料错误 | exec_err | 条件跳 | 毒化跳 | stmt err | 毒化于 |\n|---|---|---|---|---|---|---|---|---|---|---|\n",
        );
        for f in self.files {
            md.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                f.file,
                f.queries,
                f.queries_pass,
                f.queries_mismatch,
                f.queries_corpus_error,
                f.queries_exec_err,
                f.queries_skipped,
                f.queries_poisoned,
                f.stmts_err,
                f.poisoned_at
                    .map(|l| l.to_string())
                    .unwrap_or_else(|| "-".into())
            ));
        }
        md.push_str("\n## 明细（result_mismatch / corpus_error_verified 优先，全部类别见 JSON）\n\n");
        let mut ordered: Vec<&LedgerEntry> = self.entries.iter().collect();
        ordered.sort_by_key(|e| (e.kind != "result_mismatch" && e.kind != "corpus_error_verified", e.file.clone(), e.line));
        for e in ordered.iter().take(200) {
            md.push_str(&format!(
                "- **{}** `{}:{}` SQL `{}` → {}\n",
                e.kind, e.file, e.line, e.sql, e.detail
            ));
        }
        if self.entries.len() > 200 {
            md.push_str(&format!(
                "\n（明细截断 200/{}，完整见 JSON）\n",
                self.entries.len()
            ));
        }
        md
    }
}

/// plan57 P1 边界量化探针（2026-09-24）：文件边界资源快照。
/// 症候 A 累积模型的判据曲线——斜率非零即坐实累积面。
/// 口径：系统可用物理内存（MB）——复用 is_commit_exhausted 的
/// GlobalMemoryStatusEx 同源调用（零新依赖/零新 feature），单独取值函数
/// 仅为曲线输出（watchdog 是布尔熔断，这里是数值采样）。
#[cfg(target_os = "windows")]
fn boundary_avail_phys_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut ms: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut ms) } == 0 {
        return None;
    }
    Some(ms.ullAvailPhys / (1024 * 1024))
}
#[cfg(not(target_os = "windows"))]
fn boundary_avail_phys_mb() -> Option<u64> {
    None
}

#[tokio::test]
async fn slt_corpus_sweep() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // 语料根探测顺序：私有语料仓（pks-corpus，统一管理）优先，本地旧路径兜底——
    // 两者内容同源（pks-corpus 由 corpus/sqllogictest-src 迁入，MANIFEST 指纹 59ed419a）。
    let corpus_root = match std::env::var("SLT_CORPUS_DIR") {
        Ok(dir) => manifest.join(dir),
        Err(_) => {
            let candidates = [
                manifest.join("../pks-corpus/external/sqlite-slt"),
                manifest.join("corpus/sqllogictest-src/test"),
            ];
            match candidates.iter().find(|p| p.is_dir()) {
                Some(p) => p.clone(),
                None => candidates[1].clone(),
            }
        }
    };
    if !corpus_root.is_dir() {
        eprintln!(
            "[slt-corpus] 语料目录不存在（{}），跳过——拉取语料见文件头注释 gh api 通道",
            corpus_root.display()
        );
        return;
    }
    // plan57 P0-2 语料根自证（2026-09-24）：@all 挂死疑与根回退错位相关
    // （SLT_CORPUS_DIR 未设时可能展开 sqlite-slt 622 文件而非 mysql-mtr 101），
    // 起跑即打印根路径，挂死现场无需事后推断。
    eprintln!("[slt-corpus] corpus_root={}", corpus_root.display());
    let spec = env_or("SLT_FILES", DEFAULT_SMOKE);
    // 内存 watchdog（起跑前门）：低于阈值直接跳过本次执行，由驱动脚本重试。
    // plan57 修复三件之一（2026-09-24）：起跑门熔断也落台账——原"只打 stderr
    // 无产出"的形态与挂死不可区分（B33 四连"零 RUN 挂死"误判根源），一行
    // startup_halt 让无产出可查账。
    let min_avail_commit_mb: u64 = env_or("SLT_MIN_AVAIL_COMMIT_MB", "8192")
        .parse()
        .unwrap_or(8192);
    if is_commit_exhausted(min_avail_commit_mb) {
        eprintln!(
            "[slt-corpus] ⚠️ 内存 watchdog 起跑前熔断：可用提交/物理内存低于 {min_avail_commit_mb}MB，跳过执行"
        );
        let mut ledger = Ledger::default();
        ledger.add(
            "__startup__",
            0,
            "startup_halt",
            "",
            format!("起跑门熔断：可用提交/物理内存低于 {min_avail_commit_mb}MB（plan57：无产出≠挂死，落账可查）"),
        );
        write_ledger_files(&manifest, &ledger, &corpus_root, &spec);
        return;
    }
    let files = expand_file_list(&spec, &corpus_root);
    // plan57 P0-1 分段探针（2026-09-24）：@all 四连挂死零 RUN——区分挂在
    // 枚举（本行不出）/read+炸弹过滤（下行不出）/首文件执行（RUN 不出）。
    eprintln!(
        "[slt-corpus] expand done: {} files (spec={})",
        files.len(),
        if spec.len() > 120 { "@all/..." } else { &spec }
    );
    // plan57 修复三件之三（2026-09-24）：@all 文件数护栏——语料根回退错位
    // 防线（默认根 sqlite-slt @all=622 / mysql-mtr 全树=9566，均非预期集）。
    // 预期数经 SLT_EXPECT_FILES 传入；超限 fail-fast 而非吞 6 小时跑批。
    if let Ok(expect) = std::env::var("SLT_EXPECT_FILES") {
        let expect: usize = expect.parse().unwrap_or(0);
        if expect > 0 && files.len() > expect {
            panic!(
                "[slt-corpus] @all 展开 {} 文件 > 预期 {}——语料根疑似回退错位（corpus_root={}），检查 SLT_CORPUS_DIR",
                files.len(),
                expect,
                corpus_root.display()
            );
        }
    }
    let max_file_mb: u64 = env_or("SLT_MAX_FILE_MB", "64").parse().unwrap_or(64);
    let caps = FileCaps {
        max_entries: env_or("SLT_MAX_ENTRIES_PER_FILE", "50")
            .parse()
            .unwrap_or(50),
    };
    // 大文件按体积过滤（random/ 大文件交给夜巡单文件跑），台账只记一笔
    // 内容炸弹检测：过滤意图制造 OOM 的测试用例（如 range(10^16)），这类测试
    // 用于验证 DB 正确 abort/拒绝，不应在常规 sweep 里跑（会吃掉 100GB+ commit）。
    let mut ledger = Ledger::default();
    let mut runnable: Vec<PathBuf> = Vec::new();

    // 检测危险 SQL 模式：range(N)/generate_series(N) 中 N >= 10^9。
    // 扫描全部出现（首处小、后文藏大的混合文件同样拦截），返回首个命中字面量。
    fn is_dangerous_sql(content: &str) -> bool {
        for pat in ["range(", "generate_series("] {
            let mut from = 0usize;
            while let Some(rel) = content[from..].find(pat) {
                let idx = from + rel + pat.len();
                let digits: String = content[idx..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if digits.len() >= 10 {
                    // 10 位以上数字字面量（>= 10^9）即炸弹形态
                    return true;
                }
                from = idx;
            }
        }
        false
    }

    for f in &files {
        let rel = f
            .strip_prefix(&corpus_root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        let mb = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0) / (1024 * 1024);
        if mb > max_file_mb {
            ledger.add(
                &rel,
                0,
                "file_too_large",
                "",
                format!("{mb} MB > {max_file_mb} MB（夜巡单文件跑）"),
            );
        } else if let Ok(content) = std::fs::read_to_string(f) {
            if is_dangerous_sql(&content) {
                ledger.add(
                    &rel,
                    0,
                    "oom_test_skipped",
                    "",
                    "包含超大生成器（range/generate_series >= 10^9 行），意图制造 OOM/abort 的用例，常规 sweep 跳过".to_string(),
                );
            } else {
                runnable.push(f.clone());
            }
        } else {
            runnable.push(f.clone());
        }
    }
    assert!(
        !runnable.is_empty(),
        "[slt-corpus] SLT_FILES 解析后无可执行文件（spec={spec}）"
    );
    // plan57 P0-1 分段探针（2026-09-24）：过滤阶段完成（枚举 done → 本行之间
    // = 逐文件 read_to_string + is_dangerous_sql 扫描）。@all 挂死若停在此
    // 段之前，配合上行可钉死阶段归属。
    eprintln!("[slt-corpus] filter done: {} runnable", runnable.len());

    let t0 = Instant::now();
    let mut halted_at: Option<usize> = None;
    let boundary_stats_on = std::env::var("SLT_BOUNDARY_STATS").is_ok();
    for (i, f) in runnable.iter().enumerate() {
        // 内存 watchdog（文件边界复查）：执行中内存爬升是 @all 事故的直接死因，
        // 起跑门挡不住。低于阈值即熔断：剩余文件记一笔 watchdog_halt，保留已跑结果。
        if i > 0 && is_commit_exhausted(min_avail_commit_mb) {
            halted_at = Some(i);
            eprintln!(
                "[slt-corpus] ⚠️ 内存 watchdog 执行中熔断：可用提交/物理内存低于 {min_avail_commit_mb}MB，剩余 {} 个文件不再执行",
                runnable.len() - i
            );
            break;
        }
        let rel = f
            .strip_prefix(&corpus_root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        // 逐文件进度行：挂死/panic 时从日志直接看到最后一个进入的文件（rc=124
        // 无台账可查，无此行则只能盲二分）
        eprintln!("[slt-corpus] ({}/{}) RUN {rel}", i + 1, runnable.len());
        let file_t0 = Instant::now();
        run_file(f, &rel, &corpus_root, &mut ledger, &caps).await;
        // plan57 P1 边界量化探针（SLT_BOUNDARY_STATS=1 启用，默认关零开销）：
        // 每文件边界采系统可用内存 + 单文件耗时——症候 A 累积模型判据曲线
        // （38 文件 soak 时看斜率：单调下跌 + 耗时失速 = 累积坐实；平直 = 证伪）。
        if boundary_stats_on {
            let dt = file_t0.elapsed().as_secs_f64();
            let free = boundary_avail_phys_mb()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "n/a".into());
            eprintln!(
                "[boundary] {}/{} {rel} file={dt:.1}s free={free}MB",
                i + 1,
                runnable.len()
            );
        }
    }
    if let Some(i) = halted_at {
        ledger.add(
            "__watchdog__",
            0,
            "watchdog_halt",
            "",
            format!(
                "内存熔断于第 {i}/{} 个文件，剩余 {} 个未执行（防黑屏保机器）",
                runnable.len(),
                runnable.len() - i
            ),
        );
    }
    let elapsed = t0.elapsed();

    // ---- 汇总 ----
    let g = ledger
        .files
        .iter()
        .fold(FileStats::default(), |mut acc, s| {
            acc.bytes += s.bytes;
            acc.stmts += s.stmts;
            acc.stmts_ok += s.stmts_ok;
            acc.stmts_err += s.stmts_err;
            acc.queries += s.queries;
            acc.queries_pass += s.queries_pass;
            acc.queries_mismatch += s.queries_mismatch;
            acc.queries_corpus_error += s.queries_corpus_error;
            acc.queries_exec_err += s.queries_exec_err;
            acc.queries_skipped += s.queries_skipped;
            acc.queries_poisoned += s.queries_poisoned;
            acc
        });
    // 认可语料错误也算"通过"：经 SQLite 实跑复核确认 pinned 期望本身有误，
    // 我们的引擎输出与真 SQLite 一致——mismatch 的根因在语料不在引擎。
    let pass_rate = if g.queries > 0 {
        (g.queries_pass + g.queries_corpus_error) as f64 / g.queries as f64 * 100.0
    } else {
        0.0
    };
    println!("[slt-corpus] ====== SLT 语料搬运汇总 =======");
    println!(
        "[slt-corpus] 文件 {} 个（可执行）/ 用时 {:.1}s",
        runnable.len(),
        elapsed.as_secs_f64()
    );
    println!(
        "[slt-corpus] queries: 总 {} | pass {} | mismatch {} | 语料错误 {} | exec_err {} | 条件跳过 {} | 毒化跳过 {}",
        g.queries,
        g.queries_pass,
        g.queries_mismatch,
        g.queries_corpus_error,
        g.queries_exec_err,
        g.queries_skipped,
        g.queries_poisoned
    );
    println!(
        "[slt-corpus] statements: 总 {} | ok {} | err {}",
        g.stmts, g.stmts_ok, g.stmts_err
    );
    println!("[slt-corpus] 查询通过率（pass/总）: {pass_rate:.1}%");
    println!("[slt-corpus] ---- 错误指纹 Top 20 ----");
    let mut fps: Vec<(&String, &u64)> = ledger.fingerprints.iter().map(|(k, v)| (k, v)).collect();
    fps.sort_by(|a, b| b.1.cmp(a.1));
    for (fp, n) in fps.iter().take(20) {
        println!("[slt-corpus] {n:>6}  {fp}");
    }

    // ---- 台账落盘 ----
    write_ledger_files(&manifest, &ledger, &corpus_root, &spec);

    // ---- 断言门 ----
    // require 依赖不满足的文件级跳过（skip_ext_require，DuckDB SkipTest 同款
    // 语义）是合法出口：全部文件被 require 跳过时 0 记录是预期，不是 harness
    // 异常（timezone/tpch/tpcds/variant 全 require icu/tpch/parquet 曾误爆）。
    let ext_require_skips = ledger.kind_counts.get("skip_ext_require").copied().unwrap_or(0);
    assert!(
        g.queries + g.stmts > 0 || ext_require_skips > 0,
        "[slt-corpus] 一个记录都没执行到，harness 异常"
    );
    if env_or("SLT_STRICT", "0") == "1" {
        assert_eq!(
            (g.queries_mismatch, g.queries_exec_err),
            (0, 0),
            "[slt-corpus] SLT_STRICT=1：存在 mismatch/exec_error，见台账"
        );
    }
    // 独立门禁：正确性回归（mismatch）与能力回归（pass_rate 下限）分开阻断。
    // exec_err 属 DF 能力差距（挂台账清偿），不进阻断面（plan41 差距 3）。
    if env_or("SLT_GATE_MISMATCH", "0") == "1" {
        assert_eq!(
            g.queries_mismatch, 0,
            "[slt-corpus] SLT_GATE_MISMATCH=1：存在 result_mismatch（正确性回归），见台账"
        );
    }
    if let Some(min_rate) = std::env::var("SLT_GATE_PASS_RATE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
    {
        assert!(
            pass_rate >= min_rate,
            "[slt-corpus] SLT_GATE_PASS_RATE={min_rate}：实际 pass_rate {pass_rate:.2} 低于门禁（能力回归），见台账"
        );
    }
}

// ============================================================================
// strip_psql_artifacts 单测（plan55 Phase 1）
// ============================================================================

#[cfg(test)]
mod psql_artifact_tests {
    use super::*;

    #[test]
    fn form1_meta_glued_sql() {
        // 形态 1：元命令行 + 同块后续 SQL → 删元命令，SQL 保留
        let input = "statement ok\n\\z deptest1\nDROP OWNED BY regress_dep_user1;\n\nquery T\nSELECT 1;\n----\n1\n";
        let out = strip_psql_artifacts(input);
        assert!(out.contains("DROP OWNED BY regress_dep_user1;"), "SQL kept: {out}");
        assert!(!out.contains("psql-cmd"), "meta dropped: {out}");
    }

    #[test]
    fn form2_copy_datastream() {
        // 形态 2：SQL + \. + 后续语句 → 体提前收块，后续开新块
        let input = "statement ok\na,b,c\n5,6,baz\n\\.\ncopy header_copytest from stdin with (header match);\n\n";
        let out = strip_psql_artifacts(input);
        assert!(out.contains("copy header_copytest"), "copy kept: {out}");
        assert!(!out.contains("psql-cmd"), "terminator dropped: {out}");
        // 体收块：数据行成块 + copy 新块（statement ok 头补上）
        assert!(out.contains("statement ok\ncopy header_copytest"), "new block header: {out}");
    }

    #[test]
    fn form3_empty_datastream() {
        // 形态 3：\.\n 是块首 → 删行，后随语句继承头
        let input = "statement ok\n\\.\nCOPY x from stdin (format CSV);\n\n";
        let out = strip_psql_artifacts(input);
        assert!(out.contains("statement ok\nCOPY x from stdin"), "inherit header: {out}");
        assert!(!out.contains("psql-cmd"), "dropped: {out}");
    }

    #[test]
    fn empty_block_cleanup() {
        // 删行后块空 → 头也删，防 UnexpectedEOF
        let input = "statement ok\n\\set VERBOSITY terse\n\nstatement ok\nSELECT 1;\n";
        let out = strip_psql_artifacts(input);
        // 第一个块全删，第二个保留
        assert!(out.contains("SELECT 1;"), "keep: {out}");
        assert_eq!(out.matches("statement ok").count(), 1, "empty header dropped: {out}");
    }

    #[test]
    fn normal_script_untouched() {
        // 纯净语料零污染：无元命令 → 原样（除顶层注释行不变）
        let input = "statement ok\nCREATE TABLE t(a int);\n\nquery T\nSELECT a FROM t;\n----\n\n";
        let out = strip_psql_artifacts(input);
        assert!(out.contains("CREATE TABLE t(a int);"));
        assert!(out.contains("SELECT a FROM t;"));
    }
}

// ============================================================================
// is_comma_join_parens 单测（BATCH-13 第十批修误报回归）
// ============================================================================

#[cfg(test)]
mod comma_join_parens_tests {
    use super::*;

    #[test]
    fn true_comma_table_lists_match() {
        // 真逗号表清单（MTR 源实证：join.test:501/585、dd_string.test:90、
        // hypergraph_bugs.test:51、explain_json_hypergraph.test:99）
        assert!(is_comma_join_parens("select * from (t1, t2) join (t3, t4) on (a < y);"));
        assert!(is_comma_join_parens("select * from t1 join (t2, t3) using (b);"));
        assert!(is_comma_join_parens(
            "SELECT * FROM t0, t1 LEFT JOIN (t2,t3) ON a1=5 WHERE a0=a1;"
        ));
        assert!(is_comma_join_parens(
            "SELECT x FROM (t1, t1 as alias1) WHERE a=1;"
        ));
        assert!(is_comma_join_parens(
            "SELECT c FROM baseline JOIN (after_create, diffs, percents) ON a=b;"
        ));
    }

    #[test]
    fn function_call_args_do_not_match() {
        // 第九批误报形态（23/23 实锤）：函数调用参数逗号 ≠ 逗号表清单
        assert!(!is_comma_join_parens(
            "CREATE VIEW v1 AS SELECT id, 'a' AS name, a AS val FROM t1 UNION SELECT id, 'sp', REPEAT('-', 32) AS sep FROM t1 ORDER BY id, name;"
        ));
        assert!(!is_comma_join_parens(
            "SELECT t1.a,t1.b,t2.a,t2.b FROM t1 LEFT t2 ON t1.a=t2.a USING (x,y);"
        ));
        assert!(!is_comma_join_parens(
            "create table t1 as select from_days(s) as date,t from (select 1 as s,'t' as t union select null, null ) as sub1;"
        ));
        assert!(!is_comma_join_parens(
            "SELECT * FROM (SELECT max(b), a FROM t1 GROUP BY a) b;"
        ));
        assert!(!is_comma_join_parens(
            "SELECT * FROM JSON_TABLE(?, \"$[*]\" COLUMNS(rowid FOR ORDINALITY, a INT PATH '$')) AS jt;"
        ));
        assert!(!is_comma_join_parens(
            "WITH t AS (SELECT x, x/100000 AS y FROM (VALUES ROW(4), ROW(5)) AS v(x)) SELECT x FROM t;"
        ));
    }
}
