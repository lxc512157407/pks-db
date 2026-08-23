//! Journal 子模块 — mmap 读路径与恢复扫描
//!
//! 包含 mmap 零拷贝读取、预取、恢复扫描等读操作方法。

use super::types::{AllocatedOffset, Journal, MmapState};
use crate::storage::bitcask::format;
use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;

impl Journal {
    /// 确保 mmap 覆盖到指定偏移，返回 mmap 引用
    #[inline]
    pub fn ensure_mmap(&self, needed_offset: u64) -> std::io::Result<()> {
        let state = self.mmap_state.load();
        if needed_offset < state.len {
            return Ok(());
        }

        // 需要刷新 mmap：先 flush 缓冲，再重新 mmap
        // parking_lot::Mutex::lock 不返回 Result（不会中毒），直接获取 guard
        let mut writer = self.writer.lock();
        writer.flush_batch()?;
        let file_len = writer.file.metadata()?.len();

        let new_mmap = unsafe { memmap2::Mmap::map(&writer.file)? };
        drop(writer);

        self.mmap_state.store(Arc::new(MmapState {
            mmap: new_mmap,
            len: file_len,
        }));
        Ok(())
    }

    /// 从 mmap 读取指定范围的字节
    pub fn read_at(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        // 防止 offset + len 溢出：checked_add 失败时直接返回越界错误
        let needed = offset.checked_add(len as u64).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!(
                    "mmap read out of bounds: offset {} + len {} overflows u64",
                    offset, len
                ),
            )
        })?;
        self.ensure_mmap(needed)?;
        let state = self.mmap_state.load();
        let start = offset as usize;
        let end = start + len;
        if end > state.mmap.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("mmap read out of bounds: {}..{}", start, end),
            ));
        }
        Ok(state.mmap[start..end].to_vec())
    }

    /// 加载 mmap 引用（供批量扫描使用，避免 per-record ArcSwap load）
    #[inline]
    pub fn load_mmap(&self) -> Arc<MmapState> {
        self.mmap_state.load_full()
    }

    /// 从 mmap 零拷贝读取（返回切片引用，通过回调避免生命周期问题）
    /// 如果请求的长度超出文件末尾，传递实际可用的数据给回调
    /// 优化：合并 ensure_mmap + mmap_state.load 为单次 ArcSwap load
    #[inline]
    pub fn read_zero_copy<F, R>(&self, offset: u64, len: usize, f: F) -> std::io::Result<R>
    where
        F: FnOnce(&[u8]) -> R,
    {
        let state = self.mmap_state.load();
        let start = offset as usize;
        // 快速路径：offset 在当前 mmap 范围内
        if start < state.mmap.len() {
            let end = start + len;
            // H114 修复：请求长度超出 mmap 时返回错误，而非静默截断
            if end > state.mmap.len() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    format!(
                        "mmap read truncated: requested {} bytes at offset {}, only {} available",
                        len,
                        start,
                        state.mmap.len() - start
                    ),
                ));
            }
            return Ok(f(&state.mmap[start..end]));
        }
        // 慢速路径：需要刷新 mmap
        drop(state);
        self.ensure_mmap(offset + 1)?;
        let state = self.mmap_state.load();
        if start >= state.mmap.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "mmap read out of bounds",
            ));
        }
        // A-46 fix: 慢路径与快路径统一截断行为——超出 mmap 范围返回错误，而非静默截断
        let end = start + len;
        if end > state.mmap.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!(
                    "mmap read truncated: requested {} bytes at offset {}, only {} available",
                    len,
                    start,
                    state.mmap.len() - start
                ),
            ));
        }
        Ok(f(&state.mmap[start..end]))
    }

    /// 预取 mmap 数据到 CPU cache（非阻塞，仅提示）
    #[inline]
    pub fn prefetch_at(&self, offset: u64) {
        let state = self.mmap_state.load();
        let start = offset as usize;
        if start < state.mmap.len() {
            let ptr = unsafe { state.mmap.as_ptr().add(start) };
            #[cfg(target_arch = "x86_64")]
            unsafe {
                std::arch::x86_64::_mm_prefetch(ptr as *const i8, std::arch::x86_64::_MM_HINT_T0);
            }
        }
    }

    /// 恢复扫描：从文件头遍历所有帧，返回 (payload, payload_offset) 列表
    ///
    /// JRNL5 修复：遇到 CRC 错误时记录日志，方便排查数据损坏问题
    pub fn recovery_scan(&self) -> std::io::Result<Vec<(Vec<u8>, AllocatedOffset)>> {
        let file = File::open(&self.path)?;
        let mut reader = BufReader::new(file);
        let mut results = Vec::new();
        let mut offset = 0u64;

        loop {
            match format::read_frame(&mut reader, &mut offset) {
                Ok(Some((payload, payload_offset))) => {
                    results.push((payload, AllocatedOffset::new(payload_offset)));
                }
                Ok(None) => break,
                Err(e) => {
                    // JRNL5: 记录 CRC 错误或截断尾部的位置，方便排查
                    if e.kind() == std::io::ErrorKind::InvalidData
                        || e.kind() == std::io::ErrorKind::UnexpectedEof
                    {
                        tracing::warn!(
                            path = %self.path.display(),
                            offset,
                            error = %e,
                            "recovery_scan hit data corruption, stopping the scan ({} valid records read)",
                            results.len()
                        );
                        break;
                    }
                    return Err(e);
                }
            }
        }

        Ok(results)
    }
}
