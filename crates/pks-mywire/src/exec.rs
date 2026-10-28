//! MySQL wire SQL 执行链（镜像 `pks-pgwire` core_exec/handlers_impl 同构面）。
//!
//! 零新执行路径，四臂路由与 pgwire 完全同源：
//! - SELECT → `PksSessionContext::sql_dataframe`（DataFusion，super_admin 身份）
//! - INSERT/UPDATE/DELETE → `translate_statement_to_dsqp_with_schema` →
//!   `PksDb::execute_async`（事务活跃时注入 `via.transaction_id` 挂 txn_workspace）
//! - DDL/MERGE → `SqlCompatPlugin::execute`（plugin 内部 DDL 分流）
//! - BEGIN/COMMIT/ROLLBACK/SAVEPOINT 族 → per-connection `PksSqlRouter::execute`
//!
//! 另含 MySQL 会话网关（SET/USE/SHOW/@@变量/函数探测查询）——mysql CLI/Connector-J
//! 连接握手必发的兼容面（@@version_comment / SHOW VARIABLES / SET NAMES），
//! 与 pgwire 的 catalog gateway 同构定位：协议面组成，不是查询引擎能力。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use datafusion::arrow;
use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::record_batch::RecordBatch;
use pks_auth::{principal_context, Principal};
use pks_datafusion::{PksSessionContext, PksSqlRouter};
use pks_engine::PksDb;
use pks_sql_compat::parser::parse_sql;
use sqlparser::ast::{Expr, Value as SqlValue, ValueWithSpan, VisitorMut};
use pks_sql_compat::translator::translate_statement_to_dsqp_with_schema;
use pks_sql_compat::SqlCompatPlugin;
use sqlparser::ast::Statement;

use crate::protocol::{
    binary_encode_date, binary_encode_datetime, binary_encode_f64, binary_encode_i64,
    binary_encode_time, ColMeta, CHARSET_BINARY, MYSQL_TYPE_BLOB, MYSQL_TYPE_DATETIME,
    MYSQL_TYPE_DATE, MYSQL_TYPE_DOUBLE, MYSQL_TYPE_FLOAT, MYSQL_TYPE_LONGLONG, MYSQL_TYPE_LONG,
    MYSQL_TYPE_NEWDECIMAL, MYSQL_TYPE_NULL, MYSQL_TYPE_SHORT, MYSQL_TYPE_TIME, MYSQL_TYPE_TINY,
    MYSQL_TYPE_VAR_STRING, UNSIGNED_FLAG,
};

/// 连接序号（进程内单调）：per-connection router 的会话 id 来源（G-15 临时表
/// 物理名不撞，语义同 pgwire）。
static CONN_SEQ: AtomicU64 = AtomicU64::new(1);

/// 每连接执行三件套（镜像 `PksPgWireHandlers::new`：连接级 ctx + router，
/// 事务/临时表随连接生命周期，跨连接零共享）。
pub(crate) struct ConnExec {
    ctx: Arc<PksSessionContext>,
    db: Arc<PksDb>,
    router: Arc<PksSqlRouter>,
    /// 当前库（USE/COM_INIT_DB 更新；单库语义仅记录）。
    pub current_db: String,
    /// 连接 id（CONNECTION_ID() 探测应答用）。
    pub conn_id: u64,
}

impl ConnExec {
    pub fn new(db: Arc<PksDb>) -> Self {
        let ctx = Arc::new(PksSessionContext::new(&db));
        let conn_id = CONN_SEQ.fetch_add(1, Ordering::Relaxed);
        let router = Arc::new(
            PksSqlRouter::with_context(Arc::clone(&db), Arc::clone(&ctx))
                .with_session_id(format!("m{conn_id}")),
        );
        Self {
            ctx,
            db,
            router,
            current_db: String::new(),
            conn_id,
        }
    }

    /// 事务是否活跃（OK/EOF 包 status 位的 IN_TRANS 来源）。
    pub fn txn_active(&self) -> bool {
        self.router.active_txn().is_some()
    }

    pub(crate) fn db(&self) -> &Arc<PksDb> {
        &self.db
    }

    fn ctx(&self) -> &Arc<PksSessionContext> {
        &self.ctx
    }

    fn router(&self) -> &Arc<PksSqlRouter> {
        &self.router
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 错误与结果形态
// ─────────────────────────────────────────────────────────────────────────────

/// MySQL 协议面错误（ERR 包三元组）。
pub(crate) struct MyErr {
    pub code: u16,
    pub sqlstate: &'static str,
    pub msg: String,
}

impl MyErr {
    pub fn parse(msg: impl Into<String>) -> Self {
        Self { code: 1064, sqlstate: "42000", msg: msg.into() }
    }
    pub fn not_supported(msg: impl Into<String>) -> Self {
        Self { code: 1235, sqlstate: "42000", msg: msg.into() }
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self { code: 1105, sqlstate: "HY000", msg: msg.into() }
    }
    /// 消息里含表不存在指纹时升格 1146/42S02（驱动据此判别）。
    /// 1292（Truncated incorrect DOUBLE，BATCH-142 §三②写路径严格预检）：
    /// 提为真 MySQL 错误码 1292/22007 + 消息净化为 MySQL 行（去 DF
    /// "Execution error:" 前缀与重复码段）——harness 逐字对拍实锚要求
    /// `ERROR 1292 (22007) ... Truncated incorrect DOUBLE value: 'x'`。
    pub fn from_exec(msg: String) -> Self {
        let lower = msg.to_ascii_lowercase();
        if lower.contains("truncated incorrect double") {
            // 提取 value 部分：DF 消息 "...value: 'x'"——value 自带引号，剥净
            // 再按 MySQL 行包一层单引号（对拍实锚：''abc'' 曾双层引）
            let value = msg
                .split("Truncated incorrect DOUBLE")
                .nth(1)
                .and_then(|tail| {
                    let t = tail.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
                    let t = t.trim_start_matches("value").trim();
                    let t = t.trim_start_matches(':').trim();
                    Some(t.trim_matches('\'').to_string())
                })
                .unwrap_or_default();
            Self {
                code: 1292,
                sqlstate: "22007",
                msg: format!("Truncated incorrect DOUBLE value: '{value}'"),
            }
        } else if lower.contains("not found")
            || lower.contains("no such table")
            || lower.contains("不存在")
        {
            Self { code: 1146, sqlstate: "42S02", msg }
        } else {
            Self { code: 1105, sqlstate: "HY000", msg }
        }
    }
}

/// 结果集单元格：文本/二进制两协议面的同源双形态。
///
/// `text` 恒存在（COM_QUERY 文本行用）；`bin` 为按列声明类型预编码的
/// 二进制协议值（COM_STMT_EXECUTE 行用）——`None` 表示该列声明为字符串族
/// 类型，二进制面按 lenenc 字符串编码 `text` 字节即可。
#[derive(Debug, Clone)]
pub(crate) struct Cell {
    /// 文本协议面值（COM_QUERY 文本行 / NULL 判定）。
    pub(crate) text: Option<String>,
    /// 二进制面预编码值（官方 Binary Protocol Resultset Row 编码，已含
    /// 类型自描述；`None` = 按 lenenc 字符串编码 text）。
    pub(crate) bin: Option<Vec<u8>>,
}

impl Cell {
    pub(crate) fn text_cell(v: Option<String>) -> Self {
        Self { text: v, bin: None }
    }

    pub(crate) fn binary(text: Option<String>, bin: Vec<u8>) -> Self {
        Self { text, bin: Some(bin) }
    }
}

/// 单条语句的执行结果（MySQL 协议形态二分：结果集 / OK）。
pub(crate) enum ExecOutcome {
    ResultSet { columns: Vec<ColMeta>, rows: Vec<Vec<Cell>> },
    Ok { affected: u64, insert_id: u64 },
}

// ─────────────────────────────────────────────────────────────────────────────
// 主路由：会话网关 → 事务命令 → SQL 分型（Query/DML/DDL）
// ─────────────────────────────────────────────────────────────────────────────

pub(crate) async fn execute(
    exec: &mut ConnExec,
    sql: &str,
    max_rows: usize,
) -> Result<ExecOutcome, MyErr> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Ok(ExecOutcome::Ok { affected: 0, insert_id: 0 });
    }
    if let Some(out) = session_gateway(exec, trimmed) {
        return out;
    }
    // BATCH-140 缺口清偿：MySQL 方言文本改写（相邻字面量拼接/EXTRACT→函数/
    // DIV→TRUNCATE/比较链→CAST/LENGTH→octet_length）。pgwire/embedded 不经
    // 此处，双前端同 SQL 双语义由前端各自保证
    let rewritten = crate::dialect_rewrite::rewrite_mysql_dialect(trimmed);
    // BATCH-142 §四另批：Utf8 列隐转——String 列参与算术/比较时数值化
    // （catalog 感知，BIT 桥同款语句级消歧：FROM 表的 FieldType::String 列）。
    // 需要连接态 catalog，进不了全局链；无 catalog 命中即零动作透传。
    let trimmed = &crate::dialect_rewrite::rewrite_string_column_coercion(
        &rewritten,
        &string_cols_for_sql(exec, &rewritten),
    );
    // ── CREATE/DROP DATABASE（schema）：单库引擎语义。
    //    CREATE = 接受即 OK；DROP = 清空所有用户表（`__` 前缀系统表保留）——
    //    mysqlslap 迭代间只发 DROP/CREATE SCHEMA 清场、从不 DROP TABLE
    //   （MITM 实测），no-op 会撞 create_table refuses to overwrite。
    let lower_full = trimmed.to_ascii_lowercase();
    if lower_full.starts_with("create database") || lower_full.starts_with("create schema") {
        return Ok(ExecOutcome::Ok { affected: 1, insert_id: 0 });
    }
    if lower_full.starts_with("drop database") || lower_full.starts_with("drop schema") {
        return drop_all_user_tables(exec).await;
    }
    if is_txn_command(trimmed) {
        return exec_txn_command(exec, trimmed).await;
    }
    route_sql(exec, trimmed, max_rows).await
}

/// 本语句 FROM 表的 String 列集（BATCH-142 §四另批列级隐转的 catalog 面）。
/// 三步消歧镜像 pks-datafusion `rewrite_bit_arith_text`（ctor.rs）：
/// ① 全库表 → (String 列集, 非 String 列集)；② 文本层提 FROM 表名（近似：
/// 全部 FROM 后首词，反引号剥离，`dual` 剔除）；③ 引用表的 String 列并集
/// − 非 String 列；无引用表/表不在 catalog → 回退全库消歧口径。
/// 每列同时给 `col` 与 `表.col` 双形态（限定名改写用）。
fn string_cols_for_sql(exec: &ConnExec, sql: &str) -> Vec<String> {
    // ① 全库列型映射
    let graph = exec.db().entity_graph();
    let mut table_cols: std::collections::HashMap<String, (Vec<String>, Vec<String>)> =
        std::collections::HashMap::new();
    for e in graph.iter() {
        let entry = table_cols
            .entry(e.key().to_ascii_lowercase())
            .or_insert_with(|| (Vec::new(), Vec::new()));
        for f in e.value().fields.iter() {
            if matches!(f.field_type, pks_engine::entity::FieldType::String) {
                entry.0.push(f.name.clone());
            } else {
                entry.1.push(f.name.clone());
            }
        }
    }
    // ② 语句 FROM 表名提取（BATCH-145 §四收口：扩 UPDATE `tbl`/DELETE
    // `FROM tbl` 形态——DML 无 SELECT FROM，此前列集恒空 → WHERE 列隐转
    // 对 DML 不生效 → DSQP 把 `name=75` 翻成 String 列数值等值过滤 →
    // 字典序不匹配静默 0 行；改写生效后翻译 Err 走 DF 回退臂）
    let mut tables: Vec<String> = Vec::new();
    let bytes = sql.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i + 4 <= n {
        if bytes[i..i + 4].eq_ignore_ascii_case(b"from ") {
            let before_ok = i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if before_ok {
                let mut j = i + 4;
                while j < n && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let s = j;
                while j < n
                    && (bytes[j].is_ascii_alphanumeric()
                        || bytes[j] == b'_'
                        || bytes[j] == b'`')
                {
                    j += 1;
                }
                if j > s {
                    let t = sql[s..j].trim_matches('`').to_ascii_lowercase();
                    if !t.is_empty() && t != "dual" {
                        tables.push(t);
                    }
                }
            }
        }
        i += 1;
    }
    // UPDATE tbl SET / DELETE FROM：首个语句词后的目标表（引号区跳过；
    // DELETE 的 from 分支上面已收——这里只补 UPDATE 直形态）
    let lower_head = sql.to_ascii_lowercase();
    let lb = lower_head.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let target_after = |kw: &[u8]| -> Option<String> {
        let pos = lb.windows(kw.len()).position(|w| w.eq_ignore_ascii_case(kw))?;
        let mut j = pos + kw.len();
        while j < n && (bytes[j] as char).is_ascii_whitespace() {
            j += 1;
        }
        let s = j;
        while j < n && (is_word(bytes[j]) || bytes[j] == b'`') {
            j += 1;
        }
        if j > s {
            let t = sql[s..j].trim_matches('`').to_ascii_lowercase();
            if !t.is_empty() && t != "dual" {
                return Some(t);
            }
        }
        None
    };
    if let Some(t) = target_after(b"update ") {
        if !tables.contains(&t) {
            tables.push(t);
        }
    }
    // ③ 语句级列集（双形态展开），回退全库口径
    let expand = |cols: &[String], tables: &[String]| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in cols {
            out.push(c.clone());
            for t in tables {
                out.push(format!("{t}.{c}"));
            }
        }
        out
    };
    if tables.is_empty() {
        // 全库消歧：String 列并集 − 非 String 列（同名跨表冲突列剔除）
        let mut all: Vec<String> = Vec::new();
        let mut non_all: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (b, nb) in table_cols.values() {
            all.extend(b.iter().cloned());
            non_all.extend(nb.iter().cloned());
        }
        all.retain(|c| !non_all.contains(c));
        all.sort();
        all.dedup();
        expand(&all, &tables)
    } else {
        let mut str_all: Vec<String> = Vec::new();
        let mut non_all: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut known = false;
        for t in &tables {
            if let Some((b, nb)) = table_cols.get(t) {
                known = true;
                str_all.extend(b.iter().cloned());
                non_all.extend(nb.iter().cloned());
            }
        }
        if !known {
            let mut all: Vec<String> = Vec::new();
            let mut non_all: std::collections::HashSet<String> = std::collections::HashSet::new();
            for (b, nb) in table_cols.values() {
                all.extend(b.iter().cloned());
                non_all.extend(nb.iter().cloned());
            }
            all.retain(|c| !non_all.contains(c));
            all.sort();
            all.dedup();
            expand(&all, &tables)
        } else {
            str_all.retain(|c| !non_all.contains(c));
            str_all.sort();
            str_all.dedup();
            expand(&str_all, &tables)
        }
    }
}

/// SQL 分型（镜像 pgwire `classify_sql` + `route_and_execute`）。
async fn route_sql(exec: &mut ConnExec, sql: &str, max_rows: usize) -> Result<ExecOutcome, MyErr> {
    let parsed = parse_sql(sql).map_err(|e| MyErr::parse(format!("parse error: {e}")))?;
    let Some(stmt) = parsed.into_iter().next() else {
        return Err(MyErr::parse("empty statement"));
    };
    match stmt {
        Statement::Query(_) => exec_query(exec, sql, max_rows).await,
        Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_) => {
            // BATCH-142 §三②：写路径严格模式预检——UPDATE/DELETE 的 WHERE
            // 串列数值比较，真 MySQL（STRICT_TRANS_TABLES）对非数值文本报
            // ERROR 1292 且整句不落库；DSQP 直译按非严格命中。改写层产物
            // 只对 DF 路径生效（DSQP 用原 stmt），故在 DML 入口预检：
            // 探询 SELECT count(*) WHERE <宽松包裹> != <值>（截断差存在
            // 即有非数值行）→ 命中报 1292 拒执行（=MySQL 回滚语义）。
            if let Err(e) = strict_mode_precheck(exec, sql).await {
                return Err(e);
            }
            exec_dml(exec, &stmt).await
        }
        // DDL/MERGE：与 pgwire 同道（SqlCompatPlugin 内部按 DDL_STATEMENT 分流）
        Statement::Merge(_)
        | Statement::CreateTable(_)
        | Statement::Drop { .. }
        | Statement::CreateIndex { .. }
        | Statement::AlterTable { .. } => exec_ddl(exec, sql).await,
        _ => Err(MyErr::not_supported(format!(
            "statement not supported via wire gateway: {:.80}",
            sql
        ))),
    }
}

/// SELECT：双路执行（wire_compare 2026-10-07 修复①）。
///
/// 快路径先走 per-connection `PksSqlRouter::execute`——与 HTTP `/sql` 同源的
/// 权威双路判定（简单→DSQP 直译 / 复杂→DataFusion 兜底），自带成本仲裁、
/// 执行缓存、事务工作集、触发器。此前直连 `ctx.sql_dataframe` 让每个点查
/// 都付 DataFusion 全量 rewrite/plan（实测 ~13ms vs DSQP 亚毫秒，psql 分解
/// 实锤 80x overhead）。
///
/// - `RouteResult::Dsqp`：投影名自带列序（快路径只对裸标识符投影生效，
///   见 [`simple_projection_names`]），行值从 HashMap 按名取，文本直出；
/// - `DataFusion`/`CacheHit` 非空 batches：arrow 编码直出（省一次 plan）；
/// - 空 batches / 解析失败 / Multi：回落 `ctx.sql_dataframe` 原路（plan 阶段
///   有 schema，空结果也能出列定义）。
async fn exec_query(exec: &mut ConnExec, sql: &str, max_rows: usize) -> Result<ExecOutcome, MyErr> {
    if let Some(out) = try_router_fast_path(exec, sql, max_rows).await {
        return out;
    }
    let df = principal_context::scope_with_auth(
        Some(Principal::super_admin("mywire")),
        None,
        exec.ctx().sql_dataframe(sql),
    )
    .await
    .map_err(|e| MyErr::internal(format!("plan/execute failed: {e}")))?;

    let schema = arrow::datatypes::SchemaRef::from(df.schema().as_arrow().clone());
    let batches = df
        .collect()
        .await
        .map_err(|e| MyErr::internal(format!("execution failed: {e}")))?;

    let columns: Vec<ColMeta> = schema
        .fields()
        .iter()
        .map(|f| arrow_type_to_colmeta(f.name(), f.data_type()))
        .collect();
    let mut rows = Vec::new();
    'batches: for batch in &batches {
        for row_idx in 0..batch.num_rows() {
            if rows.len() >= max_rows {
                break 'batches;
            }
            rows.push(encode_row(batch, row_idx));
        }
    }
    Ok(ExecOutcome::ResultSet { columns, rows })
}

/// INSERT/UPDATE/DELETE：DSQP 转译 → executor（pgwire `execute_write` DML 臂同款）。
///
/// BATCH-145 §四移交项收口：翻译 Err 自述"DataFusion path required"的形态
/// （`(75)` 括号表达式值 / `"75"` 双引号串 / UPDATE WHERE 列隐转改写产物）
/// 回退 `ctx.sql_dataframe` 执行——DF 侧 `PksTableProvider::insert_into` 真
/// 落存储（provider_trait.rs），与 pgwire 读面同源。窄门：只对含该标记串的
/// 翻译 Err 回退，其它翻译错误（真语义错）照旧上抛。
async fn exec_dml(exec: &mut ConnExec, stmt: &Statement) -> Result<ExecOutcome, MyErr> {
    let db = Arc::clone(exec.db());
    // 无列清单 INSERT 需要 schema 列序对位（与 SqlCompatPlugin 同款）
    let schema_lookup = |table: &str| -> Option<Vec<String>> {
        db.entity_graph_handle()
            .get(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
    };
    let mut request = match translate_statement_to_dsqp_with_schema(stmt.clone(), &schema_lookup) {
        Ok(r) => r,
        Err(msg) => {
            // 自述需 DF 的翻译面 → 回退 DF 执行（DML 在 DF 侧经 provider
            // insert_into 落存储；UPDATE/DELETE 经 dml_impls 同道）
            if msg.contains("DataFusion path required") || msg.contains("交 DataFusion 处理") {
                return exec_dml_via_df(exec, stmt).await;
            }
            return Err(MyErr::internal(msg));
        }
    };
    // 事务活跃 → 写缓冲挂事务工作集（B-8 语义，与 pgwire route.rs 同源）
    if let Some(txn) = exec.router().active_txn() {
        request.via.insert("transaction_id".into(), txn);
    }
    let resp = principal_context::scope_with_auth(
        Some(Principal::super_admin("mywire")),
        None,
        db.execute_async(request),
    )
    .await
    .map_err(|e| MyErr::internal(format!("execution failed: {e}")))?;
    // plan62 F-03①：UPDATE 0 行命中（引擎 NotFound error 响应）在 SQL 语义下是
    // no-op 成功（MySQL 对齐 affected_rows=0），不作为错误上抛。
    if pks_sql_compat::update_semantics::is_no_match_update_response(
        &resp.operation,
        &resp.status,
        resp.error_code.as_ref(),
    ) {
        return Ok(ExecOutcome::Ok { affected: 0, insert_id: 0 });
    }
    if resp.status != "success" {
        return Err(MyErr::from_exec(
            resp.error.unwrap_or_else(|| "execution failed".into()),
        ));
    }
    let affected = resp.rows_affected.unwrap_or(0);
    Ok(ExecOutcome::Ok { affected, insert_id: 0 })
}

/// BATCH-142 §三②：UPDATE/DELETE 写路径的 MySQL 严格模式预检（1292 面）。
/// 形态门：语句含 WHERE + 串列数值比较（复用 `rewrite_string_column_coercion`
/// 的宽松改写形态探测——产物含 `COALESCE(TRY_CAST(...AS DOUBLE),0)` 即命中）。
/// 预检探询：把 UPDATE/DELETE 的 WHERE 段改写为 SELECT 探询
/// `SELECT 1 WHERE <宽松比较> AND <严格数值化 IS NULL> LIMIT 1`——
/// 直接发 `strict_double(...)` 探询（DF 路径 UDF 求值期抛 1292）。
/// 探询失败形态即 1292 本体；其它失败（表不存在等）放行给真执行报准确错。
/// BATCH-142 §三②：UPDATE/DELETE 写路径的 MySQL 严格模式预检（1292 面）。
/// 真行为（MySQL 实测）：`UPDATE..WHERE name=75`（串列数值比较，表内存在
/// 非数值文本）→ ERROR 1292 Truncated incorrect DOUBLE 且整句不落库；
/// SELECT 同条件只容忍截断。实现：execute() 的改写链已把 UPDATE/DELETE
/// WHERE 的串列比较包成 `strict_double(col)`（见 dialect_rewrite），本预检
/// 在 DML 入口扫 WHERE 段——含 strict_double 标记即发 DF 探询（UDF 求值
/// 期对非数值文本抛 1292）：失败透传拒执行（=MySQL 回滚语义）；成功或
/// 其它错误（表不存在等留给真执行报准确面）放行。
/// 探询**不带 LIMIT**——DF 流式执行在首匹配行后早停会让 strict_double
/// 漏评估后续行（行序依赖，实测同语句两次一错一静默）。
async fn strict_mode_precheck(exec: &ConnExec, sql: &str) -> Result<(), MyErr> {
    let head = sql.trim_start().to_ascii_lowercase();
    if !(head.starts_with("update ") || head.starts_with("delete ")) {
        return Ok(());
    }
    let lower = sql.to_ascii_lowercase();
    let Some(wpos) = lower.find(" where ") else {
        return Ok(());
    };
    let where_clause = &sql[wpos + 7..];
    // 改写链已先行（execute 层）——WHERE 含 strict_double 标记即本预检面；
    // 无标记 = 无串列数值比较（或表不在 catalog），放行
    if !where_clause.contains("strict_double(") {
        return Ok(());
    }
    // 表名提取：UPDATE 后首词 / DELETE FROM 后首词
    let table: String = if head.starts_with("update ") {
        sql.trim_start()
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .trim_matches('`')
            .to_string()
    } else {
        lower
            .find(" from ")
            .map(|p| {
                sql[p + 6..]
                    .trim_start()
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_matches('`')
                    .to_string()
            })
            .unwrap_or_default()
    };
    if table.is_empty() {
        return Ok(());
    }
    let probe = format!("SELECT 1 FROM {table} WHERE {where_clause}");
    // DF 惰性求值：UDF 错误在 collect 期抛（sql_dataframe 只建 plan 返回
    // Ok）——错误面必须以 collect 结果为准（trace 实锚：probe Ok + collect
    // Err(1292) 曾被丢导致静默放行）
    let df = match exec.ctx().sql_dataframe(&probe).await {
        Ok(df) => df,
        Err(e) => {
            let msg = e.to_string();
            return if msg.contains("Truncated incorrect DOUBLE") {
                Err(MyErr::from_exec(msg))
            } else {
                Ok(()) // plan 期其它错误放行给真执行
            };
        }
    };
    match df.collect().await {
        Ok(_) => Ok(()), // 全部串值可数值化——放行
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("Truncated incorrect DOUBLE") {
                Err(MyErr::from_exec(msg))
            } else {
                Ok(()) // 执行期其它错误放行给真执行报准确面
            }
        }
    }
}

/// DML 的 DataFusion 回退臂（BATCH-145 §四收口）：DSQP 翻译自述需 DF 的形态
/// 走此路。`ctx.sql_dataframe` 全量 rewrite 链 → DF logical plan → provider
/// `insert_into`/dml_impls 落存储（与 pgwire 读面同源通道）。DML 无结果集，
/// DataFrame 只为触发执行（collect 消费 plan）——影响行数 DF 55 不经
/// Schema 回传，恒回 MySQL `affected=0`（协议合法；真行数面待 DF 上游）。
async fn exec_dml_via_df(exec: &mut ConnExec, stmt: &Statement) -> Result<ExecOutcome, MyErr> {
    let sql = stmt.to_string();
    let df = principal_context::scope_with_auth(
        Some(Principal::super_admin("mywire")),
        None,
        exec.ctx().sql_dataframe(&sql),
    )
    .await
    .map_err(|e| MyErr::internal(format!("plan/execute failed: {e}")))?;
    let batches = df
        .collect()
        .await
        .map_err(|e| MyErr::internal(format!("execution failed: {e}")))?;
    // affected 行数：provider DML 三 impl（insert/update/delete）按 DataFusion
    // 契约返回单行 UInt64 "count" plan（pks_provider/mod.rs count_plan）——
    // 从首 batch 的 count 列读出；形态不符（列缺/空 batch）按 0 回退，不拦
    // 执行成功语义（count 是附带信息，落库已发生）。
    let affected = batches
        .first()
        .and_then(|b| {
            let idx = b.schema().index_of("count").ok()?;
            let col = b.column(idx);
            col.as_any()
                .downcast_ref::<datafusion::arrow::array::UInt64Array>()
                .and_then(|a| if a.is_empty() { None } else { Some(a.value(0)) })
        })
        .unwrap_or(0);
    Ok(ExecOutcome::Ok { affected, insert_id: 0 })
}

/// DDL/MERGE：SqlCompatPlugin（pgwire `execute_write` DDL 臂同款）。
async fn exec_ddl(exec: &mut ConnExec, sql: &str) -> Result<ExecOutcome, MyErr> {    let plugin = SqlCompatPlugin::new(Arc::clone(exec.db()));
    let resp = plugin.execute(sql).await;
    if resp.success {
        Ok(ExecOutcome::Ok { affected: 0, insert_id: 0 })
    } else {
        Err(MyErr::from_exec(
            resp.message.unwrap_or_else(|| "execution failed".into()),
        ))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// SELECT 快路径：router 双路判定（修复①，与 HTTP /sql 同源）
// ─────────────────────────────────────────────────────────────────────────────

use pks_datafusion::RouteResult;

/// 裸标识符投影名提取：`SELECT a, b FROM t` → [a, b]。
/// 快路径仅在能拿到投影名时启用（`*`/表达式投影列序不可恢复，回落 DF——
/// 与 router_projection 的 simple_projection 同款约束）。
pub(crate) fn simple_projection_names(sql: &str) -> Option<Vec<String>> {
    let trimmed = sql.trim().trim_end_matches(';');
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("select") {
        return None;
    }
    let start = 6;
    let end = lower[start..].find(" from ").map(|i| start + i)?;
    let list = trimmed[start..end].trim();
    let mut names = Vec::new();
    for item in split_top_level_commas(list) {
        let item = item.trim();
        // `expr AS alias` 取 alias；裸标识符取自身；其余（*/表达式）放弃
        let name = match alias_of(item) {
            Some(a) => a,
            None => {
                let bare = item.trim_matches(|c| c == '`');
                if bare.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !bare.is_empty() {
                    bare.to_string()
                } else {
                    return None;
                }
            }
        };
        names.push(name);
    }
    if names.is_empty() {
        None
    } else {
        Some(names)
    }
}

/// serde_json 值 → MySQL 文本（NULL/数字/字符串/bool 直出，容器 JSON 序列化）。
fn json_to_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Bool(b) => Some(if *b { "1" } else { "0" }.into()),
        other => Some(other.to_string()),
    }
}

/// 快路径主体：`router.execute` 成功产出可直出的结果集时返回 `Some`。
///
/// 回落条件（返回 None 走 DF 原路）：解析失败、Multi、DF 空 batches（空结果
/// 仍需 plan 出列定义）、DSQP 数据行与投影名数量对不齐（防投影序漂移误值）。
async fn try_router_fast_path(
    exec: &mut ConnExec,
    sql: &str,
    max_rows: usize,
) -> Option<Result<ExecOutcome, MyErr>> {
    // 预筛：拿不到投影名（*/表达式/子查询投影）不进快路径
    let names = simple_projection_names(sql)?;
    let result = principal_context::scope_with_auth(
        Some(Principal::super_admin("mywire")),
        None,
        exec.router().execute(sql),
    )
    .await;

    let batches = match result {
        Ok(RouteResult::DataFusion(b)) | Ok(RouteResult::DataFusionCacheHit(b)) => b,
        Ok(RouteResult::Dsqp(resp)) => {
            if resp.status != "success" {
                return Some(Err(MyErr::from_exec(
                    resp.error.unwrap_or_else(|| "execution failed".into()),
                )));
            }
            // DSQP 行是全列 HashMap；按投影名取值（快路径只放裸列投影，键必在）
            let columns: Vec<ColMeta> = names.iter().map(|n| ColMeta::text(n.clone())).collect();
            let mut rows = Vec::with_capacity(resp.data.len());
            for row_map in &resp.data {
                let cells: Vec<Cell> = names
                    .iter()
                    .map(|n| Cell::text_cell(row_map.get(n).and_then(json_to_text)))
                    .collect();
                rows.push(cells);
            }
            if rows.len() > max_rows {
                rows.truncate(max_rows);
            }
            return Some(Ok(ExecOutcome::ResultSet { columns, rows }));
        }
        // 多结果集 / 复杂回落产物：DF 原路兜底（单 SELECT 不会出 Multi，防御性回落）
        Ok(RouteResult::Multi(_)) => return None,
        Err(_) => return None, // router 报错时让 DF 原路给出更准确的错误信息
    };

    // DF 产物：非空直出（省一次 plan），空回落原路拿列定义
    if batches.is_empty() {
        return None;
    }
    let schema = batches[0].schema();
    let columns: Vec<ColMeta> = schema
        .fields()
        .iter()
        .map(|f| arrow_type_to_colmeta(f.name(), f.data_type()))
        .collect();
    let mut rows = Vec::new();
    'outer: for batch in &batches {
        for row_idx in 0..batch.num_rows() {
            if rows.len() >= max_rows {
                break 'outer;
            }
            rows.push(encode_row(batch, row_idx));
        }
    }
    Some(Ok(ExecOutcome::ResultSet { columns, rows }))
}

// ─────────────────────────────────────────────────────────────────────────────
// 事务命令（G-17 v2 同款：per-connection router 真执行）
// ─────────────────────────────────────────────────────────────────────────────

fn is_txn_command(sql: &str) -> bool {
    let lower = sql.trim().to_ascii_lowercase();
    lower.starts_with("begin")
        || lower.starts_with("start transaction")
        || lower == "commit"
        || lower.starts_with("commit ")
        || lower == "rollback"
        || lower.starts_with("rollback ")
        || lower.starts_with("savepoint ")
        || lower.starts_with("release savepoint")
        || lower.starts_with("release ")
}

async fn exec_txn_command(exec: &mut ConnExec, sql: &str) -> Result<ExecOutcome, MyErr> {
    let lower = sql.trim().to_ascii_lowercase();
    let txn_active = exec.txn_active();
    let is_commit_like = lower.starts_with("commit") || lower.starts_with("rollback");
    // MySQL 语义：无活跃事务的 COMMIT/ROLLBACK 是成功 no-op（带 warning）——
    // 与 pgwire execute_txn_command 的 no-op 分支同构
    if is_commit_like && !txn_active {
        return Ok(ExecOutcome::Ok { affected: 0, insert_id: 0 });
    }
    principal_context::scope_with_auth(
        Some(Principal::super_admin("mywire")),
        None,
        exec.router().execute(sql),
    )
    .await
    .map(|_| ExecOutcome::Ok { affected: 0, insert_id: 0 })
    .map_err(|e| {
        let msg = e.to_string();
        if msg.contains("no active transaction") || msg.contains("SAVEPOINT") {
            MyErr { code: 1305, sqlstate: "42000", msg }
        } else {
            MyErr::internal(format!("transaction command failed: {msg}"))
        }
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 会话网关：SET / USE / SHOW / @@变量 / 函数探测（mysql CLI / Connector-J 握手必发面）
// ─────────────────────────────────────────────────────────────────────────────

/// 服务端变量表（Connector-J 连接探针 + mysql CLI 首查的覆盖集）。
/// 值形态对齐 MySQL 8 默认；transaction_isolation 为协议面展示值（执行语义
/// 由 executor 事务工作集承担）。
const SESSION_VARS: &[(&str, &str)] = &[
    ("auto_increment_increment", "1"),
    ("autocommit", "1"),
    ("character_set_client", "utf8mb4"),
    ("character_set_connection", "utf8mb4"),
    ("character_set_database", "utf8mb4"),
    ("character_set_results", "utf8mb4"),
    ("character_set_server", "utf8mb4"),
    ("character_set_system", "utf8"),
    ("collation_connection", "utf8mb4_general_ci"),
    ("collation_database", "utf8mb4_general_ci"),
    ("collation_server", "utf8mb4_general_ci"),
    ("init_connect", ""),
    ("interactive_timeout", "28800"),
    ("license", "Commercial"),
    ("lower_case_table_names", "0"),
    ("max_allowed_packet", "67108864"),
    ("net_write_timeout", "60"),
    ("performance_schema", "0"),
    ("sql_mode", "STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION"),
    ("system_time_zone", "UTC"),
    ("time_zone", "SYSTEM"),
    ("transaction_isolation", "REPEATABLE-READ"),
    ("tx_isolation", "REPEATABLE-READ"),
    ("transaction_read_only", "0"),
    ("version", "8.0.36-PKS"),
    ("version_comment", "PKS-DB MySQL wire protocol gateway"),
    ("version_compile_machine", "x86_64"),
    ("version_compile_os", "Win64"),
    ("wait_timeout", "28800"),
];

fn session_var(name: &str) -> Option<&'static str> {
    let bare = name
        .rsplit_once('.')
        .map(|(_, n)| n) // @@session.x / @@global.x → x
        .unwrap_or(name)
        .to_ascii_lowercase();
    SESSION_VARS.iter().find(|(k, _)| *k == bare).map(|(_, v)| *v)
}

/// 会话网关判定与应答；未命中返回 None（走常规路由）。
fn session_gateway(
    exec: &mut ConnExec,
    sql: &str,
) -> Option<Result<ExecOutcome, MyErr>> {
    let lower = sql.to_ascii_lowercase();

    // ── SET 一律接受（v1 会话无状态；autocommit=0 的隐式事务语义不跟踪，
    //    显式 BEGIN/COMMIT 走 router 真事务——诚实注记）
    if lower.starts_with("set ") || lower == "set" {
        return Some(Ok(ExecOutcome::Ok { affected: 0, insert_id: 0 }));
    }
    // ── USE <db>：记录库名（单库语义，SELECT DATABASE() 展示用）
    if lower.starts_with("use ") {
        let name = sql[3..].trim().trim_matches(|c| c == '`' || c == ';' || c == '\'');
        exec.current_db = name.to_string();
        return Some(Ok(ExecOutcome::Ok { affected: 0, insert_id: 0 }));
    }
    if lower == "use" {
        return Some(Ok(ExecOutcome::Ok { affected: 0, insert_id: 0 }));
    }

    // ── SHOW 族（仅 mysql CLI / Connector-J 握手必发的子集；其余拒绝）
    if lower.starts_with("show ") {
        return Some(show_gateway(exec, &lower, sql));
    }

    // ── SELECT @@var / 探测函数（无 FROM 才拦；带 FROM 的混合查询走引擎）
    if lower.starts_with("select") && !lower.contains(" from ") {
        if let Some(out) = probe_select_gateway(exec, sql, &lower) {
            return Some(out);
        }
    }
    None
}

/// DROP DATABASE/SCHEMA 的单库语义落地：清空所有用户表（`__` 前缀系统表保留）。
/// 逐表走 SqlCompatPlugin 的 DROP TABLE 路径（与显式 DDL 同管道）；单表失败
/// 尽力而为继续清剩余（丢库语义优先清场）。
async fn drop_all_user_tables(exec: &mut ConnExec) -> Result<ExecOutcome, MyErr> {
    let names: Vec<String> = exec
        .db()
        .entity_graph()
        .iter()
        .map(|e| e.key().clone())
        .filter(|n| !n.starts_with("__"))
        .collect();
    let plugin = SqlCompatPlugin::new(Arc::clone(exec.db()));
    let mut dropped = 0u64;
    for name in &names {
        let sql = format!("DROP TABLE `{name}`");
        let resp = plugin.execute(&sql).await;
        if resp.success {
            dropped += 1;
        }
    }
    Ok(ExecOutcome::Ok { affected: dropped, insert_id: 0 })
}

/// SHOW 族网关：DATABASES/TABLES/VARIABLES/ENGINES/STATUS 等最小兼容面。
fn show_gateway(exec: &mut ConnExec, lower: &str, sql: &str) -> Result<ExecOutcome, MyErr> {
    // SHOW DATABASES / SHOW SCHEMAS
    if lower.starts_with("show databases") || lower.starts_with("show schemas") {
        let dbname = if exec.current_db.is_empty() { "default" } else { exec.current_db.as_str() };
        return Ok(text_resultset(
            &["Database".to_string()],
            vec![vec![Cell::text_cell(Some(dbname.to_string()))]],
        ));
    }
    // SHOW TABLES [FROM db] / SHOW FULL TABLES
    if lower.starts_with("show full tables") || lower.starts_with("show tables") {
        let mut names: Vec<String> = exec
            .db()
            .entity_graph()
            .iter()
            .map(|e| e.key().clone())
            .collect();
        names.sort();
        let dbpart = if exec.current_db.is_empty() { "default" } else { exec.current_db.as_str() };
        let columns = vec![ColMeta::text(format!("Tables_in_{dbpart}"))];
        let rows = names.into_iter().map(|n| vec![Cell::text_cell(Some(n))]).collect();
        return Ok(ExecOutcome::ResultSet { columns, rows });
    }
    // SHOW VARIABLES [LIKE 'pat' | WHERE ...] / SHOW GLOBAL|SESSION VARIABLES
    if lower.contains("variables") {
        let pattern = like_pattern_after(lower, "variables");
        let columns = vec![ColMeta::text("Variable_name"), ColMeta::text("Value")];
        let rows: Vec<Vec<Cell>> = SESSION_VARS
            .iter()
            .filter(|(k, _)| pattern.as_deref().map_or(true, |p| like_match(p, k)))
            .map(|(k, v)| vec![Cell::text_cell(Some(k.to_string())), Cell::text_cell(Some(v.to_string()))])
            .collect();
        return Ok(ExecOutcome::ResultSet { columns, rows });
    }
    // SHOW STATUS → 空集（协议形态合法）
    if lower.contains("status") {
        return Ok(text_resultset(
            &["Variable_name".to_string(), "Value".to_string()],
            Vec::new(),
        ));
    }
    // SHOW ENGINES → 单行 PKS
    if lower.starts_with("show engines") {
        return Ok(text_resultset(
            &[
                "Engine".into(), "Support".into(), "Comment".into(),
                "Transactions".into(), "XA".into(), "Savepoints".into(),
            ],
            vec![vec![
                Cell::text_cell(Some("PKS".into())), Cell::text_cell(Some("DEFAULT".into())),
                Cell::text_cell(Some("PAX columnar engine".into())), Cell::text_cell(Some("YES".into())),
                Cell::text_cell(Some("NO".into())), Cell::text_cell(Some("NO".into())),
            ]],
        ));
    }
    // SHOW WARNINGS / SHOW ERRORS → 空集
    if lower.starts_with("show warnings") || lower.starts_with("show errors") {
        return Ok(text_resultset(
            &["Level".into(), "Code".into(), "Message".into()],
            Vec::new(),
        ));
    }
    // SHOW CHARSET / SHOW CHARACTER SET
    if lower.starts_with("show charset") || lower.contains("character set") {
        return Ok(text_resultset(
            &["Charset".into(), "Description".into(), "Default collation".into(), "Maxlen".into()],
            vec![vec![
                Cell::text_cell(Some("utf8mb4".into())), Cell::text_cell(Some("UTF-8 Unicode".into())),
                Cell::text_cell(Some("utf8mb4_general_ci".into())), Cell::text_cell(Some("4".into())),
            ]],
        ));
    }
    // SHOW PROCESSLIST → 空集
    if lower.starts_with("show processlist") || lower.starts_with("show full processlist") {
        return Ok(text_resultset(
            &["Id".into(), "User".into(), "Host".into(), "db".into(),
              "Command".into(), "Time".into(), "State".into(), "Info".into()],
            Vec::new(),
        ));
    }
    Err(MyErr::not_supported(format!("SHOW statement not supported via wire gateway: {:.60}", sql)))
}

/// SELECT 无 FROM 且含 @@变量 / 探测函数 → 单行结果集；否则 None。
fn probe_select_gateway(
    exec: &mut ConnExec,
    sql: &str,
    lower: &str,
) -> Option<Result<ExecOutcome, MyErr>> {
    let select_list = select_list_of(sql, lower)?;
    let items = split_top_level_commas(select_list);
    if items.is_empty() {
        return None;
    }
    let mut columns = Vec::with_capacity(items.len());
    let mut cells: Vec<Cell> = Vec::with_capacity(items.len());
    for item in &items {
        let item_l = item.to_ascii_lowercase();
        if let Some(tok) = extract_var_token(item) {
            let colname = alias_of(item).unwrap_or_else(|| tok.clone());
            columns.push(ColMeta::text(colname));
            cells.push(Cell::text_cell(session_var(&tok).map(str::to_string)));
            continue;
        }
        // 探测函数：DATABASE() / USER() / CURRENT_USER() / CONNECTION_ID() / VERSION()
        let bare = item_l.trim();
        let known = [
            "database()",
            "user()",
            "current_user()",
            "connection_id()",
            "version()",
            "current_user",
            "current_role",
        ];
        if known.iter().any(|k| bare.starts_with(k)) {
            let colname = alias_of(item).unwrap_or_else(|| item.trim().to_string());
            let value = match bare {
                b if b.starts_with("database()") || b == "current_role" => {
                    if exec.current_db.is_empty() { None } else { Some(exec.current_db.clone()) }
                }
                b if b.starts_with("user()") || b.starts_with("current_user") => {
                    Some("root@localhost".to_string())
                }
                b if b.starts_with("connection_id()") => Some(exec.conn_id.to_string()),
                b if b.starts_with("version()") => {
                    Some(session_var("version").unwrap_or("").to_string())
                }
                _ => None,
            };
            columns.push(ColMeta::text(colname));
            cells.push(Cell::text_cell(value));
            continue;
        }
        // 含未知表达式 → 非纯探测查询，交引擎
        return None;
    }
    Some(Ok(ExecOutcome::ResultSet { columns, rows: vec![cells] }))
}

/// 提取 `SELECT` 与 `FROM`（或 `LIMIT`/结尾）之间的列表；无 FROM 时为整段尾部。
fn select_list_of<'a>(sql: &'a str, lower: &str) -> Option<&'a str> {
    let start = lower.find("select")? + "select".len();
    let head_end = lower[start..]
        .find(" from ")
        .map(|i| start + i)
        .unwrap_or(sql.len());
    // 探测查询尾部常带 LIMIT n（mysql CLI `select @@version_comment limit 1`）——剥离
    let end = lower[start..head_end]
        .find(" limit ")
        .map(|i| start + i)
        .unwrap_or(head_end);
    let list = sql[start..end].trim();
    if list.is_empty() {
        return None;
    }
    Some(list.trim_end_matches(';').trim())
}

/// 顶层逗号分割（括号深度感知；探测查询列表够用）。
fn split_top_level_commas(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    let mut in_str: Option<char> = None;
    for c in s.chars() {
        match (in_str, c) {
            (None, '(') => { depth += 1; cur.push(c); }
            (None, ')') => { depth = depth.saturating_sub(1); cur.push(c); }
            (None, '\'' | '"' | '`') => { in_str = Some(c); cur.push(c); }
            (Some(q), c) if c == q => { in_str = None; cur.push(c); }
            (Some(_), _) => cur.push(c),
            (None, ',') if depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// 提取 `@@name` / `@@session.name` token。
fn extract_var_token(item: &str) -> Option<String> {
    let idx = item.find("@@")?;
    let rest = &item[idx + 2..];
    let tok: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
        .collect();
    if tok.is_empty() {
        return None;
    }
    Some(tok)
}

/// `AS alias` 别名（item 内最后一段）。
fn alias_of(item: &str) -> Option<String> {
    let lower = item.to_ascii_lowercase();
    let pos = lower.rfind(" as ")?;
    let alias = item[pos + 4..].trim().trim_matches(|c| c == '`' || c == '\'');
    if alias.is_empty() { None } else { Some(alias.to_string()) }
}

/// LIKE 模式提取（`show variables like 'x%'`）。
fn like_pattern_after(lower: &str, kw: &str) -> Option<String> {
    let idx = lower.find(kw)? + kw.len();
    let rest = &lower[idx..];
    let lpos = rest.find("like")? + 4;
    let tail = rest[lpos..].trim();
    let quote = tail.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let end = tail[1..].find(quote)? + 1;
    Some(tail[1..end].to_string())
}

/// SQL LIKE 匹配（% 通配任意串、_ 通配单字符，大小写不敏感；无 regex 依赖）。
fn like_match(pattern: &str, name: &str) -> bool {
    like_match_naive(pattern, name)
}

/// 无 regex 的 LIKE 匹配实现。
fn like_match_naive(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('%'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some('_'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) => {
                a.eq_ignore_ascii_case(b) && go(&p[1..], &n[1..])
            }
            _ => false,
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    go(&p, &n)
}

fn text_resultset(names: &[String], rows: Vec<Vec<Cell>>) -> ExecOutcome {
    ExecOutcome::ResultSet {
        columns: names.iter().map(|n| ColMeta::text(n.clone())).collect(),
        rows,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Arrow → MySQL 文本编码（pgwire encode.rs 同源逻辑的 MySQL 形态）
// ─────────────────────────────────────────────────────────────────────────────

/// Arrow DataType → MySQL 列类型码 + 列元数据。数值列带 UNSIGNED_FLAG
/// （无符号 Arrow 类型）；语义须与 [`binary_value`] 的二进制编码同源——
/// 声明 LONGLONG/DOUBLE 的列，二进制行值按定长 8 字节编码（BATCH-121：
/// 此前值区一律 lenenc 字符串，真实驱动按声明类型解码直接错位）。
fn arrow_type_to_colmeta(name: &str, dt: &DataType) -> ColMeta {
    use DataType::*;
    let (col_type, charset, col_len, decimals) = match dt {
        Boolean => (MYSQL_TYPE_TINY, CHARSET_BINARY, 1, 0),
        Int8 | Int16 | UInt8 => (MYSQL_TYPE_SHORT, CHARSET_BINARY, 6, 0),
        Int32 | UInt16 => (MYSQL_TYPE_LONG, CHARSET_BINARY, 11, 0),
        Int64 | UInt32 | UInt64 => (MYSQL_TYPE_LONGLONG, CHARSET_BINARY, 21, 0),
        Float16 | Float32 => (MYSQL_TYPE_FLOAT, CHARSET_BINARY, 12, 31),
        Float64 => (MYSQL_TYPE_DOUBLE, CHARSET_BINARY, 22, 31),
        Decimal128(_, _) | Decimal256(_, _) => (MYSQL_TYPE_NEWDECIMAL, CHARSET_BINARY, 65, 31),
        Date32 | Date64 => (MYSQL_TYPE_DATE, CHARSET_BINARY, 10, 0),
        Time32(_) | Time64(_) => (MYSQL_TYPE_TIME, CHARSET_BINARY, 10, 0),
        Timestamp(_, _) => (MYSQL_TYPE_DATETIME, CHARSET_BINARY, 19, 0),
        Utf8 | LargeUtf8 => (MYSQL_TYPE_VAR_STRING, 33, 1024, 0),
        Binary | LargeBinary | FixedSizeBinary(_) => (MYSQL_TYPE_BLOB, CHARSET_BINARY, 65535, 0),
        Null => (MYSQL_TYPE_NULL, CHARSET_BINARY, 0, 0),
        _ => (MYSQL_TYPE_VAR_STRING, 33, 1024, 0),
    };
    let unsigned = matches!(
        dt,
        UInt8 | UInt16 | UInt32 | UInt64
    );
    ColMeta {
        name: name.to_string(),
        col_type,
        charset,
        col_len,
        flags: if unsigned { UNSIGNED_FLAG } else { 0 },
        decimals,
    }
}

/// 单列非空值 → 文本（与 pgwire value_to_text 同款匹配 + arrow 显示格式兜底）。
fn value_to_text(array: &dyn Array, dt: &DataType, row: usize) -> String {
    use arrow::datatypes::{
        Float32Type, Float64Type, Int16Type, Int32Type,
        Int64Type, Int8Type, UInt16Type, UInt32Type, UInt64Type, UInt8Type,
    };
    macro_rules! prim {
        ($ty:ty) => {
            array
                .as_any()
                .downcast_ref::<PrimitiveArray<$ty>>()
                .map(|a| a.value(row).to_string())
        };
    }
    match dt {
        DataType::Boolean => array
            .as_any()
            .downcast_ref::<BooleanArray>()
            .map(|a| if a.value(row) { "1" } else { "0" }.to_string()),
        DataType::Int8 => prim!(Int8Type),
        DataType::Int16 => prim!(Int16Type),
        DataType::Int32 => prim!(Int32Type),
        DataType::Int64 => prim!(Int64Type),
        DataType::UInt8 => prim!(UInt8Type),
        DataType::UInt16 => prim!(UInt16Type),
        DataType::UInt32 => prim!(UInt32Type),
        DataType::UInt64 => prim!(UInt64Type),
        DataType::Float32 => prim!(Float32Type),
        DataType::Float64 => prim!(Float64Type),
        DataType::Decimal128(_, scale) => array
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .map(|a| format_decimal(a.value(row), *scale as i32)),
        DataType::Decimal256(_, _) => array
            .as_any()
            .downcast_ref::<Decimal256Array>()
            .map(|a| a.value(row).to_string()),
        DataType::Utf8 => array
            .as_any()
            .downcast_ref::<StringArray>()
            .map(|a| a.value(row).to_string()),
        DataType::LargeUtf8 => array
            .as_any()
            .downcast_ref::<LargeStringArray>()
            .map(|a| a.value(row).to_string()),
        // 时间/二进制/嵌套容器 → arrow 显示格式兜底（与 DataFusion 打印一致）
        _ => arrow::util::display::ArrayFormatter::try_new(
            array,
            &arrow::util::display::FormatOptions::default(),
        )
        .ok()
        .map(|f| f.value(row).to_string()),
    }
    .unwrap_or_default()
}

/// i128 + scale → 定点文本（NEWDECIMAL 文本形态）。
fn format_decimal(v: i128, scale: i32) -> String {
    if scale <= 0 {
        return format!("{v}{}", "0".repeat((-scale) as usize));
    }
    let neg = v < 0;
    let abs = v.unsigned_abs().to_string();
    let scale = scale as usize;
    let (int_part, frac_part) = if abs.len() > scale {
        abs.split_at(abs.len() - scale)
    } else {
        ("0", &abs[..])
    };
    let frac = format!("{:0>width$}", frac_part, width = scale);
    let sign = if neg { "-" } else { "" };
    format!("{sign}{int_part}.{frac}")
}

/// 单行编码：文本形态（`value_to_text`）+ 数值/时间列的二进制形态
/// （`binary_value`，与 `arrow_type_to_colmeta` 的声明同源）一次产出。
fn encode_row(batch: &RecordBatch, row_idx: usize) -> Vec<Cell> {
    batch
        .schema()
        .fields()
        .iter()
        .enumerate()
        .map(|(col, field)| {
            let column = batch.column(col);
            if column.is_null(row_idx) {
                return Cell::text_cell(None);
            }
            let text = value_to_text(column, field.data_type(), row_idx);
            match binary_value(column, field.data_type(), row_idx) {
                Some(bin) => Cell::binary(Some(text), bin),
                None => Cell::text_cell(Some(text)),
            }
        })
        .collect()
}

/// Arrow 值 → 官方 Binary Protocol Resultset Row 编码（按列声明类型）。
/// 返回 `None` = 该列类型走 lenenc 字符串（字符串族/兜底面），与列声明的
/// VAR_STRING 同源。数值/时间面编码错 = 声明与值区不一致 = 真实驱动按
/// 定长解码直接读垃圾（BATCH-121 修的正是这个错位）。
fn binary_value(array: &dyn Array, dt: &DataType, row: usize) -> Option<Vec<u8>> {
    use arrow::datatypes::{
        Date32Type, Date64Type, Float32Type, Float64Type, Int16Type, Int32Type, Int64Type,
        Int8Type, Time32MillisecondType, Time32SecondType, Time64MicrosecondType,
        Time64NanosecondType, TimestampMicrosecondType, TimestampMillisecondType,
        TimestampNanosecondType, TimestampSecondType, UInt16Type, UInt32Type, UInt64Type,
        UInt8Type,
    };
    macro_rules! prim_bin {
        ($ty:ty, $enc:expr) => {
            array
                .as_any()
                .downcast_ref::<PrimitiveArray<$ty>>()
                .map(|a| $enc(a.value(row)))
        };
    }
    match dt {
        DataType::Boolean => array
            .as_any()
            .downcast_ref::<BooleanArray>()
            .map(|a| vec![u8::from(a.value(row))]),
        DataType::Int8 => prim_bin!(Int8Type, |v: i8| vec![v as u8]),
        DataType::UInt8 => prim_bin!(UInt8Type, |v: u8| vec![v]),
        DataType::Int16 => prim_bin!(Int16Type, |v: i16| v.to_le_bytes().to_vec()),
        DataType::UInt16 => prim_bin!(UInt16Type, |v: u16| v.to_le_bytes().to_vec()),
        DataType::Int32 => prim_bin!(Int32Type, |v: i32| v.to_le_bytes().to_vec()),
        DataType::UInt32 => prim_bin!(UInt32Type, |v: u32| v.to_le_bytes().to_vec()),
        DataType::Int64 => prim_bin!(Int64Type, binary_encode_i64),
        DataType::UInt64 => prim_bin!(UInt64Type, |v: u64| v.to_le_bytes().to_vec()),
        DataType::Float32 => prim_bin!(Float32Type, |v: f32| v.to_le_bytes().to_vec()),
        DataType::Float64 => prim_bin!(Float64Type, binary_encode_f64),
        DataType::Date32 => prim_bin!(Date32Type, |v: i32| binary_encode_date(days_to_ymd(v))),
        DataType::Date64 => prim_bin!(Date64Type, |v: i64| {
            binary_encode_date(days_to_ymd((v / 86_400_000) as i32))
        }),
        DataType::Time32(arrow::datatypes::TimeUnit::Second) => {
            prim_bin!(Time32SecondType, |v: i32| binary_encode_time(v as u32, 0, 0, 0))
        }
        DataType::Time32(arrow::datatypes::TimeUnit::Millisecond) => {
            prim_bin!(Time32MillisecondType, |v: i32| binary_encode_time(
                (v / 1000) as u32,
                0,
                0,
                ((v % 1000) * 1_000_000) as u32
            ))
        }
        DataType::Time64(arrow::datatypes::TimeUnit::Microsecond) => {
            prim_bin!(Time64MicrosecondType, |v: i64| binary_encode_time(
                (v / 3_600_000_000) as u32,
                ((v / 60_000_000) % 60) as u8,
                ((v / 1_000_000) % 60) as u8,
                (v % 1_000_000) as u32 * 1000
            ))
        }
        DataType::Time64(arrow::datatypes::TimeUnit::Nanosecond) => {
            prim_bin!(Time64NanosecondType, |v: i64| binary_encode_time(
                (v / 3_600_000_000_000) as u32,
                ((v / 60_000_000_000) % 60) as u8,
                ((v / 1_000_000_000) % 60) as u8,
                (v % 1_000_000_000) as u32
            ))
        }
        DataType::Timestamp(unit, _) => {
            // epoch → (Y, M, D, h, m, s, µs)；DATETIME 二进制面不携带时区，
            // 与文本面 value_to_text 的 arrow 显示口径同源（UTC 基准）。
            fn civil_from_epoch_secs(secs: i64) -> (u16, u8, u8, u8, u8, u8) {
                let days = secs.div_euclid(86_400);
                let rem = secs.rem_euclid(86_400);
                let (y, m, d) = days_to_ymd(days as i32);
                (
                    y,
                    m,
                    d,
                    (rem / 3600) as u8,
                    ((rem / 60) % 60) as u8,
                    (rem % 60) as u8,
                )
            }
            let enc = |y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8, us: u32| {
                binary_encode_datetime(y, mo, d, h, mi, s, us)
            };
            match unit {
                arrow::datatypes::TimeUnit::Second => {
                    prim_bin!(TimestampSecondType, |v: i64| {
                        let (y, mo, d, h, mi, s) = civil_from_epoch_secs(v);
                        enc(y, mo, d, h, mi, s, 0)
                    })
                }
                arrow::datatypes::TimeUnit::Millisecond => {
                    prim_bin!(TimestampMillisecondType, |v: i64| {
                        let (y, mo, d, h, mi, s) = civil_from_epoch_secs(v.div_euclid(1000));
                        enc(y, mo, d, h, mi, s, (v.rem_euclid(1000) * 1000) as u32)
                    })
                }
                arrow::datatypes::TimeUnit::Microsecond => {
                    prim_bin!(TimestampMicrosecondType, |v: i64| {
                        let (y, mo, d, h, mi, s) = civil_from_epoch_secs(v.div_euclid(1_000_000));
                        enc(y, mo, d, h, mi, s, v.rem_euclid(1_000_000) as u32)
                    })
                }
                arrow::datatypes::TimeUnit::Nanosecond => {
                    prim_bin!(TimestampNanosecondType, |v: i64| {
                        let (y, mo, d, h, mi, s) =
                            civil_from_epoch_secs(v.div_euclid(1_000_000_000));
                        enc(y, mo, d, h, mi, s, (v.rem_euclid(1_000_000_000) / 1000) as u32)
                    })
                }
            }
        }
        _ => None,
    }
}

/// epoch days → (year, month, day)。Howard Hinnant civil_from_days 算法
/// （公历无 0 年 / 闰年 400 周期，域覆盖 MySQL DATE 全量）。
fn days_to_ymd(days: i32) -> (u16, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8; // [1, 12]
    (if m <= 2 { y + 1 } else { y } as u16, m, d)
}

// ─────────────────────────────────────────────────────────────────────────────
// 多语句分割（CLIENT_MULTI_STATEMENTS；引号/注释感知）
// ─────────────────────────────────────────────────────────────────────────────

/// 顶层 `;` 分割（'..' ".." `..` 字面量、`--`/`#`/`/* */` 注释感知）。
pub(crate) fn split_statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = sql.chars().peekable();
    let mut in_str: Option<char> = None;
    while let Some(c) = chars.next() {
        match (in_str, c) {
            (None, '\'') => { in_str = Some('\''); cur.push(c); }
            (None, '"') => { in_str = Some('"'); cur.push(c); }
            (None, '`') => { in_str = Some('`'); cur.push(c); }
            (Some(q), c) => {
                cur.push(c);
                // 反斜杠转义（MySQL 字符串语义）与引号闭合
                if c == '\\' && in_str != Some('`') {
                    if let Some(next) = chars.next() { cur.push(next); }
                } else if c == q {
                    in_str = None;
                }
            }
            (None, '-') if chars.peek() == Some(&'-') => {
                // `--` 注释到行尾（MySQL 要求后随空白，宽松处理）
                chars.next();
                cur.push_str("--");
                while let Some(n) = chars.next() {
                    cur.push(n);
                    if n == '\n' { break; }
                }
            }
            (None, '#') => {
                cur.push('#');
                while let Some(n) = chars.next() {
                    cur.push(n);
                    if n == '\n' { break; }
                }
            }
            (None, '/') if chars.peek() == Some(&'*') => {
                chars.next();
                cur.push_str("/*");
                let mut closed = false;
                while let Some(n) = chars.next() {
                    cur.push(n);
                    if n == '*' && chars.peek() == Some(&'/') {
                        cur.push(chars.next().unwrap_or('/'));
                        closed = true;
                        break;
                    }
                }
                if !closed { in_str = Some('\u{0}'); } // 未闭合块注释：吞余下内容
            }
            (None, ';') => {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    // 未闭合引号/块注释的字面前缀也作为一条语句保留（parse 层会报错，客户端可见）
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// prepared statement：语句登记 + `?` 计数 + 参数插值（二期）
// ─────────────────────────────────────────────────────────────────────────────

/// 会话内 prepared statement 状态。
pub(crate) struct PreparedStmt {
    pub sql: String,
    pub param_count: usize,
    /// SEND_LONG_DATA 累积块（param_id → 拼接字节；EXECUTE 时作为该参数值）。
    pub long_data: std::collections::HashMap<u16, Vec<u8>>,
}

/// 顶层 `?` 计数（引号/注释感知——与 split_statements 同款扫描规则，
/// 不进字符串不进注释才算占位符）。
pub(crate) fn count_placeholders(sql: &str) -> usize {
    let mut n = 0;
    let mut chars = sql.chars().peekable();
    let mut in_str: Option<char> = None;
    while let Some(c) = chars.next() {
        match (in_str, c) {
            (None, '\'' | '"' | '`') => in_str = Some(c),
            (Some(q), c) => {
                if c == '\\' && q != '`' {
                    let _ = chars.next();
                } else if c == q {
                    in_str = None;
                }
            }
            (None, '-') if chars.peek() == Some(&'-') => {
                let _ = chars.next();
                for x in chars.by_ref() {
                    if x == '\n' { break; }
                }
            }
            (None, '#') => {
                for x in chars.by_ref() {
                    if x == '\n' { break; }
                }
            }
            (None, '/') if chars.peek() == Some(&'*') => {
                chars.next();
                for x in chars.by_ref() {
                    if x == '*' {
                        let _ = chars.next();
                        break;
                    }
                }
            }
            (None, '?') => n += 1,
            _ => {}
        }
    }
    n
}

/// 绑定值 → SQL 字面量（文本协议插参）。NULL→NULL；Int→十进制；
/// Float→最小无歧义表示；Bytes→单引号转义（' 与 \ 双写——MySQL 文本
/// 转义语义）；DateTime/Time→'YYYY-MM-DD[ HH:MM:SS[.ffffff]]'。
pub(crate) fn quote_param(v: &crate::protocol::StmtParamValue) -> String {
    use crate::protocol::StmtParamValue as V;
    match v {
        V::Int(i) => i.to_string(),
        V::Float(f) => {
            if f.is_finite() {
                format!("{f}")
            } else {
                "NULL".into() // IEEE 非有限值无 SQL 文本面（诚实注记）
            }
        }
        V::Bytes(b) => {
            let mut s = String::with_capacity(b.len() + 2);
            s.push('\'');
            for &c in b {
                if c == b'\'' || c == b'\\' {
                    s.push('\\');
                }
                // 非 UTF-8 字节按 MySQL 文本协议惯例丢弃（v1 诚实简化）
                if let Some(ch) = char::from_u32(c as u32) {
                    s.push(ch);
                }
            }
            s.push('\'');
            s
        }
        V::DateTime { date, time } => {
            let (h, mi, s, micro) = *time;
            let mut out = format!("'{:04}-{:02}-{:02} {:02}:{:02}:{:02}", date.0, date.1, date.2, h, mi, s);
            if micro > 0 {
                out.push_str(&format!(".{micro:06}"));
            }
            out.push('\'');
            out
        }
        V::Time { h, m, s, micro } => {
            let mut out = format!("'{:02}:{:02}:{:02}", h, m, s);
            if *micro > 0 {
                out.push_str(&format!(".{micro:06}"));
            }
            out.push('\'');
            out
        }
    }
}

/// `?` 顺序替换为绑定值（引号/注释感知跳过字符串内问号）。
/// long_data 命中的参数下标用累积字节当 Bytes 值（SEND_LONG_DATA 语义）。
///
/// BATCH-107：生产路径已改为 AST 层占位符替换（`substitute_stmt_placeholders`，
/// 类型保真且不触碰字面量）；本函数仅保留为文本插值语义的测试参照，不进产物。
#[cfg(test)]
pub(crate) fn interpolate_placeholders(
    sql: &str,
    params: &[Option<crate::protocol::StmtParamValue>],
    long_data: &std::collections::HashMap<u16, Vec<u8>>,
) -> Result<String, String> {
    if params.len() != count_placeholders(sql) {
        return Err(format!(
            "Invalid parameter count (expected {}, got {})",
            count_placeholders(sql),
            params.len()
        ));
    }
    let mut out = String::with_capacity(sql.len() + 16);
    let mut idx = 0usize;
    let mut chars = sql.chars().peekable();
    let mut in_str: Option<char> = None;
    while let Some(c) = chars.next() {
        match (in_str, c) {
            (None, '\'' | '"' | '`') => {
                in_str = Some(c);
                out.push(c);
            }
            (Some(q), c) => {
                out.push(c);
                if c == '\\' && q != '`' {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                } else if c == q {
                    in_str = None;
                }
            }
            (None, '-') if chars.peek() == Some(&'-') => {
                chars.next();
                out.push_str("--");
                for x in chars.by_ref() {
                    out.push(x);
                    if x == '\n' { break; }
                }
            }
            (None, '#') => {
                out.push('#');
                for x in chars.by_ref() {
                    out.push(x);
                    if x == '\n' { break; }
                }
            }
            (None, '/') if chars.peek() == Some(&'*') => {
                chars.next();
                out.push_str("/*");
                for x in chars.by_ref() {
                    out.push(x);
                    if x == '*' {
                        let _ = chars.next();
                        break;
                    }
                }
            }
            (None, '?') => {
                let lit = if let Some(bytes) = long_data.get(&(idx as u16)) {
                    quote_param(&crate::protocol::StmtParamValue::Bytes(bytes.clone()))
                } else {
                    match params.get(idx) {
                        Some(Some(v)) => quote_param(v),
                        _ => "NULL".into(),
                    }
                };
                out.push_str(&lit);
                idx += 1;
            }
            _ => out.push(c),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_projection_names_extraction() {
        // 裸列 / 带反引号 / AS 别名 / 大小写混合 FROM / 尾分号
        assert_eq!(
            simple_projection_names("SELECT id, name FROM t;"),
            Some(vec!["id".into(), "name".into()])
        );
        assert_eq!(
            simple_projection_names("select `a`, b AS x from tbl"),
            Some(vec!["a".into(), "x".into()])
        );
        // 表达式 / * / 缺 FROM → None（回落 DF 原路）
        assert_eq!(simple_projection_names("SELECT a + b FROM t"), None);
        assert_eq!(simple_projection_names("SELECT * FROM t"), None);
        assert_eq!(simple_projection_names("SELECT 1"), None);
    }

    #[test]
    fn json_to_text_variants() {
        assert_eq!(json_to_text(&serde_json::Value::Null), None);
        assert_eq!(json_to_text(&serde_json::json!("hi")), Some("hi".into()));
        assert_eq!(json_to_text(&serde_json::json!(42)), Some("42".into()));
        assert_eq!(json_to_text(&serde_json::json!(true)), Some("1".into()));
        assert_eq!(
            json_to_text(&serde_json::json!({"k": 1})),
            Some("{\"k\":1}".into())
        );
    }

    #[test]
    fn session_var_lookup_with_prefix() {
        assert_eq!(session_var("version_comment").unwrap(), "PKS-DB MySQL wire protocol gateway");
        assert_eq!(session_var("session.character_set_client").unwrap(), "utf8mb4");
        assert_eq!(session_var("global.max_allowed_packet").unwrap(), "67108864");
        assert!(session_var("no_such_var").is_none());
    }

    #[test]
    fn like_matching() {
        assert!(like_match_naive("sql_mode", "sql_mode"));
        assert!(like_match_naive("%mode", "sql_mode"));
        assert!(like_match_naive("character_set%", "character_set_client"));
        assert!(like_match_naive("char_set%", "character_set_client") == false);
        assert!(like_match_naive("lower_case_table_names", "LOWER_CASE_TABLE_NAMES"));
    }

    #[test]
    fn split_statements_respects_quotes_and_comments() {
        let sql = "SELECT ';' ; SELECT \"a;b\"; -- c;oment\nSELECT 3; # x;y\nSELECT 4 /* ; */ ;";
        let parts = split_statements(sql);
        assert_eq!(
            parts,
            vec![
                "SELECT ';'".to_string(),
                "SELECT \"a;b\"".to_string(),
                "-- c;oment\nSELECT 3".to_string(),
                "# x;y\nSELECT 4 /* ; */".to_string(),
            ]
        );
    }

    #[test]
    fn split_single_statement_no_semicolon() {
        assert_eq!(split_statements("SELECT 1"), vec!["SELECT 1".to_string()]);
        assert!(split_statements("   ").is_empty());
    }

    #[test]
    fn extract_var_and_alias() {
        assert_eq!(extract_var_token("@@session.autocommit").as_deref(), Some("session.autocommit"));
        assert_eq!(alias_of("@@version_comment AS vc").as_deref(), Some("vc"));
        // 无 AS → None（列名回退由调用方 probe_select_gateway 用 token 兜底）
        assert_eq!(alias_of("@@version_comment").as_deref(), None);
    }

    #[test]
    fn top_level_comma_split_with_parens() {
        let items = split_top_level_commas("CONCAT(a, b), @@version, f(x, y) AS z");
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn decimal_formatting() {
        assert_eq!(format_decimal(12345, 2), "123.45");
        assert_eq!(format_decimal(-5, 2), "-0.05");
        assert_eq!(format_decimal(100, 0), "100");
        assert_eq!(format_decimal(7, 3), "0.007");
    }
}

#[cfg(test)]
mod ps_interpolate_tests {
    use super::*;
    use crate::protocol::StmtParamValue as V;

    #[test]
    fn count_placeholders_basic_and_quoted() {
        assert_eq!(count_placeholders("SELECT a FROM t WHERE b = ? AND c = ?"), 2);
        // 字符串里的 ? 不算
        assert_eq!(count_placeholders("SELECT 'a?b' FROM t WHERE c = ?"), 1);
        // 注释里的 ? 不算
        assert_eq!(count_placeholders("SELECT a /* ? */ FROM t WHERE b = ?"), 1);
        assert_eq!(count_placeholders("SELECT a -- ?\nFROM t"), 0);
        assert_eq!(count_placeholders("INSERT INTO t VALUES (?, ?, ?)"), 3);
    }

    #[test]
    fn interpolate_int_str_null() {
        let sql = "SELECT a FROM t WHERE id = ? AND name = ? AND x = ?";
        let params = vec![
            Some(V::Int(42)),
            Some(V::Bytes(b"o'k".to_vec())),
            None,
        ];
        let out = interpolate_placeholders(sql, &params, &Default::default()).unwrap();
        assert_eq!(out, "SELECT a FROM t WHERE id = 42 AND name = 'o\\'k' AND x = NULL");
    }

    #[test]
    fn interpolate_count_mismatch_errors() {
        let params = vec![Some(V::Int(1))];
        assert!(interpolate_placeholders("SELECT ? , ?", &params, &Default::default()).is_err());
    }

    #[test]
    fn interpolate_string_inner_placeholder_untouched() {
        let sql = "SELECT 'what?' FROM t WHERE b = ?";
        let params = vec![Some(V::Int(7))];
        let out = interpolate_placeholders(sql, &params, &Default::default()).unwrap();
        assert_eq!(out, "SELECT 'what?' FROM t WHERE b = 7");
    }

    #[test]
    fn interpolate_datetime_and_long_data() {
        let sql = "INSERT INTO t VALUES (?, ?)";
        let params = vec![
            Some(V::DateTime { date: (2026, 10, 11), time: (8, 30, 0, 500000) }),
            None,
        ];
        let mut ld = std::collections::HashMap::new();
        ld.insert(1u16, b"chunked-bytes".to_vec()); // 参数 1 走 long_data 而非 params
        let out = interpolate_placeholders(sql, &params, &ld).unwrap();
        assert_eq!(out, "INSERT INTO t VALUES ('2026-10-11 08:30:00.500000', 'chunked-bytes')");
    }

    #[test]
    fn interpolate_float() {
        let sql = "SELECT ? , ?";
        let params = vec![Some(V::Float(3.5)), Some(V::Float(f64::NAN))];
        let out = interpolate_placeholders(sql, &params, &Default::default()).unwrap();
        assert_eq!(out, "SELECT 3.5 , NULL");
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// BATCH-107：真 prepared 执行——AST 层占位符替换（替代文本插值）
// ─────────────────────────────────────────────────────────────────────────────

/// EXECUTE 的 AST 级参数代入：MySQL `?` 在 sqlparser 解析为
/// `Value::Placeholder("?")`（MySqlDialect），EXECUTE 时按出现序替换为
/// 绑定值的**类型化字面量**（Int→裸数字 / Float→裸数字 / Bytes→单引号
/// 转义串 / DateTime→引号串 / NULL→NULL）。
///
/// 与 `interpolate_placeholders`（文本插值）的差异：
/// - 注入面：AST 替换不触碰字符串字面量内部（文本扫描靠状态机正确性）；
/// - 类型保真：Int 绑定值产出裸数字而非引号串——比较语义与算术语境
///   与真 MySQL prepared 一致（文本插值把 int 变 '5' 字符串比较）；
/// - 与 pgwire 的 substitute_placeholders（route.rs）同构——那边是
///   `$N` 命名占位，这边是 `?` 顺序占位。
pub(crate) fn substitute_stmt_placeholders(
    sql: &str,
    params: &[Option<crate::protocol::StmtParamValue>],
    long_data: &std::collections::HashMap<u16, Vec<u8>>,
) -> Result<String, String> {

    let expect_n = count_placeholders(sql);
    if params.len() != expect_n {
        return Err(format!(
            "Invalid parameter count (expected {expect_n}, got {})",
            params.len()
        ));
    }
    // 绑定值 → 字面量（按序；long_data 命中的下标用累积字节）
    let mut literals: Vec<String> = Vec::with_capacity(params.len());
    for (i, p) in params.iter().enumerate() {
        let v = match p {
            Some(v) => v.clone(),
            None => {
                // 协议 null-bitmap 置位 = SQL NULL
                literals.push("NULL".into());
                continue;
            }
        };
        let v = match long_data.get(&(i as u16)) {
            Some(bytes) => crate::protocol::StmtParamValue::Bytes(bytes.clone()),
            None => v,
        };
        literals.push(quote_param_typed(&v));
    }

    let mut parsed = parse_sql(sql).map_err(|e| format!("prepare re-parse failed: {e}"))?;
    let Some(stmt) = parsed.drain(..).next() else {
        return Err("prepared statement is empty".into());
    };
    let mut stmt = stmt;
    let mut sub = SubstQ { literals: &literals, next: 0usize, err: None };
    use sqlparser::ast::VisitMut;
    let _ = stmt.visit(&mut sub);
    if let Some(e) = sub.err {
        return Err(e);
    }
    if sub.next != literals.len() {
        return Err(format!(
            "placeholder count mismatch: AST has {}, protocol sent {}",
            sub.next,
            literals.len()
        ));
    }
    Ok(stmt.to_string())
}

struct SubstQ<'a> {
    literals: &'a [String],
    next: usize,
    err: Option<String>,
}

impl<'a> VisitorMut for SubstQ<'a> {
    type Break = ();
    fn pre_visit_expr(&mut self, expr: &mut Expr) -> std::ops::ControlFlow<()> {
        if let Expr::Value(ValueWithSpan {
            value: SqlValue::Placeholder(ph),
            ..
        }) = expr
        {
            if ph != "?" {
                // MySQL 语句里出现 $1 形态（非本协议）——保持原样不替换
                return std::ops::ControlFlow::Continue(());
            }
            if self.next >= self.literals.len() {
                self.err = Some(format!(
                    "more placeholders than parameters ({} sent)",
                    self.literals.len()
                ));
                return std::ops::ControlFlow::Break(());
            }
            let lit = self.literals[self.next].clone();
            self.next += 1;
            // 数字与 NULL 用裸字面量（类型保真）：按 quote_param_typed 的
            // 产物形态分派——裸数字（Int/Float）与 NULL 直接 Number/Null，
            // 引号串走 SingleQuotedString。
            let s = lit;
            *expr = if s == "NULL" {
                Expr::Value(ValueWithSpan {
                    value: SqlValue::Null,
                    span: sqlparser::tokenizer::Span::empty(),
                })
            } else if let Ok(n) = s.parse::<i64>() {
                Expr::Value(ValueWithSpan {
                    value: SqlValue::Number(format!("{n}"), false),
                    span: sqlparser::tokenizer::Span::empty(),
                })
            } else if s.parse::<f64>().is_ok() {
                if s.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == 'e' || c == 'E' || c == '+')
                    && s.contains('.')
                {
                    Expr::Value(ValueWithSpan {
                        value: SqlValue::Number(s, false),
                        span: sqlparser::tokenizer::Span::empty(),
                    })
                } else {
                    // 科学计数/非常规数字面形态：引号串可能破坏语义——用
                    // CAST 包裹保持数值语境（DF 接受 CAST('1e5' AS DOUBLE)）
                    Expr::Cast {
                        kind: sqlparser::ast::CastKind::Cast,
                        expr: Box::new(Expr::Value(ValueWithSpan {
                            value: SqlValue::SingleQuotedString(unquote_literal(&s)),
                            span: sqlparser::tokenizer::Span::empty(),
                        })),
                        data_type: sqlparser::ast::DataType::Double(sqlparser::ast::ExactNumberInfo::None),
                        format: None,
                        array: false,
                    }
                }
            } else {
                // 引号串（Bytes/DateTime/Time 已带引号）→ 剥引号入 AST
                Expr::Value(ValueWithSpan {
                    value: SqlValue::SingleQuotedString(unquote_literal(&s)),
                    span: sqlparser::tokenizer::Span::empty(),
                })
            };
        }
        std::ops::ControlFlow::Continue(())
    }
}

/// 剥掉字面量首尾配对单引号（quote_param 的引号产物 → AST 裸串）。
fn unquote_literal(s: &str) -> String {
    let t = s.trim_matches('\'');
    // MySQL 转义还原：\' → '，\ → \（quote_param 的 Bytes 分支写入的）
    t.replace("\'", "'").replace("\\\\", "\\")
}

/// 绑定值 → SQL 字面量文本（类型保真形态）。与 quote_param 的差异：
/// Int/Float 产出**裸数字**（不带引号——数值比较/算术语义），其余同。
fn quote_param_typed(v: &crate::protocol::StmtParamValue) -> String {
    use crate::protocol::StmtParamValue as V;
    match v {
        V::Int(i) => i.to_string(),
        V::Float(f) => {
            if f.is_finite() {
                format!("{f}")
            } else {
                "NULL".into()
            }
        }
        V::Bytes(_) | V::DateTime { .. } | V::Time { .. } => quote_param(v),
    }
}

#[cfg(test)]
mod stmt_placeholder_tests {
    use super::*;
    use crate::protocol::StmtParamValue as V;

    fn no_long() -> std::collections::HashMap<u16, Vec<u8>> {
        std::collections::HashMap::new()
    }

    /// Int 绑定值 → 裸数字（类型保真：数值比较语境，不是 '5' 字符串）。
    #[test]
    fn int_binds_as_bare_number() {
        let out = substitute_stmt_placeholders(
            "SELECT a FROM t WHERE b = ? AND c = ?",
            &[Some(V::Int(5)), Some(V::Int(-3))],
            &no_long(),
        )
        .unwrap();
        assert_eq!(out, "SELECT a FROM t WHERE b = 5 AND c = -3");
    }

    /// 字符串绑定值 → 引号串（含引号转义——注入面：值进入 AST 的 String 节点，
    /// 语句结构不可被值改写）。
    #[test]
    fn string_binds_escaped() {
        let out = substitute_stmt_placeholders(
            "SELECT a FROM t WHERE name = ?",
            &[Some(V::Bytes(b"o'brien \\".to_vec()))],
            &no_long(),
        )
        .unwrap();
        // AST Display 转义形态（\' 或 '' 均为合法引号转义）——断言语义：
        // 值完整保留且仍是引号串（语句结构不可被值改写）。
        assert!(out.contains("brien"), "value preserved: {out}");
        assert!(out.matches('\'').count() >= 2, "quoted string: {out}");
    }

    /// NULL 绑定（协议 null-bitmap 置位）→ SQL NULL 字面量。
    #[test]
    fn null_param_binds_null() {
        let out = substitute_stmt_placeholders(
            "SELECT a FROM t WHERE b = ?",
            &[None],
            &no_long(),
        )
        .unwrap();
        assert!(out.contains("NULL"), "null literal in: {out}");
    }

    /// 字符串字面量内的 `?` 不是占位符（AST 语义天然区分——比文本扫描强的点）。
    #[test]
    fn question_mark_inside_literal_untouched() {
        let out = substitute_stmt_placeholders(
            "SELECT 'what?' FROM t WHERE b = ?",
            &[Some(V::Int(1))],
            &no_long(),
        )
        .unwrap();
        assert!(out.contains("'what?'"), "literal ? preserved: {out}");
        assert!(out.contains("= 1"), "placeholder substituted: {out}");
    }

    /// 参数数不匹配 → 错误（与协议错误码 1210 对齐的报错面）。
    #[test]
    fn count_mismatch_errors() {
        let err = substitute_stmt_placeholders(
            "SELECT a FROM t WHERE b = ? AND c = ?",
            &[Some(V::Int(1))],
            &no_long(),
        )
        .unwrap_err();
        assert!(err.contains("expected 2"), "err: {err}");
    }

    /// BATCH-121：epoch days → civil 日期（civil_from_days 标准验证点，
    /// 含闰年/负域；binary_value 的 DATE/DATETIME 臂依赖它）。
    #[test]
    fn days_to_ymd_known_dates() {
        assert_eq!(days_to_ymd(20_748), (2026, 10, 22));
        assert_eq!(days_to_ymd(20_383), (2025, 10, 22));
        assert_eq!(days_to_ymd(0), (1970, 1, 1));
        assert_eq!(days_to_ymd(-1), (1969, 12, 31));
        assert_eq!(days_to_ymd(11_016), (2000, 2, 29)); // 闰年
        assert_eq!(days_to_ymd(11_017), (2000, 3, 1));
    }

    /// BATCH-121：binary_value 按列声明类型产出定长小端（真实驱动按
    /// arrow_type_to_colmeta 的声明解码，两者同源才不错位）。
    #[test]
    fn binary_value_typed_encoding() {
        use arrow::array::{Float64Array, Int64Array, StringArray, TimestampMicrosecondArray};
        use arrow::datatypes::{DataType, Field, Schema};
        use std::sync::Arc;
        let schema = Arc::new(Schema::new(vec![
            Field::new("n", DataType::Int64, false),
            Field::new("f", DataType::Float64, false),
            Field::new("s", DataType::Utf8, true),
            Field::new("ts", DataType::Timestamp(arrow::datatypes::TimeUnit::Microsecond, None), true),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![42])),
                Arc::new(Float64Array::from(vec![2.5])),
                Arc::new(StringArray::from(vec![Option::<String>::None])),
                Arc::new(TimestampMicrosecondArray::from(vec![
                    Some(1_798_200_000_123_456), // 2026-10-22 08:00:00.123456 UTC（估算，仅验编码形态）
                ])),
            ],
        )
        .unwrap();
        let cells = encode_row(&batch, 0);
        assert_eq!(cells.len(), 4);
        // Int64 → LONGLONG 8B 小端
        assert_eq!(cells[0].bin.as_deref(), Some(&42i64.to_le_bytes()[..]));
        assert_eq!(cells[0].text.as_deref(), Some("42"));
        // Float64 → DOUBLE 8B 小端
        assert_eq!(cells[1].bin.as_deref(), Some(&2.5f64.to_le_bytes()[..]));
        // Utf8 NULL → 文本面 None（位图置位），bin 亦 None
        assert!(cells[2].text.is_none() && cells[2].bin.is_none());
        // Timestamp(µs) → DATETIME 11B（含微秒）；首字节=长度 11
        let bin = cells[3].bin.as_ref().unwrap();
        assert_eq!(bin[0], 11);
        assert_eq!(bin.len(), 1 + 11);
    }
}
