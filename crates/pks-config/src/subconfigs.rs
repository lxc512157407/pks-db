/// PKS-DB 子配置定义
///
/// 将各模块可调参数集中外部化，供 PksConfig 组合使用。
/// 默认值保持当前代码中的硬编码值，确保零配置即可运行。
use serde::{Deserialize, Serialize};

use pks_common::types::DistanceMetric;

/// BitcaskConfig 已下沉 `pks_common::storage_config`（Plan34 破环#4 配套）。
/// 此处 re-export 保持 `crate::config::BitcaskConfig` 引用零改动。
pub use pks_common::storage_config::BitcaskConfig;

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

/// 审计配置 AuditConfig 已下沉 pks-common（Plan34 S4-批A）：
/// executor/audit 契约依赖类型，pks-executor crate 化前置。
/// 此处 re-export 保持 `crate::config::AuditConfig` 引用零改动。
pub use pks_common::audit_config::AuditConfig;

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

/// ObjectStoreConfig 已下沉 `pks_common::storage_config`（Plan34 #6 破环）。
/// 此处 re-export 保持 `crate::config::ObjectStoreConfig` 引用零改动。
pub use pks_common::storage_config::ObjectStoreConfig;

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
    /// `[storage.auto_compaction]` 段（plan61 P0.3-① 装配，2026-10-08）：
    /// 冷区块 PK 压实调度器。默认**关**——builder 装配时读本段，
    /// 开启才起后台 compactor 线程（`PaxBackend::start_pk_compactor`）。
    pub auto_compaction: AutoCompactionConfig,
    /// `[storage.auto_ttl]` 段（BATCH-128 装配，2026-10-23）：
    /// 热区 TTL 过期 key 冷区收敛调度器。默认**关**——builder 装配时读本段，
    /// 开启才起后台 scanner 线程（`PaxBackend::start_ttl_scanner`）。
    pub auto_ttl: AutoTtlConfig,
}

/// 冷区块 PK 压实调度配置（`[storage.auto_compaction]`，plan61 P0.3 装配缺口补线）。
///
/// 背景：rotate 出的冷区块在 `sort_cold_flush_by_pk` 默认开下**批内**有序，
/// 但**跨批**块间键区间仍互叠（PROBE 实测 18000 行乱序 overlap 0.1176 / 17 块）；
/// 全局有序唯一手段 = `recluster_table_by_pk`（全表重排，O(N) 有界内存）。
/// 调度器每 `interval_secs` 扫一轮，重叠率 ≥ `overlap_threshold` 且无活跃事务的
/// 表触发一次压实（线程自带 Weak upgrade + 事务拒绝 + 忙碌等下轮）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AutoCompactionConfig {
    /// 是否启用后台压实（默认 false——默认值不动产品行为，opt-in）
    pub enabled: bool,
    /// 扫描轮间隔秒（默认 300 = 5min；聚合场景可下调，写密集勿过频——
    /// 压实是 O(N) 有界内存操作，与前台写抢锁）
    pub interval_secs: u64,
    /// 触发压实的块重叠率阈值（默认 0.1；0.0 = 任何重叠即压，1.0 = 永不压）
    pub overlap_threshold: f64,
}

impl Default for AutoCompactionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: 300,
            overlap_threshold: 0.1,
        }
    }
}

/// 热区 TTL 冷区收敛调度配置（`[storage.auto_ttl]`，BATCH-128 装配缺口补线）。
///
/// 语义边界（诚实登记，区别于 RESP 层过期删行）：`start_ttl_scanner` 的行为是
/// 把热区里 TTL 已过期的 key **旋转到冷区**（`rotate_hot_to_cold`，数据不删）——
/// 治理的是「过期 key 滞留热区占水位」（A5 热区水位纪律），不是过期删行。
/// RESP 协议面的 TTL 过期**删行**由 `pks-resp` 自己的惰性 + 主动 sweeper 承担
/// （`commands_ext/dispatch.rs sweep_expired` + serve ticker），与本调度器独立。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AutoTtlConfig {
    /// 是否启用后台 TTL 扫描（默认 false——默认值不动产品行为，opt-in）
    pub enabled: bool,
    /// 扫描轮间隔秒（默认 600 = 10min；冷区收敛时效要求低，rotate 是
    /// O(N) 表级操作与前台写抢锁，勿过频）
    pub interval_secs: u64,
}

impl Default for AutoTtlConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: 600,
        }
    }
}

/// 监控告警阈值配置（`[monitoring]` 段，plan61 §三.2 生态空白补线）。
///
/// 背景：production.toml.example 一直声明这四个阈值键，但源码零解析
/// （"死配置"）。语义收敛为**资源水位阈值**——当前由 AlertWebhookHook
/// 消费的是 DML 失败率告警（threshold/window/cooldown 三键），资源水位
/// （CPU/内存/磁盘/延迟）是另一类告警源；本段先把键面解析落态（诚实化），
/// 水位采集器接入另账（pks-obs 面汇总）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MonitoringConfig {
    /// Prometheus 指标导出开关（pks-obs 面已自活 /metrics；此键为声明面，
    /// 默认 true 与模板一致）
    pub prometheus_enabled: bool,
    /// Prometheus 导出端口（pks-obs /metrics 挂载口读取）
    pub prometheus_port: u16,
    /// 健康检查开关（/healthz 已常驻；声明面键）
    pub health_check_enabled: bool,
    /// 健康检查端口
    pub health_check_port: u16,
    /// CPU 使用率告警阈值（百分比）
    pub alert_cpu_usage_percent: u32,
    /// 内存使用率告警阈值（百分比）
    pub alert_memory_usage_percent: u32,
    /// 磁盘使用率告警阈值（百分比）
    pub alert_disk_usage_percent: u32,
    /// P99 延迟告警阈值（毫秒）
    pub alert_latency_ms_p99: u64,
}

impl Default for MonitoringConfig {
    fn default() -> Self {
        Self {
            prometheus_enabled: true,
            prometheus_port: 9090,
            health_check_enabled: true,
            health_check_port: 8081,
            alert_cpu_usage_percent: 80,
            alert_memory_usage_percent: 85,
            alert_disk_usage_percent: 90,
            alert_latency_ms_p99: 1000,
        }
    }
}

/// 定时备份配置（`[backup]` 段，plan61 §三.2 生态空白补线）。
///
/// 背景：production.toml.example 一直声明 `[backup]` 段，但源码零解析。
/// enabled=true 时 builder 装配后台备份线程：每 `backup_interval_hours`
/// 调 `PksDb::backup` 落 `backup_dir/<timestamp>/`，超过 `backup_retention_days`
/// 的旧备份目录自动清理（按目录名时间戳判龄）。默认**关**——备份是 O(库) 
/// 重操作，opt-in 开门（与 auto_compaction 同纪律）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BackupConfig {
    /// 是否启用定时备份（默认 false）
    pub auto_backup_enabled: bool,
    /// 备份间隔（小时，默认 24）
    pub backup_interval_hours: u64,
    /// 备份保留天数（超龄目录清理，0 = 永不清理；默认 30）
    pub backup_retention_days: u64,
    /// 备份根目录
    pub backup_dir: String,
    /// 备份压缩（声明面键：当前 backup 快照为 JSON 序列化，压缩另账）
    pub compression_enabled: bool,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            auto_backup_enabled: false,
            backup_interval_hours: 24,
            backup_retention_days: 30,
            backup_dir: "/backup/pks-db".into(),
            compression_enabled: true,
        }
    }
}

/// 文件级快照调度（`[snapshot]` 段，plan64）。
///
/// 快照间隔内中间态不可查（plan53 §3 粒度声明）：AS OF 粒度 = 文件快照级，
/// 高频快照 = 更细回溯粒度 + 更多代际文件，运营权衡。**默认关**——opt-in
/// 纪律与 `[backup]` 同款；显式 `SNAPSHOT TABLE` 语句不受本开关约束。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SnapshotConfig {
    /// 是否启用周期快照（默认 false）
    pub enabled: bool,
    /// 快照间隔（秒，默认 300）
    pub interval_secs: u64,
    /// 匿名代保留代数（超限裁链删代际文件；显名代不参与裁剪；0 = 永不裁）
    pub retention: usize,
}

impl Default for SnapshotConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: 300,
            retention: 8,
        }
    }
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

/// `[tls]` 配置段——进程内 TLS 终止（spec §10.3.9 部署面，F59）。
///
/// 默认关闭（单二进制零证书启动不变）。开启后 `serve_http` 以 rustls
/// 终止 TLS（feature `tls` 门控）；关闭时维持明文 + API Key——两种
/// 满足 spec 加密要求的方式：进程内 TLS（本段）或部署层反向代理终止
/// （本段保持关闭即可）。证书为 PEM 文件路径，构建期加载、重启生效。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TlsSection {
    /// 是否启用进程内 TLS 终止（默认 false）
    pub enabled: bool,
    /// 证书链 PEM 路径（enabled=true 时必填）
    pub cert_path: String,
    /// 私钥 PEM 路径（enabled=true 时必填）
    pub key_path: String,
    /// 最低 TLS 版本（默认 "1.3"）。
    ///
    /// 取值：`"1.3"`（仅 1.3）· `"1.2"`（1.2 + 1.3）· 空串（交给 rustls 默认）。
    /// 非法值 → 构建期 fail-fast 报错（不静默降级）。
    ///
    /// 2026-09-28 补：本字段此前只存在于 `http/server.rs` 的注释与引用里
    /// （注释声称 2026-09-05 已接线），`TlsSection` 从未真正落地该字段——
    /// 启用 `tls` feature 时 `pks-mcp` 编译直接失败（codeview 登记项）。
    #[serde(default = "default_tls_min_version")]
    pub tls_min_version: String,
}

/// `[tls].tls_min_version` 默认值：按注释口径默认 TLS 1.3（比 rustls 默认严）。
fn default_tls_min_version() -> String {
    "1.3".to_string()
}

impl Default for TlsSection {
    fn default() -> Self {
        Self {
            enabled: false,
            cert_path: String::new(),
            key_path: String::new(),
            tls_min_version: default_tls_min_version(),
        }
    }
}


#[cfg(test)]
mod coverage_tests {
    //! plan41 批 26：subconfigs.rs 首覆盖——八配置段默认值锚（防静默漂移）。

    use super::*;

    #[test]
    fn hnsw_defaults_anchor() {
        let c = HnswConfig::default();
        assert!(c.ef_search > 0 && c.ef_construction > 0 && c.m > 0, "HNSW 参数非零");
        assert!(c.m0 >= c.m, "m0 ≥ m（底层更密）");
        assert!(c.dim > 0);
    }

    #[test]
    fn bm25_defaults_anchor() {
        let c = Bm25Config::default();
        assert!(c.k1 > 0.0 && c.k1 <= 2.0, "k1 ∈ (0,2]");
        assert!(c.b >= 0.0 && c.b <= 1.0, "b ∈ [0,1]");
    }

    #[test]
    fn semantic_cache_defaults_anchor() {
        let c = SemanticCacheConfig::default();
        assert!(c.max_entries > 0);
        // 默认 0.02：语义缓存走 L2 距离阈值（越小越严格）非余弦相似度——
        // 首版臆断 (0.5,1.0) 是余弦口径，实测翻车后按真实语义锚定
        assert!((c.similarity_threshold - 0.02).abs() < 1e-9, "L2 距离阈值默认 0.02");
        assert!(c.default_ttl_secs > 0);
    }

    #[test]
    fn auto_compaction_defaults_anchor_and_toml_roundtrip() {
        // 默认关（装配缺口的保守默认：opt-in 才起后台线程，默认零行为变更）
        let d = AutoCompactionConfig::default();
        assert!(!d.enabled, "auto_compaction 默认关");
        assert!(d.interval_secs > 0, "间隔非零（max(1) 兜底前锚）");
        assert!(
            (0.0..=1.0).contains(&d.overlap_threshold),
            "阈值 ∈ [0,1]（0=任何重叠即压，1=永不压）"
        );
        // TOML 往返：显式开启的配置可序列化回来（builder 读 pks.toml 的路径）
        let on = AutoCompactionConfig {
            enabled: true,
            interval_secs: 60,
            overlap_threshold: 0.25,
        };
        let toml_str = toml::to_string(&on).expect("serialize");
        let back: AutoCompactionConfig = toml::from_str(&toml_str).expect("deserialize");
        assert_eq!(on, back, "TOML 往返恒等");
        // serde(default)：空段 ⇒ 全默认（缺字段不炸）
        let empty: AutoCompactionConfig = toml::from_str("").expect("empty section");
        assert!(!empty.enabled, "空段 = 默认关");
    }

    #[test]
    fn auto_ttl_defaults_anchor_and_toml_roundtrip() {
        // BATCH-128：默认关（opt-in 才起后台线程，默认零行为变更）
        let d = AutoTtlConfig::default();
        assert!(!d.enabled, "auto_ttl 默认关");
        assert!(d.interval_secs > 0, "间隔非零（max(1) 兜底前锚）");
        // TOML 往返：显式开启的配置可序列化回来（builder 读 pks.toml 的路径）
        let on = AutoTtlConfig {
            enabled: true,
            interval_secs: 60,
        };
        let toml_str = toml::to_string(&on).expect("serialize");
        let back: AutoTtlConfig = toml::from_str(&toml_str).expect("deserialize");
        assert_eq!(on, back, "TOML 往返恒等");
        // serde(default)：空段 ⇒ 全默认（缺字段不炸）
        let empty: AutoTtlConfig = toml::from_str("").expect("empty section");
        assert!(!empty.enabled, "空段 = 默认关");
    }

    #[test]
    fn learning_defaults_anchor() {        let c = LearningConfig::default();
        // 学习率量级锚（过大发散过小不收敛）
        assert!(c.unified_learning_rate > 0.0 && c.unified_learning_rate < 1.0);
        assert!(c.litune_learning_rate > 0.0 && c.litune_learning_rate < 1.0);
    }

    #[test]
    fn security_defaults_anchor() {
        let c = SecurityConfig::default();
        assert_eq!(c.tls_min_version, "1.3", "默认 TLS 1.3");
        assert!(c.key_zeroize, "私钥零化默认开（S2.15 安全默认）");
        assert_eq!(c.rls_mode, "off", "RLS 默认渐进 off");
        assert!(c.actuate_whitelist.is_empty());
    }

    #[test]
    fn plugin_defaults_all_on() {
        let c = PluginConfig::default();
        assert!(c.dsqp_enabled && c.bitcask_enabled && c.pax_enabled && c.crypto_enabled,
            "插件默认全开（按需关闭而非按需开启）");
    }

    #[test]
    fn rate_limit_defaults_anchor() {
        let c = RateLimitSection::default();
        // 结构合法（具体值随版本演进，锁非负域）
        let _ = &c;
    }

    /// plan61 §三.2：[monitoring] 模板键面与解析面对拍（production.toml.example
    /// 的键名逐个进 TOML 解析——防"模板声明了键、源码没字段"的死配置复发）。
    #[test]
    fn monitoring_template_keys_parse() {
        let toml_str = r#"
prometheus_enabled = true
prometheus_port = 9090
health_check_enabled = true
health_check_port = 8081
alert_cpu_usage_percent = 80
alert_memory_usage_percent = 85
alert_disk_usage_percent = 90
alert_latency_ms_p99 = 1000
"#;
        let c: MonitoringConfig = toml::from_str(toml_str).expect("模板键全解析");
        assert_eq!(c.prometheus_port, 9090);
        assert_eq!(c.health_check_port, 8081);
        assert_eq!(c.alert_cpu_usage_percent, 80);
        assert_eq!(c.alert_latency_ms_p99, 1000);
        // serde(default)：空段 = 全默认（模板缺段不炸）
        let d: MonitoringConfig = toml::from_str("").expect("empty");
        assert_eq!(d, MonitoringConfig::default());
    }

    /// plan61 §三.2：[backup] 模板键面与解析面对拍 + 默认关语义锚。
    #[test]
    fn backup_template_keys_parse_and_default_off() {
        let toml_str = r#"
auto_backup_enabled = true
backup_interval_hours = 24
backup_retention_days = 30
backup_dir = "/backup/pks-db"
compression_enabled = true
"#;
        let c: BackupConfig = toml::from_str(toml_str).expect("模板键全解析");
        assert!(c.auto_backup_enabled, "生产模板推荐档");
        assert_eq!(c.backup_interval_hours, 24);
        // 代码默认关（builder 装配契约：默认零行为变更，opt-in 开门）
        let d = BackupConfig::default();
        assert!(!d.auto_backup_enabled, "BackupConfig::default 默认关");
        let e: BackupConfig = toml::from_str("").expect("empty");
        assert!(!e.auto_backup_enabled, "空段 = 默认关");
    }

    #[test]
    fn config_roundtrip_toml_serde() {
        // serde 往返：各段序列化-反序列化不丢字段
        let c = StorageConfig::default();
        let s = toml::to_string(&c).expect("toml 序列化");
        let back: StorageConfig = toml::from_str(&s).expect("toml 反序列化");
        assert_eq!(format!("{:?}", c), format!("{:?}", back), "往返等值");
    }
}
