/// DSQP v1.5 响应核心定义
///
/// 本文件仅保留 DsqpResponse 结构体定义、Default 实现以及
/// 最常用的 ok / err 构造方法。其余类型已按职责拆分到同目录下的
/// 兄弟模块中（response_error_code / response_error /
/// response_warning / response_batch / response_builders）。
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use crate::protocol_types::response_error::{DsqpError, DsqpSuggestion};
use crate::protocol_types::response_error_code::DsqpErrorCode;
use crate::protocol_types::response_warning::DsqpWarning;

// ========================================================================
// DSQP v1.5 Response
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsqpResponse {
    /// 响应状态: "success" | "error"
    pub status: String,
    pub data: Vec<HashMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub operation: String,
    pub table: String,
    // A58: 最新数据完整性哈希（国密 SM3）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity_hash: Option<String>,
    // ── 分页 ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u64>,
    // ── 错误 ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<DsqpErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<DsqpSuggestion>,
    // ── 警告 ──
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<DsqpWarning>,
    // ── explain / dry_run ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explain: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    // ── 追踪 (§10.3.11) ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    // ── 分页更多标记 ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
    // ── JOIN/结果集截断标记 ──
    // BATCH10-🟡-1: 当结果集因上限被截断时（如 JOIN 笛卡尔积保护），设为 true。
    // 客户端据此判断是否需要翻页或追加查询，避免误判"结果为空"。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    // ── 搜索模式（AI 原生智能降级）──
    // "hybrid" | "hybrid_auto_embed" | "text_only_fallback"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_mode: Option<String>,
    // ── 审计 Old/New Value（P0-2 等保审计）──
    // old_values: 变更前行数据（UPDATE/DELETE 有值，INSERT 为 None）
    // new_values: 变更后行数据（INSERT/UPDATE 有值，DELETE 为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_values: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_values: Option<Value>,
    // ── DSQP v1.6 意图闸门（§10.3.16，plan37 S1）──
    /// L2 影响预计算摘要（pending_confirmation 响应携带）：
    /// `{table, estimated_rows, reversibility, delete_mode}`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact: Option<Value>,
    /// 确认令牌：客户端原样放入 `meta.confirm_token` 重发同一请求。
    /// 按认证主体作用域隔离 + 绑定操作全值指纹（ADR-039）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_token: Option<String>,
    /// token 过期时刻（RFC 3339；默认 5 分钟 TTL）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    // ── DSQP v1.6 载荷协商（§10.3.16 变更日志 :1843，plan37 S4）──
    /// 回显请求方协商结果：`"arrow"`（None/json = 默认 JSON wire，零变化）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<String>,
    /// Arrow IPC stream 的 base64（仅 response_format="arrow" 时承载；
    /// 此时 `data` 为空数组——载荷改由本字段承载，见 plan37 S4 缺省设计）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_arrow: Option<String>,
    // ── DSQP v1.6 watch（§2.8 poll 增量游标）──
    /// poll 响应的最新事件游标：客户端下次 poll 作为 `since` 传入。
    /// 缺省（None）不序列化，非 watch 响应 wire 零变化。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_id: Option<u64>,
    // ── DSQP v1.6 变更响应（D3：rows_affected 一等字段）──
    /// 写操作影响的行数（insert/update/delete/upsert 成功响应携带；
    /// saga/pipeline 以 step_results 落账，不设本字段）。缺省不序列化，
    /// 读路径 wire 零变化。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows_affected: Option<u64>,
    // ── DSQP 版本协商回显（spec §10.3.3，plan35）──
    /// 服务端实际协议版本（仅请求显式声明 `protocol_version` 时回显——
    /// 协商驱动；未协商响应不含本字段，wire 零变化，golden 基线不动）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    /// 服务端支持的全操作清单（宏 `all_operation_names()` 派生——单一事实
    /// 源；仅版本协商响应携带）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_operations: Option<Vec<String>>,
}

// ===== 模块拆分（2026-09-26，自原 701 行单文件按层拆出）=====
// Default/构造方法
mod response_impl;

pub(crate) use response_impl::*;

#[cfg(test)]
mod response_constructor_tests;
