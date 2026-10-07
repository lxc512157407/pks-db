//! 同步与换档（自 core.rs 1:1 下沉）：sync/swap_file/write_pos/path/advise + Drop。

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
            let mut writer = self.writer.write();
            // 1. 把前台 batch_buf swap 到后台队列（数据仍在内存）
            Self::async_flush_from_tx(&aio.tx, &mut writer)?;
            // 2. 发送 Sync 任务，等待后台 write_all + sync_data 完成
            Self::wait_io_task(&aio.tx, AsyncTask::Sync)?;
        } else {
            let mut writer = self.writer.write();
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

        let mut writer = self.writer.write();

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
        // SAFETY: `new_file` 已成功打开且可读（append 模式），Mmap::map 映射其全部字节；
        // swap 后该文件不会再被截断/resize，旧映射已被新映射整体替换。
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
                    tracing::warn!(error = %e, "swap: try_clone background handle failed (data already safe)");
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
            tracing::warn!(error = %e, "swap: cleanup of leftover tmp_swap failed (overwritten on next swap)");
        }

        Ok(())
    }

    /// 获取当前写入位置
    pub fn write_pos(&self) -> u64 {
        self.writer.write().write_pos
    }

    /// 获取文件路径
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 文件大小
    pub fn file_size(&self) -> u64 {
        self.writer.write().write_pos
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
                let mut writer = self.writer.write();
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
                let mut writer = self.writer.write();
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
