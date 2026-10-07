//! Journal 子模块 — mmap 读路径与恢复扫描
//!
//! 包含 mmap 零拷贝读取、预取、恢复扫描等读操作方法。

use super::types::{AllocatedOffset, Journal, MmapState};
use crate::bitcask::format;
use std::fs::File;
use std::io::BufReader;
use std::sync::Arc;

impl Journal {
    /// 确保 mmap 覆盖到指定偏移，返回 mmap 引用
    #[inline]
    pub fn ensure_mmap(&self, needed_offset: u64) -> std::io::Result<()> {
        // Plan 42: ephemeral 模式无 mmap——数据已在内存，直接满足
        if self.is_ephemeral() {
            return Ok(());
        }

        let state = self.mmap_state.load();
        if needed_offset < state.len {
            return Ok(());
        }

        // 需要刷新 mmap：先 flush 缓冲，再重新 mmap
        // parking_lot::Mutex::lock 不返回 Result（不会中毒），直接获取 guard
        let mut writer = self.writer.lock();
        writer.flush_batch()?;
        let file_len = writer.backend.data_len();

        let new_mmap = match &writer.backend {
            // SAFETY: `f` 为已打开且可读的 journal 文件；映射期间不会被截断/resize，
            // 越界读取由调用方（read_at/read_zero_copy）的 mmap.len() 校验拦截。
            super::types::WriteBackend::File(f) => unsafe { memmap2::Mmap::map(f)? },
            super::types::WriteBackend::Mem(_) => unreachable!("ephemeral 已在函数开头短路"),
        };
        drop(writer);

        self.mmap_state.store(Arc::new(MmapState {
            mmap: new_mmap,
            len: file_len,
        }));
        Ok(())
    }

    /// 从 mmap 读取指定范围的字节
    pub fn read_at(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        // Plan 42: ephemeral 读路径——锁 writer 从 Vec 切片（读写串行，测试场景可接受）
        if self.is_ephemeral() {
            let mut writer = self.writer.lock();
            // 先 flush 批缓冲，保证 offset 对齐到已"落盘"（进 Vec）数据
            writer.flush_batch()?;
            return match &writer.backend {
                super::types::WriteBackend::Mem(v) => {
                    let start = offset as usize;
                    let end = start.checked_add(len).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "ephemeral read len overflow",
                        )
                    })?;
                    if end > v.len() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            format!("ephemeral read out of bounds: {start}..{end} > {}", v.len()),
                        ));
                    }
                    Ok(v[start..end].to_vec())
                }
                super::types::WriteBackend::File(_) => {
                    unreachable!("is_ephemeral 为真时 backend 必为 Mem")
                }
            };
        }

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
        // Plan 42: ephemeral 读路径——锁 writer 从 Vec 切片。
        // "零拷贝"语义在 Mem 模式下退化为引用切片（回调内仍是零拷贝，但需持锁）
        if self.is_ephemeral() {
            let mut writer = self.writer.lock();
            writer.flush_batch()?;
            return match &writer.backend {
                super::types::WriteBackend::Mem(v) => {
                    let start = offset as usize;
                    let end = start.checked_add(len).ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "ephemeral read_zero_copy len overflow",
                        )
                    })?;
                    if end > v.len() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            format!(
                                "ephemeral read_zero_copy out of bounds: {start}..{end} > {}",
                                v.len()
                            ),
                        ));
                    }
                    Ok(f(&v[start..end]))
                }
                super::types::WriteBackend::File(_) => {
                    unreachable!("is_ephemeral 为真时 backend 必为 Mem")
                }
            };
        }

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

    /// 批量零拷贝读（plan56 P1-③ MGET）：同一 journal 内多 offset 在
    /// **一次锁**内解出（ephemeral Mem 模式下 read_zero_copy 逐 offset
    /// 各取一次 writer 锁 + flush_batch——MGET 的 N key = N 次锁是价差
    /// 主源；mmap 路径本身无锁，分组后仅省簿记）。任一 offset 解码失败
    /// 该项落 None，不拖垮整批（对齐 read_value_at 的逐项容错）。
    pub fn read_many_zero_copy<F, R>(
        &self,
        reads: &[(u64, usize)], // (offset, len)
        mut f: F,
    ) -> std::io::Result<Vec<Option<R>>>
    where
        F: FnMut(usize, &[u8]) -> R,
    {
        let mut out: Vec<Option<R>> = Vec::with_capacity(reads.len());
        if self.is_ephemeral() {
            let mut writer = self.writer.lock();
            writer.flush_batch()?;
            match &writer.backend {
                super::types::WriteBackend::Mem(v) => {
                    for (i, (offset, len)) in reads.iter().enumerate() {
                        let start = *offset as usize;
                        let Some(end) = start.checked_add(*len) else {
                            out.push(None);
                            continue;
                        };
                        if end > v.len() {
                            out.push(None);
                            continue;
                        }
                        out.push(Some(f(i, &v[start..end])));
                    }
                }
                super::types::WriteBackend::File(_) => {
                    unreachable!("is_ephemeral 为真时 backend 必为 Mem")
                }
            }
            return Ok(out);
        }
        // mmap 路径（无锁）：逐 offset 走既有 read_zero_copy（分组收益
        // 仅在簿记；保语义一致）
        for (i, (offset, len)) in reads.iter().enumerate() {
            match self.read_zero_copy(*offset, *len, |s| f(i, s)) {
                Ok(r) => out.push(Some(r)),
                Err(_) => out.push(None),
            }
        }
        Ok(out)
    }

    /// 预取 mmap 数据到 CPU cache（非阻塞，仅提示）
    #[inline]
    pub fn prefetch_at(&self, offset: u64) {
        let state = self.mmap_state.load();
        let start = offset as usize;
        if start < state.mmap.len() {
            // SAFETY: 前一行已校验 `start < state.mmap.len()`，as_ptr().add(start)
            // 落在 mmap 映射区域内，是有效指针，不会越界。
            let ptr = unsafe { state.mmap.as_ptr().add(start) };
            #[cfg(target_arch = "x86_64")]
            // SAFETY: `ptr` 指向已校验的 mmap 内有效内存；_mm_prefetch 仅做只读预取提示，无写入。
            unsafe {
                std::arch::x86_64::_mm_prefetch(ptr as *const i8, std::arch::x86_64::_MM_HINT_T0);
            }
        }
    }

    /// 恢复扫描：从文件头遍历所有帧，返回 (payload, payload_offset) 列表
    ///
    /// JRNL5 修复：遇到 CRC 错误时记录日志，方便排查数据损坏问题
    pub fn recovery_scan(&self) -> std::io::Result<Vec<(Vec<u8>, AllocatedOffset)>> {
        // Plan 42: ephemeral 模式无文件——直接从内存 Vec 解帧
        if self.is_ephemeral() {
            let mut writer = self.writer.lock();
            writer.flush_batch()?;
            let bytes = match &writer.backend {
                super::types::WriteBackend::Mem(v) => v.clone(),
                super::types::WriteBackend::File(_) => {
                    unreachable!("is_ephemeral 为真时 backend 必为 Mem")
                }
            };
            drop(writer);
            // read_frame 接受任意 Read——直接从内存字节流解帧（CRC 校验免费复用）
            let mut cursor = std::io::Cursor::new(&bytes);
            let mut results = Vec::new();
            let mut offset = 0u64;
            loop {
                match format::read_frame(&mut cursor, &mut offset) {
                    Ok(Some((payload, payload_offset))) => {
                        results.push((payload, AllocatedOffset::new(payload_offset)));
                    }
                    Ok(None) => break,
                    Err(e) => {
                        tracing::warn!(
                            offset,
                            error = %e,
                            "ephemeral recovery_scan hit corruption ({} valid records)",
                            results.len()
                        );
                        break;
                    }
                }
            }
            return Ok(results);
        }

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

    /// 流式恢复扫描（P2 有界化，codeview 2026-09-29）：逐帧回调 `on_frame`，
    /// **零积聚**——调用方只留自己需要的最小信息（如 compact 第一遍只留
    /// key→(region, offset, len) 小索引），内存峰值由回调方决定。
    ///
    /// 帧损坏语义与 [`Self::recovery_scan`] 一致：CRC 错/截断尾 warn 后停扫
    /// （返回 Ok——已回调的帧有效），其余 IO 错误返回 Err。
    /// ephemeral 模式从内存 Vec 解帧，同语义。
    pub fn recovery_scan_streaming<F>(&self, mut on_frame: F) -> std::io::Result<()>
    where
        F: FnMut(Vec<u8>, u64),
    {
        if self.is_ephemeral() {
            let mut writer = self.writer.lock();
            writer.flush_batch()?;
            let bytes = match &writer.backend {
                super::types::WriteBackend::Mem(v) => v.clone(),
                super::types::WriteBackend::File(_) => {
                    unreachable!("is_ephemeral 为真时 backend 必为 Mem")
                }
            };
            drop(writer);
            let mut cursor = std::io::Cursor::new(&bytes);
            let mut offset = 0u64;
            let mut valid = 0usize;
            loop {
                match format::read_frame(&mut cursor, &mut offset) {
                    Ok(Some((payload, payload_offset))) => {
                        on_frame(payload, payload_offset);
                        valid += 1;
                    }
                    Ok(None) => break,
                    Err(e) => {
                        tracing::warn!(
                            offset,
                            error = %e,
                            "ephemeral streaming scan hit corruption ({valid} valid records)"
                        );
                        break;
                    }
                }
            }
            return Ok(());
        }

        let file = File::open(&self.path)?;
        let mut reader = BufReader::new(file);
        let mut offset = 0u64;
        let mut valid = 0usize;
        loop {
            match format::read_frame(&mut reader, &mut offset) {
                Ok(Some((payload, payload_offset))) => {
                    on_frame(payload, payload_offset);
                    valid += 1;
                }
                Ok(None) => break,
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::InvalidData
                        || e.kind() == std::io::ErrorKind::UnexpectedEof
                    {
                        tracing::warn!(
                            path = %self.path.display(),
                            offset,
                            error = %e,
                            "streaming scan hit data corruption, stopping ({valid} valid records)"
                        );
                        break;
                    }
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}
