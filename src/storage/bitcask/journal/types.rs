//! Journal 子模块 — 类型定义
//!
//! 包含同步策略（SyncPolicy）、写入器（JournalWriter）、
//! mmap 读状态（MmapState）以及批量写入结果（BatchResult）。

use memmap2::Mmap;
use std::fs::File;
use std::path::PathBuf;

// ── 同步策略 ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
pub enum SyncPolicy {
    /// 每次 flush() 调用才 fsync（默认，最高性能）
    #[default]
    OnFlush,
    /// 真正的 group commit：收集一批写入后单次 fsync
    GroupCommit { max_batch: usize },
    /// 每次写入后 fsync（最高安全，最低性能）
    WriteThrough,
}

// ── 内部写入器 ──────────────────────────────────────────────────────────

pub(crate) struct JournalWriter {
    pub file: File,
    /// 当前写入位置（文件末尾）
    pub write_pos: u64,
    /// group commit 缓冲：多条记录攒在一起，单次 write_all + fsync
    pub batch_buf: Vec<u8>,
    /// 缓冲中的记录数
    pub batch_count: usize,
    /// 缓冲最大字节数（超过后自动 flush）
    pub batch_max_bytes: usize,
    /// 缓冲最大记录数（超过后自动 flush）
    pub batch_max_count: usize,
    /// 上次 flush 时间（用于定时 flush）
    pub last_flush: std::time::Instant,
    /// flush 间隔（毫秒）
    pub flush_interval_ms: u64,
}

impl JournalWriter {
    /// 创建新的写入器
    pub fn new(file: File) -> Self {
        let write_pos = file.metadata().map(|m| m.len()).unwrap_or(0);
        Self {
            file,
            write_pos,
            batch_buf: Vec::with_capacity(256 * 1024),
            batch_count: 0,
            batch_max_bytes: 256 * 1024,
            batch_max_count: 1024,
            last_flush: std::time::Instant::now(),
            flush_interval_ms: 10,
        }
    }

    /// 将缓冲区中的数据一次性写入文件并 flush
    ///
    /// H115 修复：write_all 成功后立即更新 write_pos，确保一致性。
    /// M17 修复：flush 失败必须返回 Err，调用方不能误认为已落盘。
    ///
    /// 注意：ensure_alignment 已移除——它在 flush 时插入的填充字节会改变
    /// 文件内偏移，但 append() 中预先计算的 payload_offset 无法感知这些填充，
    /// 导致后续读取时偏移错位（返回垃圾数据或空值）。
    pub fn flush_batch(&mut self) -> std::io::Result<()> {
        use std::io::Write;

        if self.batch_buf.is_empty() {
            return Ok(());
        }

        // H115: write_all 成功后立即更新 write_pos，确保一致性
        let buf_len = self.batch_buf.len() as u64;
        let new_write_pos = self.write_pos.checked_add(buf_len).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "L29: bitcask journal write_pos overflow",
            )
        })?;
        self.file.write_all(&self.batch_buf)?;
        self.write_pos = new_write_pos;

        self.file.flush()?;

        self.batch_buf.clear();
        self.batch_count = 0;
        self.last_flush = std::time::Instant::now();
        Ok(())
    }
}

// ── mmap 读状态 ─────────────────────────────────────────────────────────

/// mmap 读状态
pub struct MmapState {
    pub mmap: Mmap,
    /// mmap 覆盖的文件长度
    pub len: u64,
}

// ── 批量写入结果 ────────────────────────────────────────────────────────

/// 批量写入结果
pub struct BatchResult {
    /// 每个 payload 在文件中的起始偏移（payload 区域起始，不含帧头）
    pub offsets: Vec<u64>,
}

// ── Journal 数据结构 ────────────────────────────────────────────────────

/// WAL 日志结构体
pub struct Journal {
    pub(crate) path: PathBuf,
    /// 写入互斥：单写入者模型
    pub(crate) writer: std::sync::Mutex<JournalWriter>,
    /// mmap 读状态（ArcSwap 实现无锁读取）
    pub(crate) mmap_state: arc_swap::ArcSwap<MmapState>,
    pub(crate) sync_policy: SyncPolicy,
    pub(crate) delete_on_drop: bool,
}
