//! pks-config — PKS-DB 统一配置系统（Plan34 S5-批A0）
//!
//! 原根包 `src/config`（16 文件 5.0K 行）整体迁入。依赖面（迁移前画像实测）：
//! error(6)/distributed types(2)/auth RlsMode(2)/storage(1)——全部已 crate 化。
//!
//! 别名区保持域内文件 `crate::X` root 时代路径零改动。

/// PKS-DB 统一配置系统
///
/// 提供 PksConfig 结构体、ConfigHierarchy 分层查找、TOML 加载/导出。
/// 配置查找顺序：table > instance > global，满足 Plan 1 的 S5.25-S5.26。
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::error::{PksError, PksResult};
use pks_graph::storage::auto_embed::EmbedGlobalConfig;

// ========================================================================
// Plan34 别名区：域内文件 root 时代 crate:: 路径零改动
// ========================================================================
// error：pks_common 真身转发（域内 6 处 crate::error::PksError 等）
pub use pks_common::error;
// auth：RlsMode 校验面（config/mod.rs validate + env_override）
pub use pks_auth as auth;
// distributed：ClusterConfigSection→types::ClusterConfig 解析（cluster.rs）
#[cfg(feature = "distributed")]
pub use pks_distributed as distributed;
// storage：仅 round26 测试引 vector::DistanceMetric（root storage 门面转发）
#[cfg(test)]
pub use pks_storage as storage;
// config：域内测试用 crate::config::X 路径（root 时代 config/mod.rs 自指），
// lib.rs 顶层即 config 语义，自指别名转发顶层符号与子模块
pub mod config {
    pub use crate::PKS_CONFIG_VERSION;
    pub use crate::PksConfig;
    pub use crate::ConfigHierarchy;
    pub use crate::ConfigOverride;
    pub use crate::ConfigApplyReport;
    pub use crate::diff_config_fields;
    pub use crate::env_override;
    pub use crate::hierarchy;
    pub use crate::cluster::{ClusterConfigSection, ClusterMode, NodeConfigEntry};
    pub use crate::subconfigs::*;
}

pub mod cluster;
pub mod env_override;
pub mod hierarchy;
mod merge;
pub mod r#override;
pub mod override_types;
pub mod subconfigs;

pub use cluster::{ClusterConfigSection, ClusterMode, NodeConfigEntry};
pub use hierarchy::ConfigHierarchy;
pub use r#override::{
    BitcaskConfigOverride, Bm25ConfigOverride, ConfigOverride, HnswConfigOverride,
    LearningConfigOverride, PluginConfigOverride, SecurityConfigOverride,
    SemanticCacheConfigOverride,
};
pub use subconfigs::*;

/// 配置版本号，用于迁移校验
pub const PKS_CONFIG_VERSION: u32 = 1;

/// 配置热切换增量应用报告（plan26 1.2）。
///
/// serde 可序列化：admin API 直接透传给 Dashboard（部分失败时前端能展示
/// 已应用/失败清单，而不是笼统的 "Apply failed"）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ConfigApplyReport {
    /// 成功应用的字段（点分路径，如 "bitcask.region_size_mb"）
    pub applied: Vec<String>,
    /// 应用失败的字段（收集不早退：后续字段继续尝试，不留分裂态）
    pub failed: Vec<ConfigFieldFailure>,
    /// 相对旧值有变化、但尚未接入运行时的配置段（提醒"改了不生效"）
    pub unwired_sections: Vec<String>,
}

/// 单个字段应用失败记录
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConfigFieldFailure {
    /// 点分字段路径
    pub field: String,
    /// 失败原因（PksError Display）
    pub error: String,
}

/// 单个字段变更（审计线用：点分路径 + 旧值 + 新值，plan26 1.3）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConfigFieldChange {
    /// 点分字段路径（如 "security.rls_mode"）
    pub field: String,
    /// 旧值（新增字段为 Null）
    pub old_value: serde_json::Value,
    /// 新值（删除字段为 Null）
    pub new_value: serde_json::Value,
}

/// 递归 diff 两份配置的 JSON 投影，返回全部叶子字段变更（plan26 1.3）。
///
/// 消费方：admin API 配置变更审计（旧值→新值入审计线）与 B 类权限门
/// （安全类字段变更需管理员凭证）。泛化到 JSON 层而非逐字段枚举——
/// 新增配置字段自动进入审计范围，无需同步维护清单。
pub fn diff_config_fields(old: &PksConfig, new: &PksConfig) -> Vec<ConfigFieldChange> {
    let (old_v, new_v) = match (serde_json::to_value(old), serde_json::to_value(new)) {
        (Ok(o), Ok(n)) => (o, n),
        // PksConfig 全字段 serde 可序列化，此处不可达；防御性返回空 diff
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    diff_json("", &old_v, &new_v, &mut out);
    out
}

fn diff_json(
    prefix: &str,
    old: &serde_json::Value,
    new: &serde_json::Value,
    out: &mut Vec<ConfigFieldChange>,
) {
    match (old, new) {
        (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
            for (k, bv) in b {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                match a.get(k) {
                    Some(av) if av == bv => {}
                    Some(av) => diff_json(&path, av, bv, out),
                    None => out.push(ConfigFieldChange {
                        field: path,
                        old_value: serde_json::Value::Null,
                        new_value: bv.clone(),
                    }),
                }
            }
            for (k, av) in a {
                if !b.contains_key(k) {
                    let path = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    out.push(ConfigFieldChange {
                        field: path,
                        old_value: av.clone(),
                        new_value: serde_json::Value::Null,
                    });
                }
            }
        }
        _ => out.push(ConfigFieldChange {
            field: prefix.to_string(),
            old_value: old.clone(),
            new_value: new.clone(),
        }),
    }
}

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
    /// 管理双通道开关（v1.6 S3：DSQP Admin + MCP admin 工具；默认 false 关闭）
    #[serde(default)]
    pub admin_enabled: bool,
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
    /// 速率限制配置（`[rate_limit]` 段，plan26 3.4）
    pub rate_limit: RateLimitSection,
    /// 进程内 TLS 终止配置（`[tls]` 段，F59；默认关=明文+API Key 或反代终止）
    pub tls: TlsSection,
    /// 监控告警阈值（`[monitoring]` 段，plan61 §三.2 补线：模板键先落解析面）
    pub monitoring: MonitoringConfig,
    /// 定时备份（`[backup]` 段，plan61 §三.2 补线：enabled 默认关，opt-in）
    pub backup: BackupConfig,
    /// 文件级快照调度（`[snapshot]` 段，plan64：enabled 默认关，opt-in）
    pub snapshot: SnapshotConfig,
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
            admin_enabled: false,
            plugins: PluginConfig::default(),
            embed: EmbedGlobalConfig::default(),
            audit: AuditConfig::default(),
            cluster: ClusterConfigSection::default(),
            storage: StorageConfig::default(),
            rate_limit: RateLimitSection::default(),
            tls: TlsSection::default(),
            monitoring: MonitoringConfig::default(),
            backup: BackupConfig::default(),
            snapshot: SnapshotConfig::default(),
        }
    }
}

impl PksConfig {
    /// 从 TOML 文件加载配置，缺失字段使用默认值填充，未知字段输出 Warning，
    /// 然后应用环境变量覆盖（铁律 20）。
    pub fn load<P: AsRef<Path>>(path: P) -> PksResult<Self> {
        let mut config = Self::load_without_env(&path)?;
        env_override::apply_env_overrides(&mut config)?;
        Ok(config)
    }

    /// 加载配置文件但**不应用 env 覆盖**（plan26 5.3 drift 对比用）。
    ///
    /// 与 [`PksConfig::load`] 的差异仅在最后一步：保留 toml + defaults
    /// 的中间态，供调用方与"toml+env"全量加载结果逐字段 diff——差集即
    /// env 层实际覆盖的字段。未知字段告警与 load 同一行为。
    pub fn load_without_env<P: AsRef<Path>>(path: P) -> PksResult<Self> {
        let content = std::fs::read_to_string(path.as_ref())?;

        // 反序列化同时检测被忽略的未知字段（对标 PostgreSQL/TiKV 行为）
        // 错误直接通过 #[from] ConfigParse 传播，保留完整 source 链（铁律 19）
        let mut unused = Vec::new();
        let deserializer = toml::Deserializer::new(&content);
        let mut config: PksConfig =
            serde_ignored::deserialize(deserializer, |p| unused.push(p.to_string()))?;
        // 🟠-3（审计批次 03）：未知字段告警改用 tracing::warn!（原为 eprintln!）。
        //
        // 原因：eprintln! 直接写 stderr，不经 tracing 管线。生产环境的日志聚合系统
        // （Loki/ELK/Datadog）只采集 tracing 输出，stderr 的告警会被遗漏。配置中存在
        // 未知字段往往意味着拼写错误（如 `region_siz_mb` 应为 `region_size_mb`），
        // 运维必须能在日志平台搜到——否则错误的配置被静默忽略，参数实际未生效。
        // 此处保持"不阻止启动"语义（未知字段已 serde_ignored 忽略），仅升级可观测通道。
        if !unused.is_empty() {
            tracing::warn!(
                path = ?path.as_ref(),
                unused_fields = ?unused,
                "config file has unknown fields (ignored, startup continues, possibly a typo)"
            );
        }

        merge::fill_defaults(&mut config);
        Ok(config)
    }

    /// 导出当前配置到 TOML 文件
    pub fn save<P: AsRef<Path>>(&self, path: P) -> PksResult<()> {
        // 错误通过 #[from] ConfigSerialize 传播，保留完整 source 链（铁律 19）
        let content = toml::to_string_pretty(self)?;
        // 审计 10 🟠-3：原 std::fs::write 无 fsync，断电配置丢。改用 atomic_write（write tmp→fsync→rename→fsync 父目录）
        pks_common::io_util::pks_atomic_write(path.as_ref(), content.as_bytes())
            .map_err(|e| PksError::ConfigError(format!("config write failed: {}", e)))?;
        Ok(())
    }

    /// 校验配置合法性
    pub fn validate(&self) -> PksResult<()> {
        if self.version != PKS_CONFIG_VERSION {
            return Err(PksError::ConfigError(pks_common::i18n::msg(
                "unsupported config version: {0}, expected: {1}",
                &[&self.version.to_string(), &PKS_CONFIG_VERSION.to_string()],
            )));
        }
        if self.bitcask.region_size_mb == 0 {
            return Err(PksError::ConfigError(
                "bitcask.region_size_mb must be > 0".to_string(),
            ));
        }
        // 默认行级安全模式枚举校验（非法值 fail-loud，对齐 hnsw.metric 式校验）
        if crate::auth::RlsMode::parse(&self.security.rls_mode).is_none() {
            return Err(PksError::ConfigError(pks_common::i18n::msg(
                "invalid security.rls_mode value '{0}' (valid: off | owner | strict)",
                &[&self.security.rls_mode],
            )));
        }
        // B121: 配置项上限约束，防止超大值导致资源耗尽
        if self.bitcask.region_size_mb > 4096 {
            return Err(PksError::ConfigError(format!(
                "bitcask.region_size_mb={} exceeds limit 4096",
                self.bitcask.region_size_mb
            )));
        }
        if self.hnsw.m == 0 {
            return Err(PksError::ConfigError("hnsw.m must be > 0".to_string()));
        }
        if self.hnsw.m > 512 {
            return Err(PksError::ConfigError(format!(
                "hnsw.m={} exceeds limit 512 (memory usage too high)",
                self.hnsw.m
            )));
        }
        if self.bm25.k1 <= 0.0 {
            return Err(PksError::ConfigError("bm25.k1 must be > 0".to_string()));
        }
        if !(0.0..=1.0).contains(&self.bm25.b) {
            return Err(PksError::ConfigError(pks_common::i18n::msg(
                "bm25.b must be in [0, 1]",
                &[],
            )));
        }
        if self.semantic_cache.max_entries == 0 {
            return Err(PksError::ConfigError(
                "semantic_cache.max_entries must be > 0".to_string(),
            ));
        }
        if self.semantic_cache.max_entries > 1_000_000 {
            return Err(PksError::ConfigError(format!(
                "semantic_cache.max_entries={} exceeds limit 1000000 (memory usage too high)",
                self.semantic_cache.max_entries
            )));
        }

        // 🟠-1（审计批次 03）：crypto_provider 与编译时 crypto-gm feature 一致性校验。
        //
        // 背景：BitcaskConfig.crypto_provider 默认 "gmcrypto"（SM4-GCM 国密实现），
        // 但 GmCryptoProvider 只在 crypto-gm feature 启用时编译存在。若用户关闭
        // crypto-gm（纯明文 + API Key 降级模式）却显式配 enable_encryption=true +
        // crypto_provider="gmcrypto"，原实现仅在运行时尝试加载 provider 时才报
        // CryptoError——配置加载/验证阶段无感知，错误暴露在写入路径深处，难以排查。
        //
        // 修复：在 validate() 中提前拦截。cfg!(feature) 是编译时常量，零运行时开销。
        // 注意：enable_encryption 默认 false，零配置启动不触发此校验（无行为变更）。
        //
        // 2026-09-19 收紧（fail-closed 三点收口之一）：原条件只拦 provider="gmcrypto"
        // 并提示"改用 internal（非国密降级）"——该承诺是假的：InternalProvider 模块
        // 同样门在 crypto-gm feature 后（pks-bitcask secure_record/mod.rs），非
        // crypto-gm 编译面下任何 provider 都无法创建。对齐主流 TDE 行为（MySQL
        // keyring 缺失即报错、MongoDB keyfile 缺失即拒启）：显式请求加密而能力
        // 不在编 = 一律拒绝，不再提供假降级路径。
        if self.bitcask.enable_encryption && !cfg!(feature = "crypto-gm") {
            return Err(PksError::ConfigError(pks_common::i18n::msg(
                "bitcask.enable_encryption=true but crypto-gm feature is not enabled in this build: \
                 no encryption provider (gmcrypto/internal) is compiled in. \
                 Encryption is an explicit security request with no silent degradation (fail-closed). \
                 Enable the crypto-gm feature, or set enable_encryption to false",
                &[],
            )));
        }

        // 🟠-4（审计批次 03）：废弃的 audit 字段告警。
        //
        // 背景：AuditConfig.dir / fsync_interval_secs 已标记 #[deprecated]（v2 审计
        // 改用内置表 __audit_log，走与普通表一致的存储路径，不再用独立 JSONL 文件）。
        // 但旧 TOML 配置含 [audit] dir="/var/log/audit" 不会报错——serde 仍正常反序列化，
        // 只是值不生效。用户可能误以为审计日志仍写入该目录，实际已存入 __audit_log 表。
        //
        // 修复：validate() 中检测非默认值时发出 tracing::warn!，让运维知道该字段已无效。
        // #[allow(deprecated)] 抑制编译器废弃告警——这里是有意读取废弃字段做检测。
        #[allow(deprecated)]
        {
            if self.audit.dir != AuditConfig::default().dir {
                tracing::warn!(
                    dir = %self.audit.dir,
                    "[audit].dir deprecated (v2 audit uses built-in table __audit_log), value has no effect"
                );
            }
            if self.audit.fsync_interval_secs != AuditConfig::default().fsync_interval_secs {
                tracing::warn!(
                    fsync_interval_secs = self.audit.fsync_interval_secs,
                    "[audit].fsync_interval_secs deprecated (v2 audit uses built-in table __audit_log), value has no effect"
                );
            }
        }

        // plan26 3.3：cluster 段阈值下限（0 会让后台线程每 30s 必触发分裂）
        if self.cluster.auto_split_threshold == 0 {
            return Err(PksError::ConfigError(pks_common::i18n::msg(
                "cluster.auto_split_threshold must be >= 1",
                &[],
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

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

#[cfg(test)]
#[path = "config_comprehensive_execution_tests.rs"]
mod config_comprehensive_execution_tests;
#[cfg(test)]
#[path = "config_env_override_tests.rs"]
mod config_env_override_tests;

#[cfg(test)]
mod diff_config_tests {
    use super::*;

    #[test]
    fn diff_identical_configs_is_empty() {
        let a = PksConfig::default();
        let b = PksConfig::default();
        assert!(diff_config_fields(&a, &b).is_empty(), "同配置零 diff");
    }

    #[test]
    fn diff_detects_changed_leaf_with_path() {
        let mut a = PksConfig::default();
        let mut b = PksConfig::default();
        a.bitcask.region_size_mb = 128;
        b.bitcask.region_size_mb = 256;
        let changes = diff_config_fields(&a, &b);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].field, "bitcask.region_size_mb");
        assert_eq!(changes[0].old_value, serde_json::json!(128));
        assert_eq!(changes[0].new_value, serde_json::json!(256));
    }

    #[test]
    fn diff_detects_added_and_removed_fields() {
        // 新增：b 有 a 没有的 key → old=Null；删除：反之 new=Null。
        // PksConfig 字段固定，用 JSON 层直测 diff_json 的增删分支
        let old = serde_json::json!({"seg": {"kept": 1, "gone": 2}});
        let new = serde_json::json!({"seg": {"kept": 1, "added": 3}});
        let mut out = Vec::new();
        diff_json("", &old, &new, &mut out);
        assert_eq!(out.len(), 2);
        let added = out.iter().find(|c| c.field == "seg.added").unwrap();
        assert_eq!(added.old_value, serde_json::Value::Null);
        assert_eq!(added.new_value, serde_json::json!(3));
        let removed = out.iter().find(|c| c.field == "seg.gone").unwrap();
        assert_eq!(removed.old_value, serde_json::json!(2));
        assert_eq!(removed.new_value, serde_json::Value::Null);
    }

    #[test]
    fn diff_json_type_change_is_leaf_change() {
        // 类型变化（对象→标量）整体记为叶子变更，不深入
        let old = serde_json::json!({"seg": {"a": 1}});
        let new = serde_json::json!({"seg": "scalar"});
        let mut out = Vec::new();
        diff_json("", &old, &new, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].field, "seg");
        assert_eq!(out[0].new_value, serde_json::json!("scalar"));
    }

    #[test]
    fn apply_report_serializable_shape() {
        // admin API 透传面：serde 往返
        let report = ConfigApplyReport {
            applied: vec!["bitcask.region_size_mb".into()],
            failed: vec![ConfigFieldFailure {
                field: "hnsw.m".into(),
                error: "out of range".into(),
            }],
            unwired_sections: vec!["gpu".into()],
        };
        let json = serde_json::to_string(&report).unwrap();
        let back: ConfigApplyReport = serde_json::from_str(&json).unwrap();
        assert_eq!(back.applied, vec!["bitcask.region_size_mb".to_string()]);
        assert_eq!(back.failed.len(), 1);
        assert_eq!(back.unwired_sections, vec!["gpu".to_string()]);
    }

    #[test]
    fn config_version_constant() {
        // 迁移校验锚点：版本变更必须显式（config_migration_tests 联动）
        assert_eq!(PKS_CONFIG_VERSION, 1);
    }
}

#[cfg(test)]
mod load_save_tests {
    use super::*;

    #[test]
    fn save_then_load_without_env_roundtrip() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("pks.toml");

        let mut cfg = PksConfig::default();
        cfg.bitcask.region_size_mb = 333;
        cfg.save(&path).expect("save 应成功");

        // load_without_env：不套环境变量覆盖，值原样往返
        let loaded = PksConfig::load_without_env(&path).expect("load 应成功");
        assert_eq!(loaded.bitcask.region_size_mb, 333);
    }

    #[test]
    fn load_missing_file_errors() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("nope.toml");
        assert!(PksConfig::load(&path).is_err());
        assert!(PksConfig::load_without_env(&path).is_err());
    }

    #[test]
    fn load_detects_unknown_fields_without_blocking() {
        // 未知字段：serde_ignored 忽略 + warn（不阻止启动），合法字段照常解析
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("typo.toml");
        std::fs::write(
            &path,
            "[bitcask]\nregion_size_mb = 64\nregion_siz_mb = 999\n", // 拼写错误字段
        )
        .unwrap();
        let cfg = PksConfig::load_without_env(&path).expect("未知字段不阻断");
        assert_eq!(cfg.bitcask.region_size_mb, 64, "合法字段正常生效");
    }

    #[test]
    fn validate_default_config_passes() {
        assert!(PksConfig::default().validate().is_ok(), "默认配置必须合法");
    }

    // ==================== 加密配置 fail-closed 契约（2026-09-19） ====================
    //
    // 修复回归锚：原校验只拦 provider="gmcrypto" 且提示"改用 internal（非国密
    // 降级）"——但 InternalProvider 同样门在 crypto-gm feature 后，该降级路径
    // 不存在（provider_from_config 非 crypto-gm 面恒 None）。收紧为：非
    // crypto-gm 编译面下 enable_encryption=true 一律拒绝，任何 provider 名
    // 都不给"配置看起来合法"的假象。

    #[test]
    fn validate_encryption_without_crypto_gm_rejected_regardless_of_provider() {
        if cfg!(feature = "crypto-gm") {
            // crypto-gm 在编：provider 合法，validate 不拦（生效链由 bitcask
            // set_encryption 契约测试覆盖）
            let mut cfg = PksConfig::default();
            cfg.bitcask.enable_encryption = true;
            assert!(cfg.validate().is_ok(), "crypto-gm 面不在此处拦");
        } else {
            // 非 crypto-gm 面：gmcrypto / internal / 任何名字 → 一律 Err
            for provider in ["gmcrypto", "internal", "custom"] {
                let mut cfg = PksConfig::default();
                cfg.bitcask.enable_encryption = true;
                cfg.bitcask.crypto_provider = provider.into();
                let err = cfg
                    .validate()
                    .err()
                    .unwrap_or_else(|| panic!("provider={provider} 非 crypto-gm 面必须拒绝"));
                let msg = format!("{err}");
                assert!(
                    msg.contains("crypto-gm") && msg.contains("enable_encryption"),
                    "错误指明修复路径：{msg}"
                );
                assert!(
                    !msg.contains("非国密降级"),
                    "不得再提供不存在的 internal 降级承诺：{msg}"
                );
            }
        }
    }
}
