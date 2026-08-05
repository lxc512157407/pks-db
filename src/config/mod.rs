/// PKS-DB 统一配置系统
///
/// 提供 PksConfig 结构体、ConfigHierarchy 分层查找、TOML 加载/导出。
/// 配置查找顺序：table > instance > global，满足 Plan 1 的 S5.25-S5.26。
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::error::{PksError, PksResult};
use crate::storage::auto_embed::EmbedGlobalConfig;

pub mod env_override;
mod cluster;
mod hierarchy;
mod merge;
mod r#override;
mod override_types;
mod subconfigs;

pub use cluster::{ClusterConfigSection, ClusterMode};
pub use hierarchy::ConfigHierarchy;
pub use r#override::{
    BitcaskConfigOverride, Bm25ConfigOverride, ConfigOverride, HnswConfigOverride,
    LearningConfigOverride, PluginConfigOverride, SecurityConfigOverride,
    SemanticCacheConfigOverride,
};
pub use subconfigs::*;

/// 配置版本号，用于迁移校验
pub const PKS_CONFIG_VERSION: u32 = 1;

/// PKS-DB 全局统一配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PksConfig {
    /// 配置版本
    pub version: u32,
    /// Bitcask 存储引擎配置
    pub bitcask: BitcaskConfig,
    /// HNSW 向量索引配置
    pub hnsw: HnswConfig,
    /// BM25 全文检索配置
    pub bm25: Bm25Config,
    /// 语义缓存配置
    pub semantic_cache: SemanticCacheConfig,
    /// 自学习引擎配置
    pub learning: LearningConfig,
    /// 安全配置
    pub security: SecurityConfig,
    /// 插件开关配置
    pub plugins: PluginConfig,
    /// 自动向量化配置（AI 原生核心功能）
    pub embed: EmbedGlobalConfig,
    /// 审计日志配置（🟠-2：可配置文件持久化，默认禁用）
    pub audit: AuditConfig,
    /// 分布式集群配置（`[cluster]` 段，默认禁用=单机纯引擎模式）
    pub cluster: ClusterConfigSection,
    /// 存储后端配置（`[storage]` 段，控制冷层位置无关）
    pub storage: StorageConfig,
}

impl Default for PksConfig {
    fn default() -> Self {
        Self {
            version: PKS_CONFIG_VERSION,
            bitcask: BitcaskConfig::default(),
            hnsw: HnswConfig::default(),
            bm25: Bm25Config::default(),
            semantic_cache: SemanticCacheConfig::default(),
            learning: LearningConfig::default(),
            security: SecurityConfig::default(),
            plugins: PluginConfig::default(),
            embed: EmbedGlobalConfig::default(),
            audit: AuditConfig::default(),
            cluster: ClusterConfigSection::default(),
            storage: StorageConfig::default(),
        }
    }
}

impl PksConfig {
    /// 从 TOML 文件加载配置，缺失字段使用默认值填充，未知字段输出 Warning，
    /// 然后应用环境变量覆盖（铁律 20）。
    pub fn load<P: AsRef<Path>>(path: P) -> PksResult<Self> {
        let content = std::fs::read_to_string(path.as_ref())?;

        // 反序列化同时检测被忽略的未知字段（对标 PostgreSQL/TiKV 行为）
        // 错误直接通过 #[from] ConfigParse 传播，保留完整 source 链（铁律 19）
        let mut unused = Vec::new();
        let deserializer = toml::Deserializer::new(&content);
        let mut config: PksConfig =
            serde_ignored::deserialize(deserializer, |p| unused.push(p.to_string()))?;
        if !unused.is_empty() {
            eprintln!(
                "⚠️ 配置文件 {:?} 中存在未知字段（已忽略，不阻止启动）: {}",
                path.as_ref(),
                unused.join(", ")
            );
        }

        merge::fill_defaults(&mut config);
        env_override::apply_env_overrides(&mut config)?;
        Ok(config)
    }

    /// 导出当前配置到 TOML 文件
    pub fn save<P: AsRef<Path>>(&self, path: P) -> PksResult<()> {
        // 错误通过 #[from] ConfigSerialize 传播，保留完整 source 链（铁律 19）
        let content = toml::to_string_pretty(self)?;
        // 审计 10 🟠-3：原 std::fs::write 无 fsync，断电配置丢。改用 atomic_write（write tmp→fsync→rename→fsync 父目录）
        crate::storage::io_util::pks_atomic_write(path.as_ref(), content.as_bytes())
            .map_err(|e| PksError::ConfigError(format!("配置写入失败: {}", e)))?;
        Ok(())
    }

    /// 校验配置合法性
    pub fn validate(&self) -> PksResult<()> {
        if self.version != PKS_CONFIG_VERSION {
            return Err(PksError::ConfigError(format!(
                "不支持的配置版本: {}，期望: {}",
                self.version, PKS_CONFIG_VERSION
            )));
        }
        if self.bitcask.region_size_mb == 0 {
            return Err(PksError::ConfigError(
                "bitcask.region_size_mb 必须大于 0".to_string(),
            ));
        }
        // B121: 配置项上限约束，防止超大值导致资源耗尽
        if self.bitcask.region_size_mb > 4096 {
            return Err(PksError::ConfigError(format!(
                "bitcask.region_size_mb={} 超出上限 4096",
                self.bitcask.region_size_mb
            )));
        }
        if self.hnsw.m == 0 {
            return Err(PksError::ConfigError("hnsw.m 必须大于 0".to_string()));
        }
        if self.hnsw.m > 512 {
            return Err(PksError::ConfigError(format!(
                "hnsw.m={} 超出上限 512（内存消耗过大）",
                self.hnsw.m
            )));
        }
        if self.bm25.k1 <= 0.0 {
            return Err(PksError::ConfigError("bm25.k1 必须大于 0".to_string()));
        }
        if !(0.0..=1.0).contains(&self.bm25.b) {
            return Err(PksError::ConfigError(
                "bm25.b 必须在 [0, 1] 范围内".to_string(),
            ));
        }
        if self.semantic_cache.max_entries == 0 {
            return Err(PksError::ConfigError(
                "semantic_cache.max_entries 必须大于 0".to_string(),
            ));
        }
        if self.semantic_cache.max_entries > 1_000_000 {
            return Err(PksError::ConfigError(format!(
                "semantic_cache.max_entries={} 超出上限 1000000（内存消耗过大）",
                self.semantic_cache.max_entries
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod config_boundary_tests;

#[cfg(test)]
mod config_cli_boundary_tests;

#[cfg(test)]
mod config_hierarchy_tests;

#[cfg(test)]
mod config_migration_tests;

#[cfg(test)]
mod round26_config_boundary_tests;
