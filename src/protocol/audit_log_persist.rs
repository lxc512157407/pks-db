//! 审计日志文件持久化（🟠-2 修复 07-protocol 审计）
//!
//! 将审计日志追加写入 `{dir}/{date}.jsonl`（append-only），
//! 每 `fsync_interval_secs` 秒 fsync 一次文件 + 父目录。
//! fail-closed：fsync 失败返回 Err，由调用方决定 propagate vs ignore。

use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tracing::{error, info};

use crate::error::{PksError, PksResult};

/// 审计日志持久化器
///
/// 每个实例对应一个 `{dir}/{date}.jsonl` 文件（按天滚动）。
/// 多实例共享同一目录时各自写独立文件（按 date 区分）。
pub struct AuditPersistence {
    dir: PathBuf,
    fsync_interval: Duration,
    /// 当前日期字符串（YYYY-MM-DD），变更时自动滚动文件
    current_date: Arc<Mutex<String>>,
    /// 当前文件 writer（BufWriter 缓冲写减少 syscall）
    writer: Arc<Mutex<Option<BufWriter<std::fs::File>>>>,
    /// 上次 fsync 时间（epoch 秒）
    last_fsync: AtomicU64,
    /// 累计写入条目数（当前文件）
    entry_count: AtomicU64,
    /// 已关闭标志（防止 double-close）
    closed: AtomicBool,
}

impl AuditPersistence {
    /// 创建持久化器，自动创建目录
    pub fn new(dir: impl Into<PathBuf>, fsync_interval_secs: u64) -> PksResult<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir).map_err(|e| {
            PksError::IoError(format!("创建审计日志目录 {:?} 失败: {}", dir, e))
        })?;

        let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let writer = Self::open_writer(&dir, &today)?;

        Ok(Self {
            dir,
            fsync_interval: Duration::from_secs(fsync_interval_secs.max(1)),
            current_date: Arc::new(Mutex::new(today)),
            writer: Arc::new(Mutex::new(Some(writer))),
            last_fsync: AtomicU64::new(epoch_secs()),
            entry_count: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        })
    }

    /// 追加一条审计日志（JSON 行），自动 fsync。
    ///
    /// 返回 Err 时调用方应 fail-closed（与锁中毒策略一致）。
    pub async fn append(&self, json_line: &str) -> PksResult<()> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(PksError::Internal("审计持久化器已关闭".into()));
        }

        // 检查日期滚动
        let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let mut current = self.current_date.lock().await;
        if *current != today {
            self.rotate_file(&today, &mut current).await?;
        }
        drop(current);

        // 写入 JSON 行
        let mut writer_guard = self.writer.lock().await;
        let writer = writer_guard.as_mut().ok_or_else(|| {
            PksError::Internal("审计持久化 writer 未初始化".into())
        })?;

        writeln!(writer, "{}", json_line).map_err(|e| {
            PksError::IoError(format!("审计日志写入失败: {}", e))
        })?;

        let count = self.entry_count.fetch_add(1, Ordering::Relaxed) + 1;

        // 检查是否需要 fsync（基于条目数或时间间隔）
        let now = epoch_secs();
        let last = self.last_fsync.load(Ordering::Relaxed);
        let need_fsync = (count % 100 == 0) || (now - last >= self.fsync_interval.as_secs());

        if need_fsync {
            drop(writer_guard); // 释放 writer 锁再 fsync
            self.fsync().await?;
        }

        Ok(())
    }

    /// 强制 fsync（刷新所有缓冲数据到磁盘）
    async fn fsync(&self) -> PksResult<()> {
        let mut writer_guard = self.writer.lock().await;
        if let Some(writer) = writer_guard.as_mut() {
            writer.flush().map_err(|e| {
                PksError::IoError(format!("审计日志 flush 失败: {}", e))
            })?;
            // fsync 文件
            let file = writer.get_mut();
            file.sync_all().map_err(|e| {
                PksError::IoError(format!("审计日志 fsync 失败: {}", e))
            })?;
            // fsync 父目录（确保文件 inode 在目录中持久化）
            let dir_path = self.dir.clone();
            drop(writer_guard);
            Self::fsync_dir(&dir_path)?;
            self.last_fsync.store(epoch_secs(), Ordering::Relaxed);
        }
        Ok(())
    }

    /// 滚动到新日期文件
    async fn rotate_file(&self, new_date: &str, current: &mut String) -> PksResult<()> {
        // 关闭旧 writer（先 flush）
        let mut writer_guard = self.writer.lock().await;
        if let Some(mut w) = writer_guard.take() {
            let _ = w.flush();
        }
        drop(writer_guard);

        // 打开新文件
        let new_writer = Self::open_writer(&self.dir, new_date)?;
        let mut writer_guard = self.writer.lock().await;
        *writer_guard = Some(new_writer);
        *current = new_date.to_string();
        self.entry_count.store(0, Ordering::Relaxed);

        info!(
            date = new_date,
            dir = ?self.dir,
            "审计日志滚动到新日期文件"
        );
        Ok(())
    }

    /// fsync 父目录（append-only 文件系统一致性要求）
    fn fsync_dir(dir: &Path) -> PksResult<()> {
        let dir_file = std::fs::File::open(dir).map_err(|e| {
            PksError::IoError(format!("打开审计目录 {:?} 失败: {}", dir, e))
        })?;
        dir_file.sync_all().map_err(|e| {
            PksError::IoError(format!("审计目录 fsync 失败: {}", e))
        })?;
        Ok(())
    }

    /// 打开（或创建）日期文件
    fn open_writer(dir: &Path, date: &str) -> PksResult<BufWriter<std::fs::File>> {
        let path = dir.join(format!("{}.jsonl", date));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| {
                PksError::IoError(format!("创建审计日志文件 {:?} 失败: {}", path, e))
            })?;
        Ok(BufWriter::new(file))
    }

    /// 优雅关闭（flush + fsync 最后一批）
    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::Relaxed) {
            return; // 已关闭
        }
        let _ = self.fsync().await;
        let mut writer_guard = self.writer.lock().await;
        if let Some(mut w) = writer_guard.take() {
            let _ = w.flush();
        }
        info!(
            entries = self.entry_count.load(Ordering::Relaxed),
            "审计持久化器已关闭"
        );
    }
}

/// 获取 epoch 秒数
fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
