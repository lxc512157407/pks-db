/// Admin API 模块 — 为 Dashboard 提供 RESTful 管理接口
///
/// 设计原则：**DSQP/MCP 已暴露的能力不重复造轮子**。
/// 前端通过 POST `/dsqp` 或 POST `/mcp` 即可完成全部 76 个操作（CRUD/向量/图谱/记忆...）。
///
/// 本模块只提供 DSQP 无法覆盖的**聚合只读端点**：
///  - system:  /api/info, /api/health, /api/metrics（聚合多源数据为一次调用）
///  - config:  /api/config, /api/config/reload（配置管理非 DSQP 操作）

pub mod config;
pub mod cluster;
#[cfg(feature = "crypto-gm")]
pub mod crypto;
pub mod gpu;
#[cfg(feature = "datafusion-integration")]
pub mod export;
#[cfg(feature = "datafusion-integration")]
pub mod import;
#[cfg(feature = "datafusion-integration")]
pub mod migration;
pub mod system;
#[cfg(feature = "object-store")]
pub mod backup;
#[cfg(feature = "vector-search")]
pub mod transql;

/// 构建成功 JSON 响应
pub(crate) fn ok(data: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "success": true, "data": data })
}

/// 构建错误 JSON 响应
pub(crate) fn err(message: &str) -> serde_json::Value {
    serde_json::json!({ "success": false, "error": message })
}