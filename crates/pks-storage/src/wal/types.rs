use std::path::{Path, PathBuf};
use std::time::Duration;

/// WAL 线上契约类型已下沉 `pks_common::wal`（Plan34：WalEntry/WalOpType/LSN newtype 族
/// 为 storage/distributed/hooks/executor 四域线上契约）。此处 re-export 保持
/// 全库 `crate::wal::types::*` 引用零改动。本文件仅保留 storage 内部类型
/// （WalWriteRequest 通道消息 / WalConfig 存储配置）。
pub use pks_common::wal::{GlobalLsn, ObserveLsn, TxnId, WalEntry, WalLsn, WalOpType};

/// WAL 写入请求（内部通道消息）
///
/// 一次请求可携带多条 entry：单条写入路径放入 `vec![entry]`，
/// 批量写入路径直接放入整批，实现「1 次 channel 交互 + 1 次批量 LSN 分配」。
pub(crate) struct WalWriteRequest {
    pub entries: Vec<WalEntry>,
    /// 写入完成通知（仅单条同步写入路径使用；批量异步路径为 None）
    pub done_tx: Option<std::sync::mpsc::Sender<Result<u64, String>>>,
}

/// Group Commit WAL 配置
pub struct WalConfig {
    /// WAL 文件路径
    pub path: PathBuf,
    /// 最大攒批数（达到此数量立即 fsync）
    pub max_batch_size: usize,
    /// 最大攒批等待时间（超过此时间强制 fsync）
    pub max_batch_wait: Duration,
    /// WAL 文件最大大小（超过后轮转）
    pub max_file_size: u64,
    /// OPT-2: eMMC 自适应刷盘阈值（字节数）
    ///
    /// 攒批数据达到此字节数立即 fsync，对齐 eMMC 擦除块大小（默认 4KB），
    /// 避免小于擦除块的写入触发 Read-Modify-Write，显著提升小写性能。
    /// 设为 0 表示不按字节触发，仅按 max_batch_size/max_batch_wait 触发。
    pub flush_bytes_threshold: usize,
}

impl WalConfig {
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            max_batch_size: 64,
            max_batch_wait: Duration::from_millis(1),
            max_file_size: 256 * 1024 * 1024, // 256MB
            // OPT-2: 默认 4KB 对齐 eMMC 擦除块，小写性能 +50-100%
            flush_bytes_threshold: 4096,
        }
    }

    /// 激进配置：高吞吐场景
    pub fn high_throughput(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            max_batch_size: 256,
            max_batch_wait: Duration::from_millis(2),
            max_file_size: 1024 * 1024 * 1024, // 1GB
            // 高吞吐场景下放大阈值，进一步降低 fsync 次数
            flush_bytes_threshold: 16 * 1024,
        }
    }

    /// OPT-2: 嵌入式 eMMC 优化配置
    ///
    /// 针对 eMMC 小写场景调优：4KB 对齐刷盘 + 短超时防饿死。
    pub fn embedded_emmc(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            max_batch_size: 128,
            max_batch_wait: Duration::from_millis(100),
            max_file_size: 64 * 1024 * 1024, // 64MB
            flush_bytes_threshold: 4096,
        }
    }
}

#[cfg(test)]
mod wal_config_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn default_config_values() {
        let cfg = WalConfig::new("/tmp/wal");
        assert_eq!(cfg.max_batch_size, 64);
        assert_eq!(cfg.max_batch_wait, Duration::from_millis(1));
        assert_eq!(cfg.max_file_size, 256 * 1024 * 1024);
        assert_eq!(cfg.flush_bytes_threshold, 4096);
    }

    #[test]
    fn high_throughput_config() {
        let cfg = WalConfig::high_throughput("/tmp/wal");
        assert_eq!(cfg.max_batch_size, 256);
        assert_eq!(cfg.max_batch_wait, Duration::from_millis(2));
        assert_eq!(cfg.max_file_size, 1024 * 1024 * 1024);
        assert_eq!(cfg.flush_bytes_threshold, 16 * 1024);
    }

    #[test]
    fn embedded_emmc_config() {
        let cfg = WalConfig::embedded_emmc("/tmp/wal");
        assert_eq!(cfg.max_batch_size, 128);
        assert_eq!(cfg.max_batch_wait, Duration::from_millis(100));
        assert_eq!(cfg.max_file_size, 64 * 1024 * 1024);
        assert_eq!(cfg.flush_bytes_threshold, 4096);
    }

    #[test]
    fn path_persists_across_configs() {
        let cfg1 = WalConfig::new("/data/wal");
        let cfg2 = WalConfig::high_throughput("/data/wal");
        let cfg3 = WalConfig::embedded_emmc("/data/wal");
        assert_eq!(cfg1.path, cfg2.path);
        assert_eq!(cfg2.path, cfg3.path);
    }
}
