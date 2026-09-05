/// 审计状态与链校验（plan26 3.9：GET /api/audit/status + POST /api/audit/verify）
pub mod audit;
/// 认证端点（plan31 2.1）：POST /api/auth/login|logout、GET /api/auth/me。
/// 挂在 route_admin_api 统一鉴权门**之前**（login 用户没有全局 API Key）。
pub mod auth;
/// 认证类变更的 WAL 复制提交层（plan31 2.1）：多节点走 Raft、单节点分支直写。
pub mod auth_changes;
#[cfg(feature = "object-store")]
pub mod backup;
pub mod cluster;
/// Admin API 模块 — 为 Dashboard 提供 RESTful 管理接口
///
/// 设计原则：**DSQP/MCP 已暴露的能力不重复造轮子**。
/// 前端通过 POST `/dsqp` 或 POST `/mcp` 即可完成全部 76 个操作（CRUD/向量/图谱/记忆...）。
///
/// 本模块只提供 DSQP 无法覆盖的**聚合只读端点**：
///  - system:  /api/info, /api/health, /api/metrics（聚合多源数据为一次调用）
///  - config:  /api/config, /api/config/reload（配置管理非 DSQP 操作）
pub mod config;
/// 配置生效视图（plan26 3.1）：GET /api/config/effective。
pub mod config_effective;
/// 配置快照导出/导入与三层漂移对比（plan26 阶段 5）。
pub mod config_snapshot;
#[cfg(feature = "crypto-gm")]
pub mod crypto;
#[cfg(feature = "datafusion-integration")]
pub mod export;
/// GPU 状态与阈值（2026-09-05 pks-gpu 改 optional，随 gpu feature 门控）
#[cfg(feature = "gpu")]
pub mod gpu;
/// hook 挂载只读视图（plan26 3.8）：GET /api/hooks。
pub mod hooks;
#[cfg(feature = "datafusion-integration")]
pub mod import;
/// 速率限制视图（plan26 3.4：GET/PUT /api/limits）
pub mod limits;
#[cfg(feature = "datafusion-integration")]
pub mod migration;
/// 监控配置视图（plan26 3.5：GET/PUT /api/monitoring）
pub mod monitoring;
/// 角色管理（plan31 2.1）：GET/POST/PUT/DELETE /api/roles（B 类 admin 门）。
pub mod roles;
/// ER 图数据源（plan31 2.3）：GET /api/schema/relations（entity_graph + relation_graph 只读全图）。
pub mod schema;
/// 会话管理（plan26 3.7：GET/DELETE /api/sessions + sweep）
pub mod sessions;
/// 冷层/存储分层管理（stats 无 feature 要求；test 端点内部 object-store 门控）。
/// 模块级 cfg 与 backup 一致：parse_object_store_config 仅被 test handler 调用，
/// 关闭 object-store 时整体不编译可避免 dead_code。
#[cfg(feature = "object-store")]
pub mod storage;
pub mod system;
#[cfg(feature = "vector-search")]
pub mod transql;
/// 用户与凭证管理（plan31 2.1）：/api/users 与 /api/users/{id}/credentials（B 类 admin 门）。
pub mod users;
/// WAL/攒批窗口热调（plan26 3.6：GET/PUT /api/wal）
pub mod wal;

/// 构建成功 JSON 响应
pub(crate) fn ok(data: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "success": true, "data": data })
}

/// 构建错误 JSON 响应
pub(crate) fn err(message: &str) -> serde_json::Value {
    serde_json::json!({ "success": false, "error": message })
}
