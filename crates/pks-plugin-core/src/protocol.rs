//! 协议插件 trait — DSQP 协议实现的抽象接口
//!
//! 所有协议实现（DSQP v0.5、未来可能的 SQL/GraphQL 等）
//! 均需实现此 trait，由 PluginRegistry 统一管理。

use crate::registry::{Plugin, PluginCategory};

/// 协议插件接口
///
/// 定义协议层的核心能力：请求解析、校验、响应构建。
/// 当前实现：DsqpProtocolPlugin（DSQP v0.5）
pub trait ProtocolPlugin: Plugin {
    /// 协议名称（如 "dsqp"、"sql"）
    fn protocol_name(&self) -> &str;
}

/// DSQP 协议插件实现（占位）
///
/// 当前 DSQP 协议逻辑分散在 protocol/ 和 executor/ 中，
/// 此插件作为注册入口，未来可逐步将协议逻辑收拢。
pub struct DsqpProtocolPlugin;

impl Plugin for DsqpProtocolPlugin {
    fn name(&self) -> &str {
        "protocol:pks.dsqp"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 5, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Protocol
    }
}

impl ProtocolPlugin for DsqpProtocolPlugin {
    fn protocol_name(&self) -> &str {
        "dsqp"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DsqpProtocolPlugin 基础契约
    #[test]
    fn dsqp_protocol_plugin_contract() {
        let plugin = DsqpProtocolPlugin;
        assert_eq!(plugin.name(), "protocol:pks.dsqp");
        assert_eq!(plugin.version(), (0, 5, 0));
        assert_eq!(plugin.category(), PluginCategory::Protocol);
        assert_eq!(plugin.protocol_name(), "dsqp");
        // 铁律 25 格式自证
        assert!(crate::types::is_valid_plugin_name(plugin.name()));
    }
}
