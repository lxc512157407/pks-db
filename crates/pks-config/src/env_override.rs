//! 环境变量覆盖（铁律 20）
//!
//! 支持以 `PKS_<SECTION>_<FIELD>` 格式的环境变量覆盖 TOML 配置值。
//! 优先级：环境变量 > table 配置 > instance 配置 > global TOML > 默认值。
//!
//! 环境变量值非法时返回 PksError::ConfigError，不静默回退。
//!
//! 【架构设计】
//! 使用可注入的 `EnvReader` trait 封装环境变量读取，正式代码传 `StdEnv`（读
//! `std::env::var`），测试代码传 `MockEnv`（纯内存 HashMap）。这样测试完全不
//! 碰真实环境变量，天然并行安全，无需 serial_test crate。
use crate::error::{PksError, PksResult};
use pks_common::types::DistanceMetric;

use super::subconfigs::*;

/// 可注入的环境变量读取 trait（铁律 20 架构化设计）
///
/// - 正式运行：使用 [`StdEnv`]，内部调用 `std::env::var()`
/// - 单元/集成测试：使用 MockEnv（HashMap），完全不碰全局环境变量
///
/// 这样设计的好处：测试天然并行安全，无需 serial_test 序列化宏。
pub trait EnvReader {
    /// 读取指定环境变量，返回 `None` 表示变量不存在
    fn get_var(&self, key: &str) -> Option<String>;
}

/// 正式运行使用的环境变量读取器，直接调用 `std::env::var`
pub struct StdEnv;

impl EnvReader for StdEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
}

/// 将 `PKS_<SECTION>_<FIELD>` 环境变量应用到配置（正式入口，使用 [`StdEnv`]）
///
/// 仅覆盖已设置的环境变量，未设置的字段保持不变。
pub fn apply_env_overrides(config: &mut super::PksConfig) -> PksResult<()> {
    apply_env_overrides_with(config, &StdEnv)
}

/// 将 `PKS_<SECTION>_<FIELD>` 环境变量应用到配置（可注入 `EnvReader` 版本）
///
/// 测试时传 `MockEnv` 即可完全隔离全局环境变量，实现并行测试。
pub fn apply_env_overrides_with<R: EnvReader>(
    config: &mut super::PksConfig,
    env: &R,
) -> PksResult<()> {
    apply_bitcask_env(&mut config.bitcask, env)?;
    apply_hnsw_env(&mut config.hnsw, env)?;
    apply_bm25_env(&mut config.bm25, env)?;
    apply_semantic_cache_env(&mut config.semantic_cache, env)?;
    apply_security_env(&mut config.security, env)?;
    // B57: 补齐 LearningConfig 和 PluginConfig 的环境变量覆盖
    apply_learning_env(&mut config.learning, env)?;
    apply_plugin_env(&mut config.plugins, env)?;
    Ok(())
}

/// 读取 `PKS_<SECTION>_<FIELD>` 环境变量并解析为目标类型
///
/// 通过 `EnvReader` trait 读取，正式代码传 `StdEnv`，测试传 `MockEnv`。
fn read_env<T, R: EnvReader>(env: &R, section: &str, field: &str) -> PksResult<Option<T>>
where
    T: std::str::FromStr,
    <T as std::str::FromStr>::Err: std::fmt::Display,
{
    let key = format!("PKS_{}_{}", section.to_uppercase(), field.to_uppercase());
    match env.get_var(&key) {
        Some(val) => {
            let parsed = val
                .parse::<T>()
                .map_err(|e| PksError::ConfigError(format!("env var {} value {:?} parse failed: {}", key, val, e)))?;
            Ok(Some(parsed))
        }
        None => Ok(None),
    }
}

fn apply_bitcask_env<R: EnvReader>(cfg: &mut BitcaskConfig, env: &R) -> PksResult<()> {
    if let Some(v) = read_env::<_, R>(env, "bitcask", "region_size_mb")? {
        cfg.region_size_mb = v;
    }
    if let Some(v) = read_env::<_, R>(env, "bitcask", "flush_interval_ms")? {
        cfg.flush_interval_ms = v;
    }
    if let Some(v) = read_env::<_, R>(env, "bitcask", "gc_threshold_regions")? {
        cfg.gc_threshold_regions = v;
    }
    if let Some(v) = read_env::<_, R>(env, "bitcask", "batch_buffer_kb")? {
        cfg.batch_buffer_kb = v;
    }
    // 🟠-24：加密配置环境变量覆盖（PKS_BITCASK_ENABLE_ENCRYPTION / PKS_BITCASK_CRYPTO_PROVIDER）
    if let Some(v) = read_env::<bool, R>(env, "bitcask", "enable_encryption")? {
        cfg.enable_encryption = v;
    }
    if let Some(v) = read_env::<String, R>(env, "bitcask", "crypto_provider")? {
        cfg.crypto_provider = v;
    }
    if let Some(v) = read_env::<bool, R>(env, "bitcask", "enable_compression")? {
        cfg.enable_compression = v;
    }
    Ok(())
}

fn apply_hnsw_env<R: EnvReader>(cfg: &mut HnswConfig, env: &R) -> PksResult<()> {
    if let Some(v) = read_env::<_, R>(env, "hnsw", "ef_search")? {
        cfg.ef_search = v;
    }
    if let Some(v) = read_env::<_, R>(env, "hnsw", "ef_construction")? {
        cfg.ef_construction = v;
    }
    if let Some(v) = read_env::<_, R>(env, "hnsw", "m")? {
        cfg.m = v;
    }
    // B57: 补齐遗漏字段
    if let Some(v) = read_env::<_, R>(env, "hnsw", "m0")? {
        cfg.m0 = v;
    }
    if let Some(v) = read_env::<_, R>(env, "hnsw", "level_mult")? {
        cfg.level_mult = v;
    }
    if let Some(v) = read_env::<_, R>(env, "hnsw", "dim")? {
        cfg.dim = v;
    }
    if let Some(v) = read_env::<_, R>(env, "hnsw", "pq_m")? {
        cfg.pq_m = v;
    }
    if let Some(v) = read_env::<_, R>(env, "hnsw", "search_patience")? {
        cfg.search_patience = v;
    }
    // metric 枚举需要手动解析
    if let Some(v) = read_env::<String, R>(env, "hnsw", "metric")? {
        cfg.metric = match v.to_lowercase().as_str() {
            "cosine" => DistanceMetric::Cosine,
            "l2" | "euclidean" => DistanceMetric::L2,
            "inner_product" | "innerproduct" | "dot" => DistanceMetric::InnerProduct,
            _ => {
                return Err(PksError::ConfigError(pks_common::i18n::msg(
                    "env PKS_HNSW_METRIC value '{0}' invalid; options: cosine/l2/inner_product",
                    &[&v],
                )));
            }
        };
    }
    Ok(())
}

fn apply_bm25_env<R: EnvReader>(cfg: &mut Bm25Config, env: &R) -> PksResult<()> {
    if let Some(v) = read_env::<_, R>(env, "bm25", "k1")? {
        cfg.k1 = v;
    }
    if let Some(v) = read_env::<_, R>(env, "bm25", "b")? {
        cfg.b = v;
    }
    // B57: 补齐 delta 和 variant
    if let Some(v) = read_env::<_, R>(env, "bm25", "delta")? {
        cfg.delta = v;
    }
    if let Some(v) = read_env::<String, R>(env, "bm25", "variant")? {
        cfg.variant = match v.to_lowercase().as_str() {
            "classic" => Bm25Variant::Classic,
            "bm25l" => Bm25Variant::Bm25L,
            "bm25+" | "bm25plus" => Bm25Variant::Bm25Plus,
            _ => {
                return Err(PksError::ConfigError(pks_common::i18n::msg(
                    "env PKS_BM25_VARIANT value '{0}' invalid; options: classic/bm25l/bm25plus",
                    &[&v],
                )));
            }
        };
    }
    Ok(())
}

fn apply_semantic_cache_env<R: EnvReader>(cfg: &mut SemanticCacheConfig, env: &R) -> PksResult<()> {
    if let Some(v) = read_env::<_, R>(env, "semantic_cache", "max_entries")? {
        cfg.max_entries = v;
    }
    if let Some(v) = read_env::<_, R>(env, "semantic_cache", "similarity_threshold")? {
        cfg.similarity_threshold = v;
    }
    // B57: 补齐 7 个遗漏字段
    if let Some(v) = read_env::<_, R>(env, "semantic_cache", "default_ttl_secs")? {
        cfg.default_ttl_secs = v;
    }
    if let Some(v) = read_env::<_, R>(env, "semantic_cache", "learning_rate")? {
        cfg.learning_rate = v;
    }
    if let Some(v) = read_env::<_, R>(env, "semantic_cache", "initial_epsilon")? {
        cfg.initial_epsilon = v;
    }
    if let Some(v) = read_env::<_, R>(env, "semantic_cache", "epsilon_decay")? {
        cfg.epsilon_decay = v;
    }
    if let Some(v) = read_env::<_, R>(env, "semantic_cache", "min_epsilon")? {
        cfg.min_epsilon = v;
    }
    if let Some(v) = read_env::<_, R>(env, "semantic_cache", "reward_window")? {
        cfg.reward_window = v;
    }
    if let Some(v) = read_env::<String, R>(env, "semantic_cache", "metric")? {
        cfg.metric = match v.to_lowercase().as_str() {
            "cosine" => DistanceMetric::Cosine,
            "l2" | "euclidean" => DistanceMetric::L2,
            "inner_product" | "innerproduct" | "dot" => DistanceMetric::InnerProduct,
            _ => {
                return Err(PksError::ConfigError(pks_common::i18n::msg(
                    "env PKS_SEMANTIC_CACHE_METRIC value '{0}' invalid",
                    &[&v],
                )));
            }
        };
    }
    Ok(())
}

fn apply_security_env<R: EnvReader>(cfg: &mut SecurityConfig, env: &R) -> PksResult<()> {
    if let Some(v) = read_env::<String, R>(env, "security", "tls_min_version")? {
        cfg.tls_min_version = v;
    }
    if let Some(v) = read_env::<_, R>(env, "security", "key_zeroize")? {
        cfg.key_zeroize = v;
    }
    // B57: 补齐 actuate_whitelist
    // B75: 校验 actuate_whitelist 每个元素格式（防 shell 注入/路径遍历）。
    // 🟠-5（审计批次 03）：放宽允许字符集，新增 ':' '/' '@'。
    //
    // 背景：原校验仅允许字母/数字/_/-/. ，会拒绝合法的模块命名约定：
    //   - `http:module`（冒号分隔的协议:模块名，常见于 actuate webhook URL 中的 scheme）
    //   - `api/v1`（斜杠分隔的版本路径，RESTful 命名空间）
    //   - `notify@prod`（@ 分隔的实例标识，多环境区分）
    //
    // 安全考量：此处是格式预检（defense-in-depth），真正的安全边界在
    // `actuate.rs::validate_actuate_target`（拒绝 ; | & $ ` 换行 等 shell 元字符 +
    // 路径遍历 `..`）。此处仍拒绝空白字符（逗号是分隔符，空格在标识符中无意义）
    // 和常见 shell 危险字符，做到双层防护。允许 :/@ 不削弱安全性——这些字符
    // 在 shell 上下文中不是元字符（不会被 shell 解释为命令拼接/重定向）。
    if let Some(v) = read_env::<String, R>(env, "security", "actuate_whitelist")? {
        for item in v.split(',') {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !trimmed.chars().all(|c| {
                c.is_ascii_alphanumeric()
                    || c == '_'
                    || c == '-'
                    || c == '.'
                    || c == ':' // 模块命名空间分隔（如 http:module）
                    || c == '/' // 版本/路径分隔（如 api/v1）
                    || c == '@' // 实例/环境标识（如 notify@prod）
            }) {
                return Err(PksError::ConfigError(pks_common::i18n::msg(
                    "actuate_whitelist contains invalid element '{0}' (allowed: letters, digits, underscore, hyphen, dot, colon, slash, @)",
                    &[trimmed],
                )));
            }
        }
        cfg.actuate_whitelist = v;
    }
    // 默认行级安全模式（off/owner/strict；非法值 fail-loud 拒绝启动）
    if let Some(v) = read_env::<String, R>(env, "security", "rls_mode")? {
        if crate::auth::RlsMode::parse(&v).is_none() {
            return Err(PksError::ConfigError(pks_common::i18n::msg(
                "security.rls_mode invalid value '{0}' (valid: off | owner | strict)",
                &[&v],
            )));
        }
        cfg.rls_mode = v.to_ascii_lowercase();
    }
    Ok(())
}

/// B57: 自学习引擎环境变量覆盖（5 个学习率字段）
fn apply_learning_env<R: EnvReader>(cfg: &mut LearningConfig, env: &R) -> PksResult<()> {
    if let Some(v) = read_env::<_, R>(env, "learning", "unified_learning_rate")? {
        cfg.unified_learning_rate = v;
    }
    if let Some(v) = read_env::<_, R>(env, "learning", "litune_learning_rate")? {
        cfg.litune_learning_rate = v;
    }
    if let Some(v) = read_env::<_, R>(env, "learning", "transql_learning_rate")? {
        cfg.transql_learning_rate = v;
    }
    if let Some(v) = read_env::<_, R>(env, "learning", "gnn_learning_rate")? {
        cfg.gnn_learning_rate = v;
    }
    if let Some(v) = read_env::<_, R>(env, "learning", "cache_learning_rate")? {
        cfg.cache_learning_rate = v;
    }
    Ok(())
}

/// B57: 插件开关环境变量覆盖（4 个布尔字段）
fn apply_plugin_env<R: EnvReader>(cfg: &mut PluginConfig, env: &R) -> PksResult<()> {
    if let Some(v) = read_env::<_, R>(env, "plugin", "dsqp_enabled")? {
        cfg.dsqp_enabled = v;
    }
    if let Some(v) = read_env::<_, R>(env, "plugin", "bitcask_enabled")? {
        cfg.bitcask_enabled = v;
    }
    if let Some(v) = read_env::<_, R>(env, "plugin", "pax_enabled")? {
        cfg.pax_enabled = v;
    }
    if let Some(v) = read_env::<_, R>(env, "plugin", "crypto_enabled")? {
        cfg.crypto_enabled = v;
    }
    Ok(())
}
