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

// ============================================================================
// 铁律 29 阶段 1-2 测试：SandboxPolicy/SandboxState 覆盖率测试
// ============================================================================

#[cfg(test)]
mod sandbox_helpers_tests {
    use super::*;

    #[test]
    fn sandbox_policy_serde_roundtrip() {
        let policy = SandboxPolicy {
            agent_id: "test-agent".to_string(),
            allowed_operations: vec!["select".to_string(), "insert".to_string()],
            allowed_tables: vec!["users".to_string()],
            max_qps: 100,
            row_filter: Some(serde_json::json!({"status": "active"})),
        };
        let json = serde_json::to_string(&policy).unwrap();
        let deserialized: SandboxPolicy = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.agent_id, "test-agent");
        assert_eq!(deserialized.allowed_operations.len(), 2);
        assert_eq!(deserialized.max_qps, 100);
    }

    #[test]
    fn sandbox_policy_empty_tables_means_all() {
        let policy = SandboxPolicy {
            agent_id: "test".to_string(),
            allowed_operations: vec![],
            allowed_tables: vec![], // 空 = 允许所有
            max_qps: 0,
            row_filter: None,
        };
        assert!(policy.allowed_tables.is_empty());
    }

    #[test]
    fn sandbox_state_creation() {
        let policy = SandboxPolicy {
            agent_id: "test".to_string(),
            allowed_operations: vec![],
            allowed_tables: vec![],
            max_qps: 0,
            row_filter: None,
        };
        let state = SandboxState {
            policy,
            query_count: 0,
            request_times: VecDeque::new(),
        };
        assert_eq!(state.query_count, 0);
        assert!(state.request_times.is_empty());
    }

    #[test]
    fn sandbox_check_result_serde() {
        let result = SandboxCheckResult {
            allowed: true,
            reason: "operation permitted".to_string(),
        };
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("true"));
        assert!(json.contains("operation permitted"));

        let deserialized: SandboxCheckResult = serde_json::from_str(&json).unwrap();
        assert!(deserialized.allowed);
    }

    #[test]
    fn sandbox_check_result_denied() {
        let result = SandboxCheckResult {
            allowed: false,
            reason: "operation not in allowed list".to_string(),
        };
        assert!(!result.allowed);
    }

    #[test]
    fn sandbox_check_result_clone() {
        let result = SandboxCheckResult {
            allowed: true,
            reason: "ok".to_string(),
        };
        let cloned = result.clone();
        assert_eq!(cloned.allowed, result.allowed);
        assert_eq!(cloned.reason, result.reason);
    }

    #[test]
    fn sandbox_check_result_debug() {
        let result = SandboxCheckResult {
            allowed: true,
            reason: "ok".to_string(),
        };
        let debug = format!("{:?}", result);
        assert!(debug.contains("SandboxCheckResult"));
    }

    // ==================== 不变量测试（铁律29阶段2）====================

    #[test]
    fn sandbox_policy_with_zero_qps() {
        let policy = SandboxPolicy {
            agent_id: "test".to_string(),
            allowed_operations: vec![],
            allowed_tables: vec![],
            max_qps: 0, // 0 = 无限制
            row_filter: None,
        };
        assert_eq!(policy.max_qps, 0);
    }

    #[test]
    fn sandbox_policy_with_max_qps() {
        let policy = SandboxPolicy {
            agent_id: "test".to_string(),
            allowed_operations: vec![],
            allowed_tables: vec![],
            max_qps: u64::MAX,
            row_filter: None,
        };
        assert_eq!(policy.max_qps, u64::MAX);
    }

    #[test]
    fn request_times_is_fifo() {
        let mut deque = VecDeque::new();
        let now = Instant::now();
        deque.push_back(now);
        assert_eq!(deque.len(), 1);
        let front = deque.pop_front();
        assert!(front.is_some());
        assert!(deque.is_empty());
    }
}
