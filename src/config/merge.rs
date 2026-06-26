use super::PKS_CONFIG_VERSION;
/// PksConfig 默认值填充工具
///
/// 所有子配置已通过 `#[serde(default)]` 在反序列化时自动填充缺失字段，
/// 因此本模块仅需补全顶层 `version`（TOML 未指定时为 0）。
use super::PksConfig;

/// 填充缺失的默认值。
///
/// 所有子配置已通过 `#[serde(default)]` 自动填充，
/// 此函数仅补全顶层 version 字段（TOML 未指定时为 0），
/// 以保留合法零值（如 `bm25.b = 0.0`、`flush_interval_ms = 0`）。
pub fn fill_defaults(config: &mut PksConfig) {
    if config.version == 0 {
        config.version = PKS_CONFIG_VERSION;
    }
}
