//! 异步 IO 工作线程（自 core.rs 1:1 下沉）：AsyncIoWorker + IoLoopControl。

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


/// `io_loop` 处理单个任务后的控制信号：继续循环或退出。
enum IoLoopControl {
    Continue,
    Shutdown,
}

impl AsyncIoWorker {
    /// 启动后台 IO 线程，返回工作器
    ///
    /// channel 容量 64：每个 chunk 最大 256KB，背压上限约 16MB，
    /// 既给磁盘足够的缓冲又不至于内存失控。
    pub(crate) fn start(file: std::fs::File) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<AsyncTask>(64);
        let join = std::thread::Builder::new()
            .name("pks-journal-aio".into())
            .spawn(move || Self::io_loop(file, rx))?;
        Ok(Self {
            tx,
            join: std::sync::Mutex::new(Some(join)),
        })
    }

    /// 后台 IO 线程主循环
    fn io_loop(mut file: std::fs::File, rx: mpsc::Receiver<AsyncTask>) {
        while let Ok(task) = rx.recv() {
            match Self::handle_io_task(&mut file, task) {
                IoLoopControl::Continue => {}
                IoLoopControl::Shutdown => break,
            }
        }
        // 线程退出前最后一次 sync，确保所有 pending 数据落盘
        if let Err(e) = file.sync_all() {
            tracing::error!(error = %e, "AsyncFlush thread-exit sync_all failed");
        }
    }

    /// 处理单个后台 IO 任务，返回是否应继续循环。写盘失败仅记录日志便于排查
    ///（异步模式：前台已返回成功，此处无法回滚；持久性由入口层 WAL 的 fsync 保证）。
    fn handle_io_task(file: &mut std::fs::File, task: AsyncTask) -> IoLoopControl {
        match task {
            AsyncTask::Write(chunk) => {
                if let Err(e) = file.write_all(&chunk) {
                    tracing::error!(error = %e, "AsyncFlush write_all failed");
                }
                IoLoopControl::Continue
            }
            AsyncTask::Sync(ack) => {
                if let Err(e) = file.flush() {
                    tracing::error!(error = %e, "AsyncFlush flush failed");
                }
                if let Err(e) = file.sync_data() {
                    tracing::error!(error = %e, "AsyncFlush sync_data failed");
                }
                let _ = ack.send(());
                IoLoopControl::Continue
            }
            AsyncTask::UpdateFile(new_file, ack) => {
                // 先 sync 旧文件，再切换到新文件
                if let Err(e) = file.sync_all() {
                    tracing::error!(error = %e, "AsyncFlush sync_all (old file) failed");
                }
                *file = new_file;
                let _ = ack.send(());
                IoLoopControl::Continue
            }
            AsyncTask::Shutdown => IoLoopControl::Shutdown,
        }
    }
}
