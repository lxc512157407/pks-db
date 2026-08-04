//! SQL 兼容插件 - HTTP Handler
//!
//! 处理 POST /sql 请求，复用现有HTTP服务框架。
//!
//! 启用 `datafusion-integration` 时走 [`PksSqlRouter`]（双路由 + 执行缓存 + DataFusion 兜底），
//! 否则退回 `SqlCompatPlugin`（仅 sqlparser 转译 DSQP）。

use crate::engine::PksDb;
use crate::sql_compat::{SqlRequest, SqlResponse};
use std::sync::Arc;

/// 处理 POST /sql 请求
///
/// 请求格式：{"sql": "SELECT * FROM users WHERE age > 18"}
/// 响应格式：SqlResponse JSON
pub async fn handle_sql_post(sql_request: SqlRequest, db: &Arc<PksDb>) -> SqlResponse {
    let start = std::time::Instant::now();

    // 启用 DataFusion 集成时：走双路由 + 缓存 + DataFusion 兜底
    #[cfg(feature = "datafusion-integration")]
    {
        let router = crate::datafusion::PksSqlRouter::new(Arc::clone(db));
        return match router.execute_rows(&sql_request.sql).await {
            Ok(rows) => SqlResponse {
                success: true,
                rows,
                message: None,
                execution_time_us: Some(start.elapsed().as_micros() as u64),
            },
            Err(e) => SqlResponse::error(format!("执行失败: {e}")),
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
