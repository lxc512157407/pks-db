//! 安全插件 trait — 国密算法和安全策略的可插拔扩展
//!
//! 当前实现：SmCryptoPlugin（SM2/SM3/SM4/SM9 国密算法）
//! 预留：SecurityPolicyPlugin（策略权限控制）

use crate::plugin::registry::{Plugin, PluginCategory};

/// 安全插件接口
pub trait SecurityPlugin: Plugin {
    /// 安全提供者名称（如 "sm_crypto"、"tls"）
    fn provider_name(&self) -> &str;
}

/// 国密算法插件实现（占位）
///
/// 当前国密实现在 crypto/ 模块，此插件作为注册入口。
pub struct SmCryptoPlugin;

impl Plugin for SmCryptoPlugin {
    fn name(&self) -> &str {
        "security:pks.sm_crypto"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 1, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Security
    }
}

impl SecurityPlugin for SmCryptoPlugin {
    fn provider_name(&self) -> &str {
        "sm_crypto"
    }
}

/// 安全策略插件（预留，Tier 2/3）
pub trait SecurityPolicyPlugin: Plugin {
    /// 策略名称
    fn policy_name(&self) -> &str;
}
