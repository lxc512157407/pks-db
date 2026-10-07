//! 追加写路径（自 core.rs 1:1 下沉）：append/writethrough/batch/auto_flush/async。

//! Journal 子模块 — 核心写入操作
//!
//! 包含 Journal 的 open/append/append_batch/sync/swap_file 等核心方法，
//! 以及 Drop 实现和简单的访问器方法。

use super::super::types::{
    AllocatedOffset, AsyncIoWorker, AsyncTask, BatchResult, Journal, JournalWriter, MmapState,
    SyncPolicy, WriteBackend,
};
use crate::bitcask::format;
use crate::bitcask::vlog::ScanMode;
use arc_swap::ArcSwap;
use memmap2::Mmap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;

impl Journal {
    /// WriteThrough 模式的单条追加（已 fsync，返回 AllocatedOffset，调用方在 WriteThrough 模式下可视为 DurableOffset）。
    pub(crate) fn append_writethrough(
        &self,
        writer: &mut JournalWriter,
        payload: &[u8],
    ) -> std::io::Result<AllocatedOffset> {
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
        writer.backend.write_all(&frame_buf)?;
        writer.write_pos = new_write_pos;
        writer.backend.sync_data()?;
        Ok(AllocatedOffset::new(payload_offset))
    }

    /// 批量追加多条记录，返回各自的 payload 偏移（AllocatedOffset，WriteThrough 下为 DurableOffset）。
    pub fn append_batch(&self, payloads: &[&[u8]]) -> std::io::Result<BatchResult> {
        if payloads.is_empty() {
            return Ok(BatchResult {
                offsets: Vec::new(),
            });
        }

        // ── 故障注入点（crash 注入测试）──
        // 与 append() 的 journal_append 同名：batch 路径是 GroupCommit 攒批的
        // 生产主路径，缺注入点 = 混沌测试盖不到真实写路径（2026-08-28 补）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("journal_append", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected: append_batch crash",
            ))
        });

        let mut writer = self.writer.write();

        // WriteThrough 模式：直接写
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            return self.append_batch_writethrough(&mut writer, payloads);
        }

        // F9（wire_compare 2026-10-07）：ephemeral 直写——与 append() 的 Mem 分支
        // 同款（读者不再 flush_batch，batch_buf 缓冲对读者不可见即数据丢失）。
        if writer.backend.is_mem() {
            let mut offsets = Vec::with_capacity(payloads.len());
            for payload in payloads {
                let payload_offset = writer
                    .write_pos
                    .checked_add(format::FRAME_HEADER_SIZE as u64)
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "L29: bitcask journal payload offset overflow",
                        )
                    })?;
                offsets.push(AllocatedOffset::new(payload_offset));
                let backend = &mut writer.backend;
                let WriteBackend::Mem(v) = backend else {
                    unreachable!("is_mem 为真时 backend 必为 Mem")
                };
                format::encode_frame(v, payload)?;
                writer.write_pos = v.len() as u64;
            }
            return Ok(BatchResult { offsets });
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
            offsets.push(AllocatedOffset::new(payload_offset));
            format::encode_frame(&mut writer.batch_buf, payload)?;
            writer.batch_count += 1;
        }

        // 达到阈值则 flush
        if writer.batch_buf.len() >= writer.batch_max_bytes
            || writer.batch_count >= writer.batch_max_count
        {
            Self::auto_flush(&self.sync_policy, &self.async_io, &mut writer)?;
        }

        Ok(BatchResult { offsets })
    }

    /// WriteThrough 模式的批量追加
    pub(crate) fn append_batch_writethrough(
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
            offsets.push(AllocatedOffset::new(payload_offset));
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
        writer.backend.write_all(&frame_buf)?;
        writer.write_pos = new_write_pos;
        writer.backend.sync_data()?;
        Ok(BatchResult { offsets })
    }

    // ── AsyncFlush 辅助方法 ──────────────────────────────────────────────

    /// 达阈值时的自动 flush：根据 sync_policy 选择同步或异步路径
    pub(crate) fn auto_flush(
        sync_policy: &SyncPolicy,
        async_io: &Option<AsyncIoWorker>,
        writer: &mut JournalWriter,
    ) -> std::io::Result<()> {
        if matches!(sync_policy, SyncPolicy::AsyncFlush) {
            Self::async_flush(async_io, writer)
        } else {
            writer.flush_batch()
        }
    }

    /// AsyncFlush：swap batch_buf → channel 投递给后台 IO 线程
    ///
    /// 前台只做内存操作（std::mem::take 是 O(1) 指针交接），
    /// write_all + sync_data 由后台线程完成。
    /// write_pos 在此立即推进——offset 已计算完毕，这只是基准更新。
    /// channel 满时 send 阻塞 → 自动背压，防止内存爆炸。
    pub(crate) fn async_flush(
        async_io: &Option<AsyncIoWorker>,
        writer: &mut JournalWriter,
    ) -> std::io::Result<()> {
        match async_io {
            Some(aio) => Self::async_flush_from_tx(&aio.tx, writer),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "L30: AsyncFlush mode without IO worker",
            )),
        }
    }

    /// 异步 flush 核心：数据从 batch_buf swap 进 channel（仍在内存中）
    pub(crate) fn async_flush_from_tx(
        tx: &mpsc::SyncSender<AsyncTask>,
        writer: &mut JournalWriter,
    ) -> std::io::Result<()> {
        if writer.batch_buf.is_empty() {
            return Ok(());
        }
        // O(1) 内存交接：数据安全进入 channel（仍在进程内存）
        let chunk = std::mem::take(&mut writer.batch_buf);
        writer.batch_count = 0;
        writer.write_pos = writer
            .write_pos
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "L29: bitcask journal write_pos overflow (async)",
                )
            })?;
        writer.last_flush = std::time::Instant::now();
        // 投递：bounded channel 满则阻塞（背压，等磁盘追上）
        tx.send(AsyncTask::Write(chunk)).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "L31: async IO thread terminated",
            )
        })?;
        Ok(())
    }

    /// 发送需要 ACK 的任务并等待完成（带 30s 超时）
    pub(crate) fn wait_io_task(
        tx: &mpsc::SyncSender<AsyncTask>,
        task: impl FnOnce(mpsc::Sender<()>) -> AsyncTask,
    ) -> std::io::Result<()> {
        let (ack_tx, ack_rx) = mpsc::channel();
        tx.send(task(ack_tx)).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "L31: async IO thread terminated",
            )
        })?;
        ack_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "L32: async IO task timeout (30s)",
                )
            })?;
        Ok(())
    }
}
