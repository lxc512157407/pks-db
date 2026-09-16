//! 分布式追踪模块
//!
//! 提供查询级别的分布式追踪支持，用于性能分析和问题诊断

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 追踪上下文
#[derive(Debug, Clone)]
pub struct TraceContext {
    /// 追踪ID
    pub trace_id: String,
    /// 父级ID（可选，用于嵌套调用）
    pub parent_id: Option<String>,
    /// 开始时间（微秒）
    pub start_time_us: u64,
    /// 查询内容
    pub query: String,
    /// 标签
    pub tags: Vec<(String, String)>,
}

impl TraceContext {
    /// 创建新的追踪上下文
    pub fn new(query: String) -> Self {
        Self {
            trace_id: generate_trace_id(),
            parent_id: None,
            start_time_us: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros() as u64,
            query,
            tags: vec![],
        }
    }

    /// 添加标签
    pub fn with_tag(mut self, key: String, value: String) -> Self {
        self.tags.push((key, value));
        self
    }

    /// 创建子上下文
    pub fn child_context(&self, operation: String) -> Self {
        Self {
            trace_id: self.trace_id.clone(),
            parent_id: Some(self.trace_id.clone()),
            start_time_us: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros() as u64,
            query: operation,
            tags: vec![],
        }
    }

    /// 完成追踪（返回持续时间）
    pub fn complete(&self) -> u64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;

        now.saturating_sub(self.start_time_us)
    }
}

/// 分布式追踪器
pub struct QueryTracer {
    /// 追踪序列号
    trace_sequence: AtomicU64,
    /// 是否启用
    enabled: bool,
}

impl QueryTracer {
    /// 创建新的追踪器
    pub fn new() -> Self {
        Self {
            trace_sequence: AtomicU64::new(0),
            enabled: true,
        }
    }

    /// 创建追踪上下文（禁用时返回 None 避免无意义开销）
    pub fn create_context(&self, query: &str) -> Option<TraceContext> {
        if !self.enabled {
            return None;
        }
        self.trace_sequence.fetch_add(1, Ordering::Relaxed);
        Some(TraceContext::new(query.to_string()))
    }

    /// 启用追踪
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// 禁用追踪
    pub fn disable(&mut self) {
        self.enabled = false;
    }

    /// 是否启用
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}

impl Default for QueryTracer {
    fn default() -> Self {
        Self::new()
    }
}

/// 生成追踪ID（简化版本，使用时间戳+计数器）
fn generate_trace_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();

    let count = COUNTER.fetch_add(1, Ordering::Relaxed);

    format!("{}-{}", timestamp, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trace_context() {
        let context = TraceContext::new("SELECT * FROM users".to_string());

        assert!(!context.trace_id.is_empty());
        assert_eq!(context.parent_id, None);
        assert!(context.start_time_us > 0);
    }

    #[test]
    fn test_trace_context_with_tags() {
        let context = TraceContext::new("SELECT".to_string())
            .with_tag("user".to_string(), "admin".to_string())
            .with_tag("db".to_string(), "primary".to_string());

        assert_eq!(context.tags.len(), 2);
    }

    #[test]
    fn test_child_context() {
        let parent = TraceContext::new("SELECT * FROM users".to_string());
        let child = parent.child_context("Execute query".to_string());

        assert_eq!(child.trace_id, parent.trace_id);
        assert_eq!(child.parent_id, Some(parent.trace_id));
    }
}

#[cfg(test)]
mod tracer_tests {
    use super::*;

    #[test]
    fn context_new_has_trace_id_and_query() {
        let ctx = TraceContext::new("SELECT 1".into());
        assert!(!ctx.trace_id.is_empty());
        assert!(ctx.parent_id.is_none(), "根上下文无父");
        assert_eq!(ctx.query, "SELECT 1");
    }

    #[test]
    fn with_tag_chains() {
        let ctx = TraceContext::new("q".into())
            .with_tag("table".into(), "t1".into())
            .with_tag("op".into(), "select".into());
        assert_eq!(ctx.tags.len(), 2);
        assert_eq!(ctx.tags[0], ("table".into(), "t1".into()));
    }

    #[test]
    fn child_context_inherits_trace_id_sets_parent() {
        let parent = TraceContext::new("parent-query".into());
        let child = parent.child_context("child-op".into());
        assert_eq!(child.trace_id, parent.trace_id, "同一 trace 链");
        assert_eq!(child.parent_id, Some(parent.trace_id.clone()), "父指针指向父 trace_id");
        assert_eq!(child.query, "child-op");
    }

    #[test]
    fn complete_returns_nonnegative_duration() {
        let ctx = TraceContext::new("q".into());
        let us = ctx.complete();
        // 刚创建即 complete → 0 或极小正值（saturating 防回拨）
        assert!(us < 1_000_000, "微秒级合理：{us}");
    }

    #[test]
    fn tracer_enable_disable_gate() {
        let mut t = QueryTracer::new();
        assert!(t.is_enabled());
        assert!(t.create_context("q").is_some(), "启用时产上下文");

        t.disable();
        assert!(!t.is_enabled());
        assert!(t.create_context("q").is_none(), "禁用返回 None 避免开销");

        t.enable();
        assert!(t.create_context("q").is_some());
    }
}
