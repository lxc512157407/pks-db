/// PKS-DB 子配置定义
///
/// 将各模块可调参数集中外部化，供 PksConfig 组合使用。
/// 默认值保持当前代码中的硬编码值，确保零配置即可运行。
use serde::{Deserialize, Serialize};

use crate::storage::vector::DistanceMetric;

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

/// HNSW 向量索引配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HnswConfig {
    /// 每层最大邻居数，默认 16
    pub m: usize,
    /// 底层最大邻居数，默认 32
    pub m0: usize,
    /// 构建时搜索宽度，默认 200
    pub ef_construction: usize,
    /// 查询时搜索宽度，默认 100
    pub ef_search: usize,
    /// 层级乘数，默认 1 / ln(16)
    pub level_mult: f64,
    /// 距离度量，默认 Cosine
    pub metric: DistanceMetric,
    /// 向量维度，默认 128
    pub dim: usize,
    /// PQ 压缩子空间数（0 = 不压缩），默认 0
    pub pq_m: usize,
    /// SHG 早停耐心值，默认 5
    pub search_patience: usize,
}

impl Default for HnswConfig {
    fn default() -> Self {
        Self {
            m: 16,
            m0: 32,
            ef_construction: 200,
            ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),
            metric: DistanceMetric::Cosine,
            dim: 128,
            pq_m: 0,
            search_patience: 5,
        }
    }
}

/// BM25 变体
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum Bm25Variant {
    /// 经典 Okapi BM25
    #[default]
    Classic,
    /// BM25L：先长度归一化 tf，再饱和
    Bm25L,
    /// BM25+：低频匹配 boost
    Bm25Plus,
}

/// BM25 全文检索配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Bm25Config {
    /// 词频饱和度，默认 1.5
    pub k1: f32,
    /// 文档长度归一化，默认 0.75
    pub b: f32,
    /// BM25+ 的 delta 参数，默认 1.0
    pub delta: f32,
    /// 使用的 BM25 变体，默认 Classic
    pub variant: Bm25Variant,
}

impl Default for Bm25Config {
    fn default() -> Self {
        Self {
            k1: 1.5,
            b: 0.75,
            delta: 1.0,
            variant: Bm25Variant::Classic,
        }
    }
}

/// 语义缓存配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SemanticCacheConfig {
    /// 缓存命中相似度阈值（余弦距离），默认 0.02
    pub similarity_threshold: f32,
    /// 最大缓存条目数，默认 1000
    pub max_entries: usize,
    /// 默认 TTL（秒），默认 300
    pub default_ttl_secs: u64,
    /// RL 学习率，默认 0.1
    pub learning_rate: f32,
    /// RL 探索率初始值，默认 0.3
    pub initial_epsilon: f32,
    /// RL 探索率衰减，默认 0.995
    pub epsilon_decay: f32,
    /// RL 最小探索率，默认 0.05
    pub min_epsilon: f32,
    /// 滑动窗口大小，默认 100
    pub reward_window: usize,
    /// 距离度量，默认 Cosine
    pub metric: DistanceMetric,
}

impl Default for SemanticCacheConfig {
    fn default() -> Self {
        Self {
            similarity_threshold: 0.02,
            max_entries: 1000,
            default_ttl_secs: 300,
            learning_rate: 0.1,
            initial_epsilon: 0.3,
            epsilon_decay: 0.995,
            min_epsilon: 0.05,
            reward_window: 100,
            metric: DistanceMetric::Cosine,
        }
    }
}

/// 自学习引擎统一配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LearningConfig {
    /// Unified 学习器学习率，默认 0.01
    pub unified_learning_rate: f32,
    /// LiTune 学习率，默认 0.1
    pub litune_learning_rate: f32,
    /// TransQL 学习率，默认 0.01
    pub transql_learning_rate: f32,
    /// GNN-RAG 学习率，默认 0.01
    pub gnn_learning_rate: f32,
    /// 缓存学习率，默认 0.1
    pub cache_learning_rate: f32,
}

impl Default for LearningConfig {
    fn default() -> Self {
        Self {
            unified_learning_rate: 0.01,
            litune_learning_rate: 0.1,
            transql_learning_rate: 0.01,
            gnn_learning_rate: 0.01,
            cache_learning_rate: 0.1,
        }
    }
}

/// 安全配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SecurityConfig {
    /// TLS 最小版本，默认 "1.3"
    pub tls_min_version: String,
    /// Actuate 白名单（逗号分隔的模块名），默认空
    pub actuate_whitelist: String,
    /// SM2/SM9 私钥零化启用，默认 true
    pub key_zeroize: bool,
    /// 默认行级安全（归属章）模式：`"off" | "owner" | "strict"`。
    /// off=关闭过滤（数据仍盖章）；owner=有归属列的表按 owner 过滤、存量表放行；
    /// strict=无归属列的表对非管理员不可见。默认 off（渐进上线；C/S·分布式·云
    /// 形态的 main.rs 启动时按形态提升为 owner）。
    pub rls_mode: String,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            tls_min_version: "1.3".to_string(),
            actuate_whitelist: String::new(),
            key_zeroize: true,
            rls_mode: "off".to_string(),
        }
    }
}

/// 插件开关配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PluginConfig {
    /// 是否启用 DSQP 插件，默认 true
    pub dsqp_enabled: bool,
    /// 是否启用 Bitcask 插件，默认 true
    pub bitcask_enabled: bool,
    /// 是否启用 PAX 插件，默认 true
    pub pax_enabled: bool,
    /// 是否启用国密插件，默认 true
    pub crypto_enabled: bool,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            dsqp_enabled: true,
            bitcask_enabled: true,
            pax_enabled: true,
            crypto_enabled: true,
        }
    }
}

/// 审计日志配置（🟠-2 修复 07-protocol 审计：可配置文件持久化）
///
/// v2 变更：审计记录现在存于内置系统表 `__audit_log`，走与普通表一致的存储路径
/// （冷热区 + 崩溃重放），不再使用独立 JSONL 文件。下列字段语义：
/// - `enabled`：保留，语义为"是否记录审计到表"（默认 true，v2 起审计表始终建表）。
/// - `dir` / `fsync_interval_secs`：**已废弃**。保留字段仅为旧 TOML 配置向后兼容
///   （旧配置含 `[audit] dir="..."` 不会报错），但不再生效。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AuditConfig {
    /// 是否记录审计日志（默认 true，v2 起审计表始终建表）
    pub enabled: bool,
    /// **已废弃**（v2）：审计日志文件目录。不再生效，保留仅为旧配置兼容。
    #[deprecated(note = "v2: 审计改用内置表 __audit_log，dir 字段不再生效")]
    pub dir: String,
    /// **已废弃**（v2）：fsync 间隔。不再生效，保留仅为旧配置兼容。
    #[deprecated(note = "v2: 审计改用内置表 __audit_log，fsync_interval_secs 字段不再生效")]
    pub fsync_interval_secs: u64,
    /// 审计日志保留天数（默认 0 = 禁用保留，无限留存）。
    ///
    /// >0 时启动后台 GC 线程：超期记录先归档到 WORM 文件（保留完整 SM3 哈希链），
    /// > 再从热表删除。热表 verify_audit_chain 从 head_hash 开始校验（链不断裂）。
    pub retention_days: u64,
    /// WORM 归档目录（默认 "audit_archive"）。
    ///
    /// 归档文件命名 `audit_{YYYYMMDD_HHMMSS}.jsonl`，每次 GC 一批追加一个文件。
    /// `.chain_head` 文件持久化当前热表链首哈希（重启恢复用）。
    pub archive_dir: String,
    /// GC 轮询间隔秒（默认 3600 = 1 小时）。
    pub gc_interval_secs: u64,
}

impl Default for AuditConfig {
    fn default() -> Self {
        // dir/fsync_interval_secs 标记 deprecated（v2 审计改用内置表），但 Default 仍需填充
        #[allow(deprecated)]
        Self {
            enabled: true,
            dir: "audit".to_string(),
            fsync_interval_secs: 5,
            retention_days: 0,
            archive_dir: "audit_archive".to_string(),
            gc_interval_secs: 3600,
        }
    }
}

// ========================================================================
// 存储后端配置（2026-08-06：冷层位置无关）
// ========================================================================

/// 冷层（PAX 列存块级 evict）持久化后端选择。
///
/// - `local_file`：本地盘（默认）。块落 `{data_dir}/cold/{table}/{idx}.blk`
/// - `object_store`：对象存储（S3/OSS/MinIO），需启用 `object-store` feature
/// - `shared_wal`：分布式共享日志（集群内冷存，与 SharedWalBlockPersistence 对齐）
/// - `rpc`：存算分离模式下计算节点转发到存储节点
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColdTierBackend {
    #[default]
    LocalFile,
    ObjectStore,
    SharedWal,
    Rpc,
}

/// 对象存储（S3/OSS/MinIO/Azure Blob/GCS）配置。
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

/// 存算分离 RPC 存储节点配置（计算节点 → 存储节点）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[derive(Default)]
pub struct RpcStorageConfig {
    /// 目标存储节点 ID（对应 [cluster].nodes 中某节点）
    pub target_node: u64,
}

/// 存储后端总配置（`[storage]` 段）。
///
/// 控制冷层持久化后端选择。热层（bitcask）和入口 WAL 不受此配置影响——
/// 它们永远本地（fsync 约束），见 `wal-single-at-distributed-entry`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[derive(Default)]
pub struct StorageConfig {
    /// 冷层后端选择（默认 local_file）
    pub cold_tier: ColdTierBackend,
    /// `[storage.object_store]` 段（仅 cold_tier = "object_store" 时生效）
    pub object_store: ObjectStoreConfig,
    /// `[storage.rpc]` 段（仅 cold_tier = "rpc" 时生效）
    pub rpc: RpcStorageConfig,
}

/// 速率限制配置（`[rate_limit]` 段，plan26 3.4）。
///
/// 与 `protocol::rate_limiter::RateLimitConfig` 的关系：本段是 TOML 声明面，
/// `serve_http` 启动时读取并构建 limiter；window_secs / max_requests 为
/// A 类读侧参数，PUT /api/limits 可运行时热调（原子覆盖，重启回落本段值）；
/// max_clients / cleanup_interval_secs 构建期固化（moka capacity 不可动态改）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RateLimitSection {
    /// 时间窗口（秒）
    pub window_secs: u64,
    /// 窗口内最大请求数
    pub max_requests: u32,
    /// 最大客户端数量（构建期固化，重启生效）
    pub max_clients: usize,
    /// 清理间隔（秒，构建期固化；moka TTL 自动清理，此值仅监控口径）
    pub cleanup_interval_secs: u64,
}

impl Default for RateLimitSection {
    fn default() -> Self {
        Self {
            window_secs: 60,
            max_requests: 1000,
            max_clients: 10000,
            cleanup_interval_secs: 60,
        }
    }
}
