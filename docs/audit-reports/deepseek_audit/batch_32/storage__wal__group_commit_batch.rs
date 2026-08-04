//! Group Commit 批量写入与后台循环实现（拆分自 group_commit.rs）

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::group_commit::GroupCommitWal;
use super::types::WalWriteRequest;

/// Group Commit 攒批策略（铁律 3/9：真 struct 聚合，非 #[allow] 压制）
///
/// 将原 `group_commit_loop` 的 4 个阈值参数聚合为一个内聚的批量策略对象。
/// 字段语义：
/// - `max_batch`: 单批最大记录数（攒批上限）
/// - `max_wait`:  攒批最长等待时长（达到即提前 flush）
/// - `max_size`:  单个 WAL 文件最大字节数（轮转阈值）
/// - `flush_bytes_threshold`: OPT-2 eMMC 自适应刷盘字节阈值
///   （>0 时，攒批字节数达到该值提前 flush，对齐擦除块边界避免 RMW）
#[derive(Clone, Copy, Debug)]
pub struct BatchPolicy {
    /// 单批最大记录数
    pub max_batch: usize,
    /// 攒批最长等待时长
    pub max_wait: Duration,
    /// 单个 WAL 文件最大字节数（轮转阈值）
    pub max_size: u64,
    /// OPT-2: eMMC 自适应刷盘字节阈值（0 表示禁用字节触发）
    pub flush_bytes_threshold: usize,
}

impl GroupCommitWal {
    /// Group Commit 后台循环
    pub(crate) fn group_commit_loop(
        wal_path: &Path,
        rx: crossbeam_channel::Receiver<WalWriteRequest>,
        shutdown: Arc<AtomicBool>,
        _lsn: Arc<AtomicU64>,
        policy: BatchPolicy,
    ) {
        let max_batch = policy.max_batch;
        let max_wait = policy.max_wait;
        let max_size = policy.max_size;
        let flush_bytes_threshold = policy.flush_bytes_threshold;
        let mut writer = match Self::open_wal_writer(wal_path) {
            Some(w) => w,
            None => return,
        };
        let mut file_size: u64 = 0;
        let mut batch: Vec<WalWriteRequest> = Vec::with_capacity(max_batch);
        let mut done_senders: Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)> = Vec::new();

        loop {
            batch.clear();
            done_senders.clear();
            // 关闭前：排空通道中剩余请求
            if shutdown.load(Ordering::Relaxed) {
                Self::drain_remaining(
                    &mut writer,
                    &rx,
                    &mut batch,
                    &mut done_senders,
                    &mut file_size,
                    max_size,
                    wal_path,
                );
                break;
            }
            // 阻塞等第一个请求
            match rx.recv_timeout(max_wait) {
                Ok(req) => {
                    batch.push(req);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            // 非阻塞收集更多请求
            Self::collect_batch(&rx, &mut batch, max_batch, max_wait);
            // OPT-2: eMMC 自适应刷盘 — 攒批字节数达到阈值提前 flush
            //
            // eMMC 写小于擦除块（4KB）会触发 Read-Modify-Write，性能极差。
            // 达到字节阈值立即刷盘，对齐擦除块边界，避免 RMW。
            if flush_bytes_threshold > 0 {
                let pending_bytes = Self::estimate_batch_bytes(&batch);
                if pending_bytes >= flush_bytes_threshold {
                    Self::flush_batch(
                        &mut writer,
                        &mut batch,
                        &mut done_senders,
                        &mut file_size,
                        max_size,
                        wal_path,
                    );
                    continue;
                }
            }
            // 批量写入 + 单次 fsync
            Self::flush_batch(
                &mut writer,
                &mut batch,
                &mut done_senders,
                &mut file_size,
                max_size,
                wal_path,
            );
        }
        // #1 FIX: WAL 关闭前的最终 flush 失败必须被记录
        // 若 flush 失败（磁盘满/IO错误），已 ack 的 LSN 实际未落盘，崩溃恢复时丢失数据
        if let Err(e) = writer.flush() {
            tracing::error!(
                error = %e,
                file_size,
                "WAL 最终 flush 失败，可能丢失已 ack 的数据"
            );
        }
    }

    /// OPT-2: 估算 batch 的总字节数（用于 eMMC 自适应刷盘决策）
    ///
    /// 记录格式（ARIES 增强）:
    ///   frame_len(4) + lsn(8) + txn_id(8) + prev_lsn(8) + op_type(1)
    ///   + table_len(2) + table + key(8) + data_len(4) + data + crc(4)
    fn estimate_batch_bytes(batch: &[WalWriteRequest]) -> usize {
        batch
            .iter()
            .flat_map(|req| req.entries.iter())
            .map(|entry| {
                let tb = entry.table.as_bytes();
                4 + 8 + 8 + 8 + 1 + 2 + tb.len() + 8 + 4 + entry.data.len() + 4
            })
            .sum()
    }

    /// 打开 WAL 文件并创建 BufWriter，失败时打印错误并返回 None
    fn open_wal_writer(wal_path: &Path) -> Option<BufWriter<File>> {
        match OpenOptions::new().create(true).append(true).open(wal_path) {
            Ok(f) => Some(BufWriter::with_capacity(64 * 1024, f)),
            Err(e) => {
                eprintln!("WAL: failed to open {}: {}", wal_path.display(), e);
                None
            }
        }
    }

    /// 关闭前排空通道中剩余的请求并写入
    /// WAL5 修复：改用阻塞 recv() 排空，配合 Drop 中的 drop(tx) 确保不遗漏并发请求。
    /// 当通道关闭且排空后，recv() 返回 Disconnected，循环自然退出。
    fn drain_remaining(
        writer: &mut BufWriter<File>,
        rx: &crossbeam_channel::Receiver<WalWriteRequest>,
        batch: &mut Vec<WalWriteRequest>,
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        // WAL5: 使用阻塞 recv() 替代 try_recv()，确保所有在途请求被处理。
        // Drop 中会关闭通道（drop(tx)），recv() 在排空后返回 Err(Disconnected)。
        while let Ok(req) = rx.recv() {
            batch.push(req);
        }
        if !batch.is_empty() {
            Self::flush_batch(writer, batch, done_senders, file_size, max_size, wal_path);
        }
    }

    /// 攒批：非阻塞收集更多请求
    fn collect_batch(
        rx: &crossbeam_channel::Receiver<WalWriteRequest>,
        batch: &mut Vec<WalWriteRequest>,
        max_batch: usize,
        max_wait: Duration,
    ) {
        let deadline = Instant::now() + max_wait;
        while batch.len() < max_batch {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(req) => batch.push(req),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => break,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    /// 批量写入 + fsync + 文件轮转 + 通知
    fn flush_batch(
        writer: &mut BufWriter<File>,
        batch: &mut [WalWriteRequest],
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        done_senders.clear();
        let (has_checkpoint, size_delta) = Self::write_records_batch(writer, batch, done_senders);

        // 单次 fsync（Group Commit 核心）
        // 17-🔴-2: 用 sync_all 而非 sync_data（fdatasync）。WAL 是 append-only 持续增长的，
        // 新增数据块涉及文件大小与分配元数据，fdatasync 不保证刷这些；掉电后 WAL 尾部
        // 可能不可达（经典 fdatasync+append 陷阱）。sync_all 同时刷数据与元数据。
        let fsync_result = writer.flush().and_then(|_| writer.get_ref().sync_all());

        *file_size += size_delta;

        // Checkpoint 强制轮转：推到阈值使 maybe_rotate_file 执行 flush+rename+reopen。
        // 必须在 notify 之前完成，保证同步 write() 返回时后续写入落到新文件。
        if has_checkpoint {
            *file_size = max_size.max(1);
        }
        Self::maybe_rotate_file(writer, file_size, max_size, wal_path);

        // 通知所有等待者（checkpoint 调用方在 rotate 完成后才收到信号）
        Self::notify_waiters(done_senders, fsync_result);
    }
}
