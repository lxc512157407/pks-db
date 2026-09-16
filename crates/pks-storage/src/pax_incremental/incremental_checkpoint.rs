//! 增量检查点管理器
//!
//! 增量文件格式：只包含脏块的完整数据，避免全量刷盘。
//! 合并时机：脏块超过阈值或显式调用 compact()。
//! 收益：update 只改 1 块时，IO 从 1000 块降到 1 块。

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use super::block_dirty_map::BlockDirtyMap;
use super::delta::{decode_delta_payload, encode_delta_payload};

// ========================================================================
// 增量文件格式常量与结构体
// ========================================================================

/// 增量文件魔数 "PDELTA"
const DELTA_MAGIC: &[u8; 6] = b"PDELTA";
/// 增量文件版本
const DELTA_VERSION: u32 = 1;

/// 增量文件头
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct DeltaFileHeader {
    magic: [u8; 6],
    version: u32,
    num_dirty_blocks: u32,
    total_blocks: u32, // 原文件总块数（用于校验）
    reserved: [u8; 10],
}

/// 增量块头 — 记录这是第几块
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct DeltaBlockHeader {
    block_index: u32,
    payload_len: u32,
}

// ========================================================================
// 增量检查点管理器
// ========================================================================

/// 增量检查点管理器
//
// 接入状态（防误报说明，Q26 已交叉验证）：
// - 此结构体是 `PaxBackend.incremental` 字段（pax_backend/mod.rs:47）
// - `should_merge()` / `dirty_blocks()` 在 `save_incremental` 路径中被调用（pax_backend/mod.rs:95-104）
// - `mark_block_dirty()` 在 PaxTable flush 时被调用
// - `#[allow(dead_code)]` 仅用于抑制 `delta_suffix` 字段的 lint
//   （该字段预留用于未来增量文件命名，当前 save_incremental 用固定路径）
#[allow(dead_code)]
pub struct IncrementalCheckpoint {
    /// 脏块位图
    block_dirty: BlockDirtyMap,
    /// 触发合并的脏块阈值
    merge_threshold: usize,
    /// 增量文件后缀
    delta_suffix: &'static str,
}

impl Default for IncrementalCheckpoint {
    fn default() -> Self {
        Self::new()
    }
}

impl IncrementalCheckpoint {
    pub fn new() -> Self {
        IncrementalCheckpoint {
            block_dirty: BlockDirtyMap::new(),
            merge_threshold: 64, // 默认：累积 64 个脏块后自动合并
            delta_suffix: ".pax_delta",
        }
    }

    /// 配置合并阈值
    pub fn with_merge_threshold(mut self, threshold: usize) -> Self {
        self.merge_threshold = threshold;
        self
    }

    /// 标记块脏
    #[inline]
    pub fn mark_block_dirty(&self, block_idx: usize) {
        self.block_dirty.mark_block_dirty(block_idx);
    }

    /// 标记所有块脏（全量插入时）
    pub fn mark_all_dirty(&self, total_blocks: usize) {
        self.block_dirty.mark_all_dirty(total_blocks);
    }

    /// 获取脏块列表
    pub fn dirty_blocks(&self) -> Vec<usize> {
        self.block_dirty.dirty_blocks()
    }

    /// 脏块数量
    pub fn dirty_count(&self) -> usize {
        self.block_dirty.dirty_count()
    }

    /// 是否应该合并（脏块数 >= 阈值）
    pub fn should_merge(&self) -> bool {
        self.block_dirty.dirty_count() >= self.merge_threshold
    }

    /// 重置脏标记
    pub fn reset(&self) {
        self.block_dirty.reset();
    }

    /// 生成增量文件路径
    pub fn delta_path(&self, pax_path: &Path) -> std::path::PathBuf {
        pax_path.with_extension("pax_delta")
    }

    /// 是否存在增量文件
    pub fn has_delta_file(&self, pax_path: &Path) -> bool {
        self.delta_path(pax_path).exists()
    }

    /// 写增量文件（只包含脏块的完整数据）
    ///
    /// 调用方需要提供 write_block_fn 回调来序列化每个脏块
    pub fn write_delta<F>(
        &self,
        pax_path: &Path,
        total_blocks: u32,
        write_block_fn: F,
    ) -> io::Result<()>
    where
        F: Fn(&mut Vec<u8>, usize) -> io::Result<()>,
    {
        let dirty = self.block_dirty.dirty_blocks();
        if dirty.is_empty() {
            return Ok(());
        }

        let delta_path = self.delta_path(pax_path);
        // 18-🔴-1 原子写：复用 io_util::pks_atomic_write_stream（同 .pax 路径的范式）。
        // 原实现直接 File::create(&delta_path) 截断现有增量文件为 0 字节，
        // 写入中途崩溃 → .pax_delta 损坏（0 字节/torn），而 save_incremental 可能已轮转 WAL →
        // 重启时增量脏块无法重放 → 数据丢失。临时文件 + rename 保证原子替换。
        let dirty_ref = &dirty;
        pks_common::io_util::pks_atomic_write_stream(&delta_path, |w| {
            self.write_delta_header(w, dirty_ref, total_blocks)?;
            for &block_idx in dirty_ref {
                self.write_delta_block(w, block_idx, &write_block_fn)?;
            }
            Ok(())
        })
    }

    /// 写增量文件头
    fn write_delta_header(
        &self,
        w: &mut BufWriter<File>,
        dirty: &[usize],
        total_blocks: u32,
    ) -> io::Result<()> {
        let header = DeltaFileHeader {
            magic: *DELTA_MAGIC,
            version: DELTA_VERSION,
            num_dirty_blocks: dirty.len() as u32,
            total_blocks,
            reserved: [0u8; 10],
        };
        unsafe {
            let header_bytes = std::slice::from_raw_parts(
                &header as *const _ as *const u8,
                std::mem::size_of::<DeltaFileHeader>(),
            );
            w.write_all(header_bytes)?;
        }
        Ok(())
    }

    /// 写单个增量块
    fn write_delta_block<F>(
        &self,
        w: &mut BufWriter<File>,
        block_idx: usize,
        write_block_fn: &F,
    ) -> io::Result<()>
    where
        F: Fn(&mut Vec<u8>, usize) -> io::Result<()>,
    {
        let mut raw_payload = Vec::new();
        write_block_fn(&mut raw_payload, block_idx)?;
        let payload = encode_delta_payload(&raw_payload);
        let bh = DeltaBlockHeader {
            block_index: block_idx as u32,
            payload_len: payload.len() as u32,
        };
        unsafe {
            let bh_bytes = std::slice::from_raw_parts(
                &bh as *const _ as *const u8,
                std::mem::size_of::<DeltaBlockHeader>(),
            );
            w.write_all(bh_bytes)?;
        }
        w.write_all(&payload)
    }

    /// 读增量文件，返回脏块索引列表
    ///
    /// 调用方需要提供 read_block_fn 回调来反序列化每个块
    pub fn read_delta<F>(&self, pax_path: &Path, mut read_block_fn: F) -> io::Result<Vec<usize>>
    where
        F: FnMut(usize, &[u8]) -> io::Result<usize>,
    {
        let delta_path = self.delta_path(pax_path);
        if !delta_path.exists() {
            return Ok(Vec::new());
        }

        let data = std::fs::read(&delta_path)?;
        if data.len() < std::mem::size_of::<DeltaFileHeader>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Delta file too small",
            ));
        }

        // 解析头（使用 read_unaligned 避免 packed 结构体的 UB）
        let header: DeltaFileHeader =
            unsafe { std::ptr::read_unaligned(data.as_ptr() as *const DeltaFileHeader) };
        if &header.magic != DELTA_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid delta magic",
            ));
        }

        self.read_delta_blocks(&data, &header, &mut read_block_fn)
    }

    /// 解析增量文件中的块数据
    ///
    /// 18-🔴-3 加固：
    ///   - `num_dirty_blocks` 上界（MAX_DIRTY_BLOCKS）：防畸形头宣称 4G 块 →
    ///     `Vec::with_capacity` OOM。1M 远超真实块数（单表千级已是极大）。
    ///   - `payload_len == 0` 分支删除：原实现把「整个文件尾」传给回调并信任回调
    ///     返回的 consumed 前进，既无法校验又让畸形文件能驱动越界读。
    ///     delta 写入端（write_delta_block）总是用 encode_delta_payload 产生
    ///     非空 payload，0 是畸形，应拒绝而非容错。
    fn read_delta_blocks<F>(
        &self,
        data: &[u8],
        header: &DeltaFileHeader,
        read_block_fn: &mut F,
    ) -> io::Result<Vec<usize>>
    where
        F: FnMut(usize, &[u8]) -> io::Result<usize>,
    {
        // packed struct 字段先拷出，避免后续多次取引用触发 unaligned 告警。
        let num_dirty = { header.num_dirty_blocks };
        const MAX_DIRTY_BLOCKS: usize = 1 << 20; // 1M 块，远超单表真实块数
        if num_dirty as usize > MAX_DIRTY_BLOCKS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "delta num_dirty_blocks {num_dirty} exceeds MAX_DIRTY_BLOCKS {MAX_DIRTY_BLOCKS} (possible corruption)"
                ),
            ));
        }

        let mut pos = std::mem::size_of::<DeltaFileHeader>();
        let mut dirty_indices = Vec::with_capacity(num_dirty as usize);
        let bh_size = std::mem::size_of::<DeltaBlockHeader>();

        for _ in 0..num_dirty {
            if pos + bh_size > data.len() {
                break;
            }
            let bh: DeltaBlockHeader = unsafe {
                std::ptr::read_unaligned(data[pos..].as_ptr() as *const DeltaBlockHeader)
            };
            pos += bh_size;

            // packed 字段拷出再转，避免对 packed struct 取引用。
            let block_idx = { bh.block_index } as usize;
            let payload_len = { bh.payload_len } as usize;
            // 18-🔴-3: payload_len==0 不再容错——写入端总产生非空 payload，
            // 0 表示损坏，拒绝而非把整个文件尾交给回调。
            if payload_len == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "delta block payload_len == 0 (corrupt or unsupported format)",
                ));
            }
            if pos + payload_len > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "delta block payload truncated",
                ));
            }
            let payload = decode_delta_payload(&data[pos..pos + payload_len])?;
            let consumed = read_block_fn(block_idx, &payload)?;
            if consumed > payload.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "delta block over-read",
                ));
            }
            pos += payload_len;
            dirty_indices.push(block_idx);
        }

        Ok(dirty_indices)
    }

    /// 删除增量文件（合并后清理）
    pub fn remove_delta(&self, pax_path: &Path) -> io::Result<()> {
        let delta_path = self.delta_path(pax_path);
        if delta_path.exists() {
            std::fs::remove_file(delta_path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod incremental_checkpoint_tests {
    use super::*;

    #[test]
    fn mark_and_query_dirty_blocks() {
        let cp = IncrementalCheckpoint::new();
        assert_eq!(cp.dirty_count(), 0);
        assert!(cp.dirty_blocks().is_empty());
        cp.mark_block_dirty(3);
        cp.mark_block_dirty(7);
        cp.mark_block_dirty(3); // 幂等
        assert_eq!(cp.dirty_count(), 2, "重复标记不重复计数");
        let mut blocks = cp.dirty_blocks();
        blocks.sort_unstable();
        assert_eq!(blocks, vec![3, 7]);
    }

    #[test]
    fn mark_all_dirty() {
        let cp = IncrementalCheckpoint::new();
        cp.mark_all_dirty(10);
        assert_eq!(cp.dirty_count(), 10);
        let mut blocks = cp.dirty_blocks();
        blocks.sort_unstable();
        assert_eq!(blocks, (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn merge_threshold_trigger() {
        let cp = IncrementalCheckpoint::new().with_merge_threshold(3);
        cp.mark_block_dirty(0);
        cp.mark_block_dirty(1);
        assert!(!cp.should_merge(), "2 < 3 不合并");
        cp.mark_block_dirty(2);
        assert!(cp.should_merge(), "3 >= 3 触发合并");
    }

    #[test]
    fn reset_clears_all() {
        let cp = IncrementalCheckpoint::new();
        cp.mark_all_dirty(100);
        assert_eq!(cp.dirty_count(), 100);
        cp.reset();
        assert_eq!(cp.dirty_count(), 0);
        assert!(!cp.should_merge());
    }

    #[test]
    fn default_threshold_is_64() {
        let cp = IncrementalCheckpoint::new();
        cp.mark_all_dirty(63);
        assert!(!cp.should_merge(), "63 < 64");
        cp.mark_block_dirty(100);
        assert!(cp.should_merge(), "64 >= 64");
    }
}
