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

mod sandbox_helpers;

pub use sandbox_helpers::{SandboxCheckResult, SandboxPolicy, SandboxState};

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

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
                    reason: format!("unregistered agent: {}", agent_id),
                };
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
                reason: format!("operation '{}' not whitelisted", operation),
            };
        }

        // 检查表级权限
        if !state.policy.allowed_tables.is_empty()
            && !state.policy.allowed_tables.contains(&table.to_string())
        {
            return SandboxCheckResult {
                allowed: false,
                reason: format!("table '{}' not authorized for access", table),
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
                    reason: format!("QPS limit exceeded ({})", state.policy.max_qps),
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

    /// 测试可见：返回指定 Agent 的累计查询计数（铁律 16/17：迁移到 tests/ 后可访问）。
    #[doc(hidden)]
    pub fn query_count_of(&self, agent_id: &str) -> Option<u64> {
        self.sandboxes.get(agent_id).map(|s| s.query_count)
    }
}

#[cfg(test)]
mod sandbox_registry_tests {
    use super::*;

    fn policy(agent: &str, ops: &[&str], tables: &[&str], qps: u64) -> SandboxPolicy {
        SandboxPolicy {
            agent_id: agent.into(),
            allowed_operations: ops.iter().map(|s| s.to_string()).collect(),
            allowed_tables: tables.iter().map(|s| s.to_string()).collect(),
            max_qps: qps,
            row_filter: None,
        }
    }

    #[test]
    fn check_unregistered_agent_denied() {
        let mut reg = SandboxRegistry::new();
        let r = reg.check("ghost", "select", "t");
        assert!(!r.allowed);
        assert!(r.reason.contains("unregistered"));
    }

    #[test]
    fn check_operation_whitelist() {
        let mut reg = SandboxRegistry::new();
        reg.register(policy("a1", &["select"], &[], 0));
        assert!(reg.check("a1", "select", "any").allowed, "白名单内放行");
        let r = reg.check("a1", "delete", "any");
        assert!(!r.allowed && r.reason.contains("not whitelisted"));
    }

    #[test]
    fn check_empty_whitelist_allows_all() {
        // 空白名单 = 允许所有（空列表语义）
        let mut reg = SandboxRegistry::new();
        reg.register(policy("a1", &[], &[], 0));
        assert!(reg.check("a1", "anything", "any").allowed);
    }

    #[test]
    fn check_table_authorization() {
        let mut reg = SandboxRegistry::new();
        reg.register(policy("a1", &[], &["mem"], 0));
        assert!(reg.check("a1", "select", "mem").allowed);
        let r = reg.check("a1", "select", "secret");
        assert!(!r.allowed && r.reason.contains("not authorized"));
    }

    #[test]
    fn check_qps_sliding_window_limit() {
        // H70：滑动窗口——max_qps=2 时第 3 次连续请求被拒
        let mut reg = SandboxRegistry::new();
        reg.register(policy("a1", &[], &[], 2));
        assert!(reg.check("a1", "select", "t").allowed);
        assert!(reg.check("a1", "select", "t").allowed);
        let r = reg.check("a1", "select", "t");
        assert!(!r.allowed && r.reason.contains("QPS limit"));
        assert_eq!(reg.query_count_of("a1"), Some(2), "被拒请求不计数");
    }

    #[test]
    fn qps_zero_means_unlimited() {
        let mut reg = SandboxRegistry::new();
        reg.register(policy("a1", &[], &[], 0));
        for _ in 0..50 {
            assert!(reg.check("a1", "select", "t").allowed);
        }
    }

    #[test]
    fn get_unregister_list_lifecycle() {
        let mut reg = SandboxRegistry::new();
        reg.register(policy("a1", &["select"], &[], 0));
        reg.register(policy("a2", &["insert"], &[], 0));
        assert_eq!(reg.list().len(), 2);
        assert_eq!(reg.get_policy("a1").unwrap().allowed_operations, vec!["select".to_string()]);
        assert!(reg.unregister("a1"));
        assert!(!reg.unregister("a1"), "二次注销 false");
        assert!(reg.get_policy("a1").is_none());
        assert_eq!(reg.list().len(), 1);
    }

    #[test]
    fn reregister_resets_state() {
        let mut reg = SandboxRegistry::new();
        reg.register(policy("a1", &[], &[], 1));
        assert!(reg.check("a1", "select", "t").allowed);
        // 重新注册重置 QPS 窗口与计数
        reg.register(policy("a1", &[], &[], 1));
        assert_eq!(reg.query_count_of("a1"), Some(0));
        assert!(reg.check("a1", "select", "t").allowed);
    }
}
