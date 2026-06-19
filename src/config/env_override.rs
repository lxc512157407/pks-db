//! 环境变量覆盖（铁律 20）
//!
//! 支持以 `PKS_<SECTION>_<FIELD>` 格式的环境变量覆盖 TOML 配置值。
//! 优先级：环境变量 > table 配置 > instance 配置 > global TOML > 默认值。
//!
//! 环境变量值非法时返回 PksError::ConfigError，不静默回退。
use crate::error::{PksError, PksResult};

use super::subconfigs::*;

/// 将 `PKS_<SECTION>_<FIELD>` 环境变量应用到配置
///
/// 仅覆盖已设置的环境变量，未设置的字段保持不变。
pub fn apply_env_overrides(config: &mut super::PksConfig) -> PksResult<()> {
    apply_bitcask_env(&mut config.bitcask)?;
    apply_hnsw_env(&mut config.hnsw)?;
    apply_bm25_env(&mut config.bm25)?;
    apply_semantic_cache_env(&mut config.semantic_cache)?;
    apply_security_env(&mut config.security)?;
    Ok(())
}

/// 读取 `PKS_<SECTION>_<FIELD>` 环境变量并解析为目标类型
fn read_env<T>(section: &str, field: &str) -> PksResult<Option<T>>
where
    T: std::str::FromStr,
    <T as std::str::FromStr>::Err: std::fmt::Display,
{
    let key = format!("PKS_{}_{}", section.to_uppercase(), field.to_uppercase());
    match std::env::var(&key) {
        Ok(val) => {
            let parsed = val.parse::<T>().map_err(|e| {
                PksError::ConfigError(format!("环境变量 {} 值 '{}' 解析失败: {}", key, val, e))
            })?;
            Ok(Some(parsed))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(PksError::ConfigError(format!(
            "环境变量 {} 包含非 Unicode 字符",
            key
        ))),
    }
}

fn apply_bitcask_env(cfg: &mut BitcaskConfig) -> PksResult<()> {
    if let Some(v) = read_env::<u64>("bitcask", "region_size_mb")? {
        cfg.region_size_mb = v;
    }
    if let Some(v) = read_env::<u64>("bitcask", "flush_interval_ms")? {
        cfg.flush_interval_ms = v;
    }
    if let Some(v) = read_env::<usize>("bitcask", "gc_threshold_regions")? {
        cfg.gc_threshold_regions = v;
    }
    if let Some(v) = read_env::<u64>("bitcask", "batch_buffer_kb")? {
        cfg.batch_buffer_kb = v;
    }
    Ok(())
}

fn apply_hnsw_env(cfg: &mut HnswConfig) -> PksResult<()> {
    if let Some(v) = read_env::<usize>("hnsw", "ef_search")? {
        cfg.ef_search = v;
    }
    if let Some(v) = read_env::<usize>("hnsw", "ef_construction")? {
        cfg.ef_construction = v;
    }
    if let Some(v) = read_env::<usize>("hnsw", "m")? {
        cfg.m = v;
    }
    Ok(())
}

fn apply_bm25_env(cfg: &mut Bm25Config) -> PksResult<()> {
    if let Some(v) = read_env::<f32>("bm25", "k1")? {
        cfg.k1 = v;
    }
    if let Some(v) = read_env::<f32>("bm25", "b")? {
        cfg.b = v;
    }
    Ok(())
}

fn apply_semantic_cache_env(cfg: &mut SemanticCacheConfig) -> PksResult<()> {
    if let Some(v) = read_env::<usize>("semantic_cache", "max_entries")? {
        cfg.max_entries = v;
    }
    if let Some(v) = read_env::<f32>("semantic_cache", "similarity_threshold")? {
        cfg.similarity_threshold = v;
    }
    Ok(())
}

fn apply_security_env(cfg: &mut SecurityConfig) -> PksResult<()> {
    if let Some(v) = read_env::<String>("security", "tls_min_version")? {
        cfg.tls_min_version = v;
    }
    if let Some(v) = read_env::<bool>("security", "key_zeroize")? {
        cfg.key_zeroize = v;
    }
    Ok(())
}
