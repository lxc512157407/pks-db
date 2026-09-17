//! 存储契约配置与调优缓存（Plan34：破环#4 配套下沉）
//!
//! BitcaskConfig（自 src/config/subconfigs.rs）与 CamalParamsCache
//! （自 src/storage/camal_tuner/mod.rs）是 StorageBackend trait 签名的
//! 依赖类型（set_camal_cache 参数链），随 trait 下沉保持契约完整。
//! config/storage 域原位 re-export，全库引用零改动。

use std::collections::HashMap;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

/// `BitcaskParams` 是 `BitcaskConfig` 的历史别名（S1.23 统一前的旧名，
/// 调优器/存储层大量沿用）——原定义在 storage/camal_tuner/params.rs。
pub type BitcaskParams = BitcaskConfig;

/// Bitcask 存储引擎配置
///
/// 统一定义 Bitcask 引擎的所有可调参数，替代旧的 `BitcaskParams`（S1.23）。
/// 字段类型统一为 `u64`/`usize`，避免 `u32` 溢出风险。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BitcaskConfig {
    /// 单个 region 封存阈值（MB），默认 64MB
    pub region_size_mb: u64,
    /// GC 触发阈值：已封存 region 数量达到该值时触发，默认 4
    pub gc_threshold_regions: usize,
    /// Journal 刷盘间隔（毫秒），默认 10ms
    ///
    /// 该字段仍被 Bitcask JournalWriter、CAMAL 调优、运行时配置导出/热更新使用，
    /// 不能标记为 deprecated，否则会掩盖真实配置链路。
    pub flush_interval_ms: u64,
    /// 写入缓冲区大小（KB），攒批后一次刷盘，默认 256KB
    ///
    /// CAMAL 调优器专属参数，控制 batch 最大字节数。
    pub batch_buffer_kb: u64,
    /// 🟠-24：是否启用存储加密（SecureRecord 国密套件 SM3+SM2+SM9+SM4-GCM）。
    ///
    /// 默认 false（零行为变更）。启用后写入时 seal_record 加密、读取时 open_record 解密。
    /// 替代旧的环境变量 `PKSDB_SECURE_RECORD=1`，支持 Dashboard 热切换。
    ///
    /// 注意：WAL/压缩不在此配置，WAL 由入口处 PksDb.shared_wal 统一处理，
    /// 压缩由 pipeline_core 独立管理。
    pub enable_encryption: bool,
    /// 🟠-24：加密 provider 选择，默认 "gmcrypto"（SM4-GCM），可选 "internal"。
    ///
    /// 仅当 enable_encryption=true 时生效。
    pub crypto_provider: String,
    /// 是否启用 LZ4 值压缩。
    ///
    /// 默认 false。启用后写入时先 LZ4 压缩明文再 seal（加密），读取时先 open（解密）再解压。
    /// 基于 magic 探测（0xFF 首字节）实现新旧数据混存兼容。
    pub enable_compression: bool,
}

impl Default for BitcaskConfig {
    fn default() -> Self {
        Self {
            region_size_mb: 64,
            gc_threshold_regions: 4,
            flush_interval_ms: 10,
            batch_buffer_kb: 256,
            enable_encryption: false,
            crypto_provider: "gmcrypto".to_string(),
            enable_compression: false,
        }
    }
}

/// S-3 FIXED: 实例级 CAMAL 调优参数缓存 — 支持多实例隔离
///
/// auto_tune 完成后将 best_params 写入此缓存，
/// 存储层（RegionManager / JournalWriter 等）可在 rotate/flush 时读取。
pub struct CamalParamsCache {
    /// table -> BitcaskParams 映射
    params: RwLock<HashMap<String, BitcaskParams>>,
    /// H64 修复：记录最近一次写入的表名，使 get_latest_camal_params 返回确定结果
    latest_table: RwLock<Option<String>>,
}

impl Default for CamalParamsCache {
    fn default() -> Self {
        Self {
            params: RwLock::new(HashMap::new()),
            latest_table: RwLock::new(None),
        }
    }
}

impl CamalParamsCache {
    /// 创建新的 CAMAL 参数缓存
    pub fn new() -> Self {
        Self::default()
    }

    /// 将调优后的 best_params 存入缓存
    ///
    /// 由 executor 层在 auto_tune 完成后调用。
    pub fn store_camal_params(&self, table: &str, params: BitcaskParams) {
        if let Ok(mut cache) = self.params.write() {
            cache.insert(table.to_string(), params);
        }
        // H64: 同步更新最近写入的表名，保证 get_latest_camal_params 确定性
        if let Ok(mut latest) = self.latest_table.write() {
            *latest = Some(table.to_string());
        }
    }

    /// 读取指定表的 CAMAL 调优参数
    ///
    /// 供存储层（RegionManager / JournalWriter）在 rotate/flush 时调用，
    /// 以获取最新的调优结果并应用到运行时配置。
    pub fn get_camal_params(&self, table: &str) -> Option<BitcaskParams> {
        self.params
            .read()
            .ok()
            .and_then(|cache| cache.get(table).cloned())
    }

    /// 读取全局最新的 CAMAL 调优参数（任意表）
    ///
    /// 供不持有 table 上下文的底层组件（如 RegionManager）使用，
    /// 返回缓存中最后写入的一组参数。
    ///
    /// H64 修复：之前用 HashMap::values().last()，迭代顺序不确定，
    /// 现在通过 LATEST_CAMAL_TABLE 跟踪最近写入的表名，返回确定结果。
    pub fn get_latest_camal_params(&self) -> Option<BitcaskParams> {
        let table = self.latest_table.read().ok().and_then(|t| t.clone())?;
        self.get_camal_params(&table)
    }
}

// ===========================================================================
// Embed 向量化配置（Plan34 批 B：原 src/storage/auto_embed/presets.rs 纯数据类型。
// EmbedPreset/EmbedServiceConfig 依赖 RemoteProviderConfig 留守实现域。）
// ===========================================================================

/// per-table 向量化配置
///
/// ⚠️ 半保留（20260825 审计定级）：本结构可从 `[embed.tables]` 解析，但
/// `vectorize_fields`/`skip_fields` 无运行时消费方——表级字段选择的生效
/// 机制是 schema 字段标记 `embed: true`（`entity_def.rs embed_fields()`，
/// 消费方 `auto_embed_if_needed`）。在 per-table provider 路由（`provider`
/// /`dimension` 字段）接线前，此处字段仅作解析占位，勿据此配置生产行为。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TableEmbedConfig {
    /// 该表使用的 provider
    pub provider: String,
    /// 向量维度
    pub dimension: usize,
    /// 需要向量化的字段（为空则向量化所有文本字段）
    pub vectorize_fields: Vec<String>,
    /// 跳过的字段
    pub skip_fields: Vec<String>,
}

impl Default for TableEmbedConfig {
    fn default() -> Self {
        Self {
            provider: "passthrough".into(),
            dimension: 0,
            vectorize_fields: Vec::new(),
            skip_fields: Vec::new(),
        }
    }
}

/// 缓存配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbedCacheConfig {
    pub enabled: bool,
    pub capacity: usize,
    pub ttl_secs: u64,
}

impl Default for EmbedCacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            capacity: 10000,
            ttl_secs: 3600,
        }
    }
}

/// 降级配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbedFallbackConfig {
    pub enabled: bool,
    pub strategy: String,
    pub warn_user: bool,
}

impl Default for EmbedFallbackConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            strategy: "bm25".into(),
            warn_user: true,
        }
    }
}

/// 对象存储（S3/OSS/MinIO/Azure Blob/GCS）配置（Plan34 #6 破环：自
/// src/config/subconfigs.rs 下沉——tiered_store L2 域消费，root config
/// 原位 re-export 保 crate::config::ObjectStoreConfig 零改动）。
///
/// 用 `object_store` crate 统一适配，`backend` 字段选择协议。
/// 本地/MinIO 测试用 `memory`（InMemoryStore，无需外部环境）或 `local`（本地文件作 mock）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ObjectStoreConfig {
    /// 后端协议：s3 | azure | gcs | local | memory
    pub backend: String,
    /// endpoint URL（S3: https://s3.amazonaws.com；MinIO: http://localhost:9000）
    pub endpoint: String,
    /// bucket / container 名
    pub bucket: String,
    /// 对象 key 前缀（多租户隔离 / 路径分区），如 `pks-db/cold`
    pub prefix: String,
    /// region（S3 用，如 us-east-1）
    pub region: String,
    /// access key id（生产建议走环境变量 / IAM role，此处留空）
    pub access_key_id: String,
    /// secret access key（同上）
    pub secret_access_key: String,
    /// 是否允许非 HTTPS（MinIO 本地测试用）
    pub allow_http: bool,
}

impl Default for ObjectStoreConfig {
    fn default() -> Self {
        Self {
            backend: "memory".to_string(),
            endpoint: String::new(),
            bucket: "pks-db".to_string(),
            prefix: "cold".to_string(),
            region: String::new(),
            access_key_id: String::new(),
            secret_access_key: String::new(),
            allow_http: false,
        }
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod storage_config_tests {
    use super::*;

    fn params(region_mb: u64) -> BitcaskConfig {
        BitcaskConfig { region_size_mb: region_mb, ..Default::default() }
    }

    /// BitcaskConfig 默认值锚点（文档契约）
    #[test]
    fn bitcask_config_defaults() {
        let c = BitcaskConfig::default();
        assert_eq!(c.region_size_mb, 64);
        assert_eq!(c.gc_threshold_regions, 4);
        assert_eq!(c.flush_interval_ms, 10);
        assert_eq!(c.batch_buffer_kb, 256);
        assert!(!c.enable_encryption);
        assert_eq!(c.crypto_provider, "gmcrypto");
        assert!(!c.enable_compression);
    }

    /// serde 往返
    #[test]
    fn bitcask_config_serde_roundtrip() {
        let c = params(999);
        let json = serde_json::to_string(&c).expect("序列化");
        let back: BitcaskConfig = serde_json::from_str(&json).expect("反序列化");
        assert_eq!(back, c);
    }

    /// serde default 补全：缺字段用 Default 填（#[serde(default)] 契约）
    #[test]
    fn bitcask_config_serde_partial_fill() {
        let back: BitcaskConfig = serde_json::from_str(r#"{"region_size_mb": 128}"#).expect("部分 JSON");
        assert_eq!(back.region_size_mb, 128, "显式字段生效");
        assert_eq!(back.gc_threshold_regions, 4, "缺省字段回默认");
        assert_eq!(back.flush_interval_ms, 10);
    }

    /// CamalParamsCache：store/get 往返 + 多表隔离
    #[test]
    fn camal_cache_store_get() {
        let cache = CamalParamsCache::new();
        assert!(cache.get_camal_params("orders").is_none(), "空缓存 None");

        cache.store_camal_params("orders", params(128));
        cache.store_camal_params("users", params(256));
        assert_eq!(cache.get_camal_params("orders").unwrap().region_size_mb, 128);
        assert_eq!(cache.get_camal_params("users").unwrap().region_size_mb, 256);
        assert!(cache.get_camal_params("ghost").is_none(), "未知表 None");

        // 同表覆盖
        cache.store_camal_params("orders", params(512));
        assert_eq!(cache.get_camal_params("orders").unwrap().region_size_mb, 512);
    }

    /// H64 回归锁：get_latest 返回最后写入的表（非 HashMap 迭代序）
    #[test]
    fn camal_cache_latest_is_deterministic() {
        let cache = CamalParamsCache::new();
        assert!(cache.get_latest_camal_params().is_none(), "空缓存 latest None");

        cache.store_camal_params("alpha", params(11));
        cache.store_camal_params("beta", params(22));
        cache.store_camal_params("gamma", params(33));
        // 最后写 gamma → latest = gamma 的参数
        assert_eq!(
            cache.get_latest_camal_params().unwrap().region_size_mb,
            33,
            "latest = 最后写入表（H64 确定性）"
        );

        // 再写 alpha → latest 翻转
        cache.store_camal_params("alpha", params(44));
        assert_eq!(cache.get_latest_camal_params().unwrap().region_size_mb, 44);
    }

    /// CamalParamsCache::default 等价 new
    #[test]
    fn camal_cache_default_equals_new() {
        let d = CamalParamsCache::default();
        assert!(d.get_latest_camal_params().is_none());
        assert!(d.get_camal_params("any").is_none());
    }
}
