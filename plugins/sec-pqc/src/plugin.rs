//! PqcPlugin：后量子密码学插件入口（Plan 17 §S17.2 骨架）
//!
//! 实现 [`Plugin`] + [`SecurityPlugin`] trait，注册名 `"security:pks.pqc"`。
//! 遵循 [Plan 18 §18.1.1 命名规范](../../plans/plan18.md)：
//! `<category>:<vendor>.<name>` 格式。

use pks_db::plugin::registry::{Plugin, PluginCategory};
use pks_db::plugin::security::SecurityPlugin;

/// 后量子密码学插件（骨架阶段：能力全部未实现，仅注册面）
///
/// Plan 17 时间线：S17.3 ML-KEM（2026-Q4）→ S17.4 ML-DSA（2027-Q1）→
/// S17.5 SM2MLKEM768（2027-Q2）。每个里程碑启动前必须重新评估
/// （Plan 17 §4.3 关键决策点），标准/生态变化即暂停并更新 Plan 17。
pub struct PqcPlugin;

impl Default for PqcPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl PqcPlugin {
    /// 创建 PQC 插件实例
    pub fn new() -> Self {
        Self
    }
}

impl Plugin for PqcPlugin {
    /// 插件唯一名称（Plan 18 三段式格式）
    fn name(&self) -> &str {
        "security:pks.pqc"
    }

    fn version(&self) -> (u32, u32, u32) {
        // 0.1.0：S17.2 骨架阶段（ML-KEM/ML-DSA/SM2MLKEM768 全部未实现）
        (0, 1, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Security
    }
}

impl SecurityPlugin for PqcPlugin {
    fn provider_name(&self) -> &str {
        "pqc"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// name() 符合 Plan 18 三段式命名规范：security:pks.pqc
    #[test]
    fn name_follows_plan18_naming_convention() {
        let plugin = PqcPlugin::new();
        assert_eq!(plugin.name(), "security:pks.pqc");
        assert!(plugin.name().starts_with("security:"));
        assert!(plugin.name().contains(":pks."));
    }

    /// version() 返回骨架阶段语义化版本 0.1.0
    #[test]
    fn version_is_semver() {
        let (major, minor, patch) = PqcPlugin::new().version();
        assert_eq!((major, minor, patch), (0, 1, 0));
    }

    /// category 必须是 Security
    #[test]
    fn category_is_security() {
        assert_eq!(PqcPlugin::new().category(), PluginCategory::Security);
    }

    /// provider_name 标识提供者
    #[test]
    fn provider_name_is_pqc() {
        assert_eq!(PqcPlugin::new().provider_name(), "pqc");
    }

    /// Default trait 等价于 new()
    #[test]
    fn default_equals_new() {
        assert_eq!(PqcPlugin::default().name(), PqcPlugin::new().name());
    }
}
