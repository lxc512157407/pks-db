/// KV 分离层（WiscKey 风格）
///
/// 设计：
/// - 大 value（>= SEPARATION_THRESHOLD）写入独立 vLog segment
/// - journal 中只存 VLogRef：[segment_id:u16][vlog_offset:u32][value_len:u32]
/// - 小 value 保持内联存储
/// - 读取时透明：检测到 VLogRef 则从 vLog 读取
///
/// vLog segment 文件命名：{base}.v{segment_id}.vlog
/// 格式：[value_len:u32][value:N][padding_to_8byte_alignment]
///
/// 性能优化：
/// - append 时不重建 mmap（只在读取时按需刷新）
/// - 非活跃 segment 的 mmap 缓存在 HashMap 中，避免重复 File::open
/// - moka LRU 热值缓存，减少 mmap 读取
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use memmap2::Mmap;
use moka::sync::Cache;

/// 大 value 分离阈值（4KB）
pub const SEPARATION_THRESHOLD: usize = 4096;

/// vLog 引用大小：segment_id(2) + offset(4) + value_len(4) = 10 bytes
pub const VLOG_REF_SIZE: usize = 10;

/// vLog segment 文件中每条记录的头大小
const VLOG_ENTRY_HEADER: usize = 4; // value_len: u32

/// vLog segment 管理器
pub struct VLogManager {
    base_path: PathBuf,
    /// 当前活跃 segment
    active_segment: Mutex<VLogSegment>,
    /// 下一个 segment id
    next_segment_id: Mutex<u16>,
    /// 非活跃 segment mmap 缓存（避免每次 File::open + Mmap::map）
    sealed_mmaps: Mutex<HashMap<u16, Arc<Mmap>>>,
    /// 热值缓存：(segment_id, offset) → value bytes
    hot_cache: Cache<(u16, u32), Vec<u8>>,
    /// 最大 segment 文件大小（256MB）
    max_segment_bytes: u64,
    /// 是否内存模式
    memory: bool,
}

struct VLogSegment {
    id: u16,
    file: File,
    write_pos: u64,
    mmap_state: ArcSwap<Mmap>,
}

/// vLog 引用：指向 segment 中的 value
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VLogRef {
    pub segment_id: u16,
    pub offset: u32,
    pub value_len: u32,
}

impl VLogRef {
    /// 编码为字节（10 bytes）
    pub fn encode(&self) -> [u8; VLOG_REF_SIZE] {
        let mut buf = [0u8; VLOG_REF_SIZE];
        buf[0..2].copy_from_slice(&self.segment_id.to_le_bytes());
        buf[2..6].copy_from_slice(&self.offset.to_le_bytes());
        buf[6..10].copy_from_slice(&self.value_len.to_le_bytes());
        buf
    }

    /// 从字节解码
    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < VLOG_REF_SIZE {
            return None;
        }
        Some(VLogRef {
            segment_id: u16::from_le_bytes([buf[0], buf[1]]),
            offset: u32::from_le_bytes([buf[2], buf[3], buf[4], buf[5]]),
            value_len: u32::from_le_bytes([buf[6], buf[7], buf[8], buf[9]]),
        })
    }
}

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
        })
    }

    /// 内存模式（使用临时文件）
    pub fn open_memory() -> std::io::Result<Self> {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!(
            "pksdb-vlog-{}-{}",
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
        })
    }

    /// 不使用 vLog（所有 value 内联）— 返回一个 stub
    pub fn open_disabled() -> std::io::Result<Self> {
        Self::open_memory()
    }

    /// 写入大 value，返回 VLogRef
    pub fn append(&self, value: &[u8]) -> std::io::Result<VLogRef> {
        let mut segment = self.active_segment.lock().unwrap();

        // 检查是否需要 rotate segment
        if segment.write_pos >= self.max_segment_bytes {
            let new_id = {
                let mut next = self.next_segment_id.lock().unwrap();
                let id = *next;
                *next += 1;
                id
            };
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
            let segment = self.active_segment.lock().unwrap();
            if segment.id == vlog_ref.segment_id {
                let value = segment.read(vlog_ref.offset as u64, vlog_ref.value_len as usize)?;
                // 缓存热值
                self.hot_cache.insert(cache_key, value.clone());
                return Ok(value);
            }
        }

        // 3. 非活跃 segment：查 mmap 缓存
        let mmap = {
            let mut sealed = self.sealed_mmaps.lock().unwrap();
            if let Some(mmap) = sealed.get(&vlog_ref.segment_id) {
                mmap.clone()
            } else {
                // 首次访问此 segment，打开并缓存 mmap
                let segment_path = vlog_segment_path(&self.base_path, vlog_ref.segment_id);
                let file = File::open(&segment_path)?;
                let new_mmap = Arc::new(unsafe { Mmap::map(&file)? });
                sealed.insert(vlog_ref.segment_id, new_mmap.clone());
                new_mmap
            }
        };

        let start = vlog_ref.offset as usize;
        let end = start + vlog_ref.value_len as usize;
        if end > mmap.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "vlog read out of bounds",
            ));
        }
        let value = mmap[start..end].to_vec();

        // 缓存热值
        self.hot_cache.insert(cache_key, value.clone());

        Ok(value)
    }

    /// 刷盘
    pub fn sync(&self) -> std::io::Result<()> {
        let segment = self.active_segment.lock().unwrap();
        segment.file.sync_data()
    }

    /// 是否应该分离此 value
    #[inline]
    pub fn should_separate(&self, value_len: usize) -> bool {
        value_len >= SEPARATION_THRESHOLD
    }

    /// 清理所有 vLog 文件
    pub fn clear_all(&self) -> std::io::Result<()> {
        let mut segment = self.active_segment.lock().unwrap();
        // 重置为新的空 segment
        let new_id = {
            let mut next = self.next_segment_id.lock().unwrap();
            let id = *next;
            *next += 1;
            id
        };
        let segment_path = vlog_segment_path(&self.base_path, new_id);
        let new_segment = if self.memory {
            VLogSegment::open_memory(&segment_path)?
        } else {
            // 删除旧 segment 文件
            let _ = fs::remove_file(vlog_segment_path(&self.base_path, segment.id));
            VLogSegment::open(&segment_path)?
        };
        *segment = new_segment;
        // 清除缓存
        self.sealed_mmaps.lock().unwrap().clear();
        self.hot_cache.invalidate_all();
        Ok(())
    }
}

impl Drop for VLogManager {
    fn drop(&mut self) {
        if self.memory {
            // 清理临时文件
            let _ = fs::remove_dir_all(&self.base_path);
        }
    }
}

// ── VLogSegment ───────────────────────────────────────────────────────

impl VLogSegment {
    fn open(path: &Path) -> std::io::Result<Self> {
        // 从文件名提取 segment id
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
            // 空 mmap
            let empty_file = tempfile::tempfile()?;
            unsafe { Mmap::map(&empty_file)? }
        };

        Ok(Self {
            id,
            file,
            write_pos,
            mmap_state: ArcSwap::from_pointee(mmap),
        })
    }

    fn open_memory(path: &Path) -> std::io::Result<Self> {
        let mut segment = Self::open(path)?;
        // 标记为临时文件
        Ok(segment)
    }

    fn append(&mut self, value: &[u8]) -> std::io::Result<u64> {
        let offset = self.write_pos;
        // 写入 [value_len:u32][value:N]
        let mut buf = Vec::with_capacity(VLOG_ENTRY_HEADER + value.len());
        buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
        buf.extend_from_slice(value);
        self.file.write_all(&buf)?;
        self.write_pos += buf.len() as u64;
        // 不在此处重建 mmap — 只在读取时按需刷新（ensure_mmap）
        Ok(offset)
    }

    /// 确保 mmap 覆盖到指定偏移
    fn ensure_mmap(&self, needed_end: usize) -> std::io::Result<()> {
        let mmap = self.mmap_state.load();
        if mmap.len() >= needed_end {
            return Ok(());
        }
        let new_mmap = unsafe { Mmap::map(&self.file)? };
        self.mmap_state.store(std::sync::Arc::new(new_mmap));
        Ok(())
    }

    fn read(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        // offset 指向 entry 起始，跳过 value_len header
        let start = offset as usize + VLOG_ENTRY_HEADER;
        let end = start + len;

        // 确保 mmap 覆盖所需范围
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

fn vlog_segment_path(base_path: &Path, segment_id: u16) -> PathBuf {
    let file_name = base_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pksdb");
    base_path.with_file_name(format!("{}.v{:04}.vlog", file_name, segment_id))
}

fn discover_latest_segment(base_path: &Path) -> u16 {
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

fn extract_segment_id(path: &Path) -> u16 {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");

    // 匹配 *.v{XXXX}.vlog
    if let Some(stripped) = name.strip_suffix(".vlog") {
        if let Some(after_v) = stripped.rsplit('.').next() {
            if after_v.starts_with('v') {
                return after_v[1..].parse::<u16>().unwrap_or(0);
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vlog_ref_encode_decode() {
        let vref = VLogRef {
            segment_id: 42,
            offset: 123456,
            value_len: 7890,
        };
        let encoded = vref.encode();
        let decoded = VLogRef::decode(&encoded).unwrap();
        assert_eq!(decoded, vref);
    }

    #[test]
    fn test_vlog_append_and_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pksdb");
        let vlog = VLogManager::open(&path).unwrap();

        let value = vec![0xAB; 8192]; // 8KB
        let vref = vlog.append(&value).unwrap();

        assert_eq!(vref.segment_id, 0);
        assert_eq!(vref.value_len, 8192);

        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back, value);
    }

    #[test]
    fn test_vlog_memory_mode() {
        let vlog = VLogManager::open_memory().unwrap();

        let value = vec![0xCD; 5000];
        let vref = vlog.append(&value).unwrap();

        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back, value);
    }

    #[test]
    fn test_should_separate() {
        let vlog = VLogManager::open_memory().unwrap();
        assert!(!vlog.should_separate(100));
        assert!(!vlog.should_separate(4095));
        assert!(vlog.should_separate(4096));
        assert!(vlog.should_separate(10000));
    }
}
