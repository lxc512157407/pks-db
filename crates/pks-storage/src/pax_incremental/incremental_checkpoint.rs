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
// 2 = 方案 B cell delta：payload 前加 1 字节 kind 前缀（0=整块帧 / 1=cell patch）。
// 旧版（v1）delta 无 kind 前缀，read_delta 校验版本不符 → Err → 静默降级基线+WAL。
const DELTA_VERSION: u32 = 2;
/// 触发合并的脏块占比阈值（脏块数 / 总块数）。仅当脏块数达到
/// `MERGE_MIN_DIRTY` 且总块数足够大时启用：让脏块占比高的表（小表/中表密集
/// 更新、或单窗口更新面较大）及时合并，避免反复增量写接近全表的脏块；
/// 对大表稀疏更新（占比极低）则继续走廉价增量腿，不被绝对阈值过早触发整表重写。
const MERGE_RATIO_THRESHOLD: f64 = 0.25;
/// 触发合并的最小脏块数：低于此值合并的固定开销不划算，一律走增量腿。
const MERGE_MIN_DIRTY: usize = 8;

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
// - `should_merge_dirty(dirty_count, total_blocks)` / `dirty_blocks()` 在 `save_incremental` 路径中被调用（backend_tiered.rs）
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

    /// 是否应该合并（按脏块占比 + 绝对阈值兜底）
    ///
    /// `dirty_count` 与 `total_blocks` 均为**单表**视角（调用方传入当前表的
    /// 本窗口脏块数与总块数），避免 backend 级跨表累积脏块数误判合并时机。
    ///
    /// 判定顺序：
    /// 1. 脏块数为 0：不合并。
    /// 2. 脏块数 >= 绝对阈值 `merge_threshold`（默认 64）：无条件合并（兜底，
    ///    防止 backend 级脏块无限累积 + 兼容旧行为）。
    /// 3. 脏块数 >= `MERGE_MIN_DIRTY` 且脏块占比 >= `MERGE_RATIO_THRESHOLD`：
    ///    及时合并（小表/中表密集更新、或单窗口更新面较大时，避免反复增量写
    ///    接近全表的脏块）。
    /// 4. 否则不合并（走廉价增量腿，只写本窗口脏块）。
    pub fn should_merge_dirty(&self, dirty_count: usize, total_blocks: usize) -> bool {
        if dirty_count == 0 {
            return false;
        }
        if dirty_count >= self.merge_threshold {
            return true;
        }
        if dirty_count >= MERGE_MIN_DIRTY {
            let ratio = dirty_count as f64 / total_blocks.max(1) as f64;
            if ratio >= MERGE_RATIO_THRESHOLD {
                return true;
            }
        }
        false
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
        // SAFETY: `header` 是已完整初始化的 `DeltaFileHeader`（`#[repr(C, packed)]`、`Copy`），
        // 取其地址转为 `*const u8` 并构造 `size_of::<DeltaFileHeader>()` 字节的切片，仅读取
        // 结构体自身内存；该切片仅在 `header` 存活的本作用域内用于 `write_all`，无悬垂/别名，读不越界。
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
        // SAFETY: `bh` 是已初始化的 `DeltaBlockHeader`（`#[repr(C, packed)]`、`Copy`），取地址转
        // `*const u8` 并构造 `size_of::<DeltaBlockHeader>()` 字节切片，仅读结构体自身内存；切片在
        // `bh` 存活作用域内用于 `write_all`，无悬垂/别名，读不越界。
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
        // SAFETY: 上方已校验 `data.len() >= size_of::<DeltaFileHeader>()`，`data.as_ptr()` 指向
        // 至少 `size_of` 字节的有效内存，`read_unaligned` 读不越界；`DeltaFileHeader` 为
        // `#[repr(C, packed)]`，字段可能未对齐，必须用 `read_unaligned` 而非读引用。
        let header: DeltaFileHeader =
            unsafe { std::ptr::read_unaligned(data.as_ptr() as *const DeltaFileHeader) };
        if &header.magic != DELTA_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid delta magic",
            ));
        }
        // 方案 B（2026-10-07）：版本不符（旧版 v1 无 kind 前缀）拒绝回放 →
        // 调用方按损坏路径静默降级基线+WAL，避免把旧格式 payload 误当 cell patch。
        // header 是 packed 结构体，取字段引用未对齐（E0793），先拷到局部变量。
        let header_version = header.version;
        if header_version != DELTA_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "delta version {} != expected {} (stale delta, downgrade to baseline+WAL)",
                    header_version, DELTA_VERSION
                ),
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
            // SAFETY: 循环顶部已 `if pos + bh_size > data.len() { break }`，故 `data[pos..]` 至少
            // `bh_size = size_of::<DeltaBlockHeader>()` 字节有效，`read_unaligned` 读不越界；
            // `DeltaBlockHeader` 为 `#[repr(C, packed)]`，字段可能未对齐，须用 `read_unaligned`。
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
        // 旧签名 should_merge() 已移除；改用单表视角的 should_merge_dirty。
        // 传大 total_blocks 使占比不触发，仅验证绝对阈值兜底。
        assert!(!cp.should_merge_dirty(2, 1000), "2 < 3 不合并");
        cp.mark_block_dirty(2);
        assert!(cp.should_merge_dirty(3, 1000), "3 >= 3 触发合并");
    }

    // ───────────── plan ④（2026-10-07）：should_merge_dirty 占比判定 ─────────────

    #[test]
    fn should_merge_dirty_zero_never() {
        let cp = IncrementalCheckpoint::new();
        assert!(!cp.should_merge_dirty(0, 1000));
    }

    #[test]
    fn should_merge_dirty_below_min_never() {
        // 脏块数 < MERGE_MIN_DIRTY(8)：即使占比高也不合并（合并固定开销不划算）
        let cp = IncrementalCheckpoint::new();
        assert!(!cp.should_merge_dirty(5, 10)); // 50% 但 < 8
        assert!(!cp.should_merge_dirty(7, 50)); // 14% 且 < 8
    }

    #[test]
    fn should_merge_dirty_ratio_triggers_small_table() {
        // 小表/中表密集更新：脏块占比超 25% 触发合并（避免反复增量写接近全表的脏块）
        let cp = IncrementalCheckpoint::new();
        assert!(cp.should_merge_dirty(45, 50)); // 90%
        assert!(cp.should_merge_dirty(20, 50)); // 40%
        assert!(cp.should_merge_dirty(13, 50)); // 26%
    }

    #[test]
    fn should_merge_dirty_ratio_not_triggers_sparse() {
        // 稀疏更新（占比不足且低于绝对阈值）不合并：走廉价增量腿只写本窗口脏块
        let cp = IncrementalCheckpoint::new();
        assert!(!cp.should_merge_dirty(8, 50)); // 16% < 25%，且 < 64 绝对阈值
        assert!(!cp.should_merge_dirty(20, 1000)); // 2% < 25%，且 < 64 绝对阈值
        assert!(!cp.should_merge_dirty(10, 1000)); // 1% < 25%，且 < 64 绝对阈值
    }

    #[test]
    fn should_merge_dirty_absolute_cap_dominates_large_table() {
        // 大表：绝对阈值 64 仍为硬上限（占比极小也合并，兼容旧行为 + 防脏块无限累积）
        let cp = IncrementalCheckpoint::new();
        assert!(cp.should_merge_dirty(64, 100_000)); // 0.064% 但 >= 阈值
        assert!(cp.should_merge_dirty(200, 100_000));
    }

    #[test]
    fn reset_clears_all() {
        let cp = IncrementalCheckpoint::new();
        cp.mark_all_dirty(100);
        assert_eq!(cp.dirty_count(), 100);
        cp.reset();
        assert_eq!(cp.dirty_count(), 0);
        assert!(!cp.should_merge_dirty(0, 1000));
    }

    #[test]
    fn default_threshold_is_64() {
        let cp = IncrementalCheckpoint::new();
        cp.mark_all_dirty(63);
        assert!(!cp.should_merge_dirty(63, 100_000), "63 < 64");
        cp.mark_block_dirty(100);
        assert!(cp.should_merge_dirty(64, 100_000), "64 >= 64");
    }

    // ─── 深靶补测（mutation 前置）：增量文件读写闭环 + 加固错误路径 ───
    // DeltaFileHeader 布局（packed）：magic[6]+version u32+num_dirty u32+total u32+reserved[10]=28B
    // DeltaBlockHeader 布局（packed）：block_index u32+payload_len u32=8B

    // 方案 B（2026-10-07）：拼头一律用当前 DELTA_VERSION，使损坏测试穿过版本
    // 闸门、命中各自的损坏分支；旧版 v1 头的拒绝由专门的 delta_stale_version_downgrade 测覆盖。
    fn craft_header(num_dirty: u32, total: u32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"PDELTA");
        b.extend_from_slice(&DELTA_VERSION.to_le_bytes());
        b.extend_from_slice(&num_dirty.to_le_bytes());
        b.extend_from_slice(&total.to_le_bytes());
        b.extend_from_slice(&[0u8; 10]);
        b
    }

    /// 写读闭环：脏块 payload 经 encode/decode 往返，read_block_fn 收到原始字节。
    #[test]
    fn write_read_delta_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("t.pax");
        let cp = IncrementalCheckpoint::new();
        cp.mark_block_dirty(3);
        cp.mark_block_dirty(9);

        let written = std::sync::Mutex::new(Vec::new());
        cp.write_delta(&pax, 10, |buf, idx| {
            let raw = format!("blk{idx}-payload").into_bytes();
            buf.extend_from_slice(&raw);
            written.lock().unwrap().push(idx);
            Ok(())
        })
        .unwrap();
        assert_eq!(*written.lock().unwrap(), vec![3, 9], "按脏块序写入");
        assert!(cp.has_delta_file(&pax));

        let recovered = std::sync::Mutex::new(Vec::new());
        let idxs = cp
            .read_delta(&pax, |idx, payload| {
                assert_eq!(payload, format!("blk{idx}-payload").as_bytes(), "读回原始字节");
                recovered.lock().unwrap().push(idx);
                Ok(payload.len())
            })
            .unwrap();
        assert_eq!(idxs, vec![3, 9], "脏块索引守恒");
        assert_eq!(*recovered.lock().unwrap(), vec![3, 9]);
    }

    /// 无脏块 write_delta 直接 Ok 且不产生文件（空增量不落盘）。
    #[test]
    fn write_delta_no_dirty_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("clean.pax");
        let cp = IncrementalCheckpoint::new();
        cp.write_delta(&pax, 10, |_, _| Ok(())).unwrap();
        assert!(!cp.has_delta_file(&pax), "无脏块不落盘");
        // 读侧：无文件 → 空
        let idxs = cp.read_delta(&pax, |_, _| Ok(0)).unwrap();
        assert!(idxs.is_empty());
    }

    /// 文件过小（< 头大小）→ InvalidData "too small"。
    #[test]
    fn delta_file_too_small_err() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("tiny.pax");
        let cp = IncrementalCheckpoint::new();
        std::fs::write(cp.delta_path(&pax), &[1u8; 4]).unwrap();
        let err = cp.read_delta(&pax, |_, _| Ok(0)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("too small"));
    }

    /// 坏魔数 → InvalidData "Invalid delta magic"。
    #[test]
    fn delta_bad_magic_err() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("badmagic.pax");
        let cp = IncrementalCheckpoint::new();
        let mut b = craft_header(0, 0);
        b[0] = b'X';
        std::fs::write(cp.delta_path(&pax), &b).unwrap();
        let err = cp.read_delta(&pax, |_, _| Ok(0)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("magic"));
    }

    /// 方案 B 安全边界：盘上残留的旧版 v1 delta（无 kind 前缀）被版本校验拒绝，
    /// 调用方据此静默降级基线+WAL，绝不把旧格式 payload 误当 cell patch 回放。
    #[test]
    fn delta_stale_version_downgrade() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("stale.pax");
        let cp = IncrementalCheckpoint::new();
        // 手工拼一个版本=1 的旧头（craft_header 现只产 v2）。
        let mut b = Vec::new();
        b.extend_from_slice(b"PDELTA");
        b.extend_from_slice(&1u32.to_le_bytes()); // 旧版本号
        b.extend_from_slice(&1u32.to_le_bytes()); // num_dirty
        b.extend_from_slice(&1u32.to_le_bytes()); // total
        b.extend_from_slice(&[0u8; 10]);
        std::fs::write(cp.delta_path(&pax), &b).unwrap();
        let err = cp.read_delta(&pax, |_, _| Ok(0)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("stale delta"));
    }

    /// 18-🔴-3 加固锁：num_dirty_blocks 超 1M 上界 → 拒绝（防畸形头 OOM）。
    #[test]
    fn delta_max_dirty_blocks_guard() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("huge.pax");
        let cp = IncrementalCheckpoint::new();
        let b = craft_header(2_000_000, 1);
        std::fs::write(cp.delta_path(&pax), &b).unwrap();
        let err = cp.read_delta(&pax, |_, _| Ok(0)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("MAX_DIRTY_BLOCKS"));
    }

    /// 18-🔴-3 加固锁：payload_len==0 拒绝（写入端总产生非空 payload）。
    #[test]
    fn delta_zero_payload_len_err() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("zerolen.pax");
        let cp = IncrementalCheckpoint::new();
        let mut b = craft_header(1, 1);
        b.extend_from_slice(&7u32.to_le_bytes()); // block_index
        b.extend_from_slice(&0u32.to_le_bytes()); // payload_len = 0
        std::fs::write(cp.delta_path(&pax), &b).unwrap();
        let err = cp.read_delta(&pax, |_, _| Ok(0)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("payload_len == 0"));
    }

    /// 块头后 payload 截断 → InvalidData "payload truncated"。
    #[test]
    fn delta_truncated_payload_err() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("trunc.pax");
        let cp = IncrementalCheckpoint::new();
        let mut b = craft_header(1, 1);
        b.extend_from_slice(&7u32.to_le_bytes());
        b.extend_from_slice(&100u32.to_le_bytes()); // 宣称 100 字节
        b.extend_from_slice(&[0xAA; 10]); // 只给 10 字节
        std::fs::write(cp.delta_path(&pax), &b).unwrap();
        let err = cp.read_delta(&pax, |_, _| Ok(0)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("truncated"));
    }

    /// 回调声明消费超 payload 上界 → InvalidData "over-read"。
    #[test]
    fn delta_over_read_err() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("over.pax");
        let cp = IncrementalCheckpoint::new();
        cp.mark_block_dirty(1);
        cp.write_delta(&pax, 2, |buf, idx| {
            buf.extend_from_slice(format!("p{idx}").as_bytes());
            Ok(())
        })
        .unwrap();
        let err = cp
            .read_delta(&pax, |_idx, payload| Ok(payload.len() + 1))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("over-read"));
    }

    /// 块头尾部截断（pos+bh_size 越界）→ 静默 break 返回已解析部分。
    #[test]
    fn delta_truncated_block_header_breaks() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("bhtrunc.pax");
        let cp = IncrementalCheckpoint::new();
        let mut b = craft_header(1, 1);
        b.extend_from_slice(&[0x01, 0x02]); // 2 字节残缺块头
        std::fs::write(cp.delta_path(&pax), &b).unwrap();
        let idxs = cp.read_delta(&pax, |_, _| Ok(0)).unwrap();
        assert!(idxs.is_empty(), "残缺块头 break 不推进");
    }

    /// delta_path 命名契约 + remove_delta 幂等清理。
    #[test]
    fn delta_path_contract_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let pax = dir.path().join("table.pax");
        let cp = IncrementalCheckpoint::new();
        assert_eq!(cp.delta_path(&pax), dir.path().join("table.pax_delta"));

        cp.mark_block_dirty(0);
        cp.write_delta(&pax, 1, |buf, _| {
            buf.extend_from_slice(b"x");
            Ok(())
        })
        .unwrap();
        assert!(cp.has_delta_file(&pax));
        cp.remove_delta(&pax).unwrap();
        assert!(!cp.has_delta_file(&pax));
        cp.remove_delta(&pax).unwrap(); // 幂等
    }
}
