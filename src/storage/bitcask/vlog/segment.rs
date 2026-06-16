//! vLog Segment 实现
//!
//! 单个 vLog segment 的打开、追加写入和 mmap 读取。
//! 包含 segment 文件路径构建和发现辅助函数。

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_swap::ArcSwap;
use memmap2::Mmap;

/// vLog segment 文件中每条记录的头大小
const VLOG_ENTRY_HEADER: usize = 4; // value_len: u32

/// 单个 vLog segment
pub(super) struct VLogSegment {
    pub(super) id: u16,
    pub(super) file: File,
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
        let mmap = if write_pos > 0 {
            unsafe { Mmap::map(&file)? }
        } else {
            let empty_file = tempfile::tempfile()?;
            unsafe { Mmap::map(&empty_file)? }
        };

        Ok(Self {
            id,
            file,
            write_pos,
            mmap_state: ArcSwap::from_pointee(mmap),
            mmap_lock: std::sync::Mutex::new(()),
        })
    }

    /// 内存模式（使用临时文件）
    pub(super) fn open_memory(path: &Path) -> std::io::Result<Self> {
        Self::open(path)
    }

    /// 追加写入 value，返回写入偏移
    pub(super) fn append(&mut self, value: &[u8]) -> std::io::Result<u64> {
        let offset = self.write_pos;
        let mut buf = Vec::with_capacity(VLOG_ENTRY_HEADER + value.len());
        buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
        buf.extend_from_slice(value);
        self.file.write_all(&buf)?;
        self.file.sync_data()?;
        self.write_pos += buf.len() as u64;
        Ok(offset)
    }

    /// 确保 mmap 覆盖到指定偏移
    pub(super) fn ensure_mmap(&self, needed_end: usize) -> std::io::Result<()> {
        let mmap = self.mmap_state.load();
        if mmap.len() >= needed_end {
            return Ok(());
        }
        // B73: 使用 Mutex 串行化 mmap 创建，防止竞态条件
        let _guard = self.mmap_lock.lock().unwrap();
        // Double-check: 可能在等待锁期间其他线程已完成 mmap 更新
        let mmap = self.mmap_state.load();
        if mmap.len() >= needed_end {
            return Ok(());
        }
        let new_mmap = unsafe { Mmap::map(&self.file)? };
        self.mmap_state.store(Arc::new(new_mmap));
        Ok(())
    }

    /// 从 segment 中读取 value
    pub(super) fn read(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let start = offset as usize + VLOG_ENTRY_HEADER;
        let end = start + len;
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
}

// ── 辅助函数 ─────────────────────────────────────────────────────────────

/// 构建 segment 文件路径：{base}.v{segment_id:04}.vlog
pub(super) fn vlog_segment_path(base_path: &Path, segment_id: u16) -> PathBuf {
    let file_name = base_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pksdb");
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
    if let Some(stripped) = name.strip_suffix(".vlog") {
        if let Some(after_v) = stripped.rsplit('.').next() {
            if let Some(stripped) = after_v.strip_prefix('v') {
                return stripped.parse::<u16>().unwrap_or(0);
            }
        }
    }
    0
}
