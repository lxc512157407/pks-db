//! 可观测性插件 trait — 指标收集和追踪的可插拔扩展
//!
//! 预留接口：metrics、tracing、logging 等可观测能力。
//! 当前为占位实现，Tier 1 不做具体逻辑。

use crate::plugin::registry::Plugin;

/// 可观测性插件接口
pub trait ObservabilityPlugin: Plugin {
    /// 观测提供者名称（如 "metrics"、"tracing"）
    fn observer_name(&self) -> &str;
}
