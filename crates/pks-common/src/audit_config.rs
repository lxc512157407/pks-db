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
    /// GC 快速检查间隔秒（默认 60）。
    ///
    /// 与 `gc_interval_secs` 组成双时钟：GC 线程每本值醒来一次检查热表水位，
    /// 若达到提前触发线（见 `gc_trigger_ratio`）立即 purge，不等大周期到点。
    /// 高写入速率下把"峰值内存"从 `max_entries` 压到 `max_entries × ratio`。
    /// 值越小响应越快、空转开销越大（检查本身只做一次计数查询，开销可忽略）。
    pub gc_check_interval_secs: u64,
    /// 提前触发系数（默认 0.8，取值 0.0~1.0）。
    ///
    /// 热表条数 ≥ `max_entries × 本值` 时 GC 提前触发（配合
    /// `gc_check_interval_secs` 快速检查）。例如 max_entries=5000、本值 0.8：
    /// 条数到 4000 即归档瘦身，而不是等攒满 5000 才动作——削掉 20% 峰值内存。
    /// 1.0 = 关闭提前触发（回到纯到点 GC 的旧行为）。
    pub gc_trigger_ratio: f64,
    /// 低水位系数（默认 0.5，取值 0.0~1.0）。
    ///
    /// GC 触发后 FIFO 驱逐的目标：删到 `max_entries × 本值` 为止（而非删到
    /// 恰好 max_entries）。与 `gc_trigger_ratio` 构成高低水位滞回：4000 触发、
    /// 删到 2500，两次 GC 之间可接收 1500 条，避免水位在触发线附近抖动导致
    /// GC 频繁空转。有效值自动 clamp 到 ≤ gc_trigger_ratio（低水位不得高于
    /// 触发线，否则删完仍在触发线上）。soak v9 实测口径：每条 ~80KB，
    /// max_entries=5000 时峰值内存 ≈ 4000×80KB=320MB（旧口径 5000 条满表）。
    pub gc_low_watermark_ratio: f64,
    /// 审计写入 channel 容量（默认 1000）。
    ///
    /// 业务线程 audit() → channel → 后台 writer 落表。channel 是内存中的
    /// 在途缓冲：容量 × 单条大小 ≈ 峰值积压内存（soak v9 实测 ~80KB/条，
    /// 旧默认 10000 ≈ 800MB 上限）。写满后业务线程背压阻塞（fail-open 语义
    /// 不丢已 send 的条目，但新 audit 调用会慢）。低内存部署可降到 200~500；
    /// 高突发写入场景可调回 5000~10000 吸收毛刺。0 表示用默认值 1000。
    pub channel_capacity: u64,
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
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Default 全字段口径（GC 双时钟/水位系数/channel 容量的文档化默认值）
    #[test]
    fn default_matches_documented_values() {
        let c = AuditConfig::default();
        assert!(c.enabled);
        assert_eq!(c.retention_days, 0, "默认禁用按天保留");
        assert_eq!(c.max_entries, 0, "默认不限热表条数");
        assert_eq!(c.archive_dir, "audit_archive");
        assert_eq!(c.gc_interval_secs, 3600, "GC 大周期 1 小时");
        assert_eq!(c.gc_check_interval_secs, 60, "GC 快速检查 60s");
        assert_eq!(c.gc_trigger_ratio, 0.8);
        assert_eq!(c.gc_low_watermark_ratio, 0.5);
        assert_eq!(c.channel_capacity, 1000);
    }

    /// 低水位必须不高于触发线（滞回有效性），Default 自身满足
    #[test]
    fn default_low_watermark_not_above_trigger() {
        let c = AuditConfig::default();
        assert!(
            c.gc_low_watermark_ratio <= c.gc_trigger_ratio,
            "低水位 {} 高于触发线 {}，滞回失效",
            c.gc_low_watermark_ratio,
            c.gc_trigger_ratio
        );
    }

    /// serde default：空 TOML/JSON 反序列化不报错且等于 Default
    #[test]
    fn serde_default_deserializes_empty_object() {
        let c: AuditConfig = serde_json::from_str("{}").expect("全字段 serde(default)");
        let d = AuditConfig::default();
        assert_eq!(c, d);
    }

    /// 旧配置含已废弃字段仍可解析（向后兼容承诺）
    #[test]
    fn serde_parses_legacy_deprecated_fields() {
        let c: AuditConfig = serde_json::from_str(
            r#"{"enabled": true, "dir": "/var/audit", "fsync_interval_secs": 10}"#,
        )
        .expect("废弃字段仅为兼容保留，不拒绝解析");
        assert_eq!(c.dir, "/var/audit");
        assert_eq!(c.fsync_interval_secs, 10);
        assert_eq!(c.retention_days, 0, "未设置的字段落默认");
    }
}
