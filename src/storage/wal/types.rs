use std::path::{Path, PathBuf};
use std::time::Duration;

/// WAL 单条记录
#[derive(Debug, Clone)]
pub struct WalEntry {
    /// LSN (Log Sequence Number)
    pub lsn: u64,
    /// 操作类型
    pub op_type: WalOpType,
    /// 表名
    pub table: String,
    /// key
    pub key: i64,
    /// 序列化后的数据（bincode）
    pub data: Vec<u8>,
    /// CRC32 校验和
    pub checksum: u32,
}

/// WAL 操作类型
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
pub enum WalOpType {
    Insert = 1,
    Update = 2,
    Delete = 3,
    Commit = 4,
    Checkpoint = 5,
}

impl WalOpType {
    pub(crate) fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Insert),
            2 => Some(Self::Update),
            3 => Some(Self::Delete),
            4 => Some(Self::Commit),
            5 => Some(Self::Checkpoint),
            _ => None,
        }
    }
}

/// WAL 写入请求（内部通道消息）
pub(crate) struct WalWriteRequest {
    pub entry: WalEntry,
    /// 写入完成通知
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
