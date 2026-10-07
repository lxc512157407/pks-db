//! Journal 打开族（自 core.rs 1:1 下沉）：open/open_memory/open_ephemeral/is_ephemeral。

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
    /// 打开或创建日志文件
    pub fn open(path: &Path, sync_policy: SyncPolicy) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;

        let write_pos = file.metadata()?.len();

        // AsyncFlush 模式：clone 独立句柄给后台 IO 线程
        // 必须在 file 被 move 进 JournalWriter 之前完成
        let async_io = if matches!(sync_policy, SyncPolicy::AsyncFlush) {
            let bg_file = file.try_clone()?;
            Some(AsyncIoWorker::start(bg_file)?)
        } else {
            None
        };

        // Windows 无法 mmap 0 字节文件（新建 region journal 时为空，CreateFileMapping 报
        // access denied / os error 5）。空 journal 改用临时文件占位映射，后续 ensure_mmap
        // 会在首次读取时用 writer.file 重新映射真实文件（与 VLogSegment::open 一致）。
        let mmap = if write_pos > 0 {
            // SAFETY: `file` 已成功 open 且可读，Mmap::map 映射其当前全部字节；
            // 映射期间不会被截断/resize（仅追加写入），越界读取由 ensure_mmap 重建映射处理。
            unsafe { Mmap::map(&file)? }
        } else {
            let empty_file = tempfile::tempfile()?;
            // SAFETY: `empty_file` 为新建且可读的临时文件，映射零长内容无悬垂与别名问题。
            unsafe { Mmap::map(&empty_file)? }
        };

        Ok(Self {
            path: path.to_path_buf(),
            writer: parking_lot::RwLock::new(JournalWriter::new(file)),
            mmap_state: ArcSwap::from_pointee(MmapState {
                mmap,
                len: write_pos,
            }),
            sync_policy,
            delete_on_drop: false,
            async_io,
        })
    }

    /// 创建内存模式日志（使用临时文件）
    pub fn open_memory() -> std::io::Result<Self> {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!(
            "tmp-journal-{}-{}",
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

    /// 创建 ephemeral 日志（Plan 42：纯内存，无文件 I/O）
    ///
    /// - 无临时文件、无 mmap、无目录遍历——打开成本 µs 级
    /// - sync 为天然 no-op（内存即"持久"，无崩溃恢复语义——关闭即丢）
    /// - swap_file 返回 Unsupported（compact 走内存重建）
    /// - 读路径（read_at/read_zero_copy）锁 writer 从 Vec 切片
    /// - path 为虚拟路径 "<ephemeral>"（访问器不返回错误，保持 API 兼容）
    pub fn open_ephemeral() -> std::io::Result<Self> {
        Ok(Self {
            path: PathBuf::from("<ephemeral>"),
            writer: parking_lot::RwLock::new(JournalWriter::new_ephemeral()),
            // ephemeral 无 mmap；MmapState 需要占位——空 Vec 无法转 Mmap，
            // 用 tempfile 0 字节占位映射（一次性的，µs 后即被读路径绕过）
            mmap_state: ArcSwap::from_pointee(MmapState {
                // SAFETY: 临时文件有效且可读，映射其内容；ephemeral 模式读路径走 mem 分支，不依赖此映射。
                mmap: unsafe { Mmap::map(&tempfile::tempfile()?)? },
                len: 0,
            }),
            sync_policy: SyncPolicy::OnFlush,
            delete_on_drop: false,
            async_io: None,
        })
    }

    /// 是否 ephemeral（纯内存）模式（F9：read guard——只读探测不阻塞读者）
    pub fn is_ephemeral(&self) -> bool {
        self.writer.read().backend.is_mem()
    }

    /// 追加写入单条记录，返回 payload 在文件中的偏移（AllocatedOffset，数据可能尚未落盘）。
    ///
    /// Group commit 模式下：先编码到 batch_buf，达到阈值后一次性 write_all + fsync。
    /// WriteThrough 模式下：直接 write + fsync，返回的 offset 可视为 DurableOffset。
    pub fn append(&self, payload: &[u8]) -> std::io::Result<AllocatedOffset> {
        // ── 故障注入点（crash 注入测试）──
        // failpoints feature 关闭时此宏展开为空操作，零开销。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("journal_append", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected: append crash",
            ))
        });

        let mut writer = self.writer.write();

        // WriteThrough 模式：直接 write + fsync，不缓冲
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            return self.append_writethrough(&mut writer, payload);
        }

        // F9（wire_compare 2026-10-07）：ephemeral 直写——绕过 batch_buf 写进
        // backend Vec，数据写入即对读者可见（读者只拿 read guard 并行切片，
        // 不再 flush_batch 对齐 offset）。副作用：Mem 模式 batch_buf 恒空，
        // flush_batch/sync 全为 no-op（WriteBackend 的 Mem 分支本就如此）。
        if writer.backend.is_mem() {
            let payload_offset = writer
                .write_pos
                .checked_add(format::FRAME_HEADER_SIZE as u64)
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "L29: bitcask journal payload offset overflow",
                    )
                })?;
            let backend = &mut writer.backend;
            let WriteBackend::Mem(v) = backend else {
                unreachable!("is_mem 为真时 backend 必为 Mem")
            };
            format::encode_frame(v, payload)?;
            // 不变式：Mem 模式 write_pos == Vec 长度（打开时 0=空，此后逐次同步）
            writer.write_pos = v.len() as u64;
            return Ok(AllocatedOffset::new(payload_offset));
        }

        // OnFlush / GroupCommit / AsyncFlush：缓冲到 batch_buf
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
            Self::auto_flush(&self.sync_policy, &self.async_io, &mut writer)?;
        }

        Ok(AllocatedOffset::new(payload_offset))
    }
}
