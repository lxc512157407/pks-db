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
            for entry in &req.entries {
                if Self::is_checkpoint_signal(entry) {
                    if let Some(ref tx) = req.done_tx {
                        has_checkpoint = true;
                        done_senders.push((tx.clone(), entry.lsn));
                    }
                    continue;
                }

                let write_ok = Self::write_record(writer, entry);
                let tb = entry.table.as_bytes();
                // BUG-FIX: 补上 ARIES 新增的 txn_id(8) + prev_lsn(8) = 16 字节，
                // 与 write_record 实际写入布局对齐（之前漏算导致 file_size 偏小、轮转延迟）。
                size_delta +=
                    4 + 8 + 8 + 8 + 1 + 2 + tb.len() as u64 + 8 + 4 + entry.data.len() as u64 + 4;

                if let Some(ref tx) = req.done_tx {
                    if write_ok {
                        done_senders.push((tx.clone(), entry.lsn));
                    } else {
                        let _ = tx.send(Err("WAL write failed".to_string()));
                    }
                }
            }
        }
        (has_checkpoint, size_delta)
    }

    /// 文件大小超过阈值时执行轮转：重命名旧文件，创建新文件
    pub(super) fn maybe_rotate_file(
        writer: &mut BufWriter<File>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        if *file_size < max_size {
            return;
        }
        if let Err(e) = writer.flush().and_then(|_| writer.get_ref().sync_data()) {
            tracing::error!(error = %e, path = ?wal_path, "WAL pre-rotate sync failed");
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
        if let Err(e) = std::fs::rename(wal_path, &final_old_path) {
            tracing::error!(error = %e, old = ?wal_path, new = ?final_old_path, "WAL rename failed");
            return;
        }
        if let Ok(new_file) = OpenOptions::new().create(true).append(true).open(wal_path) {
            let old_writer =
                std::mem::replace(writer, BufWriter::with_capacity(64 * 1024, new_file));
            drop(old_writer);
            *file_size = 0;
        } else {
            // STORAGE-004 修复：新文件 open 失败时记录错误，避免写入进入"黑洞"文件
            tracing::error!(
                path = ?wal_path,
                "WAL rotation: new file creation failed after rename, \
                 subsequent writes will fail until manually resolved"
            );
        }
    }

    /// 写单条 WAL 记录到 writer
    ///
    /// 记录格式（ARIES 增强）：
    ///   frame_len(4) + lsn(8) + txn_id(8) + prev_lsn(8) + op_type(1)
    ///   + table_len(2) + table + key(8) + data_len(4) + data + crc(4)
    pub(super) fn write_record(writer: &mut BufWriter<File>, entry: &WalEntry) -> bool {
        let table_bytes = entry.table.as_bytes();
        // BUG-FIX: table_len 字段为 u16，超长表名会静默截断导致 WAL 帧错位损坏。
        if table_bytes.len() > u16::MAX as usize {
            tracing::error!(
                table = %entry.table,
                table_len = table_bytes.len(),
                "WAL table name exceeds u16::MAX, refusing to write (STORAGE-003)"
            );
            return false;
        }
        // ARIES: 新增 txn_id(8) + prev_lsn(8) = 16 字节
        let total_len = 8usize + 8 + 8 + 1 + 2 + table_bytes.len() + 8 + 4 + entry.data.len() + 4;
        if total_len > u32::MAX as usize {
            tracing::error!(
                table = %entry.table,
                data_len = entry.data.len(),
                "WAL record length {} exceeds u32::MAX, refusing to write (STORAGE-003)",
                total_len
            );
            return false;
        }
        let record_len: u32 = total_len as u32;

        let mut write_all = || -> std::io::Result<()> {
            writer.write_all(&record_len.to_le_bytes())?;
            writer.write_all(&entry.lsn.to_le_bytes())?;
            writer.write_all(&entry.txn_id.to_le_bytes())?; // ARIES
            writer.write_all(&entry.prev_lsn.to_le_bytes())?; // ARIES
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
                    let _ = tx.send(Err(format!("WAL fsync failed: {e}")));
                }
            }
        }
    }
}
