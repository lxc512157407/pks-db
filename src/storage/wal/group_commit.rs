use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::reader::crc32;
use super::types::{WalConfig, WalEntry, WalOpType, WalWriteRequest};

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

        let (tx, rx) = crossbeam_channel::unbounded::<WalWriteRequest>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let lsn = Arc::new(AtomicU64::new(1));

        let wal_path = config.path.clone();
        let max_batch = config.max_batch_size;
        let max_wait = config.max_batch_wait;
        let max_size = config.max_file_size;
        let shutdown_clone = shutdown.clone();
        let lsn_clone = lsn.clone();

        let handle = thread::Builder::new()
            .name("pks-wal-group-commit".to_string())
            .spawn(move || {
                Self::group_commit_loop(
                    &wal_path, rx, shutdown_clone, lsn_clone,
                    max_batch, max_wait, max_size,
                );
            })?;

        Ok(Self { config, lsn, tx, handle: Some(handle), shutdown })
    }

    /// 同步写入 WAL（阻塞等待 Group Commit 完成）
    pub fn write(&self, mut entry: WalEntry) -> io::Result<u64> {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        entry.lsn = lsn;
        entry.checksum = crc32(&entry.data);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let req = WalWriteRequest { entry, done_tx: Some(done_tx) };

        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;

        match done_rx.recv() {
            Ok(Ok(lsn)) => Ok(lsn),
            Ok(Err(e)) => Err(io::Error::new(io::ErrorKind::Other, e)),
            Err(_) => Err(io::Error::new(io::ErrorKind::BrokenPipe, "WAL done channel closed")),
        }
    }

    /// 异步写入 WAL（不等待 fsync，用于非关键路径）
    pub fn write_async(&self, mut entry: WalEntry) -> io::Result<u64> {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        entry.lsn = lsn;
        entry.checksum = crc32(&entry.data);

        let req = WalWriteRequest { entry, done_tx: None };

        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;

        Ok(lsn)
    }

    /// 获取当前 LSN
    pub fn current_lsn(&self) -> u64 {
        self.lsn.load(Ordering::Relaxed)
    }

    /// Group Commit 后台循环
    fn group_commit_loop(
        wal_path: &Path,
        rx: crossbeam_channel::Receiver<WalWriteRequest>,
        shutdown: Arc<AtomicBool>,
        _lsn: Arc<AtomicU64>,
        max_batch: usize,
        max_wait: Duration,
        max_size: u64,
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
                    &mut writer, &rx, &mut batch,
                    &mut done_senders, &mut file_size, max_size, wal_path,
                );
                break;
            }
            // 阻塞等第一个请求
            match rx.recv_timeout(max_wait) {
                Ok(req) => { batch.push(req); }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            // 非阻塞收集更多请求
            Self::collect_batch(&rx, &mut batch, max_batch, max_wait);
            // 批量写入 + 单次 fsync
            Self::flush_batch(
                &mut writer, &mut batch,
                &mut done_senders, &mut file_size, max_size, wal_path,
            );
        }
        let _ = writer.flush();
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
            if remaining.is_zero() { break; }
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
                && entry.data.is_empty() && entry.table.is_empty()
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

        // 更新文件大小估算
        for req in batch.iter() {
            let tb = req.entry.table.as_bytes();
            *file_size += 4 + 8 + 1 + 2 + tb.len() as u64 + 8 + 4 + req.entry.data.len() as u64 + 4;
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
        let _ = std::fs::rename(wal_path, &old_path);
        if let Ok(new_file) = OpenOptions::new().create(true).append(true).open(wal_path) {
            *writer = BufWriter::with_capacity(64 * 1024, new_file);
            *file_size = 0;
        }
    }

    /// 写单条 WAL 记录到 writer
    fn write_record(writer: &mut BufWriter<File>, entry: &WalEntry) -> bool {
        // [len:4][lsn:8][op:1][table_len:2][table][key:8][data_len:4][data][checksum:4]
        let table_bytes = entry.table.as_bytes();
        let record_len: u32 =
            (8 + 1 + 2 + table_bytes.len() + 8 + 4 + entry.data.len() + 4) as u32;

        !(writer.write_all(&record_len.to_le_bytes()).is_err()
            || writer.write_all(&entry.lsn.to_le_bytes()).is_err()
            || writer.write_all(&[entry.op_type as u8]).is_err()
            || writer.write_all(&(table_bytes.len() as u16).to_le_bytes()).is_err()
            || writer.write_all(table_bytes).is_err()
            || writer.write_all(&entry.key.to_le_bytes()).is_err()
            || writer.write_all(&(entry.data.len() as u32).to_le_bytes()).is_err()
            || writer.write_all(&entry.data).is_err()
            || writer.write_all(&entry.checksum.to_le_bytes()).is_err())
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

impl Drop for GroupCommitWal {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // 唤醒后台线程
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
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
