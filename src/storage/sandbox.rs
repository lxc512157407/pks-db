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
