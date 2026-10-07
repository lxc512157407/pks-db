//! Group Commit 批量写入与后台循环实现（拆分自 group_commit.rs）

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::group_commit::GroupCommitWal;
use super::types::WalWriteRequest;

/// Group Commit 攒批策略（铁律 3/9：真 struct 聚合，非 #[allow] 压制）
///
/// 将原 `group_commit_loop` 的 4 个阈值参数聚合为一个内聚的批量策略对象。
/// 字段语义：
/// - `max_batch`: 单批最大记录数（攒批上限）
/// - `max_wait`:  攒批最长等待时长（达到即提前 flush）
/// - `max_size`:  单个 WAL 文件最大字节数（轮转阈值）
/// - `flush_bytes_threshold`: OPT-2 eMMC 自适应刷盘字节阈值
///   （>0 时，攒批字节数达到该值提前 flush，对齐擦除块边界避免 RMW）
#[derive(Clone, Copy, Debug)]
pub struct BatchPolicy {
    /// 单批最大记录数
    pub max_batch: usize,
    /// 攒批最长等待时长
    pub max_wait: Duration,
    /// 单个 WAL 文件最大字节数（轮转阈值）
    pub max_size: u64,
    /// OPT-2: eMMC 自适应刷盘字节阈值（0 表示禁用字节触发）
    pub flush_bytes_threshold: usize,
}

/// plan26 3.6：BatchPolicy 的运行时热调层（Arc 共享进后台线程）。
///
/// Group Commit 的三个读侧阈值（max_batch / max_wait /
/// flush_bytes_threshold）每轮攒批循环重新读取——热调在下一批立即生效。
/// max_size（文件轮转阈值）同样进原子层。0 值字段 = 沿用构建期基线。
#[derive(Debug)]
pub struct BatchPolicyRuntime {
    /// 热调 max_batch（0 = 用基线）
    pub max_batch: std::sync::atomic::AtomicUsize,
    /// 热调 max_wait 毫秒（0 = 用基线）
    pub max_wait_ms: std::sync::atomic::AtomicU64,
    /// 热调 flush_bytes_threshold（usize::MAX = 用基线；0 = 显式禁用字节触发）
    pub flush_bytes_threshold: std::sync::atomic::AtomicUsize,
    /// 热调 max_size 字节（0 = 用基线）
    pub max_size: std::sync::atomic::AtomicU64,
}

impl Default for BatchPolicyRuntime {
    /// flush_bytes_threshold 哨兵是 usize::MAX 而非 0（0 是合法值"禁用字节触发"），
    /// derive(Default) 会给 AtomicUsize 填 0、把基线 4096 误判成显式禁用——手写。
    fn default() -> Self {
        Self {
            max_batch: std::sync::atomic::AtomicUsize::new(0),
            max_wait_ms: std::sync::atomic::AtomicU64::new(0),
            flush_bytes_threshold: std::sync::atomic::AtomicUsize::new(usize::MAX),
            max_size: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl BatchPolicyRuntime {
    /// 生效策略快照：热调值（非哨兵）> 构建期基线。
    pub(crate) fn effective(&self, baseline: &BatchPolicy) -> BatchPolicy {
        let mb = self.max_batch.load(std::sync::atomic::Ordering::Relaxed);
        let mw = self.max_wait_ms.load(std::sync::atomic::Ordering::Relaxed);
        let ft = self
            .flush_bytes_threshold
            .load(std::sync::atomic::Ordering::Relaxed);
        let ms = self.max_size.load(std::sync::atomic::Ordering::Relaxed);
        BatchPolicy {
            max_batch: if mb > 0 { mb } else { baseline.max_batch },
            max_wait: if mw > 0 {
                Duration::from_millis(mw)
            } else {
                baseline.max_wait
            },
            // usize::MAX 哨兵 = 未覆盖；0 是合法值（显式禁用字节触发）
            flush_bytes_threshold: if ft != usize::MAX {
                ft
            } else {
                baseline.flush_bytes_threshold
            },
            max_size: if ms > 0 { ms } else { baseline.max_size },
        }
    }
}

impl GroupCommitWal {
    /// Group Commit 后台循环
    pub(crate) fn group_commit_loop(
        wal_path: &Path,
        rx: crossbeam_channel::Receiver<WalWriteRequest>,
        shutdown: Arc<AtomicBool>,
        _lsn: Arc<AtomicU64>,
        policy: BatchPolicy,
        runtime: std::sync::Arc<BatchPolicyRuntime>,
    ) {
        // plan26 3.6：每轮循环重读生效策略（热调下一批生效）；
        // recv_timeout 用最短等待（热调收紧窗口后最多一个旧窗口的滞后）。
        let mut writer = match Self::open_wal_writer(wal_path) {
            Some(w) => w,
            None => return,
        };
        let mut file_size: u64 = 0;
        let mut batch: Vec<WalWriteRequest> = Vec::with_capacity(policy.max_batch);
        let mut done_senders: Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)> = Vec::new();

        loop {
            // 热调参数刷新（下一批生效）
            let BatchPolicy {
                max_batch,
                max_wait,
                max_size,
                flush_bytes_threshold,
            } = runtime.effective(&policy);

            batch.clear();
            done_senders.clear();
            // 关闭前：排空通道中剩余请求
            if shutdown.load(Ordering::Relaxed) {
                Self::drain_remaining(
                    &mut writer,
                    &rx,
                    &mut batch,
                    &mut done_senders,
                    &mut file_size,
                    max_size,
                    wal_path,
                );
                break;
            }
            // 阻塞等第一个请求
            match rx.recv_timeout(max_wait) {
                Ok(req) => {
                    batch.push(req);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            // 非阻塞收集更多请求
            Self::collect_batch(&rx, &mut batch, max_batch, max_wait);
            // OPT-2: eMMC 自适应刷盘 — 攒批字节数达到阈值提前 flush
            //
            // eMMC 写小于擦除块（4KB）会触发 Read-Modify-Write，性能极差。
            // 达到字节阈值立即刷盘，对齐擦除块边界，避免 RMW。
            if flush_bytes_threshold > 0 {
                let pending_bytes = Self::estimate_batch_bytes(&batch);
                if pending_bytes >= flush_bytes_threshold {
                    Self::flush_batch(
                        &mut writer,
                        &mut batch,
                        &mut done_senders,
                        &mut file_size,
                        max_size,
                        wal_path,
                    );
                    continue;
                }
            }
            // 批量写入 + 单次 fsync
            Self::flush_batch(
                &mut writer,
                &mut batch,
                &mut done_senders,
                &mut file_size,
                max_size,
                wal_path,
            );
        }
        // #1 FIX: WAL 关闭前的最终 flush 失败必须被记录
        // 若 flush 失败（磁盘满/IO错误），已 ack 的 LSN 实际未落盘，崩溃恢复时丢失数据
        if let Err(e) = writer.flush() {
            tracing::error!(
                error = %e,
                file_size,
                "WAL final flush failed; acked data may be lost"
            );
        }
    }

    /// OPT-2: 估算 batch 的总字节数（用于 eMMC 自适应刷盘决策）
    ///
    /// 记录格式（ARIES 增强）:
    ///   frame_len(4) + lsn(8) + txn_id(8) + prev_lsn(8) + op_type(1)
    ///   + table_len(2) + table + key(8) + data_len(4) + data + crc(4)
    pub(crate) fn estimate_batch_bytes(batch: &[WalWriteRequest]) -> usize {
        batch
            .iter()
            .flat_map(|req| req.entries.iter())
            .map(|entry| {
                let tb = entry.table.as_bytes();
                4 + 8 + 8 + 8 + 1 + 2 + tb.len() + 8 + 4 + entry.data.len() + 4
            })
            .sum()
    }

    /// 打开 WAL 文件并创建 BufWriter，失败时记错误日志并返回 None
    fn open_wal_writer(wal_path: &Path) -> Option<BufWriter<File>> {
        match OpenOptions::new().create(true).append(true).open(wal_path) {
            Ok(f) => Some(BufWriter::with_capacity(64 * 1024, f)),
            Err(e) => {
                // P2x：eprintln → tracing（后台线程直刷 stderr 不进日志管道）
                tracing::error!(path = %wal_path.display(), error = %e, "WAL writer open failed; WAL writes disabled until restart");
                None
            }
        }
    }

    /// 关闭前排空通道中剩余的请求并写入
    /// WAL5 修复：改用阻塞 recv() 排空，配合 Drop 中的 drop(tx) 确保不遗漏并发请求。
    /// 当通道关闭且排空后，recv() 返回 Disconnected，循环自然退出。
    fn drain_remaining(
        writer: &mut BufWriter<File>,
        rx: &crossbeam_channel::Receiver<WalWriteRequest>,
        batch: &mut Vec<WalWriteRequest>,
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        // WAL5: 使用阻塞 recv() 替代 try_recv()，确保所有在途请求被处理。
        // Drop 中会关闭通道（drop(tx)），recv() 在排空后返回 Err(Disconnected)。
        while let Ok(req) = rx.recv() {
            batch.push(req);
        }
        if !batch.is_empty() {
            Self::flush_batch(writer, batch, done_senders, file_size, max_size, wal_path);
        }
    }

    /// 攒批：非阻塞收集更多请求
    ///
    /// adaptive（2026-10-03）：首条请求到手后若通道**当前无积压**，立即结束
    /// 攒批 flush——不空等满窗口。原实现固定等满 max_wait（1ms），而
    /// `recv_timeout` 的超时唤醒在 Windows 被定时器粒度取整（实测 15.6ms，
    /// timeBeginPeriod(1) 也只影响 Sleep 路径、不治内核对象等待），
    /// 单线程同步写被拖到 ~16ms/op（fsync 地板仅 0.9ms）。
    /// 通道有积压（并发写场景）时 recv_timeout 立即返回数据、不受粒度
    /// 影响，攒批收益完整保留——即"空闲快闪、繁忙合批"。
    fn collect_batch(
        rx: &crossbeam_channel::Receiver<WalWriteRequest>,
        batch: &mut Vec<WalWriteRequest>,
        max_batch: usize,
        max_wait: Duration,
    ) {
        // 空闲快路径：此刻无并发积压 → 不等窗口，直接 flush 这一批（通常 1 条）
        if batch.len() >= max_batch || rx.is_empty() {
            return;
        }
        let deadline = Instant::now() + max_wait;
        while batch.len() < max_batch {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(req) => batch.push(req),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => break,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            // 每收到一条后再探积压：生产者停止喂料即提前 flush，
            // 避免窗口尾段的纯空等（同一定时器取整问题）。
            if rx.is_empty() {
                break;
            }
        }
    }

    /// 批量写入 + fsync + 文件轮转 + 通知
    fn flush_batch(
        writer: &mut BufWriter<File>,
        batch: &mut [WalWriteRequest],
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        done_senders.clear();
        let (has_checkpoint, size_delta) = Self::write_records_batch(writer, batch, done_senders);

        let fsync_result = Self::fsync_writer(writer);

        *file_size += size_delta;

        // Checkpoint 强制轮转：推到阈值使 maybe_rotate_file 执行 flush+rename+reopen。
        // 必须在 notify 之前完成，保证同步 write() 返回时后续写入落到新文件。
        if has_checkpoint {
            *file_size = max_size.max(1);
        }
        Self::maybe_rotate_file(writer, file_size, max_size, wal_path);

        // 通知所有等待者（checkpoint 调用方在 rotate 完成后才收到信号）
        Self::notify_waiters(done_senders, fsync_result);
    }

    /// fsync 提交点（Group Commit 核心）。
    ///
    /// 故障注入点 `wal_group_fsync`（failpoints feature）：在真实 fsync 成功后
    /// 触发 Err——模拟"数据已在 page cache、调用方却拿到 Err"的 fsync 崩溃场景
    /// （等待者必须收到 Err 而非成功 ack）。宏的闭包形式要求返回值 = 所在函数
    /// 返回类型（io::Result），故独立成 helper 而非内联在返回 () 的 flush_batch 里。
    #[cfg(feature = "failpoints")]
    fn fsync_writer(writer: &mut BufWriter<File>) -> std::io::Result<()> {
        let r = writer.flush().and_then(|_| writer.get_ref().sync_all());
        if r.is_ok() {
            fail::fail_point!("wal_group_fsync", |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "injected: wal_group_fsync crash",
                ))
            });
        }
        r
    }

    #[cfg(not(feature = "failpoints"))]
    fn fsync_writer(writer: &mut BufWriter<File>) -> std::io::Result<()> {
        writer.flush().and_then(|_| writer.get_ref().sync_all())
    }
}
