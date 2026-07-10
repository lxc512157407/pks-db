//! Journal 子模块 — 核心写入操作
//!
//! 包含 Journal 的 open/append/append_batch/sync/swap_file 等核心方法，
//! 以及 Drop 实现和简单的访问器方法。

use super::types::{BatchResult, Journal, JournalWriter, MmapState, SyncPolicy};
use crate::lock_util::lock_or_recover;
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::ScanMode;
use arc_swap::ArcSwap;
use memmap2::Mmap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

impl Journal {
    /// 打开或创建日志文件
    pub fn open(path: &Path, sync_policy: SyncPolicy) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;

        let write_pos = file.metadata()?.len();
        // Windows 无法 mmap 0 字节文件（新建 region journal 时为空，CreateFileMapping 报
        // access denied / os error 5）。空 journal 改用临时文件占位映射，后续 ensure_mmap
        // 会在首次读取时用 writer.file 重新映射真实文件（与 VLogSegment::open 一致）。
        let mmap = if write_pos > 0 {
            unsafe { Mmap::map(&file)? }
        } else {
            let empty_file = tempfile::tempfile()?;
            unsafe { Mmap::map(&empty_file)? }
        };

        Ok(Self {
            path: path.to_path_buf(),
            writer: std::sync::Mutex::new(JournalWriter::new(file)),
            mmap_state: ArcSwap::from_pointee(MmapState {
                mmap,
                len: write_pos,
            }),
            sync_policy,
            delete_on_drop: false,
        })
    }

    /// 创建内存模式日志（使用临时文件）
    pub fn open_memory() -> std::io::Result<Self> {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!(
            "pksdb-mem-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut journal = Self::open(&path, SyncPolicy::OnFlush)?;
        journal.delete_on_drop = true;
        Ok(journal)
    }

    /// 追加写入单条记录，返回 payload 在文件中的偏移
    ///
    /// Group commit 模式下：先编码到 batch_buf，达到阈值后一次性 write_all + fsync
    pub fn append(&self, payload: &[u8]) -> std::io::Result<u64> {
        let mut writer = lock_or_recover(&self.writer);

        // WriteThrough 模式：直接 write + fsync，不缓冲
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            return self.append_writethrough(&mut writer, payload);
        }

        // Group commit：缓冲到 batch_buf，达到阈值后统一 flush
        let payload_offset = writer
            .write_pos
            .checked_add(writer.batch_buf.len() as u64)
            .and_then(|offset| offset.checked_add(format::FRAME_HEADER_SIZE as u64))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "L29: bitcask journal payload offset overflow",
                )
            })?;
        format::encode_frame(&mut writer.batch_buf, payload)?;
        writer.batch_count += 1;

        // H89 修复：GroupCommit 模式下达到阈值才 flush，不再每次都 flush，
        // 让 group commit 优化真正生效。
        if writer.batch_buf.len() >= writer.batch_max_bytes
            || writer.batch_count >= writer.batch_max_count
        {
            writer.flush_batch()?;
        }

        Ok(payload_offset)
    }

    /// WriteThrough 模式的单条追加
    fn append_writethrough(
        &self,
        writer: &mut JournalWriter,
        payload: &[u8],
    ) -> std::io::Result<u64> {
        let payload_offset = writer
            .write_pos
            .checked_add(format::FRAME_HEADER_SIZE as u64)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "L29: bitcask journal payload offset overflow",
                )
            })?;
        let mut frame_buf = Vec::with_capacity(format::FRAME_OVERHEAD + payload.len());
        format::encode_frame(&mut frame_buf, payload)?;
        let new_write_pos = writer
            .write_pos
            .checked_add(frame_buf.len() as u64)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "L29: bitcask journal write_pos overflow",
                )
            })?;
        writer.file.write_all(&frame_buf)?;
        writer.write_pos = new_write_pos;
        writer.file.sync_data()?;
        Ok(payload_offset)
    }

    /// 批量追加写入，返回每个 payload 的偏移
    pub fn append_batch(&self, payloads: &[&[u8]]) -> std::io::Result<BatchResult> {
        if payloads.is_empty() {
            return Ok(BatchResult {
                offsets: Vec::new(),
            });
        }

        let mut writer = lock_or_recover(&self.writer);

        // WriteThrough 模式：直接写
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            return self.append_batch_writethrough(&mut writer, payloads);
        }

        // Group commit：缓冲
        let mut offsets = Vec::with_capacity(payloads.len());
        for payload in payloads {
            let payload_offset = writer
                .write_pos
                .checked_add(writer.batch_buf.len() as u64)
                .and_then(|offset| offset.checked_add(format::FRAME_HEADER_SIZE as u64))
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "L29: bitcask journal payload offset overflow",
                    )
                })?;
            offsets.push(payload_offset);
            format::encode_frame(&mut writer.batch_buf, payload)?;
            writer.batch_count += 1;
        }

        // 达到阈值则 flush
        if writer.batch_buf.len() >= writer.batch_max_bytes
            || writer.batch_count >= writer.batch_max_count
        {
            writer.flush_batch()?;
        }

        Ok(BatchResult { offsets })
    }

    /// WriteThrough 模式的批量追加
    fn append_batch_writethrough(
        &self,
        writer: &mut JournalWriter,
        payloads: &[&[u8]],
    ) -> std::io::Result<BatchResult> {
        let mut offsets = Vec::with_capacity(payloads.len());
        let mut frame_buf = Vec::with_capacity(payloads.len() * 64);
        for payload in payloads {
            let payload_offset = writer
                .write_pos
                .checked_add(frame_buf.len() as u64)
                .and_then(|offset| offset.checked_add(format::FRAME_HEADER_SIZE as u64))
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "L29: bitcask journal payload offset overflow",
                    )
                })?;
            offsets.push(payload_offset);
            format::encode_frame(&mut frame_buf, payload)?;
        }
        let new_write_pos = writer
            .write_pos
            .checked_add(frame_buf.len() as u64)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "L29: bitcask journal write_pos overflow",
                )
            })?;
        writer.file.write_all(&frame_buf)?;
        writer.write_pos = new_write_pos;
        writer.file.sync_data()?;
        Ok(BatchResult { offsets })
    }

    /// 刷盘：先 flush 缓冲，再 fsync
    pub fn sync(&self) -> std::io::Result<()> {
        let mut writer = lock_or_recover(&self.writer);
        writer.flush_batch()?;
        writer.file.sync_data()?;
        Ok(())
    }

    /// 原子替换底层文件（用于 compact）
    pub fn swap_file(&self, replacement_path: &Path) -> std::io::Result<()> {
        let mut writer = lock_or_recover(&self.writer);
        writer.flush_batch()?;

        // 关闭旧文件句柄（Windows 上 rename 要求目标文件未被打开）
        let dummy = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(self.path.with_extension("tmp_swap"))?;
        writer.file = dummy;
        writer.write_pos = 0;

        // 原子 rename
        fs::rename(replacement_path, &self.path)?;

        // 重新打开
        let new_file = OpenOptions::new()
            .create(false)
            .read(true)
            .append(true)
            .open(&self.path)?;

        let new_len = new_file.metadata()?.len();
        let new_mmap = unsafe { Mmap::map(&new_file)? };

        writer.file = new_file;
        writer.write_pos = new_len;

        // 清理临时 swap 文件
        let _ = fs::remove_file(self.path.with_extension("tmp_swap"));

        self.mmap_state.store(Arc::new(MmapState {
            mmap: new_mmap,
            len: new_len,
        }));

        Ok(())
    }

    /// 获取当前写入位置
    pub fn write_pos(&self) -> u64 {
        lock_or_recover(&self.writer).write_pos
    }

    /// 获取文件路径
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 文件大小
    pub fn file_size(&self) -> u64 {
        lock_or_recover(&self.writer).write_pos
    }

    /// 根据 ScanMode 设置 mmap 预取策略（eMMC 读优化）
    ///
    /// 点查禁用预读减少带宽浪费，全表扫描启用顺序预读最大化吞吐。
    /// 非 Linux/Android 平台自动降级为空操作。
    pub fn advise_access_pattern(&self, mode: ScanMode) -> std::io::Result<()> {
        let state = self.mmap_state.load();
        if state.len == 0 {
            return Ok(());
        }

        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let advice = match mode {
                ScanMode::PointLookup => memmap2::Advice::Random,
                ScanMode::FullScan => memmap2::Advice::Sequential,
                ScanMode::RangeScan => memmap2::Advice::WillNeed,
            };
            state.mmap.advise(advice)?;
        }

        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = mode;
        }

        Ok(())
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        // STORAGE-001 修复：drop 时先 flush 缓冲区再 sync_data 确保数据落盘
        if let Ok(mut writer) = self.writer.lock() {
            let _ = writer.flush_batch();
            // flush_batch 只刷到 OS page cache，Drop 必须额外调用 sync_data
            // 确保进程异常终止时数据不丢失
            let _ = writer.file.sync_data();
        }
        // 仅内存模式删除临时文件
        if self.delete_on_drop {
            let _ = fs::remove_file(&self.path);
            let _ = fs::remove_file(self.path.with_extension("meta"));
        }
    }
}
