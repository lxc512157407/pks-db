//! SQL 兼容插件 - HTTP Handler（Plan34 #9 破环：自 sql_compat/handler.rs 挪入 mcp 域）
//!
//! 处理 POST /sql 请求，复用现有HTTP服务框架。
//!
//! 启用 `datafusion-integration` 时走 [`PksSqlRouter`]（双路由 + 执行缓存 + DataFusion 兜底），
//! 否则退回 `SqlCompatPlugin`（仅 sqlparser 转译 DSQP）。
//!
//! ## 跨请求 SQL 事务
//! `BEGIN/COMMIT/ROLLBACK` 通过 `TxnSessionRegistry` 跨 HTTP 请求工作：
//! - `BEGIN`（请求不带 `transaction_id`）：服务端分配 txn_id，建专属 context 存注册表，
//!   在响应的 `message` 字段返回 txn_id。客户端在后续请求里带上 `{"transaction_id": "txn_sql_N"}`。
//! - 事务中间语句（带 `transaction_id`）：从注册表取 context，用 `PksSqlRouter::with_context` 复用执行。
//! - `COMMIT/ROLLBACK`（带 `transaction_id`）：取 context 执行该语句后注销。

use crate::engine::PksDb;
use crate::sql_compat::{SqlRequest, SqlResponse};
use std::sync::Arc;

/// 判断 SQL 是否为事务控制语句（BEGIN/COMMIT/ROLLBACK）。
///
/// 用前缀匹配而非完整解析，因为这些语句形式简单且无参数化变体（BEGIN / BEGIN TRANSACTION /
/// START TRANSACTION / COMMIT / COMMIT TRANSACTION / ROLLBACK / ROLLBACK TRANSACTION）。
/// 大小写不敏感；去前导空白和分号。
/// AUDIT-14 🟠-2 修复：先去掉 SQL 注释再做前缀匹配，避免 `BEGIN -- comment\n` 漏识别。
fn classify_txn_control(sql: &str) -> Option<&'static str> {
    // 去掉 `--` 单行注释和 `/* ... */` 块注释
    let no_comments = strip_sql_comments(sql);
    let s = no_comments
        .trim()
        .trim_end_matches(';')
        .trim()
        .to_lowercase();
    let s = s.as_str();
    if s == "begin"
        || s == "begin transaction"
        || s == "begin work"
        || s == "start transaction"
        || s == "start"
    {
        Some("begin")
    } else if s == "commit" || s == "commit transaction" || s == "commit work" {
        Some("commit")
    } else if s == "rollback" || s == "rollback transaction" || s == "rollback work" {
        Some("rollback")
    } else {
        None
    }
}

/// plan64：解析 `SNAPSHOT TABLE <t> [AS <name>]`（大小写不敏感；`--`/块注释
/// 先剥）。非本形态返回 None 走后续路由。表名支持反引号/双引号包裹。
/// 返回 (table, Option<name>)；前缀命中但缺表名 → Some((None, ..)) 显式拒绝。
fn classify_snapshot_table(sql: &str) -> Option<(Option<String>, Option<String>)> {
    let no_comments = strip_sql_comments(sql);
    let s = no_comments.trim().trim_end_matches(';').trim();
    // 在小写视图上判前缀，但在**原串**上按前缀长度切片（保表名原大小写）。
    let lower = s.to_lowercase();
    if !lower.starts_with("snapshot table") {
        return None;
    }
    const PREFIX: usize = 14; // "snapshot table"
    let body = s[PREFIX.min(s.len())..].trim();
    if body.is_empty() {
        // 前缀命中但无表名 = 显式拒绝（而非静默交给 parse 报 ParserError）
        return Some((None, None));
    }
    let (table_raw, name) = match body.split_once(char::is_whitespace) {
        Some((t, r)) => {
            let r = r.trim();
            match r.to_lowercase().strip_prefix("as ") {
                Some(n) => (t, Some(n.trim().to_string())),
                None => (t, None),
            }
        }
        None => (body, None),
    };
    let table = table_raw.trim_matches('"').trim_matches('`').to_string();
    Some((Some(table), name))
}

/// plan64：SNAPSHOT TABLE 执行（parse 前拦截分支）。
async fn try_handle_snapshot_table(
    sql: &str,
    db: &Arc<PksDb>,
    start: std::time::Instant,
) -> Option<SqlResponse> {
    let (table, name) = classify_snapshot_table(sql)?;
    let resp = match table {
        None => SqlResponse::error("SNAPSHOT TABLE requires a table name".into()),
        Some(t) => {
            if sql_request_has_txn(sql) {
                SqlResponse::error("SNAPSHOT TABLE is not allowed inside a transaction".into())
            } else {
                match db.snapshot_table(&t, name.as_deref()).await {
                    Ok(watermark) => SqlResponse {
                        success: true,
                        rows: vec![],
                        message: Some(format!(
                            "SNAPSHOT TABLE {t} completed: commit watermark = {watermark} \
                             (SELECT ... FROM {t} TIMESTAMP AS OF {watermark} reads this generation)"
                        )),
                        execution_time_us: Some(start.elapsed().as_micros() as u64),
                        batch: None,
                    },
                    Err(e) => SqlResponse::error(format!("SNAPSHOT TABLE {t} failed: {e}")),
                }
            }
        }
    };
    Some(resp)
}

/// SNAPSHOT 语句当前调用点无 transaction_id 面（本函数恒 false——占位保持
/// 与事务控制面同构，接入事务面时在此读 request）。
fn sql_request_has_txn(_sql: &str) -> bool {
    false
}

/// 去掉 SQL 注释（`--` 单行 + `/* ... */` 块），保留换行以便后续 trim。
///
/// AUDIT-14 🟠-2 修复背景：事务控制语句（BEGIN/COMMIT/ROLLBACK）通过前缀匹配识别，
/// 但 SQL 允许在语句后/行内加注释，如 `BEGIN -- tx\n`。原实现直接 trim+lowercase，
/// 会把注释内容混进匹配串，导致事务状态机漏识别。
fn strip_sql_comments(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '-' && chars.peek() == Some(&'-') {
            // `--` 单行注释：吃到行尾或 EOF
            while let Some(ch) = chars.next() {
                if ch == '\n' {
                    break;
                }
            }
            out.push(' ');
        } else if c == '/' && chars.peek() == Some(&'*') {
            // `/* ... */` 块注释： greedily 吃到 `*/`， unmatched 吃到 EOF
            chars.next(); // swallow `*`
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    closed = true;
                    break;
                }
            }
            out.push(if closed { ' ' } else { ' ' });
        } else {
            out.push(c);
        }
    }
    out
}

/// 处理 POST /sql 请求
///
/// 请求格式：{"sql": "...", "transaction_id": null | "txn_sql_N"}
/// 响应格式：SqlResponse JSON（BEGIN 时 txn_id 在 `message` 字段）
pub async fn handle_sql_post(sql_request: SqlRequest, db: &Arc<PksDb>) -> SqlResponse {
    let start = std::time::Instant::now();

    // ─── plan64：SNAPSHOT TABLE t [AS name]（parse 前拦截）────────────────────
    // sqlparser 无 SNAPSHOT 关键字——走 parse 会 ParserError（到不了
    // sql-compat 的 raw 前缀分支，e2e 实锤）。照 classify_txn_control 同款
    // 在路由链最顶拦截，直调 PksDb::snapshot_table；返回水位供
    // TIMESTAMP AS OF 使用。事务中拒绝（快照是 DDL 级动作）。
    if let Some(resp) = try_handle_snapshot_table(&sql_request.sql, db, start).await {
        return resp;
    }

    // ─── 跨请求事务控制语句（BEGIN/COMMIT/ROLLBACK）──────────────────────────
    // 这些语句不走 router.execute_rows（查询路径），直接操作 TxnSessionRegistry。
    // handle_txn_control 依赖 TxnSessionRegistry（datafusion-integration 专属），
    // 故调用处与定义处 cfg 对齐——单独 sql-compat 下走下方 SqlCompatPlugin 退路。
    #[cfg(feature = "datafusion-integration")]
    if let Some(kind) = classify_txn_control(&sql_request.sql) {
        return handle_txn_control(kind, &sql_request, db, start).await;
    }

    // ─── 事务中间语句：带 transaction_id 时复用注册表里的 context ──────────────
    #[cfg(feature = "datafusion-integration")]
    if let Some(txn_id) = sql_request.transaction_id.as_deref() {
        return execute_in_txn(txn_id, &sql_request.sql, db, start).await;
    }

    // ─── 自动提交路径（默认）：每请求新建 router ──────────────────────────────
    #[cfg(feature = "datafusion-integration")]
    {
        // #7 生产接线：身份感知构造——HTTP 入口（http_sql.rs）已把请求身份注入
        // task-local scope，此处读到身份即 enforcing（RBAC 门）；嵌入式/测试直调
        // 无 scope → 与 new() 宽松语义一致。
        let router = crate::datafusion::PksSqlRouter::new_identity_aware(Arc::clone(db));
        return match router.execute_rows(&sql_request.sql).await {
            Ok(rows) => SqlResponse {
                success: true,
                rows,
                message: None,
                execution_time_us: Some(start.elapsed().as_micros() as u64),
            
            batch: None,
            },
            Err(e) => SqlResponse::error(format!("execution failed: {e}")),
        };
    }

    // 仅 sql-compat（无 datafusion）：退回 SqlCompatPlugin 转译路径
    #[cfg(not(feature = "datafusion-integration"))]
    {
        let _ = start; // 此路径内部自带计时
        let plugin = crate::sql_compat::SqlCompatPlugin::new(Arc::clone(db));
        plugin.execute(&sql_request.sql).await
    }
}

/// 处理 BEGIN/COMMIT/ROLLBACK（跨请求事务控制）。
#[cfg(feature = "datafusion-integration")]
async fn handle_txn_control(
    kind: &str,
    sql_request: &SqlRequest,
    db: &Arc<PksDb>,
    start: std::time::Instant,
) -> SqlResponse {
    let registry = crate::datafusion::txn_session_registry::registry_for(db);
    match kind {
        "begin" => {
            // BEGIN：若请求已带 transaction_id，视为续接已有事务（幂等返回原 id 对应的新 context）。
            // 通常客户端 BEGIN 时不带 txn_id，服务端新建。
            if sql_request.transaction_id.is_some() {
                return SqlResponse::error(
                    "BEGIN 不应携带 transaction_id（请先 COMMIT/ROLLBACK 当前事务）".into(),
                );
            }
            match registry.begin(db) {
                Ok((txn_id, _ctx)) => SqlResponse {
                    success: true,
                    rows: vec![],
                    message: Some(format!(
                        "transaction started; include {{\"transaction_id\": \"{txn_id}\"}} in subsequent requests until COMMIT/ROLLBACK"
                    )),
                    execution_time_us: Some(start.elapsed().as_micros() as u64),
                
                batch: None,
                },
                Err(e) => SqlResponse::error(format!("transaction begin failed: {e}")),
            }
        }
        "commit" | "rollback" => {
            let txn_id = match sql_request.transaction_id.as_deref() {
                Some(id) => id,
                None => {
                    return SqlResponse::error(format!(
                        "{kind} must carry transaction_id (the id returned by BEGIN when the transaction started)"
                    ));
                }
            };
            // 取出 context 并执行 COMMIT/ROLLBACK SQL（让 DataFusion 提交/回滚其事务状态）
            match registry.get(txn_id) {
                Some(ctx) => {
                    let outcome = ctx.sql(&sql_request.sql).await;
                    // 无论 DataFusion 执行结果如何，都注销注册表条目（释放 context）
                    registry.remove(txn_id);
                    match outcome {
                        Ok(_batches) => SqlResponse {
                            success: true,
                            rows: vec![],
                            message: Some(format!(
                                "transaction {kind} completed (txn_id={txn_id})"
                            )),
                            execution_time_us: Some(start.elapsed().as_micros() as u64),
                        
                        batch: None,
                        },
                        Err(e) => SqlResponse::error(format!(
                            "DataFusion error during transaction {kind} (context already dropped): {e}"
                        )),
                    }
                }
                None => SqlResponse::error(format!(
                    "transaction_id={txn_id} does not exist or has timed out (please BEGIN again)"
                )),
            }
        }
        _ => SqlResponse::error(format!("unknown transaction control statement: {kind}")),
    }
}

/// 在已存在的跨请求事务内执行 SQL（复用注册表里的 context）。
#[cfg(feature = "datafusion-integration")]
async fn execute_in_txn(
    txn_id: &str,
    sql: &str,
    db: &Arc<PksDb>,
    start: std::time::Instant,
) -> SqlResponse {
    let registry = crate::datafusion::txn_session_registry::registry_for(db);
    match registry.get(txn_id) {
        Some(ctx) => {
            // 事务路径同身份感知：scope 内（HTTP 入口）即 enforcing，直调宽松。
            let mut router = crate::datafusion::PksSqlRouter::with_context(Arc::clone(db), ctx);
            if crate::auth::current_principal().is_some() {
                router = router.with_rbac_enforced();
            }
            match router.execute_rows(sql).await {
                Ok(rows) => SqlResponse {
                    success: true,
                    rows,
                    message: Some(format!("(executed in transaction {txn_id})")),
                    execution_time_us: Some(start.elapsed().as_micros() as u64),
                
                batch: None,
                },
                Err(e) => SqlResponse::error(format!("in-transaction execution failed: {e}")),
            }
        }
        None => SqlResponse::error(format!(
            "transaction_id={txn_id} does not exist or has timed out (please BEGIN again)"
        )),
    }
}
