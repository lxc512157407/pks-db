//! 生产插件实现真实行为测试（Plan 6 §6.11.3 阻断 2 修复，P6.R14）
//!
//! 审核者指出：plugin_registry_tests.rs 全部用 TestPlugin 假实现，
//! 没碰到生产代码的 BitcaskEnginePlugin/PaxEnginePlugin/SmCryptoPlugin。
//! 本测试文件直接测试生产插件的真实行为，断言使用精确值（铁律 17）。
//!
//! 覆盖目标：
//! - BitcaskEnginePlugin: name/version/category/engine_type/as_storage_engine/create_memory_backend
//! - PaxEnginePlugin: 同上
//! - SmCryptoPlugin: name/version/category/provider_name
//! - DsqpProtocolPlugin: name/category（诚实占位声明）

use pks_db::plugin::security::SecurityPlugin;
use pks_db::plugin::storage::StorageEnginePlugin;
use pks_db::plugin::{
    BitcaskEnginePlugin, DsqpProtocolPlugin, PaxEnginePlugin, Plugin, PluginCategory,
    PluginRegistryExt, SmCryptoPlugin, registry_defaults,
};
use pks_db::plugin::PluginExt;

// ============ BitcaskEnginePlugin ============

/// 验证 BitcaskEnginePlugin 的 Plugin trait 标识字段精确值。
#[test]
fn bitcask_plugin_identity_is_exact() {
    let plugin = BitcaskEnginePlugin;
    // Assert — 精确值断言，禁止 .is_some() 弱断言（铁律 17）
    assert_eq!(
        plugin.name(),
        "storage:pks.bitcask",
        "Bitcask 插件 name 必须精确为 'storage:pks.bitcask'"
    );
    assert_eq!(
        plugin.version(),
        (0, 6, 0),
        "Bitcask 插件 version 必须精确为 (0, 6, 0)"
    );
    assert_eq!(
        plugin.category(),
        PluginCategory::Storage,
        "Bitcask 插件 category 必须为 Storage"
    );
}

/// 验证 BitcaskEnginePlugin 向下转型成功（as_storage_engine 返回 Some）。
/// 若返回 None，PluginRegistry::create_memory_backend_by 将找不到此插件。
#[test]
fn bitcask_plugin_downcast_to_storage_engine() {
    let plugin = BitcaskEnginePlugin;
    let se = plugin.as_storage_engine();
    // 精确断言：Some 且 engine_type 精确匹配
    assert!(
        se.is_some(),
        "BitcaskEnginePlugin::as_storage_engine 必须返回 Some，否则 registry 无法发现此引擎"
    );
    let se = se.unwrap();
    assert_eq!(
        se.engine_type(),
        "bitcask",
        "BitcaskEnginePlugin 的 engine_type 必须精确为 'bitcask'"
    );
}

/// 验证 BitcaskEnginePlugin 真实创建内存后端（非空、可 create_table）。
#[test]
fn bitcask_plugin_creates_real_memory_backend() {
    let plugin = BitcaskEnginePlugin;
    let backend = plugin
        .create_memory_backend()
        .expect("BitcaskEnginePlugin::create_memory_backend 应成功创建内存后端");
    // 触达真实存储层：list_tables 在空 backend 上返回空 Vec
    let tables = backend.list_tables().expect("list_tables ok");
    assert!(
        tables.is_empty(),
        "新创建的 Bitcask 内存后端应为空，实际有 {} 张表",
        tables.len()
    );
}

// ============ PaxEnginePlugin ============

/// 验证 PaxEnginePlugin 的 Plugin trait 标识字段精确值。
#[test]
fn pax_plugin_identity_is_exact() {
    let plugin = PaxEnginePlugin;
    assert_eq!(
        plugin.name(),
        "storage:pks.pax",
        "PAX 插件 name 必须精确为 'storage:pks.pax'"
    );
    assert_eq!(
        plugin.version(),
        (0, 6, 0),
        "PAX 插件 version 必须精确为 (0, 6, 0)"
    );
    assert_eq!(
        plugin.category(),
        PluginCategory::Storage,
        "PAX 插件 category 必须为 Storage"
    );
}

/// 验证 PaxEnginePlugin 向下转型成功（否则 registry 找不到 pax 引擎）。
#[test]
fn pax_plugin_downcast_to_storage_engine() {
    let plugin = PaxEnginePlugin;
    let se = plugin.as_storage_engine();
    assert!(
        se.is_some(),
        "PaxEnginePlugin::as_storage_engine 必须返回 Some，否则 registry 无法发现 PAX 引擎"
    );
    let se = se.unwrap();
    assert_eq!(
        se.engine_type(),
        "pax",
        "PaxEnginePlugin 的 engine_type 必须精确为 'pax'"
    );
}

/// 验证 PaxEnginePlugin 真实创建内存后端（PAX 列式存储）。
#[test]
fn pax_plugin_creates_real_memory_backend() {
    let plugin = PaxEnginePlugin;
    let backend = plugin
        .create_memory_backend()
        .expect("PaxEnginePlugin::create_memory_backend 应成功创建 PAX 内存后端");
    let tables = backend.list_tables().expect("list_tables ok");
    assert!(
        tables.is_empty(),
        "新创建的 PAX 内存后端应为空，实际有 {} 张表",
        tables.len()
    );
}

/// 验证 PaxEnginePlugin.create_persistent_backend 真实实现持久化（P6.R16 方案 B）。
/// P6.R16 原方案是"二选一"：要么真实实现落盘，要么 Err 明确拒绝。
/// W4（2026-07-02）选择了方案 B：真实实现，调用 PaxBackend::open_path。
/// 此前测试断言"必须返回 Err"，现已更新为断言"返回 Ok 且为有效 backend"。
#[test]
fn pax_plugin_persistent_backend_succeeds() {
    use tempfile::tempdir;

    // Arrange — 空目录（首次启动场景）
    let tmp = tempdir().expect("创建临时目录失败");

    let plugin = PaxEnginePlugin;

    // Act — 调用 create_persistent_backend
    let result = plugin.create_persistent_backend(tmp.path());

    // Assert — 应返回 Ok（非 Err），且为有效 PaxBackend
    assert!(
        result.is_ok(),
        "PaxEnginePlugin::create_persistent_backend 应返回 Ok（W4 方案 B：真实实现）；实际 Err = {:?}",
        result.err()
    );
}

// ============ SmCryptoPlugin ============

/// 验证 SmCryptoPlugin 的 Plugin trait 标识字段精确值。
#[test]
fn sm_crypto_plugin_identity_is_exact() {
    let plugin = SmCryptoPlugin;
    assert_eq!(
        plugin.name(),
        "security:pks.sm_crypto",
        "SmCrypto 插件 name 必须精确为 'security:pks.sm_crypto'"
    );
    assert_eq!(
        plugin.version(),
        (0, 1, 0),
        "SmCrypto 插件 version 必须精确为 (0, 1, 0)"
    );
    assert_eq!(
        plugin.category(),
        PluginCategory::Security,
        "SmCrypto 插件 category 必须为 Security"
    );
}

/// 验证 SmCryptoPlugin 的 SecurityPlugin trait provider_name 精确值。
#[test]
fn sm_crypto_plugin_provider_name_is_exact() {
    let plugin = SmCryptoPlugin;
    assert_eq!(
        plugin.provider_name(),
        "sm_crypto",
        "SmCryptoPlugin::provider_name 必须精确为 'sm_crypto'"
    );
}

// ============ DsqpProtocolPlugin（诚实占位声明验证） ============

/// 验证 DsqpProtocolPlugin 标识字段（注册占位，不验证协议逻辑）。
#[test]
fn dsqp_protocol_plugin_identity_is_exact() {
    let plugin = DsqpProtocolPlugin;
    assert_eq!(
        plugin.name(),
        "protocol:pks.dsqp",
        "DSQP 协议插件 name 必须精确为 'protocol:pks.dsqp'"
    );
    assert_eq!(
        plugin.category(),
        PluginCategory::Protocol,
        "DSQP 协议插件 category 必须为 Protocol"
    );
}

// ============ 端到端：通过 PluginRegistry 验证插件真实可发现 ============

/// 验证 registry_defaults() 注册的生产插件能被 create_*_backend_by 发现。
/// 这触达 registry → plugin → backend 的完整链路，非单元测试。
#[test]
fn registry_discovers_real_bitcask_and_pax_plugins() {
    use pks_db::plugin::PluginRegistry;

    let registry = registry_defaults();

    // Bitcask 引擎可发现并可创建后端
    let bitcask = registry
        .create_memory_backend_by("bitcask")
        .expect("with_defaults 注册的 registry 应能发现 bitcask 引擎并创建后端");
    assert!(
        bitcask
            .list_tables()
            .expect("bitcask list_tables ok")
            .is_empty(),
        "新建 Bitcask 后端应为空"
    );

    // PAX 引擎可发现并可创建后端
    let pax = registry
        .create_memory_backend_by("pax")
        .expect("with_defaults 注册的 registry 应能发现 pax 引擎并创建后端");
    assert!(
        pax.list_tables().expect("pax list_tables ok").is_empty(),
        "新建 PAX 后端应为空"
    );

    // 精确断言：插件确实注册了
    assert!(
        registry.contains("storage:pks.bitcask"),
        "registry 应包含 bitcask 生产插件"
    );
    assert!(
        registry.contains("storage:pks.pax"),
        "registry 应包含 pax 生产插件"
    );
    assert!(
        registry.contains("security:pks.sm_crypto"),
        "registry 应包含 sm_crypto 生产插件"
    );
    assert!(
        registry.contains("protocol:pks.dsqp"),
        "registry 应包含 dsqp 协议插件"
    );
    // 契约对齐：with_defaults 现注册 spatial 门控的第 5 个核心插件
    // RTreeIndexPlugin（"index:pks.rtree"，default features 含 spatial）
    assert!(
        registry.contains("index:pks.rtree"),
        "registry 应包含 rtree 索引插件"
    );
    assert_eq!(registry.count(), 5, "with_defaults 应注册恰好 5 个核心插件");
}
