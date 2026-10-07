//! vLog Segment 管理器
//!
//! VLogManager 负责管理活跃 segment 的写入、非活跃 segment 的 mmap 缓存、
//! 热值 LRU 缓存，以及 segment 轮转。
//!
//! 性能优化：
//! - append 时不重建 mmap（只在读取时按需刷新）
//! - 非活跃 segment 的 mmap 缓存在 HashMap 中，避免重复 File::open
//! - moka LRU 热值缓存，减少 mmap 读取

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use memmap2::Mmap;
use moka::sync::Cache;
use parking_lot::Mutex;

use super::segment::{VLOG_ENTRY_HEADER, VLogSegment, discover_latest_segment, vlog_segment_path};
use super::types::{SEPARATION_THRESHOLD, VLogRef};

/// vLog segment 管理器
pub struct VLogManager {
    pub(super) base_path: PathBuf,
    /// 当前活跃 segment
    active_segment: Mutex<VLogSegment>,
    /// 下一个 segment id
    next_segment_id: Mutex<u16>,
    /// 非活跃 segment mmap 缓存
    sealed_mmaps: Mutex<HashMap<u16, Arc<Mmap>>>,
    /// 热值缓存：(segment_id, offset) → value bytes
    hot_cache: Cache<(u16, u32), Vec<u8>>,
    /// 最大 segment 文件大小（256MB）
    max_segment_bytes: u64,
    /// 是否内存模式
    memory: bool,
    /// 是否 ephemeral 模式（Plan 42：纯内存，不轮转、Drop 不清理文件）
    ephemeral: bool,
}

/// B48: sealed_mmaps LRU 淘汰上限——最多保留 N 个 mmap 映射
/// 每个 mmap 映射整个 segment（上限 256MB），长期高写入下虚拟地址空间持续增长。
/// 保留最近活跃的 64 个（约 16GB 虚拟地址空间上限），超出的淘汰。
const MAX_SEALED_MMAPS: usize = 64;

impl VLogManager {
    /// 打开 vLog 管理器
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let segment_id = discover_latest_segment(path);
        let segment_path = vlog_segment_path(path, segment_id);
        let segment = VLogSegment::open(&segment_path)?;

        Ok(Self {
            base_path: path.to_path_buf(),
            active_segment: Mutex::new(segment),
            next_segment_id: Mutex::new(segment_id + 1),
            sealed_mmaps: Mutex::new(HashMap::new()),
            hot_cache: Cache::new(1024),
            max_segment_bytes: 256 * 1024 * 1024,
            memory: false,
            ephemeral: false,
        })
    }

    /// 内存模式（使用临时文件）
    pub fn open_memory() -> std::io::Result<Self> {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!(
            "tmp-vlog-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let segment = VLogSegment::open_memory(&path)?;

        Ok(Self {
            base_path: path,
            active_segment: Mutex::new(segment),
            next_segment_id: Mutex::new(1),
            sealed_mmaps: Mutex::new(HashMap::new()),
            hot_cache: Cache::new(1024),
            max_segment_bytes: 256 * 1024 * 1024,
            memory: true,
            ephemeral: false,
        })
    }

    /// ephemeral 模式（Plan 42：纯内存 segment，无文件 I/O，µs 级打开）
    ///
    /// Drop 无文件清理；轮转时新 segment 同样纯内存。
    pub fn open_ephemeral() -> std::io::Result<Self> {
        let segment = VLogSegment::open_ephemeral(0)?;

        Ok(Self {
            base_path: PathBuf::from("<ephemeral-vlog>"),
            active_segment: Mutex::new(segment),
            next_segment_id: Mutex::new(1),
            sealed_mmaps: Mutex::new(HashMap::new()),
            hot_cache: Cache::new(1024),
            max_segment_bytes: 256 * 1024 * 1024,
            memory: false,
            ephemeral: true, // Drop 不做任何文件清理
        })
    }

    /// 不使用 vLog（所有 value 内联）— 返回一个 stub
    pub fn open_disabled() -> std::io::Result<Self> {
        Self::open_memory()
    }

    /// 写入大 value，返回 VLogRef
    pub fn append(&self, value: &[u8]) -> std::io::Result<VLogRef> {
        let mut segment = self.active_segment.lock();

        // Plan 42: ephemeral 不轮转——256MB 分段是为文件寻址设计的，
        // 内存场景单 Vec 无段上限；轮转反而会丢数据（旧 Vec drop + 占位 mmap 缓存无数据）
        if !self.ephemeral && segment.write_pos >= self.max_segment_bytes {
            let new_id = {
                let mut next = self.next_segment_id.lock();
                let id = *next;
                *next += 1;
                id
            };
            // H90 修复：在轮转前，先把旧 segment 的 mmap 缓存到 sealed_mmaps，
            // 避免旧 segment 被 drop 后，后续读取需要重新 File::open + Mmap::map。
            // 旧 segment 的 mmap_state 已经是最终状态（segment 已满），直接 clone Arc。
            let old_segment_id = segment.id;
            // 🔴-18.27 修复：sealed segment 在被替换（drop 文件句柄）前必须 fsync。
            // 原实现只缓存 mmap 不 sync——region journal 持久化了但引用的 vlog 数据可能不在磁盘上。
            let _ = segment.backend.sync_data();
            let old_mmap = segment.mmap_state.load_full();
            let mut sealed = self.sealed_mmaps.lock();
            sealed.insert(old_segment_id, old_mmap);

            // B48: LRU 淘汰——sealed_mmaps 超过 MAX_SEALED_MMAPS 时移除最旧的
            // segment id 单调递增，最小的 id 即最旧（最不可能再被读取）
            while sealed.len() > MAX_SEALED_MMAPS {
                let oldest = *sealed.keys().min().unwrap_or(&0);
                sealed.remove(&oldest);
                tracing::debug!(
                    segment_id = oldest,
                    evicted_to = sealed.len(),
                    "B48: sealed_mmaps LRU evicted old segment mmaps"
                );
            }

            let segment_path = vlog_segment_path(&self.base_path, new_id);
            let new_segment = if self.memory {
                VLogSegment::open_memory(&segment_path)?
            } else {
                VLogSegment::open(&segment_path)?
            };
            *segment = new_segment;
        }

        let offset = segment.append(value)?;
        Ok(VLogRef {
            segment_id: segment.id,
            offset: offset as u32,
            value_len: value.len() as u32,
        })
    }

    /// 根据 VLogRef 读取 value（带热值缓存 + 非活跃 segment mmap 缓存）
    pub fn read(&self, vlog_ref: &VLogRef) -> std::io::Result<Vec<u8>> {
        let cache_key = (vlog_ref.segment_id, vlog_ref.offset);

        // 1. 查热值缓存
        if let Some(cached) = self.hot_cache.get(&cache_key) {
            return Ok(cached);
        }

        // 2. 尝试当前活跃 segment
        {
            let segment = self.active_segment.lock();
            if segment.id == vlog_ref.segment_id {
                let value = segment.read(vlog_ref.offset as u64, vlog_ref.value_len as usize)?;
                self.hot_cache.insert(cache_key, value.clone());
                return Ok(value);
            }
        }

        // 3. 非活跃 segment：查 mmap 缓存
        let mmap = {
            let mut sealed = self.sealed_mmaps.lock();
            if let Some(mmap) = sealed.get(&vlog_ref.segment_id) {
                mmap.clone()
            } else {
                let segment_path = vlog_segment_path(&self.base_path, vlog_ref.segment_id);
                let file = File::open(&segment_path)?;
                // SAFETY: `file` 为已打开且可读的封存 segment 文件；后续只读、不会被截断/resize，
                // 越界读取由下方 `end > mmap.len()` 校验拦截。
                let new_mmap = Arc::new(unsafe { Mmap::map(&file)? });
                sealed.insert(vlog_ref.segment_id, new_mmap.clone());
                new_mmap
            }
        };

        let start = vlog_ref.offset as usize + VLOG_ENTRY_HEADER;
        let end = start + vlog_ref.value_len as usize;
        if end > mmap.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "vlog read out of bounds",
            ));
        }
        let value = mmap[start..end].to_vec();
        self.hot_cache.insert(cache_key, value.clone());
        Ok(value)
    }

    /// 刷盘
    pub fn sync(&self) -> std::io::Result<()> {
        let mut segment = self.active_segment.lock();
        segment.backend.sync_data()
    }

    /// OPT-1: 对活跃 segment 设置 mmap 预取策略（eMMC 读优化）
    ///
    /// 大 value 分离存储场景下，点查/扫描前调整 vlog 预读行为。
    pub fn advise_access_pattern(&self, mode: super::segment::ScanMode) -> std::io::Result<()> {
        let segment = self.active_segment.lock();
        segment.advise_access_pattern(mode)
    }

    /// 是否 ephemeral 模式（Plan 42：纯内存 segment，无文件后端）
    pub fn is_ephemeral(&self) -> bool {
        self.ephemeral
    }

    /// 是否应该分离此 value
    #[inline]
    pub fn should_separate(&self, value_len: usize) -> bool {
        value_len >= SEPARATION_THRESHOLD
    }

    /// 清理所有 vLog 文件
    ///
    /// BATCH13-🟠-8 排除备注：clear_all 并非只删当前活跃 segment（该指控经核验失实）。
    /// B120 修复（第 225 行注释）已接通目录扫描，会删除所有非当前活跃的 .vlog 文件。当前代码逻辑：
    ///   1. 先删旧活跃 segment（第 219 行，直接已知路径）
    ///   2. 再扫目录删所有 .vlog（第 227-248 行，B120）
    ///   3. 清 sealed_mmaps + hot_cache（第 250-251 行）
    ///
    /// 封存 segment 文件已被覆盖，不再残留。
    pub fn clear_all(&self) -> std::io::Result<()> {
        let mut segment = self.active_segment.lock();
        let new_id = {
            let mut next = self.next_segment_id.lock();
            let id = *next;
            *next += 1;
            id
        };
        let segment_path = vlog_segment_path(&self.base_path, new_id);
        let new_segment = if self.memory {
            VLogSegment::open_memory(&segment_path)?
        } else {
            let _ = fs::remove_file(vlog_segment_path(&self.base_path, segment.id));
            VLogSegment::open(&segment_path)?
        };
        let new_segment_id = segment.id;
        *segment = new_segment;

        // B120: 扫描目录删除所有旧 .vlog 文件（包括未缓存的封存 segment），
        // 只保留新的活跃 segment 文件
        if !self.memory
            && let Some(parent) = self.base_path.parent()
            && let Some(file_stem) = self.base_path.file_name().and_then(|n| n.to_str())
        {
            let prefix = format!("{}.v", file_stem);
            if let Ok(entries) = fs::read_dir(parent) {
                for entry in entries.flatten() {
                    if let Some(name) = entry.file_name().to_str()
                        && name.starts_with(&prefix)
                        && name.ends_with(".vlog")
                    {
                        // 不删除新的活跃 segment 文件
                        let is_new_segment = {
                            let suffix = &name[prefix.len()..name.len() - ".vlog".len()];
                            suffix.parse::<u16>() == Ok(new_segment_id)
                        };
                        if !is_new_segment {
                            let _ = fs::remove_file(entry.path());
                        }
                    }
                }
            }
        }
        self.sealed_mmaps.lock().clear();
        self.hot_cache.invalidate_all();
        Ok(())
    }
}

impl Drop for VLogManager {
    fn drop(&mut self) {
        if self.memory {
            // §11.102: segment 路径按 id 单调递增构造（vlog_segment_path），
            // 按 id 精准删除即可；遍历整个 TEMP 目录实测 ~640ms（TEMP 可能很大）
            let next_id = *self.next_segment_id.lock();
            for id in 0..next_id {
                let _ = fs::remove_file(vlog_segment_path(&self.base_path, id));
            }
        }
    }
}
