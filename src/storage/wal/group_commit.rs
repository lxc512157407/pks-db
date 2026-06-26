use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use super::reader::crc32;
use super::types::{WalConfig, WalEntry, WalOpType, WalWriteRequest};

/// B38: WAL 同步写入超时（30s）—— 防止后台 fsync hang 导致调用方永久阻塞
const WAL_SYNC_TIMEOUT: Duration = Duration::from_secs(30);

/// Group Commit WAL
///
/// 架构：
///   caller → channel → [后台线程：攒批 → 批量写入 → fsync → 通知]
pub struct GroupCommitWal {
    /// 配置
    #[allow(dead_code)]
    config: WalConfig,
    /// 当前 LSN
    lsn: Arc<AtomicU64>,
    /// 发送通道
    tx: crossbeam_channel::Sender<WalWriteRequest>,
    /// 后台线程句柄
    handle: Option<thread::JoinHandle<()>>,
    /// 关闭标志
    shutdown: Arc<AtomicBool>,
}

impl GroupCommitWal {
    /// 创建 WAL 并启动后台 Group Commit 线程
    pub fn new(config: WalConfig) -> io::Result<Self> {
        if let Some(parent) = config.path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // B41: 改 bounded channel 利用背压限流，防止慢消费者 OOM
        // 容量 10000：足够吸收批量导入突发，同时在 fsync 落后时让生产者阻塞等待
        let (tx, rx) = crossbeam_channel::bounded::<WalWriteRequest>(10000);
        let shutdown = Arc::new(AtomicBool::new(false));
        let lsn = Arc::new(AtomicU64::new(1));

        let wal_path = config.path.clone();
        let max_batch = config.max_batch_size;
        let max_wait = config.max_batch_wait;
        let max_size = config.max_file_size;
        // OPT-2: eMMC 自适应刷盘字节阈值
        let flush_bytes_threshold = config.flush_bytes_threshold;
        let shutdown_clone = shutdown.clone();
        let lsn_clone = lsn.clone();

        let handle = thread::Builder::new()
            .name("pks-wal-group-commit".to_string())
            .spawn(move || {
                Self::group_commit_loop(
                    &wal_path,
                    rx,
                    shutdown_clone,
                    lsn_clone,
                    max_batch,
                    max_wait,
                    max_size,
                    flush_bytes_threshold,
                );
            })?;

        Ok(Self {
            config,
            lsn,
            tx,
            handle: Some(handle),
            shutdown,
        })
    }

    /// 同步写入 WAL（阻塞等待 Group Commit 完成）
    pub fn write(&self, mut entry: WalEntry) -> io::Result<u64> {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        entry.lsn = lsn;
        entry.checksum = crc32(&entry.data);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let req = WalWriteRequest {
            entry,
            done_tx: Some(done_tx),
        };

        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;

        match done_rx.recv_timeout(WAL_SYNC_TIMEOUT) {
            Ok(Ok(lsn)) => Ok(lsn),
            Ok(Err(e)) => Err(io::Error::other(e)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WAL fsync 超时 30s，后台线程可能已 hang",
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "WAL done channel closed",
            )),
        }
    }

    /// 异步写入 WAL（不等待 fsync，用于非关键路径）
    pub fn write_async(&self, mut entry: WalEntry) -> io::Result<u64> {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        entry.lsn = lsn;
        entry.checksum = crc32(&entry.data);

        let req = WalWriteRequest {
            entry,
            done_tx: None,
        };

        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;

        Ok(lsn)
    }

    /// 获取当前 LSN
    pub fn current_lsn(&self) -> u64 {
        self.lsn.load(Ordering::Relaxed)
    }
}

impl Drop for GroupCommitWal {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // 唤醒后台线程（发送 Checkpoint 打断 recv_timeout）
        let _ = self.tx.send(WalWriteRequest {
            entry: WalEntry {
                lsn: 0,
                op_type: WalOpType::Checkpoint,
                table: String::new(),
                key: 0,
                data: Vec::new(),
                checksum: 0,
            },
            done_tx: None,
        });
        // WAL5 修复：关闭发送通道，使 drain_remaining 中的 recv() 能正确排空后退出。
        // 用 dummy 通道替换真实 tx，旧 tx 在此 drop → 通道断开 → recv() 返回 Disconnected。
        // B41: dummy 也用 bounded 保持一致（占位用途，bounded(1) 足够）
        let (dummy_tx, _dummy_rx) = crossbeam_channel::bounded::<WalWriteRequest>(1);
        let _real_tx = std::mem::replace(&mut self.tx, dummy_tx);
        // _real_tx 在此 drop，关闭原通道
        drop(_real_tx);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
