//! vLog Segment 实现
//!
//! 单个 vLog segment 的打开、追加写入和 mmap 读取。
//! 包含 segment 文件路径构建和发现辅助函数。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_swap::ArcSwap;
use memmap2::Mmap;

/// mmap 扫描模式提示（eMMC 预取优化）
///
/// 根据访问模式提示内核调整预读策略，减少 eMMC 带宽浪费：
/// - 点查：禁用预读（MADV_RANDOM），避免随机访问预读无用数据
/// - 全表扫描：顺序预读（MADV_SEQUENTIAL），最大化 eMMC 顺序吞吐
/// - 范围扫描：适度预读（MADV_WILLNEED），平衡延迟和带宽
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanMode {
    /// 点查模式：禁用预读
    PointLookup,
    /// 全表扫描：启用内核预读
    FullScan,
    /// 范围扫描：适度预读
    RangeScan,
}

/// vLog segment 文件中每条记录的头大小
pub(super) const VLOG_ENTRY_HEADER: usize = 4; // value_len: u32

/// 单个 vLog segment
pub(super) struct VLogSegment {
    pub(super) id: u16,
    /// 写入后端：File = 持久化，Mem = ephemeral（Plan 42，复用 journal::WriteBackend）
    pub(super) backend: crate::bitcask::journal::WriteBackend,
    pub(super) write_pos: u64,
    pub(super) mmap_state: ArcSwap<Mmap>,
    pub(super) mmap_lock: std::sync::Mutex<()>,
}

impl VLogSegment {
    /// 打开（或创建）segment 文件
    pub(super) fn open(path: &Path) -> std::io::Result<Self> {
        let id = extract_segment_id(path);

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;

        let write_pos = file.metadata()?.len();
        // BATCH13-🟡-12: 每次 open() 都新建 Mmap（第 60/63 行），即使该 segment 刚被
        // VLogManager 从 sealed_mmaps 淘汰（moka LRU 驱逐）。moka 驱逐只删 Cache 条目，
        // 底层的 Arc<Mmap> 若被 VLogSegment 持有仍会保留。此处未尝试复用 moka 缓存，
        // 而是直接 Mmap::map 新建映射。对 256MB segment 而言，新建 mmap 约需 1-2ms，
        // 若高频 reopen（如 GC 后冷启动）会产生延迟毛刺。
        //
        // 【设计决策：不修复】
        // 1. mmap 生命周期复杂：VLogSegment 持有 Mmap 跨越整个 active/ sealing 周期，
        //    若改为从 sealed_mmaps 借 Arc<Mmap>，需明确所有权转移时机，避免 use-after-free。
        // 2. OS page cache 已承担缓存：Linux 下 mmap 的物理内存由页缓存管理，重复 mmap
        //    同一文件通常命中页缓存，实际 I/O 开销极低（验证见 vlog/manager.rs read 路径）。
        // 3. 真正瓶颈在热值缓存（hot_cache, 1024 entries moka LRU），命中时根本不走 mmap。
        //
        // 【未来触发修复的条件】
        // 若 profiling 证实 mmap 重建延迟 > 5% P99，再改为：
        //   sealed_mmaps 存 Arc<Mmap>，reopen 时先 try_borrow，失败才 Mmap::map。
        let mmap = if write_pos > 0 {
            // SAFETY: `file` 已成功 open 且可读，Mmap::map 映射其当前全部字节；
            // 映射期间该文件不会被截断或 resize（仅追加写入），越界读取由 ensure_mmap 重建映射处理。
            unsafe { Mmap::map(&file)? }
        } else {
            let empty_file = tempfile::tempfile()?;
            // SAFETY: `empty_file` 为新建且可读的临时文件，映射零长内容无悬垂与别名问题。
            unsafe { Mmap::map(&empty_file)? }
        };

        Ok(Self {
            id,
            backend: crate::bitcask::journal::WriteBackend::File(file),
            write_pos,
            mmap_state: ArcSwap::from_pointee(mmap),
            mmap_lock: std::sync::Mutex::new(()),
        })
    }

    /// 内存模式（使用临时文件）
    pub(super) fn open_memory(path: &Path) -> std::io::Result<Self> {
        Self::open(path)
    }

    /// ephemeral 模式（Plan 42：纯内存，无文件 I/O）
    ///
    /// mmap_state 用 0 字节占位映射；读路径 is_mem() 分支直接从 Vec 切片。
    pub(super) fn open_ephemeral(id: u16) -> std::io::Result<Self> {
        // SAFETY: 临时文件有效且可读，映射其内容；ephemeral 模式读路径走 mem 分支，不依赖此映射。
        let placeholder = unsafe { Mmap::map(&tempfile::tempfile()?)? };
        Ok(Self {
            id,
            backend: crate::bitcask::journal::WriteBackend::Mem(Vec::with_capacity(64 * 1024)),
            write_pos: 0,
            mmap_state: ArcSwap::from_pointee(placeholder),
            mmap_lock: std::sync::Mutex::new(()),
        })
    }

    /// 追加写入 value，返回写入偏移
    pub(super) fn append(&mut self, value: &[u8]) -> std::io::Result<u64> {
        let value_len = u32::try_from(value.len()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "L29: bitcask vlog value length exceeds u32::MAX",
            )
        })?;
        let new_write_pos = self
            .write_pos
            .checked_add(VLOG_ENTRY_HEADER as u64)
            .and_then(|pos| pos.checked_add(value.len() as u64))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "L29: bitcask vlog write_pos overflow",
                )
            })?;
        let offset = self.write_pos;
        let mut buf = Vec::with_capacity(VLOG_ENTRY_HEADER + value.len());
        buf.extend_from_slice(&value_len.to_le_bytes());
        buf.extend_from_slice(value);
        self.backend.write_all(&buf)?;
        self.backend.sync_data()?;
        self.write_pos = new_write_pos;
        Ok(offset)
    }

    /// 确保 mmap 覆盖到指定偏移
    pub(super) fn ensure_mmap(&self, needed_end: usize) -> std::io::Result<()> {
        // Plan 42: ephemeral 模式无 mmap——数据已在内存
        if self.backend.is_mem() {
            return Ok(());
        }
        let mmap = self.mmap_state.load();
        if mmap.len() >= needed_end {
            return Ok(());
        }
        // B73: 使用 Mutex 串行化 mmap 创建，防止竞态条件
        let _guard = self
            .mmap_lock
            .lock()
            .map_err(|_| std::io::Error::other("vlog mmap lock poisoned"))?;
        // Double-check: 可能在等待锁期间其他线程已完成 mmap 更新
        let mmap = self.mmap_state.load();
        if mmap.len() >= needed_end {
            return Ok(());
        }
        let new_mmap = match &self.backend {
            // SAFETY: `f` 为已打开且可读的 segment 文件；映射期间不会被截断/resize，
            // 越界读取由 ensure_mmap 的 bounds 检查与 load 后 mmap.len() 校验拦截。
            crate::bitcask::journal::WriteBackend::File(f) => unsafe { Mmap::map(f)? },
            crate::bitcask::journal::WriteBackend::Mem(_) => {
                unreachable!("ephemeral 已在函数开头短路")
            }
        };
        self.mmap_state.store(Arc::new(new_mmap));
        Ok(())
    }

    /// 从 segment 中读取 value
    pub(super) fn read(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let start = offset as usize + VLOG_ENTRY_HEADER;
        let end = start + len;

        // Plan 42: ephemeral 读路径——直接从 Vec 切片
        if self.backend.is_mem() {
            let bytes = match &self.backend {
                crate::bitcask::journal::WriteBackend::Mem(v) => v,
                _ => unreachable!("is_mem 为真时必为 Mem"),
            };
            if end > bytes.len() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "vlog ephemeral read out of bounds",
                ));
            }
            return Ok(bytes[start..end].to_vec());
        }

        self.ensure_mmap(end)?;

        let mmap = self.mmap_state.load();
        if end > mmap.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "vlog read out of bounds",
            ));
        }
        Ok(mmap[start..end].to_vec())
    }

    /// 根据 ScanMode 设置 mmap 预取策略（eMMC 读优化）
    ///
    /// 在点查/全表扫描/范围扫描前调用，提示内核调整预读行为。
    /// 非 Linux/Android 平台自动降级为空操作。
    pub(super) fn advise_access_pattern(&self, mode: ScanMode) -> std::io::Result<()> {
        let mmap = self.mmap_state.load();
        if mmap.is_empty() {
            return Ok(());
        }

        // eMMC 预取优化：仅在 Linux/Android 上生效（madvise 系统调用）
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let advice = match mode {
                ScanMode::PointLookup => memmap2::Advice::Random,
                ScanMode::FullScan => memmap2::Advice::Sequential,
                ScanMode::RangeScan => memmap2::Advice::WillNeed,
            };
            mmap.advise(advice)?;
        }

        // 非 Linux 平台（如 Windows 开发环境）：madvise 无意义，跳过
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = mode;
        }

        Ok(())
    }
}

// ── 辅助函数 ─────────────────────────────────────────────────────────────

/// 构建 segment 文件路径：{base}.v{segment_id:04}.vlog
pub(super) fn vlog_segment_path(base_path: &Path, segment_id: u16) -> PathBuf {
    let file_name = base_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("vlog-seg");
    base_path.with_file_name(format!("{}.v{:04}.vlog", file_name, segment_id))
}

/// 发现目录中最新的 segment id
pub(super) fn discover_latest_segment(base_path: &Path) -> u16 {
    let Some(parent) = base_path.parent() else {
        return 0;
    };
    let Some(file_name) = base_path.file_name().and_then(|n| n.to_str()) else {
        return 0;
    };

    let prefix = format!("{}.v", file_name);
    let mut max_id = 0u16;

    if let Ok(entries) = fs::read_dir(parent) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with(&prefix) || !name.ends_with(".vlog") {
                continue;
            }
            let id_part = &name[prefix.len()..name.len() - ".vlog".len()];
            if let Ok(id) = id_part.parse::<u16>() {
                max_id = max_id.max(id);
            }
        }
    }

    max_id
}

/// 从文件名提取 segment id
fn extract_segment_id(path: &Path) -> u16 {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if let Some(stripped) = name.strip_suffix(".vlog")
        && let Some(after_v) = stripped.rsplit('.').next()
        && let Some(stripped) = after_v.strip_prefix('v')
    {
        return stripped.parse::<u16>().unwrap_or(0);
    }
    0
}
