use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use super::reader::WalReader;
use super::types::{TxnId, WalConfig, WalEntry, WalLsn, WalOpType, WalWriteRequest};

/// B38: WAL 同步写入超时（30s）—— 防止后台 fsync hang 导致调用方永久阻塞
const WAL_SYNC_TIMEOUT: Duration = Duration::from_secs(30);

/// Group Commit WAL
///
/// 架构：
///   caller → channel → [后台线程：攒批 → 批量写入 → fsync → 通知]
pub struct GroupCommitWal {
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

        // 🟠-1 修复：从已有 WAL 扫描 max lsn 作为初值，避免重启后 lsn 从 1 重来与残留 WAL 条目碰撞。
        // 此前 `AtomicU64::new(1)` 始终从 1 开始，未 checkpoint 就重启时新条目与旧条目 lsn 重复，
        // 导致 CDC since_lsn 拉取重复/漏取、prev_lsn Undo 链断裂。
        // 与 RaftLogStore::open 的 read_existing 对齐（raft_log.rs:561）。
        let seed_lsn = seed_lsn_from_existing_wal(&config.path);

        // B41: 改 bounded channel 利用背压限流，防止慢消费者 OOM
        // 容量 10000：足够吸收批量导入突发，同时在 fsync 落后时让生产者阻塞等待
        let (tx, rx) = crossbeam_channel::bounded::<WalWriteRequest>(10000);
        let shutdown = Arc::new(AtomicBool::new(false));
        let lsn = Arc::new(AtomicU64::new(seed_lsn));

        let wal_path = config.path.clone();
        // 铁律 3/9：阈值聚合为 BatchPolicy，消除 too_many_arguments
        let policy = super::group_commit_batch::BatchPolicy {
            max_batch: config.max_batch_size,
            max_wait: config.max_batch_wait,
            max_size: config.max_file_size,
            // OPT-2: eMMC 自适应刷盘字节阈值
            flush_bytes_threshold: config.flush_bytes_threshold,
        };
        let shutdown_clone = shutdown.clone();
        let lsn_clone = lsn.clone();

        let handle = thread::Builder::new()
            .name("pks-wal-group-commit".to_string())
            .spawn(move || {
                Self::group_commit_loop(&wal_path, rx, shutdown_clone, lsn_clone, policy);
            })?;

        Ok(Self {
            lsn,
            tx,
            handle: Some(handle),
            shutdown,
        })
    }

    /// 同步写入 WAL（阻塞等待 Group Commit 完成）
    pub fn write(&self, mut entry: WalEntry) -> io::Result<u64> {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        entry.lsn = WalLsn(lsn);
        entry.checksum = entry.compute_checksum();

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let req = WalWriteRequest {
            entries: vec![entry],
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
        entry.lsn = WalLsn(lsn);
        entry.checksum = entry.compute_checksum();

        let req = WalWriteRequest {
            entries: vec![entry],
            done_tx: None,
        };

        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;

        Ok(lsn)
    }

    /// 批量异步写入 WAL（真正批量：1 次 LSN 分配 + 1 次 channel 交互）
    ///
    /// 相较循环调用 `write_async`，N 条记录的：
    /// - 原子 LSN 分配次数：N → 1
    /// - channel send 次数：N → 1
    ///   返回每条 entry 对应的 LSN（按入参顺序连续递增）。
    pub fn write_batch_async(&self, mut entries: Vec<WalEntry>) -> io::Result<Vec<u64>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        // 1 次原子操作分配连续 LSN 区间 [start, start + n)
        let n = entries.len() as u64;
        let start = self.lsn.fetch_add(n, Ordering::SeqCst);
        let mut lsns = Vec::with_capacity(entries.len());
        for (next_lsn, entry) in (start..).zip(entries.iter_mut()) {
            entry.lsn = WalLsn(next_lsn);
            entry.checksum = entry.compute_checksum();
            lsns.push(next_lsn);
        }
        // 1 次 channel send 携带全部 entries
        let req = WalWriteRequest {
            entries,
            done_tx: None,
        };
        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;
        Ok(lsns)
    }

    /// 批量同步写入 WAL（阻塞等待 group-commit fsync 完成）
    ///
    /// 与 `write_batch_async` 的区别：通过 per-batch `done_tx` 同步等待后台
    /// fsync 线程确认落盘后才返回。用于需要立即可读性的场景（如 SharedWal
    /// append 后 read_from 必须看到刚写入的条目）。
    pub fn write_batch_sync(&self, mut entries: Vec<WalEntry>) -> io::Result<Vec<u64>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let n = entries.len() as u64;
        let start = self.lsn.fetch_add(n, Ordering::SeqCst);
        let mut lsns = Vec::with_capacity(entries.len());
        for (next_lsn, entry) in (start..).zip(entries.iter_mut()) {
            entry.lsn = WalLsn(next_lsn);
            entry.checksum = entry.compute_checksum();
            lsns.push(next_lsn);
        }
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let req = WalWriteRequest {
            entries,
            done_tx: Some(done_tx),
        };
        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;
        // 17-🟠-2: 对齐 write() 的 30s 超时。此前用裸 recv()，后台 fsync 线程卡死
        // （坏盘/NFS hang）时所有 write_batch_sync 调用方永久阻塞，且 Drop 的
        // handle.join() 也永久阻塞 → 进程无法正常关闭。write_batch_sync 被 Raft
        // 复制路径（shared_wal.rs）调用，必须可超时。
        match done_rx.recv_timeout(WAL_SYNC_TIMEOUT) {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(io::Error::other(e)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "WAL write_batch_sync fsync 超时 30s，后台线程可能已 hang",
                ));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "WAL fsync ack channel closed",
                ));
            }
        }
        Ok(lsns)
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
        // BUG-FIX: 用 try_send 替代 send，避免 bounded channel 满（10000 积压）
        // 且后台 fsync 线程 hang 时 Drop 永久阻塞、进程无法退出。
        let _ = self.tx.try_send(WalWriteRequest {
            entries: vec![WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Checkpoint,
                String::new(),
                0,
                Vec::new(),
            )],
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

// ===== 🟠-1 LSN 重播种辅助函数 =====

/// 从已有 WAL 文件扫描 max lsn，返回 max+1 作为新 LSN 初值。
///
/// 若文件不存在或为空/损坏，返回 1（安全默认）。
/// 与 RaftLogStore::open 的 read_existing 对齐（raft_log.rs:561）。
fn seed_lsn_from_existing_wal(path: &Path) -> u64 {
    if !path.exists() {
        return 1;
    }
    match WalReader::open(path) {
        Ok(reader) => {
            let mut max_lsn = 0u64;
            for entry in reader {
                if let Ok(ref e) = entry
                    && e.lsn.0 > max_lsn
                {
                    max_lsn = e.lsn.0;
                }
                // 遇到 corrupt/truncated → 停止（尾部撕裂写入安全截断）
                if entry.is_err() {
                    break;
                }
            }
            max_lsn + 1
        }
        Err(_) => 1,
    }
}
