//! Group Commit WAL 写入与轮转辅助函数。

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::Path;

use super::group_commit::GroupCommitWal;
use super::types::{WalEntry, WalOpType, WalWriteRequest};

impl GroupCommitWal {
    /// 判断 entry 是否为 checkpoint 唤醒信号（空 payload，仅触发轮转）
    pub(super) fn is_checkpoint_signal(entry: &WalEntry) -> bool {
        entry.op_type == WalOpType::Checkpoint && entry.data.is_empty() && entry.table.is_empty()
    }

    /// 写入一批记录，收集等待者与文件大小增量，返回是否含同步 checkpoint
    pub(super) fn write_records_batch(
        writer: &mut BufWriter<File>,
        batch: &[WalWriteRequest],
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
    ) -> (bool, u64) {
        let mut has_checkpoint = false;
        let mut size_delta = 0u64;

        for req in batch.iter() {
            let entry = &req.entry;
            if Self::is_checkpoint_signal(entry) {
                if let Some(ref tx) = req.done_tx {
                    has_checkpoint = true;
                    done_senders.push((tx.clone(), entry.lsn));
                }
                continue;
            }

            let write_ok = Self::write_record(writer, entry);
            let tb = entry.table.as_bytes();
            size_delta += 4 + 8 + 1 + 2 + tb.len() as u64 + 8 + 4 + entry.data.len() as u64 + 4;

            if let Some(ref tx) = req.done_tx {
                if write_ok {
                    done_senders.push((tx.clone(), entry.lsn));
                } else {
                    let _ = tx.send(Err("WAL write failed".to_string()));
                }
            }
        }
        (has_checkpoint, size_delta)
    }

    /// 文件大小超过阈值时执行轮转：重命名旧文件，创建新文件
    ///
    /// B113: 轮转过程中任何步骤失败都记录 error 并停止后续操作，
    /// 防止在损坏的文件上继续写入导致数据不一致。
    pub(super) fn maybe_rotate_file(
        writer: &mut BufWriter<File>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        if *file_size < max_size {
            return;
        }
        // B113: pre-rotate sync 失败时停止，避免未落盘数据在 rename 后丢失
        if let Err(e) = writer.flush().and_then(|_| writer.get_ref().sync_data()) {
            tracing::error!(error = %e, path = ?wal_path, "B113: WAL pre-rotate sync failed, aborting rotation");
            return;
        }
        let old_path = wal_path.with_extension("wal.old");
        let final_old_path = if old_path.exists() {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            wal_path.with_extension(format!("wal.old.{}", ts))
        } else {
            old_path
        };
        // B113: rename 失败时停止，继续写原文件会导致新旧数据混杂
        if let Err(e) = std::fs::rename(wal_path, &final_old_path) {
            tracing::error!(
                error = %e,
                old = ?wal_path,
                new = ?final_old_path,
                "B113: WAL rename failed, aborting rotation to prevent data corruption"
            );
            return;
        }
        // B113: 新文件创建失败时记录 error，不静默继续使用旧 writer（此时 writer 仍指向已 rename 的文件）
        match OpenOptions::new().create(true).append(true).open(wal_path) {
            Ok(new_file) => {
                let old_writer =
                    std::mem::replace(writer, BufWriter::with_capacity(64 * 1024, new_file));
                drop(old_writer);
                *file_size = 0;
            }
            Err(e) => {
                tracing::error!(
                    error = %e,
                    path = ?wal_path,
                    "B113: WAL 新文件创建失败，后续写入将失败（writer 仍指向已 rename 的旧文件）"
                );
            }
        }
    }

    /// 写单条 WAL 记录到 writer
    pub(super) fn write_record(writer: &mut BufWriter<File>, entry: &WalEntry) -> bool {
        let table_bytes = entry.table.as_bytes();
        // #30 FIX: 使用 u64 计算长度，校验是否超出 u32 范围后再转换
        // 避免 `as u32` 截断导致写入错误的长度值
        let record_len_u64 =
            8u64 + 1 + 2 + table_bytes.len() as u64 + 8 + 4 + entry.data.len() as u64 + 4;
        if record_len_u64 > u32::MAX as u64 {
            tracing::error!(
                record_len = record_len_u64,
                table = %entry.table,
                data_len = entry.data.len(),
                "WAL record length exceeds u32::MAX, skipping write"
            );
            return false;
        }
        let record_len = record_len_u64 as u32;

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
    pub(super) fn notify_waiters(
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
