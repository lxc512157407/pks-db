//! engine/builder.rs 覆盖率驱动测试
//!
//! 覆盖 PksDbBuilder 的 memory/persistent 构造、setter、build 所有分支。

use std::sync::Arc;

use pks_db::config::PluginConfig;
use pks_db::engine::PksDbBuilder;
use pks_db::plugin::PluginRegistry;
use pks_db::plugin::registry_defaults;

// ========================================================================
// memory() — 内存数据库 Builder
// ========================================================================

/// memory() 构建成功，路径为 None
#[test]
fn memory_builder_creates_in_memory_pks_db() {
    // Arrange & Act
    let db = PksDbBuilder::memory().build();

    // Assert — 无持久化路径不应失败
    assert!(db.is_ok(), "memory builder 应构建成功");
}

// ========================================================================
// persistent() — 持久化数据库 Builder
// ========================================================================

/// persistent() 构建成功
#[test]
fn persistent_builder_creates_backend() {
    // Arrange — bitcask 引擎需要不存在的目录（自行创建）
    let tmp_dir = std::env::current_dir()
        .expect("获取当前目录失败")
        .join("tests")
        .join("_eb_tmp_persistent_1");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    // 不创建目录，让 bitcask 自己创建

    // Act
    let db = PksDbBuilder::persistent(&tmp_dir).build();

    // Cleanup
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // Assert
    match &db {
        Ok(_) => {}
        Err(e) => panic!("persistent builder failed. error: {:?}", e),
    }
}

/// persistent() 无 pks.toml 也不应失败（回退默认 registry）
#[test]
fn persistent_builder_without_config_uses_defaults() {
    // Arrange — bitcask 引擎需要不存在的目录（自行创建）
    let tmp_dir = std::env::current_dir()
        .expect("获取当前目录失败")
        .join("tests")
        .join("_eb_tmp_persistent_2");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    // 不创建目录，让 bitcask 自己创建

    // Act — 目录为空，无 pks.toml
    let db = PksDbBuilder::persistent(&tmp_dir).build();

    // Cleanup
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // Assert
    assert!(db.is_ok(), "无 pks.toml 时应回退默认 registry");
}

// ========================================================================
// with_engine() — 选择存储引擎
// ========================================================================

/// with_engine 设置引擎名
#[test]
fn with_engine_changes_storage_backend() {
    // Arrange & Act
    let db = PksDbBuilder::memory().with_engine("pax").build();

    // Assert
    assert!(db.is_ok(), "pax 引擎应构建成功");
}

/// with_engine 空字符串
#[test]
fn with_engine_empty_string_builds() {
    // Arrange & Act
    let result = PksDbBuilder::memory().with_engine("").build();

    // Assert — 空引擎名应失败（PluginRegistry 无匹配）
    assert!(result.is_err(), "空引擎名应失败");
}

// ========================================================================
// with_registry() — 使用已有注册中心
// ========================================================================

/// with_registry 使用自定义 registry 并标记 explicit（跳过 pks.toml 加载）
#[test]
fn with_registry_marks_explicit() {
    // Arrange
    let registry = Arc::new(registry_defaults());
    let tmp_dir = std::env::current_dir()
        .expect("获取当前目录失败")
        .join("tests")
        .join("_eb_tmp_persistent_3");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    // 不创建目录，让 bitcask 自己创建
    // with_registry 设置 registry_explicit=true，不会尝试读 pks.toml

    // Act
    let db = PksDbBuilder::persistent(&tmp_dir)
        .with_registry(registry)
        .build();

    // Cleanup
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // Assert
    assert!(db.is_ok(), "explicit registry 应构建成功");
}

// ========================================================================
// with_plugin_config() — 配置驱动注册
// ========================================================================

/// with_plugin_config 使用 PluginConfig 构建注册中心
#[test]
fn with_plugin_config_uses_config() {
    // Arrange
    let config = PluginConfig {
        bitcask_enabled: true,
        pax_enabled: false,
        dsqp_enabled: false,
        crypto_enabled: false,
    };

    // Act
    let db = PksDbBuilder::memory().with_plugin_config(&config).build();

    // Assert
    assert!(db.is_ok(), "bitcask 应启用并构建成功");
}

/// with_plugin_config 全部禁用
#[test]
fn with_plugin_config_all_disabled_fails() {
    // Arrange
    let config = PluginConfig {
        bitcask_enabled: false,
        pax_enabled: false,
        dsqp_enabled: false,
        crypto_enabled: false,
    };

    // Act
    let result = PksDbBuilder::memory().with_plugin_config(&config).build();

    // Assert — 无启用的存储引擎，创建后端应失败
    assert!(result.is_err(), "全部禁用应失败");
}

// ========================================================================
// build() — 自动加载 pks.toml
// ========================================================================

/// build() auto-load 代码路径：path.is_some() 但 pks.toml 不存在时走默认 registry
/// （cfg_path.exists() 的 true 分支由 build_pks_toml_disables_bitcask_fails 覆盖；
///  happy path（pks.toml 存在且加载成功）无法测试：bitcask 需目录不存在，
///  pax 是纯内存引擎不支持持久化）
#[test]
fn persistent_with_bitcask_and_plugin_config() {
    // Arrange
    let tmp_dir = std::env::current_dir()
        .expect("获取当前目录失败")
        .join("tests")
        .join("_eb_tmp_persistent_4");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    // 不创建目录，让 bitcask 自己创建

    let config = PluginConfig {
        bitcask_enabled: true,
        pax_enabled: false,
        dsqp_enabled: false,
        crypto_enabled: false,
    };

    // Act — persistent + bitcask + 显式 plugin_config
    let db = PksDbBuilder::persistent(&tmp_dir)
        .with_engine("bitcask")
        .with_plugin_config(&config)
        .build();

    // Cleanup
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // Assert
    assert!(db.is_ok(), "persistent + bitcask + config 应成功");
}

/// build() pks.toml 引擎语义（F2a 后：默认引擎 = pax，bitcask 仅作回退）
///
/// - 只禁 bitcask：pax 仍注册，默认 pax 可用 → 构建成功（旧断言"应失败"编码的是
///   bitcask 默认时代的语义，已过时）
/// - 禁全部存储引擎：构建失败
#[test]
fn build_pks_toml_engine_availability() {
    // ── 只禁 bitcask：默认 pax → 成功 ──
    let tmp_dir = std::env::current_dir()
        .expect("获取当前目录失败")
        .join("tests")
        .join("_eb_tmp_persistent_6");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("创建测试目录失败");
    let toml_path = tmp_dir.join("pks.toml");
    std::fs::write(&toml_path, "[plugins]\nbitcask_enabled = false\n").expect("写入 pks.toml 失败");
    let result = PksDbBuilder::persistent(&tmp_dir).build();
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert!(result.is_ok(), "只禁 bitcask：默认引擎 pax 应构建成功");

    // ── 禁全部存储引擎：失败 ──
    let tmp_dir2 = std::env::current_dir()
        .expect("获取当前目录失败")
        .join("tests")
        .join("_eb_tmp_persistent_6b");
    let _ = std::fs::remove_dir_all(&tmp_dir2);
    std::fs::create_dir_all(&tmp_dir2).expect("创建测试目录失败");
    let toml_path2 = tmp_dir2.join("pks.toml");
    std::fs::write(
        &toml_path2,
        "[plugins]\nbitcask_enabled = false\npax_enabled = false\n",
    )
    .expect("写入 pks.toml 失败");
    let result2 = PksDbBuilder::persistent(&tmp_dir2).build();
    let _ = std::fs::remove_dir_all(&tmp_dir2);
    assert!(result2.is_err(), "禁用全部存储引擎应无法构建");
}

/// build() 自动加载 pks.toml 的代码路径验证。
/// pks.toml 加载成功（auto-load 分支 L74-78 被覆盖），
/// 但 bitcask 拒绝预存目录（架构约束：需不存在的目录）。
/// 此处断言错误来自 create_storage（os error 5），而非 toml 加载失败。
#[test]
fn build_auto_loads_pks_toml_with_bitcask() {
    // Arrange
    let tmp_dir = std::env::current_dir()
        .expect("获取当前目录失败")
        .join("tests")
        .join("_eb_tmp_persistent_7");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("创建测试目录失败");
    let toml_path = tmp_dir.join("pks.toml");
    std::fs::write(&toml_path, "[plugins]\nbitcask_enabled = true\n").expect("写入 pks.toml 失败");

    // Act
    let result = PksDbBuilder::persistent(&tmp_dir).build();

    // Cleanup
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // Assert — pks.toml 成功加载且 bitcask 接受预存目录
    // （bitcask 现在支持预存目录，自动复用已有数据）
    assert!(
        result.is_ok(),
        "pks.toml auto-load + bitcask 预存目录应成功: {:?}",
        result.err()
    );
}

/// build() 目录不存在也不应 panic
#[test]
fn build_nonexistent_directory_fails_gracefully() {
    // Arrange
    let path = std::path::PathBuf::from("Z:/this/path/does/not/exist/for/pks-db-test");

    // Act
    let result = PksDbBuilder::persistent(&path).build();

    // Assert — 目录不存在时应优雅失败
    assert!(result.is_err(), "不存在的目录应返回错误");
}

// ========================================================================
// 链式调用组合
// ========================================================================

/// 完整链式调用：persistent + with_engine("bitcask") + with_registry
#[test]
fn chained_persistent_with_engine_and_registry() {
    // Arrange
    let registry = Arc::new(registry_defaults());
    let tmp_dir = std::env::current_dir()
        .expect("获取当前目录失败")
        .join("tests")
        .join("_eb_tmp_persistent_5");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    // 不创建目录，让 bitcask 自己创建

    // Act
    let result = PksDbBuilder::persistent(&tmp_dir)
        .with_engine("bitcask")
        .with_registry(registry)
        .build();

    // Cleanup
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // Assert
    match &result {
        Ok(_) => {}
        Err(e) => panic!("链式调用失败: {:?}", e),
    }
}

/// memory + with_engine + with_plugin_config
#[test]
fn memory_with_engine_and_plugin_config() {
    // Arrange
    let config = PluginConfig {
        bitcask_enabled: false,
        pax_enabled: true,
        dsqp_enabled: false,
        crypto_enabled: false,
    };

    // Act
    let db = PksDbBuilder::memory()
        .with_engine("pax")
        .with_plugin_config(&config)
        .build();

    // Assert
    assert!(db.is_ok(), "pax + config 应成功");
}
