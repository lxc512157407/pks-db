/// plugin/protocol.rs 覆盖率驱动测试
///
/// 测试目标：
/// - DsqpProtocolPlugin::name() 返回 "protocol:pks.dsqp"
/// - DsqpProtocolPlugin::version() 返回 (0, 5, 0)
/// - DsqpProtocolPlugin::category() 返回 Protocol
/// - DsqpProtocolPlugin::protocol_name() 返回 "dsqp"
use pks_db::plugin::protocol::{DsqpProtocolPlugin, ProtocolPlugin};
use pks_db::plugin::registry::{Plugin, PluginCategory};

// ---------------------------------------------------------------------------
// Plugin trait 实现
// ---------------------------------------------------------------------------

#[test]
fn dsqp_plugin_name_is_protocol_colon_pks_dot_dsqp() {
    let plugin = DsqpProtocolPlugin;

    assert_eq!(
        plugin.name(),
        "protocol:pks.dsqp",
        "DSQP 插件名称必须为 protocol:pks.dsqp"
    );
}

#[test]
fn dsqp_plugin_version_is_0_5_0() {
    let plugin = DsqpProtocolPlugin;

    assert_eq!(plugin.version(), (0, 5, 0), "DSQP 插件版本应为 0.5.0");
}

#[test]
fn dsqp_plugin_category_is_protocol() {
    let plugin = DsqpProtocolPlugin;

    assert_eq!(
        plugin.category(),
        PluginCategory::Protocol,
        "DSQP 插件类别应为 Protocol"
    );
}

// ---------------------------------------------------------------------------
// ProtocolPlugin trait 实现
// ---------------------------------------------------------------------------

#[test]
fn dsqp_plugin_protocol_name_is_dsqp() {
    let plugin = DsqpProtocolPlugin;

    assert_eq!(
        plugin.protocol_name(),
        "dsqp",
        "DSQP 插件 protocol_name 应为 dsqp"
    );
}

// ---------------------------------------------------------------------------
// DsqpProtocolPlugin 是零大小类型
// ---------------------------------------------------------------------------

#[test]
fn dsqp_plugin_is_zst() {
    assert_eq!(
        std::mem::size_of::<DsqpProtocolPlugin>(),
        0,
        "DsqpProtocolPlugin 应为零大小类型"
    );
}

// ---------------------------------------------------------------------------
// ProtocolPlugin trait 是 Plugin 的 supertrait
// ---------------------------------------------------------------------------

#[test]
fn protocol_plugin_is_a_plugin() {
    // 验证 DsqpProtocolPlugin 同时满足 Plugin 和 ProtocolPlugin trait
    let plugin = DsqpProtocolPlugin;
    let _p: &dyn Plugin = &plugin;
    let _pp: &dyn ProtocolPlugin = &plugin;

    // 验证 Plugin 方法可直接调用
    assert_eq!(
        plugin.name(),
        "protocol:pks.dsqp",
        "name 应可通过 Plugin trait 调用"
    );
    assert_eq!(
        plugin.version(),
        (0, 5, 0),
        "version 应可通过 Plugin trait 调用"
    );
    assert_eq!(
        plugin.category(),
        PluginCategory::Protocol,
        "category 应可通过 Plugin trait 调用"
    );
}
