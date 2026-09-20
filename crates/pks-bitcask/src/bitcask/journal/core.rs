//! Journal 子模块 — 核心写入操作
//!
//! 包含 Journal 的 open/append/append_batch/sync/swap_file 等核心方法，
//! 以及 Drop 实现和简单的访问器方法。

use super::types::{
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
            unsafe { Mmap::map(&file)? }
        } else {
            let empty_file = tempfile::tempfile()?;
            unsafe { Mmap::map(&empty_file)? }
        };

        Ok(Self {
            path: path.to_path_buf(),
            writer: parking_lot::Mutex::new(JournalWriter::new(file)),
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
            writer: parking_lot::Mutex::new(JournalWriter::new_ephemeral()),
            // ephemeral 无 mmap；MmapState 需要占位——空 Vec 无法转 Mmap，
            // 用 tempfile 0 字节占位映射（一次性的，µs 后即被读路径绕过）
            mmap_state: ArcSwap::from_pointee(MmapState {
                mmap: unsafe { Mmap::map(&tempfile::tempfile()?)? },
                len: 0,
            }),
            sync_policy: SyncPolicy::OnFlush,
            delete_on_drop: false,
            async_io: None,
        })
    }

    /// 是否 ephemeral（纯内存）模式
    pub fn is_ephemeral(&self) -> bool {
        self.writer.lock().backend.is_mem()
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

        let mut writer = self.writer.lock();

        // WriteThrough 模式：直接 write + fsync，不缓冲
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            return self.append_writethrough(&mut writer, payload);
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

    /// WriteThrough 模式的单条追加（已 fsync，返回 AllocatedOffset，调用方在 WriteThrough 模式下可视为 DurableOffset）。
    fn append_writethrough(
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

        let mut writer = self.writer.lock();

        // WriteThrough 模式：直接写
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            return self.append_batch_writethrough(&mut writer, payloads);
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
    fn append_batch_writethrough(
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
    fn auto_flush(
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
    fn async_flush(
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
    fn async_flush_from_tx(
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
    fn wait_io_task(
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

    /// 刷盘：先 flush 缓冲，再 fsync
    ///
    /// AsyncFlush 模式下：把前台缓冲 swap 到后台 → 发送 Sync 任务 → 等待 ACK，
    /// 确保所有 pending chunk 完成 write_all + sync_data 后才返回。
    pub fn sync(&self) -> std::io::Result<()> {
        // ── 故障注入点（crash 注入测试）──
        // failpoints feature 关闭时此宏展开为空操作，零开销。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("journal_sync_pre", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected: sync_pre crash",
            ))
        });

        if matches!(self.sync_policy, SyncPolicy::AsyncFlush) {
            let aio = self.async_io.as_ref().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "L30: AsyncFlush mode without IO worker",
                )
            })?;
            let mut writer = self.writer.lock();
            // 1. 把前台 batch_buf swap 到后台队列（数据仍在内存）
            Self::async_flush_from_tx(&aio.tx, &mut writer)?;
            // 2. 发送 Sync 任务，等待后台 write_all + sync_data 完成
            Self::wait_io_task(&aio.tx, AsyncTask::Sync)?;
        } else {
            let mut writer = self.writer.lock();
            writer.flush_batch()?;
            writer.backend.sync_data()?;
        }

        // ── 故障注入点（crash 注入测试）──
        // sync 成功后注入：模拟"数据已落盘但进程崩溃"场景。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("journal_sync_post", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected: sync_post crash",
            ))
        });

        Ok(())
    }

    /// 原子替换底层文件（用于 compact）
    ///
    /// AsyncFlush 模式下：先排空后台队列（所有 pending Write 落盘），
    /// 替换文件后通知后台线程切换到新的文件句柄。
    pub fn swap_file(&self, replacement_path: &Path) -> std::io::Result<()> {
        // ephemeral 模式无文件语义，compact 走内存重建（不落盘）
        if self.is_ephemeral() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "swap_file: ephemeral journal has no file to swap",
            ));
        }
        // ── 故障注入点（crash 注入测试）──
        // compact 原子替换入口：注入失败验证"替换前旧文件完整、替换后新文件
        // 完整、绝无中间态"的原子性语义（2026-08-28 补，混沌收尾）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("journal_swap_pre", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected: swap_pre crash",
            ))
        });

        let mut writer = self.writer.lock();

        // 1. flush 前台缓冲
        if matches!(self.sync_policy, SyncPolicy::AsyncFlush) {
            if let Some(ref aio) = self.async_io {
                // swap 前台 batch_buf 到后台
                Self::async_flush_from_tx(&aio.tx, &mut writer)?;
                // 排空后台队列：所有 pending Write 完成后再替换文件
                Self::wait_io_task(&aio.tx, AsyncTask::Sync)?;
            } else {
                writer.flush_batch()?;
            }
        } else {
            writer.flush_batch()?;
        }

        // 2. 关闭旧文件句柄（Windows 上 rename 要求目标文件未被打开）
        let dummy = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(self.path.with_extension("tmp_swap"))?;
        writer.backend = WriteBackend::File(dummy);
        writer.write_pos = 0;

        // BATCH13-🟠-7: swap_file 文件残留分析。
        // 旧 journal 文件（原 self.path 内容）在步骤 3 被 replacement_path 的 rename 原子覆盖，
        // 不存在"旧 journal 文件残留"问题。
        // 本步骤创建的 dummy 文件（.tmp_swap 扩展名）在步骤 6 删除。
        // 若进程在步骤 3~6 之间崩溃，.tmp_swap 文件会被 orphan，但它是空文件（truncate(true)），
        // 下次 swap 会覆盖重建，不构成数据丢失。真实 journal 数据始终在 replacement_path →
        // self.path 的 rename 链上，受目录 fsync 保护。

        // 3. 原子 rename
        fs::rename(replacement_path, &self.path)?;
        // 3.5 父目录 fsync：保证 rename 的目录项更新落盘（POSIX 耐久性要求）
        if let Ok(dir) = std::fs::File::open(self.path.parent().unwrap_or(Path::new("."))) {
            let _ = dir.sync_all();
        }

        // 4. 重新打开
        let new_file = OpenOptions::new()
            .create(false)
            .read(true)
            .append(true)
            .open(&self.path)?;

        let new_len = new_file.metadata()?.len();
        let new_mmap = unsafe { Mmap::map(&new_file)? };

        // CR-2026-09-06-#5：swap 尾段（步骤 5/6）失败不再让 journal 卡在
        // 陈旧 mmap 状态。原实现：writer.file/write_pos 已切换到新文件，
        // 但后续步骤（UpdateFile / remove_file）失败提前 return Err 时
        // mmap_state 仍是旧文件映射——而旧文件已被 rename 覆盖删除，
        // 读路径经 mmap_state 读到的是已释放/错误内容且永不自愈。
        // 修复：新 mmap 一旦建立就立刻 publish（它对旧状态的任何后续步骤
        // 都是严格更新），尾段失败只影响清理性动作，降级为 warn。
        self.mmap_state.store(Arc::new(MmapState {
            mmap: new_mmap,
            len: new_len,
        }));

        writer.backend = WriteBackend::File(new_file);
        writer.write_pos = new_len;

        // 5. AsyncFlush：通知后台线程切换到新文件句柄
        if matches!(self.sync_policy, SyncPolicy::AsyncFlush)
            && let Some(ref aio) = self.async_io
        {
            match writer.backend.try_clone_file() {
                Ok(bg_clone) => {
                    Self::wait_io_task(&aio.tx, |ack| AsyncTask::UpdateFile(bg_clone, ack))?;
                }
                Err(e) => {
                    // 清理性动作失败：mmap/写位置已 publish，journal 可用。
                    // 后台线程持有旧句柄会在其下次 IO 时暴露错误（可重试 swap）。
                    tracing::warn!(error = %e, "swap: try_clone 后台句柄失败（数据已安全）");
                }
            }
        }

        // ── 故障注入点（crash 注入测试）──
        // rename 已完成、句柄已切换后注入：模拟"替换实际成功但调用方拿到 Err"
        // （进程在返回前崩溃）。验证重试语义（swap 幂等/可重试）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("journal_swap_post", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected: swap_post crash",
            ))
        });

        // 6. 清理临时 swap 文件（清理性失败不影响数据安全）
        if let Err(e) = fs::remove_file(self.path.with_extension("tmp_swap")) {
            tracing::warn!(error = %e, "swap: 清理 tmp_swap 残留失败（下次 swap 覆盖重建）");
        }

        Ok(())
    }

    /// 获取当前写入位置
    pub fn write_pos(&self) -> u64 {
        self.writer.lock().write_pos
    }

    /// 获取文件路径
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 文件大小
    pub fn file_size(&self) -> u64 {
        self.writer.lock().write_pos
    }

    /// 根据 ScanMode 设置 mmap 预取策略（eMMC 读优化）
    ///
    /// 点查禁用预读减少带宽浪费，全表扫描启用顺序预读最大化吞吐。
    /// 非 Linux/Android 平台自动降级为空操作。
    pub fn advise_access_pattern(&self, mode: ScanMode) -> std::io::Result<()> {
        let state = self.mmap_state.load();
        if state.len == 0 {
            return Ok(());
        }

        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let advice = match mode {
                ScanMode::PointLookup => memmap2::Advice::Random,
                ScanMode::FullScan => memmap2::Advice::Sequential,
                ScanMode::RangeScan => memmap2::Advice::WillNeed,
            };
            state.mmap.advise(advice)?;
        }

        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = mode;
        }

        Ok(())
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        // 先 take async_io，避免与 writer 的借用冲突
        let aio = self.async_io.take();
        if let Some(aio) = aio {
            // AsyncFlush：把前台缓冲 swap 到后台，然后关闭线程并 join
            {
                let mut writer = self.writer.lock();
                let _ = Self::async_flush_from_tx(&aio.tx, &mut writer);
            }
            // 通知后台线程退出
            let _ = aio.tx.send(AsyncTask::Shutdown);
            // join：io_loop 退出前会 sync_all 确保所有 pending chunk 落盘
            if let Ok(mut guard) = aio.join.lock()
                && let Some(jh) = guard.take()
            {
                let _ = jh.join();
            }
        } else {
            // STORAGE-001 修复：drop 时先 flush 缓冲区再 sync_data 确保数据落盘
            {
                let mut writer = self.writer.lock();
                let _ = writer.flush_batch();
                // flush_batch 只刷到 OS page cache，Drop 必须额外调用 sync_data
                // 确保进程异常终止时数据不丢失（ephemeral 后端为 no-op）
                let _ = writer.backend.sync_data();
            }
        }
        // 仅内存模式删除临时文件
        if self.delete_on_drop {
            let _ = fs::remove_file(&self.path);
            let _ = fs::remove_file(self.path.with_extension("meta"));
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R3 补主路径批（plan41-coverage-closure，2026-09-17）：append/append_batch
// 偏移分配 / sync / write_pos·file_size 观察点 / 空批 no-op / read_at 读回。
// swap（core_swap_tests 4）/ reader（reader_tests 5）已有覆盖，不重复。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod journal_core_main_path_tests {
    use super::*;

    #[test]
    fn open_memory_append_write_pos_advances() {
        let j = Journal::open_memory().unwrap();
        let base = j.write_pos();
        let alloc = j.append(b"hello").unwrap();
        j.sync().unwrap();
        assert!(alloc.get() >= base, "offset 在写入位之后");
        assert!(j.file_size() > base, "file_size 随写入推进");
    }

    #[test]
    fn append_batch_offsets_monotonic_and_disjoint() {
        let j = Journal::open_memory().unwrap();
        let payloads: Vec<&[u8]> = vec![b"aaaa", b"bb", b"cccccc"];
        let result = j.append_batch(&payloads).unwrap();
        assert_eq!(result.offsets.len(), 3);
        // 偏移严格递增（帧连续排布）
        for w in result.offsets.windows(2) {
            assert!(w[1].get() > w[0].get(), "偏移递增");
        }
        j.sync().unwrap();
        assert_eq!(j.append_batch(&[]).unwrap().offsets.len(), 0, "空批 no-op");
    }

    #[test]
    fn read_back_via_reader_at_allocated_offset() {
        // append 返回的 offset = payload 起始（不含帧头）——read_at（mmap 读路径）读回原文
        let j = Journal::open_memory().unwrap();
        let payload = b"PAYLOAD-12345";
        let alloc = j.append(payload).unwrap();
        j.sync().unwrap();
        let data = j.read_at(alloc.get(), payload.len()).expect("读回");
        assert_eq!(data, payload, "offset+len 精确读回原文");
    }

    #[test]
    fn append_many_sequential_offsets_no_overlap() {
        let j = Journal::open_memory().unwrap();
        let mut prev_end = 0u64;
        for i in 0..10u64 {
            let payload = format!("row-{i}");
            let alloc = j.append(payload.as_bytes()).unwrap();
            assert!(alloc.get() >= prev_end, "偏移不回退");
            prev_end = alloc.get() + payload.len() as u64;
        }
        j.sync().unwrap();
    }

    #[test]
    fn file_size_at_least_write_pos_after_sync() {
        let j = Journal::open_memory().unwrap();
        j.append(b"x").unwrap();
        j.sync().unwrap();
        assert!(j.file_size() >= j.write_pos(), "落盘后 file_size ≥ write_pos");
    }

    #[test]
    fn path_accessor_matches_memory_convention() {
        let j = Journal::open_memory().unwrap();
        assert!(j.path().to_string_lossy().contains("tmp-journal-"), "内存模式临时路径");
    }
}

#[cfg(test)]
#[path = "core_policy_tests.rs"]
mod policy_tests;

#[cfg(test)]
mod ephemeral_tests {
    use super::*;

    /// M1 契约：open_ephemeral 打开 µs 级 + append/read_at 读回原文
    #[test]
    fn ephemeral_append_read_roundtrip() {
        let j = Journal::open_ephemeral().unwrap();
        assert!(j.is_ephemeral());
        let payload = b"hello ephemeral";
        let alloc = j.append(payload).unwrap();
        let data = j.read_at(alloc.get(), payload.len()).unwrap();
        assert_eq!(data, payload);
    }

    /// M1 契约：批量 append offsets 连续 + 逐个读回
    #[test]
    fn ephemeral_append_batch_offsets() {
        let j = Journal::open_ephemeral().unwrap();
        let payloads: Vec<&[u8]> = vec![b"aaa", b"bbbb", b"cc"];
        let br = j.append_batch(&payloads).unwrap();
        assert_eq!(br.offsets.len(), 3);
        for (i, p) in payloads.iter().enumerate() {
            let data = j.read_at(br.offsets[i].get(), p.len()).unwrap();
            assert_eq!(&data, p);
        }
    }

    /// M1 契约：sync 为 no-op 不报错；recovery_scan 从内存解帧
    #[test]
    fn ephemeral_sync_noop_and_recovery() {
        let j = Journal::open_ephemeral().unwrap();
        j.append(b"r1").unwrap();
        j.append(b"r2").unwrap();
        j.sync().unwrap(); // no-op 不报错
        let recs = j.recovery_scan().unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].0, b"r1");
        assert_eq!(recs[1].0, b"r2");
    }

    /// M1 契约：swap_file 明确拒绝（ephemeral 无文件语义）
    #[test]
    fn ephemeral_swap_file_unsupported() {
        let j = Journal::open_ephemeral().unwrap();
        let err = j.swap_file(Path::new("x")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    }

    /// M1 契约：read_zero_copy 回调路径
    #[test]
    fn ephemeral_read_zero_copy() {
        let j = Journal::open_ephemeral().unwrap();
        let alloc = j.append(b"zero-copy-data").unwrap();
        let len = j
            .read_zero_copy(alloc.get(), 14, |s| s.len())
            .unwrap();
        assert_eq!(len, 14);
    }

    /// M1 性能冒烟：open_ephemeral 应 µs 级（宽松断言 <10ms，防 CI 抖动）
    #[test]
    fn ephemeral_open_latency_smoke() {
        let t = std::time::Instant::now();
        let _j = Journal::open_ephemeral().unwrap();
        assert!(t.elapsed().as_millis() < 10, "open_ephemeral 应 <10ms");
    }
}
