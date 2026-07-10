//! SQL 兼容插件 - HTTP Handler
//!
//! 处理 POST /sql 请求，复用现有HTTP服务框架。

use crate::engine::PksDb;
use crate::sql_compat::{SqlRequest, SqlResponse};
use crate::sql_compat::SqlCompatPlugin;
use std::sync::Arc;

/// 处理 POST /sql 请求
///
/// 请求格式：{"sql": "SELECT * FROM users WHERE age > 18"}
/// 响应格式：SqlResponse JSON
pub async fn handle_sql_post(
    sql_request: SqlRequest,
    db: &Arc<PksDb>,
) -> SqlResponse {
    // 执行 SQL 查询
    let plugin = SqlCompatPlugin::new(Arc::clone(db));
    plugin.execute(&sql_request.sql).await
}
