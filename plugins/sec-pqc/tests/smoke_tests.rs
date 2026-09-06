//! pks-plugin-sec-pqc 冒烟测试（Plan 17 §S17.2 验收：crate 编译 + Plugin 可实例化）

use pks_db::plugin::registry::Plugin;
use pks_db::plugin::security::SecurityPlugin;
use pks_plugin_sec_pqc::PqcPlugin;

/// 插件可实例化且命名/分类符合契约（Plan 18 §18.1.1 三段式）
#[test]
fn plugin_instantiates_with_plan18_contract() {
    let plugin = PqcPlugin::new();
    assert_eq!(plugin.name(), "security:pks.pqc");
    assert_eq!(plugin.category(), pks_db::plugin::registry::PluginCategory::Security);
    assert_eq!(plugin.provider_name(), "pqc");
}

/// Plugin trait 对象可用（Send + Sync 约束，可注册进 PluginRegistry）
#[test]
fn plugin_trait_object_is_send_sync() {
    fn assert_send_sync<T: Send + Sync + 'static>() {}
    assert_send_sync::<PqcPlugin>();
}
