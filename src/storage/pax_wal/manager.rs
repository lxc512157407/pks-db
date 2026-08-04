//! PAX WAL 管理器
//!
//! 管理 WAL 写入、回放、订阅和检查点功能。

use super::types::{ChangeNotification, ChangeSubscriber, PaxWalEntry, PaxWalOp};
use crate::storage::wal::{GroupCommitWal, WalConfig, WalEntry, WalOpType, WalReader};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// PAX WAL 管理器
//
// 接入状态（防误报说明，Q25 已交叉验证）：
// - 此结构体是 `PaxBackend.wal` 字段（pax_backend/mod.rs:45）
// - 被 `PaxBackend::new()` 和 `new_with_wal()` 实例化（pax_backend/mod.rs:57,66）
// - `wal_append/wal_replay/checkpoint` 等方法在 WAL 持久化路径中被调用
// - `#[allow(dead_code)]` 仅用于抑制 `checkpoint_running` 字段的 lint
//   （该字段预留用于未来异步检查点，当前 checkpoint() 是同步实现）
// - A3 FIX: 已删除死代码 checkpoint_handle / shutdown 字段及对应 Drop impl
#[allow(dead_code)]
pub struct PaxWalManager {
    wal: Option<GroupCommitWal>,
    data_dir: PathBuf,
    subscribers: Vec<Arc<dyn ChangeSubscriber>>,
    checkpoint_running: AtomicBool,
    last_checkpoint_lsn: AtomicU64,
}

impl PaxWalManager {
    fn notify_subscribers_async(&self, notification: ChangeNotification) {
        for subscriber in &self.subscribers {
            let subscriber = Arc::clone(subscriber);
            let notification = notification.clone();
            std::thread::spawn(move || {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    subscriber.on_change(&notification);
                }))
                .is_err()
                {
                    tracing::error!("L11: PAX WAL change subscriber panicked");
                }
            });
        }
    }

    /// 创建内存模式（无 WAL）
    pub fn new_in_memory() -> Self {
        PaxWalManager {
            wal: None,
            data_dir: PathBuf::new(),
            subscribers: Vec::new(),
            checkpoint_running: AtomicBool::new(false),
            last_checkpoint_lsn: AtomicU64::new(0),
        }
    }

    /// 创建带 WAL 的管理器
    pub fn new_with_wal(data_dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let wal = GroupCommitWal::new(WalConfig::new(dir.join("pax.wal")))?;
        Ok(PaxWalManager {
            wal: Some(wal),
            data_dir: dir,
            subscribers: Vec::new(),
            checkpoint_running: AtomicBool::new(false),
            last_checkpoint_lsn: AtomicU64::new(0),
        })
    }

    /// 是否启用 WAL
    pub fn is_enabled(&self) -> bool {
        self.wal.is_some()
    }

    /// PaxWalOp → WalOpType 映射
    fn map_pax_op_to_wal(op: &PaxWalOp) -> WalOpType {
        match op {
            PaxWalOp::Insert(_) => WalOpType::Insert,
            PaxWalOp::Update(_) => WalOpType::Update,
            PaxWalOp::Delete => WalOpType::Delete,
        }
    }

    /// 追加单条 PAX WAL 条目的完整逻辑（编码 + 写入 + 通知）
    fn append_single_entry(&self, table: &str, key: i64, op: PaxWalOp) -> io::Result<u64> {
        let Some(ref wal) = self.wal else {
            return Ok(0);
        };
        let entry = PaxWalEntry {
            table: table.to_string(),
            key,
            op,
        };
        let data = entry.encode();
        let wal_op = Self::map_pax_op_to_wal(&entry.op);
        // STORAGE-005 修复：改用同步写入 write()（等待 fsync），保证 PAX 列存写入持久化。
        // 原 write_async() 仅写入 OS page cache，断电后数据丢失，与 Bitcask WAL 的持久化保证不一致。
        let lsn = wal.write(WalEntry::new(0, 0, 0, wal_op, table.to_string(), key, data))?;
        if !self.subscribers.is_empty() {
            let n = ChangeNotification {
                table: table.to_string(),
                key,
                op: entry.op,
                lsn,
            };
            self.notify_subscribers_async(n);
        }
        Ok(lsn)
    }

    /// 追加 WAL 条目
    pub fn wal_append(&self, table: &str, key: i64, op: PaxWalOp) -> io::Result<u64> {
        self.append_single_entry(table, key, op)
    }

    /// 批量追加 WAL 条目（真正批量：1 次 LSN 分配 + 1 次 channel 交互）
    ///
    /// 相较循环调用 `wal_append`，N 条记录的 channel send 与原子 LSN 分配
    /// 次数均从 N 降为 1，显著降低调用方开销。
    pub fn wal_append_batch(&self, entries: Vec<(String, i64, PaxWalOp)>) -> io::Result<u64> {
        let Some(ref wal) = self.wal else {
            return Ok(0);
        };
        if entries.is_empty() {
            return Ok(0);
        }

        // 1. 准备阶段：编码 + 映射，构造 WalEntry 批与通知素材
        let mut wal_entries = Vec::with_capacity(entries.len());
        let mut notify_items: Vec<(String, i64, PaxWalOp)> = Vec::with_capacity(entries.len());
        for (table, key, op) in entries {
            let entry = PaxWalEntry {
                table: table.clone(),
                key,
                op: op.clone(),
            };
            let data = entry.encode();
            let wal_op = Self::map_pax_op_to_wal(&op);
            wal_entries.push(WalEntry::new(0, 0, 0, wal_op, table, key, data));
            notify_items.push((entry.table, entry.key, entry.op));
        }

        // 2. 一次批量写入（内部 1 次 fetch_add(N) + 1 次 channel send）
        let lsns = wal.write_batch_async(wal_entries)?;
        let last_lsn = lsns.last().copied().unwrap_or(0);

        // 3. 回填 lsn 并通知订阅者
        if !self.subscribers.is_empty() {
            for ((table, key, op), lsn) in notify_items.into_iter().zip(lsns.iter()) {
                self.notify_subscribers_async(ChangeNotification {
                    table,
                    key,
                    op,
                    lsn: *lsn,
                });
            }
        }

        Ok(last_lsn)
    }

    /// 同步屏障：等待所有异步 WAL 写入持久化到磁盘
    ///
    /// 发送一个同步写入（barrier），阻塞直到后台线程 flush 完所有前置异步条目。
    /// 用于 bulk_insert 等大批量写入后确保 WAL 条目已落盘，防止进程崩溃时丢失。
    pub fn wal_sync(&self) -> io::Result<()> {
        if let Some(ref wal) = self.wal {
            // 编码一个合法的空 Insert entry 作为 barrier
            // table="" + key=0 + Insert(empty map) — replay 时因 table 不存在会被跳过
            let barrier_entry = PaxWalEntry {
                table: String::new(),
                key: 0,
                op: PaxWalOp::Insert(HashMap::new()),
            };
            let barrier = WalEntry::new(
                0,
                0,
                0,
                WalOpType::Insert,
                String::new(),
                0,
                barrier_entry.encode(),
            );
            wal.write(barrier)?;
        }
        Ok(())
    }

    /// 回放 WAL
    ///
    /// 17-🔴-1: 遇到首个损坏/撕裂帧时**停止重放**而非返回错误。
    /// 数据库标准做法：尾部撕裂写（崩溃最常见的产物，最后一条帧只写了一半）
    /// 停止重放即可——已重放的完整帧仍然有效，不应整体失败。区分两类错误：
    ///   - `UnexpectedEof`：帧被截断 → 尾部撕裂，正常停止（info 日志）
    ///   - `InvalidData`：CRC 不匹配 / op 非法 → 中间或帧内损坏，停止但告警（warn 日志）
    ///     放弃其后所有记录，因为 CRC 是逐帧的，无法定位下一帧边界。
    /// 闭包内部错误（apply_fn）仍硬传播——那是业务逻辑失败，不是帧损坏。
    pub fn wal_replay<F>(&self, mut apply_fn: F) -> io::Result<usize>
    where
        F: FnMut(&str, i64, &PaxWalOp) -> io::Result<()>,
    {
        let wal_path = self.data_dir.join("pax.wal");
        if !wal_path.exists() {
            return Ok(0);
        }
        let reader = WalReader::open(&wal_path)?;
        let mut count = 0;
        for (entry_index, entry) in reader.enumerate() {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    // 尾部撕裂 / 帧损坏：停止重放，已读记录保留。
                    if e.kind() == io::ErrorKind::UnexpectedEof {
                        tracing::info!(
                            path = %wal_path.display(),
                            entry_index,
                            error = %e,
                            "WAL replay 在尾部撕裂帧停止（已重放 {} 条有效记录）",
                            count
                        );
                    } else {
                        tracing::warn!(
                            path = %wal_path.display(),
                            entry_index,
                            error = %e,
                            "WAL replay 在帧损坏处停止（已重放 {} 条有效记录）",
                            count
                        );
                    }
                    break;
                }
            };
            let pax_entry = match PaxWalEntry::decode(&entry.data) {
                Ok(pe) => pe,
                Err(e) => {
                    // 解码失败视为帧内容损坏：停止重放，已读记录保留。
                    tracing::warn!(
                        path = %wal_path.display(),
                        entry_index,
                        lsn = entry.lsn,
                        error = %e,
                        "WAL replay 解码失败，在损坏帧停止（已重放 {} 条有效记录）",
                        count
                    );
                    break;
                }
            };
            // B86: 传播闭包内部错误，而非静默吞没（业务逻辑失败 ≠ 帧损坏）
            apply_fn(&pax_entry.table, pax_entry.key, &pax_entry.op)?;
            count += 1;
        }
        Ok(count)
    }

    /// 订阅变更
    pub fn subscribe(&mut self, subscriber: Arc<dyn ChangeSubscriber>) {
        self.subscribers.push(subscriber);
    }

    /// 获取当前 LSN
    pub fn current_lsn(&self) -> u64 {
        self.wal.as_ref().map_or(0, |w| w.current_lsn())
    }

    /// 执行检查点
    ///
    /// Plan 3 WAL checkpoint bug 修复（2026-06-19）：
    /// 历史实现在此处直接 `std::fs::rename(pax.wal → pax.wal.old)`，但
    /// `GroupCommitWal` 后台线程仍持有原文件句柄，rename 后新写入实际进入
    /// `pax.wal.old`，而 `wal_replay` 只读 `pax.wal`，导致 save 后再写入的
    /// 数据重启后无法恢复。
    ///
    /// 修复：通过同步 `wal.write(Checkpoint)` 发信号给后台线程；后台线程在
    /// `flush_batch` 内识别信号后调用 `maybe_rotate_file`（flush→rename→reopen），
    /// 保证文件句柄同步切换。write 返回后 pax.wal 已是空文件，后续写入安全。
    pub fn checkpoint(&self) -> io::Result<()> {
        if let Some(ref wal) = self.wal {
            let lsn = wal.write(WalEntry::new(
                0,
                0,
                0,
                WalOpType::Checkpoint,
                String::new(),
                0,
                Vec::new(),
            ))?;
            self.last_checkpoint_lsn.store(lsn, Ordering::Relaxed);
            // 不再在主线程 rename：由 GroupCommitWal 后台线程在 flush_batch 内
            // 通过 maybe_rotate_file 完成文件轮转与句柄切换。
        }
        Ok(())
    }

    /// 获取数据目录
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}
