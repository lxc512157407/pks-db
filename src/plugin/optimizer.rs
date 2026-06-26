//! 查询优化器插件 trait
//!
//! 预留接口：查询优化策略的可插拔扩展。
//! 当前为占位实现，Tier 1 不做具体逻辑。

use crate::plugin::registry::Plugin;

/// 查询优化器插件接口
pub trait QueryOptimizerPlugin: Plugin {
    /// 优化器名称（如 "default"、"cost_based"）
    fn optimizer_name(&self) -> &str;
}
