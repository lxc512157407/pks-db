//! 安全策略插件占位接口。
//!
//! Plan 5 只预留策略权限扩展点，不实现具体权限系统。

use crate::plugin::registry::Plugin;

/// 安全策略插件接口。
pub trait SecurityPolicyPlugin: Plugin {
    /// 策略名称。
    fn policy_name(&self) -> &str;
}
