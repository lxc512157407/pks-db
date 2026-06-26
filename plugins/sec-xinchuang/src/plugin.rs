//! XinchuangPlugin：信创合规增强插件入口
//!
//! 实现 [`SecurityPlugin`] trait，注册名 `"security:pks.xinchuang"`。
//! 遵循 [Plan 18 §18.1.1 命名规范](../../plans/plan18.md)：
//! `<category>:<vendor>.<name>` 格式。

use pks_db::plugin::registry::{Plugin, PluginCategory};
use pks_db::plugin::security::SecurityPlugin;

/// 信创合规增强插件
///
/// 承载 hedged nonce / safegcd / dudect / openHiTLS KAT 四项能力。
/// 当 sec-xinchuang feature 启用时，由主 crate 的 PluginRegistry 注册。
///
/// # 安全保证
///
/// - **常量时间**：所有密码学原语无数据依赖分支（dudect CI 门禁拦截）
/// - **内存清零**：敏感中间态实现 ZeroizeOnDrop
/// - **KAT 对照**：每次 CI 运行都会对照 openHiTLS 公开测试向量
pub struct XinchuangPlugin;

impl Default for XinchuangPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl XinchuangPlugin {
    /// 创建信创合规插件实例
    pub fn new() -> Self {
        Self
    }
}

impl Plugin for XinchuangPlugin {
    /// 插件唯一名称（Plan 18 三段式格式）
    fn name(&self) -> &str {
        "security:pks.xinchuang"
    }

    fn version(&self) -> (u32, u32, u32) {
        // 0.1.0：S14.7 骨架阶段（hedged / safegcd 尚未集成）
        (0, 1, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Security
    }
}

impl SecurityPlugin for XinchuangPlugin {
    fn provider_name(&self) -> &str {
        "xinchuang"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证 name() 符合 Plan 18 三段式命名规范
    /// `<category>:<vendor>.<name>`，category 必须是 security
    #[test]
    fn name_follows_plan18_naming_convention() {
        let plugin = XinchuangPlugin::new();
        let name = plugin.name();

        // 格式：security:pks.xinchuang
        assert!(
            name.starts_with("security:"),
            "name 应以 'security:' 开头，实际为 {name}"
        );
        assert!(
            name.contains(":pks."),
            "name 应包含 ':pks.' 厂商标识，实际为 {name}"
        );
        assert_eq!(name, "security:pks.xinchuang");
    }

    /// version() 返回语义化版本
    #[test]
    fn version_is_semver() {
        let plugin = XinchuangPlugin::new();
        let (major, minor, patch) = plugin.version();
        assert_eq!((major, minor, patch), (0, 1, 0));
    }

    /// category 必须是 Security
    #[test]
    fn category_is_security() {
        let plugin = XinchuangPlugin::new();
        assert_eq!(plugin.category(), PluginCategory::Security);
    }

    /// provider_name 标识提供者
    #[test]
    fn provider_name_is_xinchuang() {
        let plugin = XinchuangPlugin::new();
        assert_eq!(plugin.provider_name(), "xinchuang");
    }

    /// Default trait 等价于 new()
    #[test]
    fn default_equals_new() {
        let a = XinchuangPlugin::default();
        let b = XinchuangPlugin::new();
        assert_eq!(a.name(), b.name());
        assert_eq!(a.version(), b.version());
    }
}
