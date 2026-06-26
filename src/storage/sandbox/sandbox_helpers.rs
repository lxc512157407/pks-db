//! DSQP 安全沙箱 — 类型定义
//!
//! 从 sandbox.rs 提取的策略和状态类型，控制文件长度（铁律 2）。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::Instant;

/// 沙箱策略
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub agent_id: String,
    /// 允许的操作列表
    pub allowed_operations: Vec<String>,
    /// 允许访问的表列表（空 = 允许所有）
    pub allowed_tables: Vec<String>,
    /// 最大 QPS（0 = 无限制）
    pub max_qps: u64,
    /// 行级过滤条件（自动注入到查询中）
    pub row_filter: Option<Value>,
}

/// 沙箱状态
#[derive(Debug)]
pub struct SandboxState {
    pub policy: SandboxPolicy,
    pub query_count: u64,
    /// H70 修复：使用滑动窗口日志记录请求时间，替代固定秒级重置
    pub request_times: VecDeque<Instant>,
}

/// 沙箱检查结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxCheckResult {
    pub allowed: bool,
    pub reason: String,
}
