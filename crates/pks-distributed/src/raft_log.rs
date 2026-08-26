//! Raft 日志持久化（完整 WalEntry 版）
//!
//! 遵循 [plans/分布式.md §3.3](file:///f:/datachain/pks-db/plans/分布式.md)：
//! > Raft Log = WAL。统一日志流，避免 Raft Log + GroupCommitWal 双写。
//!
//! ## 设计理念
//!
//! **单节点是分布式的特例**。无论 1 节点还是 N 节点，都走 Raft 日志：
//! - 单节点：Leader 写 raft_log.dat → fsync → 直接 commit（无网络复制）
//! - 多节点：Leader 写 raft_log.dat → fsync → 复制到 Followers → majority ACK → commit
//!
//! 这样从 1 节点扩展到 N 节点时，WAL 机制完全不变。
//!
//! ## 存储格式
//!
//! ### raft_log.dat（完整 Raft 日志）
//!
//! ```text
//! 每条记录：
//!   [index: u64 LE] [term: u64 LE] [entry_len: u32 LE] [WalEntry 序列化数据]
//! ```
//!
//! WalEntry 序列化格式：
//! ```text
//!   [lsn: u64] [txn_id: u64] [prev_lsn: u64] [op_type: u8]
//!   [table_len: u32] [table: utf8] [key: i64]
//!   [data_len: u32] [data: bytes] [checksum: u32]
//! ```
//!
//! ### raft_state.dat（Raft 状态）
//!
//! ```text
//!   [current_term: u64 LE] [voted_for: u64 LE] = 16 字节
//! ```
//!
//! ## 后台 fsync 线程
//!
//! 参考 GroupCommitWal 的设计：
//! - 业务线程：序列化 → 写 BufWriter → 发送到 channel（立即返回）
//! - 后台线程：攒批 → fsync → 通知业务线程
//!
//! AckLevel::Majority 时同步等待 fsync 完成；
//! AckLevel::LeaderOnly 时可不等待（后台异步 fsync）。

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Sender, bounded};

use super::types::{NodeId, RaftLogEntry};
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

/// WAL 同步写入超时（30s）
const RAFT_LOG_SYNC_TIMEOUT: Duration = Duration::from_secs(30);

/// 后台 fsync 攒批通道容量
const FSYNC_CHANNEL_CAPACITY: usize = 10000;

/// fsync 请求
struct FsyncRequest {
    /// 本次 fsync 覆盖的最后一条 entry 的 index
    last_index: u64,
    /// 完成通知（None = 异步 fsync，不需要通知）
    done_tx: Option<std::sync::mpsc::Sender<io::Result<()>>>,
}

/// Raft 日志存储配置（可热更新，便于 dashboard 调优）
#[derive(Debug, Clone)]
pub struct RaftLogConfig {
    /// 最大攒批数（达到此数量立即触发 fsync）
    pub max_batch_size: usize,
    /// 最大攒批等待时间（超过此时间强制 fsync）
    pub max_batch_wait: Duration,
    /// 攒批 fsync 字节阈值（对齐 eMMC 擦除块，默认 4KB）
    pub flush_bytes_threshold: usize,
    /// BufWriter 容量
    pub buffer_capacity: usize,
}

impl Default for RaftLogConfig {
    fn default() -> Self {
        Self {
            max_batch_size: 64,
            max_batch_wait: Duration::from_millis(1),
            // 4KB 对齐 eMMC 擦除块，避免 Read-Modify-Write 放大写放大
            flush_bytes_threshold: 4096,
            buffer_capacity: 64 * 1024,
        }
    }
}

impl RaftLogConfig {
    /// 高吞吐配置（适合批量导入场景）
    pub fn high_throughput() -> Self {
        Self {
            max_batch_size: 256,
            max_batch_wait: Duration::from_millis(2),
            flush_bytes_threshold: 16 * 1024,
            buffer_capacity: 256 * 1024,
        }
    }

    /// 低延迟配置（适合 OLTP 强一致场景）
    pub fn low_latency() -> Self {
        Self {
            max_batch_size: 1,
            max_batch_wait: Duration::from_micros(100),
            flush_bytes_threshold: 0, // 不按字节触发
            buffer_capacity: 4 * 1024,
        }
    }

    /// eMMC 嵌入式优化（4KB 对齐 + 短超时）
    pub fn embedded_emmc() -> Self {
        Self {
            max_batch_size: 128,
            max_batch_wait: Duration::from_millis(100),
            flush_bytes_threshold: 4096,
            buffer_capacity: 16 * 1024,
        }
    }
}

/// Raft 日志持久化存储
///
/// 存储完整的 RaftLogEntry（含 WalEntry 全部字段），
/// 支持后台 fsync 线程攒批刷盘。
pub struct RaftLogStore {
    /// 日志文件（BufWriter 缓冲写入）
    file: BufWriter<File>,
    /// 日志文件路径
    path: PathBuf,
    /// 日志目录（用于持久化 raft_snapshot_meta.dat）
    dir: PathBuf,
    /// 下一条要写入的 index
    next_index: u64,
    /// 最大攒批数（达到此数量立即驱动 fsync 线程）
    max_batch_size: usize,
    /// 最大攒批等待时间（超过此时间强制 fsync）
    max_batch_wait: Duration,
    /// 攒批 fsync 字节阈值（对齐 eMMC 擦除块，默认 4KB）
    flush_bytes_threshold: usize,

    // ─── 后台 fsync 线程 ───
    /// fsync 请求通道
    fsync_tx: Sender<FsyncRequest>,
    /// 后台线程句柄
    handle: Option<thread::JoinHandle<()>>,
    /// 关闭标志
    shutdown: Arc<AtomicBool>,
    /// 已 fsync 到的最后一个 index（原子读取）
    synced_index: Arc<AtomicU64>,
    /// 🟠-3: index → term 映射（持久化 index 的 term 记录）。
    /// Follower 的 handle_append_entries 用此映射做 prevLogTerm 一致性检查，
    /// 防止日志分叉（不同 term 的冲突条目被错误接受）。
    term_for_index: parking_lot::Mutex<HashMap<u64, u64>>,
    /// P1-2: 快照包含的最后一条日志 index（此 index 及之前的日志已被截断）。
    /// term_for_index(i) 在 i <= last_included_index 时返回 last_included_term。
    /// 0 = 无快照。
    last_included_index: AtomicU64,
    /// P1-2: last_included_index 对应的 term。
    last_included_term: AtomicU64,
}

impl RaftLogStore {
    /// 打开或创建日志文件，并启动后台 fsync 线程（使用默认配置）
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::open_with_config(dir, RaftLogConfig::default())
    }

    /// 打开指定 shard 的日志文件（Multi-Raft：每个 shard 独立日志）。
    ///
    /// shard_id=0 用 `raft_log.dat`（兼容单 group 模式）；
    /// shard_id>0 用 `raft_log_{shard_id}.dat`。
    pub fn open_for_shard(dir: &Path, shard_id: super::shard_router::ShardId) -> io::Result<Self> {
        Self::open_for_shard_with_config(dir, shard_id, RaftLogConfig::default())
    }

    pub fn open_for_shard_with_config(
        dir: &Path,
        shard_id: super::shard_router::ShardId,
        config: RaftLogConfig,
    ) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let fname = if shard_id.0 == 0 {
            "raft_log.dat".to_string()
        } else {
            format!("raft_log_{}.dat", shard_id.0)
        };
        let path = dir.join(&fname);
        Self::finish_open(dir, path, config)
    }

    /// 打开或创建日志文件，使用自定义配置
    ///
    /// 配置参数可通过 `update_config()` 在运行时热更新。
    pub fn open_with_config(dir: &Path, config: RaftLogConfig) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("raft_log.dat");
        Self::finish_open(dir, path, config)
    }

    /// 共用的打开逻辑（open_with_config / open_for_shard_with_config 共享）
    fn finish_open(dir: &Path, path: PathBuf, config: RaftLogConfig) -> io::Result<Self> {
        // 读取已有日志，找到最大 index + 重建 index→term 映射（🟠-3）
        let (next_index, existing) = Self::read_existing(&path)?;

        // 🟠-17.7: 读取持久化的快照边界（raft_snapshot_meta.dat）。
        // 重启后 last_included_index/term 不能丢失，否则 term_for_index 对
        // 已截断的范围返回 None → prevLogTerm 校验失败 → Follower 永远追不上 Leader。
        let (init_last_inc, init_last_term) = Self::read_snapshot_meta(dir).unwrap_or((0, 0));

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&path)?;

        // 启动后台 fsync 线程，传一个独立的文件句柄用于 sync_all
        // （同一文件多句柄是合法的，sync_all 会刷所有句柄的 page cache）
        let sync_file = OpenOptions::new().write(true).read(true).open(&path)?;

        let (fsync_tx, fsync_rx) = bounded::<FsyncRequest>(FSYNC_CHANNEL_CAPACITY);
        let shutdown = Arc::new(AtomicBool::new(false));
        let synced_index = Arc::new(AtomicU64::new(0));

        let max_batch_wait = config.max_batch_wait;
        let shutdown_clone = shutdown.clone();
        let synced_clone = synced_index.clone();

        let handle = thread::Builder::new()
            .name("pks-raft-fsync".to_string())
            .spawn(move || {
                Self::fsync_loop(
                    sync_file,
                    fsync_rx,
                    shutdown_clone,
                    synced_clone,
                    max_batch_wait,
                );
            })?;

        Ok(Self {
            file: BufWriter::with_capacity(config.buffer_capacity, file),
            path,
            dir: dir.to_path_buf(),
            next_index,
            max_batch_size: config.max_batch_size,
            max_batch_wait: config.max_batch_wait,
            flush_bytes_threshold: config.flush_bytes_threshold,
            fsync_tx,
            handle: Some(handle),
            shutdown,
            synced_index,
            // 🟠-3: 用 read_existing 返回的映射初始化
            term_for_index: parking_lot::Mutex::new(existing),
            // P1-2: 快照边界——🟠-17.7 修复：从 raft_snapshot_meta.dat 读回持久化值
            last_included_index: AtomicU64::new(init_last_inc),
            last_included_term: AtomicU64::new(init_last_term),
        })
    }

    /// 热更新配置（不影响已启动的后台线程，影响后续 append_entries 触发策略）
    pub fn update_config(&mut self, config: RaftLogConfig) {
        self.max_batch_size = config.max_batch_size;
        self.max_batch_wait = config.max_batch_wait;
        self.flush_bytes_threshold = config.flush_bytes_threshold;
        tracing::info!(
            max_batch_size = self.max_batch_size,
            max_batch_wait_ms = self.max_batch_wait.as_millis(),
            flush_bytes = self.flush_bytes_threshold,
            "raft_log 配置已热更新"
        );
    }

    /// 获取当前配置（snapshot）
    pub fn config(&self) -> RaftLogConfig {
        RaftLogConfig {
            max_batch_size: self.max_batch_size,
            max_batch_wait: self.max_batch_wait,
            flush_bytes_threshold: self.flush_bytes_threshold,
            buffer_capacity: 64 * 1024, // 仅供信息，BufWriter 已固定容量
        }
    }

    /// 后台 fsync 线程主循环（持有文件句柄，避免每次 open 系统调用）
    ///
    /// 攒批策略：
    /// 1. 收到第一个请求后阻塞等待，超时由 `max_batch_wait` 控制
    /// 2. 在窗口内继续 try_recv 攒批
    /// 3. 攒完后单次 `sync_all()`，通知所有等待者
    fn fsync_loop(
        sync_file: File,
        rx: crossbeam_channel::Receiver<FsyncRequest>,
        shutdown: Arc<AtomicBool>,
        synced_index: Arc<AtomicU64>,
        max_batch_wait: Duration,
    ) {
        let mut pending: Vec<FsyncRequest> = Vec::new();

        while !shutdown.load(Ordering::Relaxed) {
            // 阻塞等待第一个请求（超时 100ms 以便定期检查 shutdown）
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(req) => {
                    pending.push(req);
                    // 攒批窗口：max_batch_wait 内尽量多收
                    let deadline = std::time::Instant::now() + max_batch_wait;
                    collect_batch_in_window(&rx, deadline, &mut pending);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }

            if pending.is_empty() {
                continue;
            }

            // 执行 fsync（直接持有文件句柄，避免 open）
            let max_index = pending.iter().map(|r| r.last_index).max().unwrap_or(0);
            let result = sync_file.sync_all();

            match &result {
                Ok(()) => {
                    synced_index.store(max_index, Ordering::SeqCst);
                    tracing::trace!(max_index, pending = pending.len(), "raft_log fsync 完成");
                }
                Err(e) => {
                    tracing::warn!(error = %e, "raft_log fsync 失败");
                }
            }

            // 通知所有等待者（io::Result 不实现 Clone，按 result 重新构造）
            notify_pending_waiters(pending.drain(..), &result);
        }

        // 关闭时做最后一次 fsync
        let _ = sync_file.sync_all();
        tracing::info!("raft_log fsync 线程退出");
    }

    // ─── 写入 API ──────────────────────────────────────────────────────

    /// 追加一批完整的 RaftLogEntry
    ///
    /// 1. 序列化每条 entry → 写入 BufWriter（快速，无 fsync）
    /// 2. flush BufWriter 到 OS page cache
    /// 3. 根据 `wait_fsync` 决定是否同步等待 fsync 完成
    pub fn append_entries(&mut self, entries: &[RaftLogEntry], wait_fsync: bool) -> io::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }

        // 故障注入（failpoints feature）：写 WAL 失败必须干净上抛，
        // 不得 panic 或静默吞（组提交调用方据此决定重试/报错）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("raft_log_append", |_| {
            Err(io::Error::new(io::ErrorKind::Other, "injected raft_log_append failure"))
        });

        // 1. 序列化并写入 BufWriter
        let mut buf = Vec::new();
        for entry in entries {
            Self::encode_entry(&mut buf, entry);
        }
        self.file.write_all(&buf)?;

        // 2. flush 到 page cache
        self.file.flush()?;

        // 3. 更新 next_index
        if let Some(last) = entries.last() {
            self.next_index = last.index + 1;
        }

        // 🟠-3: 更新 index→term 映射（持久化条目的 term 记录）
        {
            let mut map = self.term_for_index.lock();
            for entry in entries {
                map.insert(entry.index, entry.term);
            }
        }

        // 4. fsync 策略
        if wait_fsync {
            let last_index = entries.last().map(|e| e.index).unwrap_or(0);
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let req = FsyncRequest {
                last_index,
                done_tx: Some(done_tx),
            };

            self.fsync_tx
                .send(req)
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "fsync channel closed"))?;

            match done_rx.recv_timeout(RAFT_LOG_SYNC_TIMEOUT) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "raft_log fsync 超时 30s",
                    ));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "fsync done channel closed",
                    ));
                }
            }
        } else {
            // 异步 fsync：发送请求但不等待
            let last_index = entries.last().map(|e| e.index).unwrap_or(0);
            let _ = self.fsync_tx.send(FsyncRequest {
                last_index,
                done_tx: None,
            });
        }

        Ok(())
    }

    /// 同步 fsync（阻塞等待完成）
    pub fn sync(&mut self) -> io::Result<()> {
        #[cfg(feature = "failpoints")]
        fail::fail_point!("raft_log_sync", |_| {
            Err(io::Error::new(io::ErrorKind::Other, "injected raft_log_sync failure"))
        });
        self.file.flush()?;
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let last_index = self.next_index.saturating_sub(1);

        self.fsync_tx
            .send(FsyncRequest {
                last_index,
                done_tx: Some(done_tx),
            })
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "fsync channel closed"))?;

        match done_rx.recv_timeout(RAFT_LOG_SYNC_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "raft_log sync 超时",
            )),
        }
    }

    /// 已 fsync 到的最后 index
    pub fn synced_index(&self) -> u64 {
        self.synced_index.load(Ordering::SeqCst)
    }

    /// 🟠-3: 查询指定 index 的 term（Follower prevLogTerm 一致性检查用）。
    /// 返回 None 表示该 index 不存在于本地日志中。
    pub fn term_for_index(&self, index: u64) -> Option<u64> {
        // P1-2: index 在快照边界内 → 返回快照 term
        let last_inc = self.last_included_index.load(Ordering::Relaxed);
        if index <= last_inc && last_inc > 0 {
            return Some(self.last_included_term.load(Ordering::Relaxed));
        }
        self.term_for_index.lock().get(&index).copied()
    }

    /// P1-2: 获取快照包含的最后一条日志 index（0 = 无快照）
    pub fn last_included_index(&self) -> u64 {
        self.last_included_index.load(Ordering::Relaxed)
    }

    /// P1-2: 设置快照边界（create_snapshot 截断后 / handle_install_snapshot 恢复后调用）
    pub fn set_last_included(&self, index: u64, term: u64) {
        self.last_included_index.store(index, Ordering::Relaxed);
        self.last_included_term.store(term, Ordering::Relaxed);
        // 🟠-17.7: 持久化到 raft_snapshot_meta.dat（16 字节小端: index + term）
        if let Err(e) = Self::write_snapshot_meta(&self.dir, index, term) {
            tracing::error!(error = %e, "持久化 raft_snapshot_meta.dat 失败——重启后快照边界可能丢失");
        }
    }

    /// 🟠-17.7: 持久化快照边界到 `raft_snapshot_meta.dat`（原子写 + fsync）
    fn write_snapshot_meta(dir: &Path, index: u64, term: u64) -> io::Result<()> {
        use crate::storage::io_util;
        let path = dir.join("raft_snapshot_meta.dat");
        let mut buf = [0u8; 16];
        buf[..8].copy_from_slice(&index.to_le_bytes());
        buf[8..].copy_from_slice(&term.to_le_bytes());
        io_util::pks_atomic_write(&path, &buf)
    }

    /// 🟠-17.7: 从 `raft_snapshot_meta.dat` 读回快照边界
    fn read_snapshot_meta(dir: &Path) -> io::Result<(u64, u64)> {
        let path = dir.join("raft_snapshot_meta.dat");
        let mut file = std::fs::OpenOptions::new().read(true).open(&path)?;
        let mut buf = [0u8; 16];
        use std::io::Read;
        file.read_exact(&mut buf)?;
        let index = u64::from_le_bytes(buf[..8].try_into().unwrap());
        let term = u64::from_le_bytes(buf[8..].try_into().unwrap());
        Ok((index, term))
    }

    // ─── 序列化 ──────────────────────────────────────────────────────

    /// 编码一条 RaftLogEntry 到 buffer
    ///
    /// 格式：[index: u64] [term: u64] [entry_len: u32] [WalEntry 数据]
    fn encode_entry(buf: &mut Vec<u8>, entry: &RaftLogEntry) {
        // 先序列化 WalEntry 到临时 buffer（需要计算长度）
        let mut wal_buf = Vec::new();
        Self::encode_wal_entry(&mut wal_buf, &entry.wal_entry);

        // 写入 header
        buf.extend_from_slice(&entry.index.to_le_bytes());
        buf.extend_from_slice(&entry.term.to_le_bytes());
        buf.extend_from_slice(&(wal_buf.len() as u32).to_le_bytes());
        buf.extend_from_slice(&wal_buf);
    }

    /// 序列化 WalEntry
    fn encode_wal_entry(buf: &mut Vec<u8>, entry: &WalEntry) {
        buf.extend_from_slice(&entry.lsn.0.to_le_bytes());
        buf.extend_from_slice(&entry.txn_id.0.to_le_bytes());
        buf.extend_from_slice(&entry.prev_lsn.0.to_le_bytes());
        buf.push(entry.op_type as u8);

        let table_bytes = entry.table.as_bytes();
        buf.extend_from_slice(&(table_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(table_bytes);
        buf.extend_from_slice(&entry.key.to_le_bytes());

        buf.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        buf.extend_from_slice(&entry.data);
        buf.extend_from_slice(&entry.checksum.to_le_bytes());
    }

    /// 反序列化一条 WalEntry
    fn decode_wal_entry(data: &[u8]) -> Option<(WalEntry, usize)> {
        if data.len() < 8 + 8 + 8 + 1 + 4 + 8 + 4 + 4 {
            return None;
        }

        let mut pos = 0;
        let lsn = u64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;
        let txn_id = u64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;
        let prev_lsn = u64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;
        let op_type = WalOpType::from_u8(data[pos])?;
        pos += 1;

        let table_len = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        pos += 4;
        if pos + table_len > data.len() {
            return None;
        }
        let table = std::str::from_utf8(&data[pos..pos + table_len])
            .ok()?
            .to_string();
        pos += table_len;

        if pos + 8 > data.len() {
            return None;
        }
        let key = i64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;

        if pos + 4 > data.len() {
            return None;
        }
        let data_len = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        pos += 4;
        if pos + data_len > data.len() {
            return None;
        }
        let payload = data[pos..pos + data_len].to_vec();
        pos += data_len;

        if pos + 4 > data.len() {
            return None;
        }
        let checksum = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?);
        pos += 4;

        Some((
            WalEntry {
                lsn: WalLsn(lsn),
                txn_id: TxnId(txn_id),
                prev_lsn: WalLsn(prev_lsn),
                op_type,
                table,
                key,
                data: payload,
                checksum,
            },
            pos,
        ))
    }

    // ─── 恢复 API ──────────────────────────────────────────────────────

    /// 当前下一条 index
    pub fn next_index(&self) -> u64 {
        self.next_index
    }

    /// 读取所有已持久化的 RaftLogEntry（用于崩溃恢复）
    ///
    /// 返回按 index 排序的完整日志条目列表。
    pub fn recover_all_entries(&self) -> io::Result<Vec<RaftLogEntry>> {
        Self::read_all_entries(&self.path)
    }

    /// 读取从指定 index 开始的日志条目（用于 Follower 追赶）
    pub fn recover_entries_from(&self, from_index: u64) -> io::Result<Vec<RaftLogEntry>> {
        let all = Self::read_all_entries(&self.path)?;
        Ok(all.into_iter().filter(|e| e.index >= from_index).collect())
    }

    /// 读取文件中所有完整日志条目
    fn read_all_entries(path: &Path) -> io::Result<Vec<RaftLogEntry>> {
        let mut entries = Vec::new();

        if !path.exists() {
            return Ok(entries);
        }

        let mut file = File::open(path)?;
        let mut header = [0u8; 20]; // index(8) + term(8) + entry_len(4)

        loop {
            match file.read_exact(&mut header) {
                Ok(()) => {
                    let index = u64::from_le_bytes(header[0..8].try_into().unwrap());
                    let term = u64::from_le_bytes(header[8..16].try_into().unwrap());
                    let entry_len = u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize;

                    let mut wal_data = vec![0u8; entry_len];
                    file.read_exact(&mut wal_data)?;

                    let (wal_entry, _) = Self::decode_wal_entry(&wal_data).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "WalEntry 反序列化失败")
                    })?;

                    entries.push(RaftLogEntry {
                        term,
                        index,
                        wal_entry,
                        membership: None,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e),
            }
        }

        entries.sort_by_key(|e| e.index);
        Ok(entries)
    }

    /// 读取已有日志文件（仅返回 index → (term) 映射，用于初始化 next_index）
    fn read_existing(path: &Path) -> io::Result<(u64, HashMap<u64, u64>)> {
        let mut existing = HashMap::new();
        let mut max_idx = 0u64;

        if path.exists() {
            let entries = Self::read_all_entries(path)?;
            for entry in entries {
                if entry.index > max_idx {
                    max_idx = entry.index;
                }
                existing.insert(entry.index, entry.term);
            }
        }

        Ok((max_idx + 1, existing))
    }

    // ─── 截断 ──────────────────────────────────────────────────────

    /// 截断（删除 index 及之后的所有条目）
    ///
    /// 实现策略：读取保留的条目 → 重写文件。
    pub fn truncate(&mut self, from_index: u64) -> io::Result<()> {
        // 1. flush 当前缓冲
        self.file.flush()?;

        // 2. 读取保留的条目（index < from_index）
        let all = Self::read_all_entries(&self.path)?;
        let kept: Vec<&RaftLogEntry> = all.iter().filter(|e| e.index < from_index).collect();

        // 🟠-3: 重建 term_for_index 映射（截断后仅含保留条目）
        {
            let mut map = self.term_for_index.lock();
            map.clear();
            for entry in &kept {
                map.insert(entry.index, entry.term);
            }
        }

        // 3. 重写文件
        self.file.get_ref().sync_all()?;
        let mut new_file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&self.path)?;

        for entry in &kept {
            let mut buf = Vec::new();
            Self::encode_entry(&mut buf, entry);
            new_file.write_all(&buf)?;
        }
        new_file.sync_all()?;
        drop(new_file);

        // 4. 重新打开为 append 模式
        let append_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.file = BufWriter::with_capacity(64 * 1024, append_file);
        self.next_index = from_index;
        Ok(())
    }
}

/// 攒批窗口内尽量多收 FsyncRequest。
///
/// 在 `deadline` 之前持续以 1ms 超时 try_recv，收到即追加到 `pending`。
/// 超时继续循环；通道断开则返回。
fn collect_batch_in_window(
    rx: &crossbeam_channel::Receiver<FsyncRequest>,
    deadline: std::time::Instant,
    pending: &mut Vec<FsyncRequest>,
) {
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(1)) {
            Ok(r) => pending.push(r),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// 通知所有等待者 fsync 结果。
///
/// `io::Result` 不实现 `Clone`，按 `result` 重新构造每个 io::Error（保留 kind + message）。
fn notify_pending_waiters<I>(drained: I, result: &io::Result<()>)
where
    I: Iterator<Item = FsyncRequest>,
{
    for req in drained {
        if let Some(done_tx) = req.done_tx {
            let r = match result {
                Ok(()) => Ok(()),
                Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
            };
            let _ = done_tx.send(r);
        }
    }
}

impl Drop for RaftLogStore {
    fn drop(&mut self) {
        // 通知后台线程退出
        self.shutdown.store(true, Ordering::Relaxed);
        // 发送一个空请求唤醒线程
        let _ = self.fsync_tx.send(FsyncRequest {
            last_index: 0,
            done_tx: None,
        });
        // 等待线程退出
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// Raft 状态持久化（不变）
// ────────────────────────────────────────────────────────────────────────────────

/// Raft 状态持久化
///
/// 存储 `(current_term, voted_for)`。
pub struct RaftStateStore {
    path: PathBuf,
}

impl RaftStateStore {
    /// 打开或创建状态文件
    pub fn open(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("raft_state.dat");
        Ok(Self { path })
    }

    /// 打开指定 shard 的状态文件（Multi-Raft：每个 shard 独立任期/投票记录）。
    ///
    /// shard_id=0 用 `raft_state.dat`；shard_id>0 用 `raft_state_{shard_id}.dat`。
    pub fn open_for_shard(dir: &Path, shard_id: super::shard_router::ShardId) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let fname = if shard_id.0 == 0 {
            "raft_state.dat".to_string()
        } else {
            format!("raft_state_{}.dat", shard_id.0)
        };
        Ok(Self {
            path: dir.join(fname),
        })
    }

    /// 持久化状态
    ///
    /// 格式：[current_term: u64 LE] [voted_for: u64 LE] = 16 字节
    pub fn save(&self, current_term: u64, voted_for: Option<NodeId>) -> io::Result<()> {
        let mut buf = [0u8; 16];
        buf[0..8].copy_from_slice(&current_term.to_le_bytes());
        let voted_id = voted_for.map(|v| v.0).unwrap_or(0);
        buf[8..16].copy_from_slice(&voted_id.to_le_bytes());

        let mut file = File::create(&self.path)?;
        file.write_all(&buf)?;
        file.sync_all()?;
        Ok(())
    }

    /// 读取持久化状态
    pub fn load(&self) -> io::Result<(u64, Option<NodeId>)> {
        if !self.path.exists() {
            return Ok((0, None));
        }

        let mut file = File::open(&self.path)?;
        let mut buf = [0u8; 16];
        match file.read_exact(&mut buf) {
            Ok(()) => {
                let term = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let voted_id = u64::from_le_bytes([
                    buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
                ]);
                let voted_for = if voted_id == 0 {
                    None
                } else {
                    Some(NodeId(voted_id))
                };
                Ok((term, voted_for))
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok((0, None)),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::wal::{TxnId, WalLsn, WalOpType};
    use tempfile::TempDir;

    fn make_test_entry(index: u64, term: u64, table: &str, key: i64) -> RaftLogEntry {
        let wal_entry = WalEntry::new(
            WalLsn(index), // lsn
            TxnId(0),      // txn_id
            WalLsn(0),     // prev_lsn
            WalOpType::Insert,
            table.to_string(),
            key,
            vec![1, 2, 3, 4], // data
        );
        RaftLogEntry {
            term,
            index,
            wal_entry,
            membership: None,
        }
    }

    #[test]
    fn log_store_append_and_recover_index() {
        let dir = TempDir::new().unwrap();
        let mut store = RaftLogStore::open(dir.path()).unwrap();
        assert_eq!(store.next_index(), 1);

        let entries = vec![
            make_test_entry(1, 1, "users", 100),
            make_test_entry(2, 1, "users", 101),
            make_test_entry(3, 2, "orders", 200),
        ];
        store.append_entries(&entries, true).unwrap(); // wait_fsync = true
        drop(store);

        // 重新打开，验证 next_index 恢复
        let store2 = RaftLogStore::open(dir.path()).unwrap();
        assert_eq!(store2.next_index(), 4);
    }

    #[test]
    fn log_store_recover_complete_entries() {
        let dir = TempDir::new().unwrap();
        let mut store = RaftLogStore::open(dir.path()).unwrap();

        let entries = vec![
            make_test_entry(1, 1, "users", 100),
            make_test_entry(2, 1, "orders", 200),
        ];
        store.append_entries(&entries, true).unwrap();
        drop(store);

        // 重新打开，验证完整数据恢复
        let store2 = RaftLogStore::open(dir.path()).unwrap();
        let recovered = store2.recover_all_entries().unwrap();

        assert_eq!(recovered.len(), 2);
        assert_eq!(recovered[0].index, 1);
        assert_eq!(recovered[0].term, 1);
        assert_eq!(recovered[0].wal_entry.table, "users");
        assert_eq!(recovered[0].wal_entry.key, 100);
        assert_eq!(recovered[0].wal_entry.data, vec![1, 2, 3, 4]);
        assert!(recovered[0].wal_entry.verify_checksum());

        assert_eq!(recovered[1].index, 2);
        assert_eq!(recovered[1].wal_entry.table, "orders");
        assert_eq!(recovered[1].wal_entry.key, 200);
    }

    #[test]
    fn log_store_empty() {
        let dir = TempDir::new().unwrap();
        let store = RaftLogStore::open(dir.path()).unwrap();
        assert_eq!(store.next_index(), 1);
    }

    #[test]
    fn log_store_truncate() {
        let dir = TempDir::new().unwrap();
        let mut store = RaftLogStore::open(dir.path()).unwrap();

        let entries = vec![
            make_test_entry(1, 1, "a", 1),
            make_test_entry(2, 1, "b", 2),
            make_test_entry(3, 2, "c", 3),
        ];
        store.append_entries(&entries, true).unwrap();

        // 截断 index 2 及之后
        store.truncate(2).unwrap();
        drop(store);

        let store2 = RaftLogStore::open(dir.path()).unwrap();
        assert_eq!(store2.next_index(), 2);

        let recovered = store2.recover_all_entries().unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].index, 1);
        assert_eq!(recovered[0].wal_entry.table, "a");
    }

    #[test]
    fn log_store_async_fsync() {
        let dir = TempDir::new().unwrap();
        let mut store = RaftLogStore::open(dir.path()).unwrap();

        // 异步 fsync（不等完成）
        let entries = vec![make_test_entry(1, 1, "async_test", 42)];
        store.append_entries(&entries, false).unwrap(); // wait_fsync = false

        // 等待后台 fsync 完成
        std::thread::sleep(Duration::from_millis(200));

        drop(store);

        // 重新打开验证数据已持久化
        let store2 = RaftLogStore::open(dir.path()).unwrap();
        let recovered = store2.recover_all_entries().unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].wal_entry.table, "async_test");
        assert_eq!(recovered[0].wal_entry.key, 42);
    }

    #[test]
    fn log_store_synced_index_tracking() {
        let dir = TempDir::new().unwrap();
        let mut store = RaftLogStore::open(dir.path()).unwrap();

        assert_eq!(store.synced_index(), 0);

        let entries = vec![make_test_entry(5, 1, "test", 1)];
        store.append_entries(&entries, true).unwrap(); // 同步等待

        assert_eq!(store.synced_index(), 5);
    }

    #[test]
    fn wal_entry_roundtrip_serialization() {
        let original = WalEntry::new(
            WalLsn(42),
            TxnId(100),
            WalLsn(30),
            WalOpType::Update,
            "test_table".to_string(),
            -123,
            vec![0xAA, 0xBB, 0xCC],
        );

        let mut buf = Vec::new();
        RaftLogStore::encode_wal_entry(&mut buf, &original);

        let (decoded, consumed) = RaftLogStore::decode_wal_entry(&buf).unwrap();
        assert_eq!(consumed, buf.len());

        assert_eq!(decoded.lsn, WalLsn(42));
        assert_eq!(decoded.txn_id, TxnId(100));
        assert_eq!(decoded.prev_lsn, WalLsn(30));
        assert_eq!(decoded.op_type, WalOpType::Update);
        assert_eq!(decoded.table, "test_table");
        assert_eq!(decoded.key, -123);
        assert_eq!(decoded.data, vec![0xAA, 0xBB, 0xCC]);
        assert_eq!(decoded.checksum, original.checksum);
        assert!(decoded.verify_checksum());
    }

    #[test]
    fn state_store_save_and_load() {
        let dir = TempDir::new().unwrap();
        let store = RaftStateStore::open(dir.path()).unwrap();

        store.save(5, Some(NodeId(42))).unwrap();
        let (term, voted) = store.load().unwrap();
        assert_eq!(term, 5);
        assert_eq!(voted, Some(NodeId(42)));
    }

    #[test]
    fn state_store_empty() {
        let dir = TempDir::new().unwrap();
        let store = RaftStateStore::open(dir.path()).unwrap();
        let (term, voted) = store.load().unwrap();
        assert_eq!(term, 0);
        assert_eq!(voted, None);
    }
}
