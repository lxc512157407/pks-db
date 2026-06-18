//! DSQP 安全沙箱
//!
//! 为多租户 AI Agent 提供操作级安全控制：
//!   - 操作白名单：限制 Agent 可执行的操作类型
//!   - 表级权限：限制 Agent 可访问的表
//!   - 行级过滤：自动注入过滤条件（数据隔离）
//!   - 速率限制：防止 Agent 滥用
//!
//! 用法：
//! ```json
//! // 创建沙箱策略
//! {"operation": "create_sandbox", "data": {
//!   "agent_id": "agent-1",
//!   "allowed_operations": ["select", "insert", "recall"],
//!   "allowed_tables": ["agent_mem", "sessions"],
//!   "max_qps": 100
//! }}
//!
//! // 在沙箱中执行（自动检查权限）
//! {"operation": "select", "table": "agent_mem", "data": {"sandbox_id": "agent-1"}}
//! ```

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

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

/// 全局沙箱注册表
pub struct SandboxRegistry {
    sandboxes: HashMap<String, SandboxState>,
}

impl Default for SandboxRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SandboxRegistry {
    pub fn new() -> Self {
        SandboxRegistry {
            sandboxes: HashMap::new(),
        }
    }

    /// 注册沙箱策略
    pub fn register(&mut self, policy: SandboxPolicy) {
        self.sandboxes.insert(
            policy.agent_id.clone(),
            SandboxState {
                policy,
                query_count: 0,
                request_times: VecDeque::new(),
            },
        );
    }

    /// 检查操作是否被允许
    pub fn check(&mut self, agent_id: &str, operation: &str, table: &str) -> SandboxCheckResult {
        let state = match self.sandboxes.get_mut(agent_id) {
            Some(s) => s,
            None => {
                return SandboxCheckResult {
                    allowed: false,
                    reason: format!("未注册的 Agent: {}", agent_id),
                }
            }
        };

        // 检查操作白名单
        if !state.policy.allowed_operations.is_empty()
            && !state
                .policy
                .allowed_operations
                .contains(&operation.to_string())
        {
            return SandboxCheckResult {
                allowed: false,
                reason: format!("操作 '{}' 未在白名单中", operation),
            };
        }

        // 检查表级权限
        if !state.policy.allowed_tables.is_empty()
            && !state.policy.allowed_tables.contains(&table.to_string())
        {
            return SandboxCheckResult {
                allowed: false,
                reason: format!("表 '{}' 未授权访问", table),
            };
        }

        // 检查 QPS 限制
        // H70 修复：使用滑动窗口日志替代固定秒级重置，防止窗口边界允许 2×max_qps 请求
        if state.policy.max_qps > 0 {
            let now = Instant::now();
            let window = Duration::from_secs(1);

            // 移除窗口外的过期请求记录
            while let Some(&front) = state.request_times.front() {
                if now.duration_since(front) > window {
                    state.request_times.pop_front();
                } else {
                    break;
                }
            }

            // 检查当前窗口内请求数是否超限
            if state.request_times.len() as u64 >= state.policy.max_qps {
                return SandboxCheckResult {
                    allowed: false,
                    reason: format!("超过 QPS 限制 ({})", state.policy.max_qps),
                };
            }

            // 记录本次请求时间
            state.request_times.push_back(now);
        }

        state.query_count += 1;
        SandboxCheckResult {
            allowed: true,
            reason: "OK".into(),
        }
    }

    /// 获取沙箱策略
    pub fn get_policy(&self, agent_id: &str) -> Option<&SandboxPolicy> {
        self.sandboxes.get(agent_id).map(|s| &s.policy)
    }

    /// 移除沙箱
    pub fn unregister(&mut self, agent_id: &str) -> bool {
        self.sandboxes.remove(agent_id).is_some()
    }

    /// 列出所有沙箱
    pub fn list(&self) -> Vec<&SandboxPolicy> {
        self.sandboxes.values().map(|s| &s.policy).collect()
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_policy() -> SandboxPolicy {
        SandboxPolicy {
            agent_id: "agent-1".into(),
            allowed_operations: vec!["select".into(), "insert".into(), "recall".into()],
            allowed_tables: vec!["agent_mem".into(), "sessions".into()],
            max_qps: 0,
            row_filter: None,
        }
    }

    #[test]
    fn test_register_and_check_allowed() {
        let mut reg = SandboxRegistry::new();
        reg.register(test_policy());
        let result = reg.check("agent-1", "select", "agent_mem");
        assert!(result.allowed);
    }

    #[test]
    fn test_check_unregistered_agent() {
        let mut reg = SandboxRegistry::new();
        let result = reg.check("unknown", "select", "agent_mem");
        assert!(!result.allowed);
        assert!(result.reason.contains("未注册"));
    }

    #[test]
    fn test_check_disallowed_operation() {
        let mut reg = SandboxRegistry::new();
        reg.register(test_policy());
        let result = reg.check("agent-1", "delete", "agent_mem");
        assert!(!result.allowed);
        assert!(result.reason.contains("delete"));
    }

    #[test]
    fn test_check_disallowed_table() {
        let mut reg = SandboxRegistry::new();
        reg.register(test_policy());
        let result = reg.check("agent-1", "select", "secret_table");
        assert!(!result.allowed);
        assert!(result.reason.contains("secret_table"));
    }

    #[test]
    fn test_unregister() {
        let mut reg = SandboxRegistry::new();
        reg.register(test_policy());
        assert!(reg.unregister("agent-1"));
        assert!(!reg.unregister("agent-1"));
    }

    #[test]
    fn test_list_policies() {
        let mut reg = SandboxRegistry::new();
        reg.register(test_policy());
        reg.register(SandboxPolicy {
            agent_id: "agent-2".into(),
            allowed_operations: vec!["select".into()],
            allowed_tables: vec![],
            max_qps: 0,
            row_filter: None,
        });
        assert_eq!(reg.list().len(), 2);
    }

    #[test]
    fn test_empty_tables_allows_all() {
        let mut reg = SandboxRegistry::new();
        reg.register(SandboxPolicy {
            agent_id: "open".into(),
            allowed_operations: vec!["select".into()],
            allowed_tables: vec![], // empty = all allowed
            max_qps: 0,
            row_filter: None,
        });
        let result = reg.check("open", "select", "any_table");
        assert!(result.allowed);
    }

    #[test]
    fn test_empty_operations_allows_all() {
        let mut reg = SandboxRegistry::new();
        reg.register(SandboxPolicy {
            agent_id: "open".into(),
            allowed_operations: vec![], // empty = all allowed
            allowed_tables: vec![],
            max_qps: 0,
            row_filter: None,
        });
        let result = reg.check("open", "any_op", "any_table");
        assert!(result.allowed);
    }

    #[test]
    fn test_qps_limit() {
        let mut reg = SandboxRegistry::new();
        reg.register(SandboxPolicy {
            agent_id: "limited".into(),
            allowed_operations: vec![],
            allowed_tables: vec![],
            max_qps: 3,
            row_filter: None,
        });

        // 前3次应该通过
        for _ in 0..3 {
            let result = reg.check("limited", "select", "t");
            assert!(result.allowed);
        }

        // 第4次应该被限流
        let result = reg.check("limited", "select", "t");
        assert!(!result.allowed);
        assert!(result.reason.contains("QPS"));
    }

    #[test]
    fn test_query_count_tracking() {
        let mut reg = SandboxRegistry::new();
        reg.register(test_policy());
        reg.check("agent-1", "select", "agent_mem");
        reg.check("agent-1", "select", "agent_mem");
        let state = reg.sandboxes.get("agent-1").unwrap();
        assert_eq!(state.query_count, 2);
    }

    #[test]
    fn test_policy_serialize() {
        let policy = test_policy();
        let json_str = serde_json::to_string(&policy).unwrap();
        assert!(json_str.contains("agent-1"));
        assert!(json_str.contains("select"));
    }
}
