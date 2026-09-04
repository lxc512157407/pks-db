//! 审计配置（Plan34 S4-批A 自 src/config/subconfigs.rs 下沉）
//!
//! AuditConfig 是 executor/audit/audit_log.rs（AuditLogManager::from_config /
//! retention_from_config）的签名依赖类型；pks-executor 立 crate（S4-批C）
//! 前先契约化入 pks-common，根包 config 域原位 re-export，
//! 全库 `crate::config::AuditConfig` 引用零改动。

use serde::{Deserialize, Serialize};

/// 审计日志配置
///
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
    /// 审计日志保留天数（默认 0 = 禁用按天保留）。
    ///
    /// `>0` 时启动后台 GC 线程：超期记录先归档到 WORM 文件（保留完整 SM3 哈希链），
    /// 再从热表删除。热表 verify_audit_chain 从 head_hash 开始校验（链不断裂）。
    pub retention_days: u64,
    /// 热表条数上限（默认 0 = 不限）。
    ///
    /// `>0` 时与 retention_days 共用同一 GC 线程：热表条数超限即按 key 升序
    /// FIFO 驱逐（同样先归档 WORM 再删）。嵌入式长驻场景按实测 0.11MB/条
    /// 量级定价：10000 条 ≈ 1.1GB，1000 条 ≈ 110MB。
    /// 两者都为 0 时无 GC 线程（与历史行为一致——注意无限累积风险，
    /// 见 docs/reports/soak-dual-baseline-20260901.md §四）。
    pub max_entries: u64,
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
            max_entries: 0,
            archive_dir: "audit_archive".to_string(),
            gc_interval_secs: 3600,
        }
    }
}
