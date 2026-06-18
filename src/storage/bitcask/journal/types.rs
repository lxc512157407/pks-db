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
    /// 确保写入偏移对齐到 eMMC 页大小
    ///
    /// eMMC 未对齐写入会触发 Read-Modify-Write，性能极差。
    /// 对齐到 512 字节（eMMC 通用页大小），消除 RMW 开销。
    pub(crate) fn ensure_alignment(&mut self) -> std::io::Result<()> {
        use std::io::Write;

        let align: u64 = 512;
        let rem = self.write_pos % align;
        if rem != 0 {
            let padding = (align - rem) as usize;
            self.file.write_all(&vec![0u8; padding])?;
            self.write_pos += padding as u64;
        }
        Ok(())
    }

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
    pub fn flush_batch(&mut self) -> std::io::Result<()> {
        use std::io::Write;

        if self.batch_buf.is_empty() {
            return Ok(());
        }

        // OPT-4: 确保写入偏移对齐到 eMMC 页边界，消除 RMW 开销
        self.ensure_alignment()?;

        self.file.write_all(&self.batch_buf)?;
        self.file.flush()?;
        self.write_pos += self.batch_buf.len() as u64;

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
