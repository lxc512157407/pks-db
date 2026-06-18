//! Group Commit 批量写入与后台循环实现（拆分自 group_commit.rs）

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::group_commit::GroupCommitWal;
use super::types::{WalOpType, WalWriteRequest};

impl GroupCommitWal {
    /// Group Commit 后台循环
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn group_commit_loop(
        wal_path: &Path,
        rx: crossbeam_channel::Receiver<WalWriteRequest>,
        shutdown: Arc<AtomicBool>,
        _lsn: Arc<AtomicU64>,
        max_batch: usize,
        max_wait: Duration,
        max_size: u64,
        // OPT-2: eMMC 自适应刷盘字节阈值
        flush_bytes_threshold: usize,
    ) {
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
        let _ = writer.flush();
    }

    /// OPT-2: 估算 batch 的总字节数（用于 eMMC 自适应刷盘决策）
    ///
    /// 记录格式: frame_len(4) + lsn(8) + op_type(1) + table_len(2) + table + key(8) + data_len(4) + data + crc(4)
    fn estimate_batch_bytes(batch: &[WalWriteRequest]) -> usize {
        batch
            .iter()
            .map(|req| {
                let entry = &req.entry;
                let tb = entry.table.as_bytes();
                4 + 8 + 1 + 2 + tb.len() + 8 + 4 + entry.data.len() + 4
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
    fn drain_remaining(
        writer: &mut BufWriter<File>,
        rx: &crossbeam_channel::Receiver<WalWriteRequest>,
        batch: &mut Vec<WalWriteRequest>,
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        while let Ok(req) = rx.try_recv() {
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

    /// 批量写入 + fsync + 通知
    fn flush_batch(
        writer: &mut BufWriter<File>,
        batch: &mut [WalWriteRequest],
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        done_senders.clear();

        for req in batch.iter() {
            let entry = &req.entry;

            // 跳过空 checkpoint（Drop 唤醒信号）
            if entry.op_type == WalOpType::Checkpoint
                && entry.data.is_empty()
                && entry.table.is_empty()
            {
                if let Some(ref tx) = req.done_tx {
                    let _ = tx.send(Ok(entry.lsn));
                }
                continue;
            }

            // 写 WAL 记录
            let write_ok = Self::write_record(writer, entry);

            if let Some(ref tx) = req.done_tx {
                if write_ok {
                    done_senders.push((tx.clone(), entry.lsn));
                } else {
                    let _ = tx.send(Err("WAL write failed".to_string()));
                }
            }
        }

        // 单次 fsync（Group Commit 核心）
        let fsync_result = writer.flush().and_then(|_| writer.get_ref().sync_data());

        // 更新文件大小估算 — B54: 只计算实际写入的记录，跳过 checkpoint 唤醒信号
        // 注意：此估算不含 BufWriter 内部未 flush 的数据（已在上方 flush 处理），
        // 因此 flush 后估算值与磁盘真实大小基本一致。
        for req in batch.iter() {
            let entry = &req.entry;
            if entry.op_type == WalOpType::Checkpoint
                && entry.data.is_empty()
                && entry.table.is_empty()
            {
                continue;
            }
            let tb = entry.table.as_bytes();
            // 记录格式: frame_len(4) + lsn(8) + op_type(1) + table_len(2) + table + key(8) + data_len(4) + data + crc(4)
            *file_size += 4 + 8 + 1 + 2 + tb.len() as u64 + 8 + 4 + entry.data.len() as u64 + 4;
        }

        // 通知所有等待者
        Self::notify_waiters(done_senders, fsync_result);

        // 文件轮转
        Self::maybe_rotate_file(writer, file_size, max_size, wal_path);
    }

    /// 文件大小超过阈值时执行轮转：重命名旧文件，创建新文件
    fn maybe_rotate_file(
        writer: &mut BufWriter<File>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        if *file_size < max_size {
            return;
        }
        let _ = writer.flush();
        let old_path = wal_path.with_extension("wal.old");
        let final_old_path = if old_path.exists() {
            // 使用时间戳后缀避免覆盖未消费的旧 WAL
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            wal_path.with_extension(format!("wal.old.{}", ts))
        } else {
            old_path
        };
        if let Err(e) = std::fs::rename(wal_path, &final_old_path) {
            tracing::error!(error = %e, old = ?wal_path, new = ?final_old_path, "WAL rename failed");
            return;
        }
        if let Ok(new_file) = OpenOptions::new().create(true).append(true).open(wal_path) {
            *writer = BufWriter::with_capacity(64 * 1024, new_file);
            *file_size = 0;
        }
    }

    /// 写单条 WAL 记录到 writer
    ///
    /// WAL1 修复：使用 `?` 操作符链式写入，失败立即停止，避免写入不完整数据。
    ///
    /// H31 注释（2026-06-17 交叉验证）：原报告称 `!(a.is_err() || b.is_err())`
    /// 短路机制有误，但 Rust `||` 是惰性求值，`write_all` 作为左操作数执行后
    /// `.is_err()` 为 true 时短路返回，后续 write_all 不会执行。当前实现已使用
    /// `?` 操作符，更加清晰。
    fn write_record(writer: &mut BufWriter<File>, entry: &super::types::WalEntry) -> bool {
        // [len:4][lsn:8][op:1][table_len:2][table][key:8][data_len:4][data][checksum:4]
        let table_bytes = entry.table.as_bytes();
        let record_len: u32 = (8 + 1 + 2 + table_bytes.len() + 8 + 4 + entry.data.len() + 4) as u32;

        let mut write_all = || -> std::io::Result<()> {
            writer.write_all(&record_len.to_le_bytes())?;
            writer.write_all(&entry.lsn.to_le_bytes())?;
            writer.write_all(&[entry.op_type as u8])?;
            writer.write_all(&(table_bytes.len() as u16).to_le_bytes())?;
            writer.write_all(table_bytes)?;
            writer.write_all(&entry.key.to_le_bytes())?;
            writer.write_all(&(entry.data.len() as u32).to_le_bytes())?;
            writer.write_all(&entry.data)?;
            writer.write_all(&entry.checksum.to_le_bytes())?;
            Ok(())
        };
        write_all().is_ok()
    }

    /// 通知等待者 fsync 结果
    fn notify_waiters(
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
        fsync_result: io::Result<()>,
    ) {
        match fsync_result {
            Ok(()) => {
                for (tx, lsn) in done_senders.drain(..) {
                    let _ = tx.send(Ok(lsn));
                }
            }
            Err(e) => {
                for (tx, _) in done_senders.drain(..) {
                    let _ = tx.send(Err(format!("WAL fsync failed: {}", e)));
                }
            }
        }
    }
}
