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
use std::io::Write;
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
        let segment = Self::open(path)?;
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

    // ── VLogRef::decode with short buffer ──────────────────────────────

    #[test]
    fn test_vlog_ref_decode_short_buffer() {
        // 空 buffer
        assert!(VLogRef::decode(&[]).is_none());
        // 1~9 字节都应返回 None
        for len in 1..VLOG_REF_SIZE {
            let buf = vec![0u8; len];
            assert!(VLogRef::decode(&buf).is_none(), "len={len} should return None");
        }
    }

    // ── VLogRef::decode with exact buffer ──────────────────────────────

    #[test]
    fn test_vlog_ref_decode_exact_buffer() {
        let vref = VLogRef {
            segment_id: 7,
            offset: 999,
            value_len: 42,
        };
        let encoded = vref.encode();
        assert_eq!(encoded.len(), VLOG_REF_SIZE);
        // decode 恰好 10 字节
        let decoded = VLogRef::decode(&encoded).unwrap();
        assert_eq!(decoded, vref);
        // decode 超过 10 字节也行（只看前 10 字节）
        let mut extended = encoded.to_vec();
        extended.push(0xFF);
        let decoded2 = VLogRef::decode(&extended).unwrap();
        assert_eq!(decoded2, vref);
    }

    // ── VLogRef edge values ────────────────────────────────────────────

    #[test]
    fn test_vlog_ref_edge_values() {
        // 全零
        let zero = VLogRef {
            segment_id: 0,
            offset: 0,
            value_len: 0,
        };
        let encoded = zero.encode();
        assert_eq!(encoded, [0u8; VLOG_REF_SIZE]);
        let decoded = VLogRef::decode(&encoded).unwrap();
        assert_eq!(decoded, zero);

        // 最大值
        let max = VLogRef {
            segment_id: u16::MAX,
            offset: u32::MAX,
            value_len: u32::MAX,
        };
        let encoded = max.encode();
        let decoded = VLogRef::decode(&encoded).unwrap();
        assert_eq!(decoded, max);
        assert_eq!(decoded.segment_id, u16::MAX);
        assert_eq!(decoded.offset, u32::MAX);
        assert_eq!(decoded.value_len, u32::MAX);
    }

    // ── Multiple appends ───────────────────────────────────────────────

    #[test]
    fn test_multiple_appends_and_reads() {
        let vlog = VLogManager::open_memory().unwrap();

        let values: Vec<Vec<u8>> = (0..5u8)
            .map(|i| vec![i; 1024 * (i as usize + 1)])
            .collect();

        let refs: Vec<VLogRef> = values
            .iter()
            .map(|v| vlog.append(v).unwrap())
            .collect();

        for (i, (vref, expected)) in refs.iter().zip(values.iter()).enumerate() {
            let read_back = vlog.read(vref).unwrap();
            assert_eq!(read_back, *expected, "value {i} mismatch");
            assert_eq!(vref.value_len as usize, expected.len());
        }
    }

    // ── Memory mode clear_all ──────────────────────────────────────────

    #[test]
    fn test_memory_mode_clear_all() {
        let vlog = VLogManager::open_memory().unwrap();

        // 追加一些数据
        let old_value = vec![0xAA; 2048];
        let _old_ref = vlog.append(&old_value).unwrap();

        // clear_all
        vlog.clear_all().unwrap();

        // clear 后旧 ref 应该读不到正确数据（segment 已换）
        // 但不应 panic

        // 追加新数据
        let new_value = vec![0xBB; 3072];
        let new_ref = vlog.append(&new_value).unwrap();
        let read_back = vlog.read(&new_ref).unwrap();
        assert_eq!(read_back, new_value);

        // 确认不是旧值
        assert_ne!(read_back, old_value);
    }

    // ── Hot cache ──────────────────────────────────────────────────────

    #[test]
    fn test_hot_cache_hit() {
        let vlog = VLogManager::open_memory().unwrap();

        let value = vec![0xCC; 4096];
        let vref = vlog.append(&value).unwrap();

        // 第一次读
        let read1 = vlog.read(&vref).unwrap();
        assert_eq!(read1, value);

        // 第二次读（应命中缓存）
        let read2 = vlog.read(&vref).unwrap();
        assert_eq!(read2, value);

        // 两次结果一致
        assert_eq!(read1, read2);
    }

    // ── Append zero-length value ───────────────────────────────────────

    #[test]
    fn test_append_zero_length_value() {
        let vlog = VLogManager::open_memory().unwrap();

        let empty: &[u8] = &[];
        let vref = vlog.append(empty).unwrap();
        assert_eq!(vref.value_len, 0);

        // 读回空值
        let read_back = vlog.read(&vref).unwrap();
        assert!(read_back.is_empty());
    }

    // ── VLogManager::open_disabled ─────────────────────────────────────

    #[test]
    fn test_open_disabled() {
        let vlog = VLogManager::open_disabled().unwrap();

        // 应该是有效的 manager，支持 append 和 read
        let value = vec![0xDD; 512];
        let vref = vlog.append(&value).unwrap();
        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back, value);

        // should_separate 也能正常工作
        assert!(!vlog.should_separate(100));
        assert!(vlog.should_separate(8192));
    }

    // ── VLogManager::sync on memory mode ───────────────────────────────

    #[test]
    fn test_sync_memory_mode_no_panic() {
        let vlog = VLogManager::open_memory().unwrap();

        // 空 sync
        vlog.sync().unwrap();

        // 追加后 sync
        let value = vec![0xEE; 1024];
        vlog.append(&value).unwrap();
        vlog.sync().unwrap();

        // 多次 sync
        vlog.sync().unwrap();
    }

    // ── Multiple memory managers isolation ─────────────────────────────

    #[test]
    fn test_multiple_memory_managers_isolation() {
        let vlog1 = VLogManager::open_memory().unwrap();
        let vlog2 = VLogManager::open_memory().unwrap();

        let value1 = vec![0x11; 1024];
        let value2 = vec![0x22; 2048]; // 不同长度，便于区分

        let ref1 = vlog1.append(&value1).unwrap();
        let ref2 = vlog2.append(&value2).unwrap();

        // 各自读取自己的数据
        assert_eq!(vlog1.read(&ref1).unwrap(), value1);
        assert_eq!(vlog2.read(&ref2).unwrap(), value2);

        // 两个 manager 的 base_path 不同
        assert_ne!(vlog1.base_path, vlog2.base_path);

        // 两个 manager 各自 clear_all 互不影响
        vlog1.clear_all().unwrap();
        // vlog2 的数据仍然可读
        assert_eq!(vlog2.read(&ref2).unwrap(), value2);
    }

    // ── SEPARATION_THRESHOLD boundary ──────────────────────────────────

    #[test]
    fn test_separation_threshold_boundary() {
        let vlog = VLogManager::open_memory().unwrap();

        assert!(!vlog.should_separate(SEPARATION_THRESHOLD - 1)); // 4095
        assert!(vlog.should_separate(SEPARATION_THRESHOLD)); // 4096
        assert!(vlog.should_separate(SEPARATION_THRESHOLD + 1)); // 4097

        // 恰好阈值的 value 能正常 append/read
        let value_at = vec![0xAA; SEPARATION_THRESHOLD];
        let ref_at = vlog.append(&value_at).unwrap();
        assert_eq!(ref_at.value_len as usize, SEPARATION_THRESHOLD);
        assert_eq!(vlog.read(&ref_at).unwrap(), value_at);

        // 恰好阈值-1 的 value 也能正常 append/read
        let value_below = vec![0xBB; SEPARATION_THRESHOLD - 1];
        let ref_below = vlog.append(&value_below).unwrap();
        assert_eq!(ref_below.value_len as usize, SEPARATION_THRESHOLD - 1);
        assert_eq!(vlog.read(&ref_below).unwrap(), value_below);
    }

    // ── Large value append (1MB) ───────────────────────────────────────

    #[test]
    fn test_large_value_append_1mb() {
        let vlog = VLogManager::open_memory().unwrap();

        // 1MB value
        let size = 1024 * 1024;
        let value: Vec<u8> = (0..size).map(|i| (i % 256) as u8).collect();
        let vref = vlog.append(&value).unwrap();

        assert_eq!(vref.value_len as usize, size);

        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back.len(), size);
        assert_eq!(read_back, value);
    }

    // ── Small value: data integrity after append/read ──────────────────

    #[test]
    fn test_small_value_put_get() {
        let vlog = VLogManager::open_memory().unwrap();

        // 远小于阈值的 value
        let small = vec![0x55; 128];
        let vref = vlog.append(&small).unwrap();
        assert_eq!(vref.value_len as usize, 128);

        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back, small);
    }

    // ── Many small appends sequential read ─────────────────────────────

    #[test]
    fn test_many_small_appends_sequential_read() {
        let vlog = VLogManager::open_memory().unwrap();

        let count = 50;
        let refs: Vec<VLogRef> = (0..count)
            .map(|i| {
                let value = vec![i as u8; 64];
                vlog.append(&value).unwrap()
            })
            .collect();

        for (i, vref) in refs.iter().enumerate() {
            let expected = vec![i as u8; 64];
            let read_back = vlog.read(vref).unwrap();
            assert_eq!(read_back, expected, "value {i} mismatch");
        }
    }

    // ── Large value many appends sequential read ───────────────────────

    #[test]
    fn test_large_value_many_appends_sequential_read() {
        let vlog = VLogManager::open_memory().unwrap();

        let count = 10;
        let refs: Vec<VLogRef> = (0..count)
            .map(|i| {
                // 每个 8KB，超过分离阈值
                let value = vec![i as u8; 8192];
                vlog.append(&value).unwrap()
            })
            .collect();

        for (i, vref) in refs.iter().enumerate() {
            let expected = vec![i as u8; 8192];
            let read_back = vlog.read(vref).unwrap();
            assert_eq!(read_back, expected, "large value {i} mismatch");
            assert_eq!(vref.value_len, 8192);
        }
    }

    // ── Special characters value ───────────────────────────────────────

    #[test]
    fn test_special_characters_value() {
        let vlog = VLogManager::open_memory().unwrap();

        // 包含换行、制表、null、emoji、中文
        let special = "hello\nworld\t\0🚀🦀数据链路\u{1F600}".as_bytes().to_vec();
        let vref = vlog.append(&special).unwrap();
        assert_eq!(vref.value_len as usize, special.len());

        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back, special);
    }

    // ── Binary data value ──────────────────────────────────────────────

    #[test]
    fn test_binary_data_value() {
        let vlog = VLogManager::open_memory().unwrap();

        // 全范围二进制模式 0x00..0xFF 循环
        let binary: Vec<u8> = (0..=255).cycle().take(1024).collect();
        let vref = vlog.append(&binary).unwrap();
        assert_eq!(vref.value_len as usize, 1024);

        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back, binary);
    }

    // ── Stress test: many KV pairs ─────────────────────────────────────

    #[test]
    fn test_stress_many_kv_pairs() {
        let vlog = VLogManager::open_memory().unwrap();

        let count = 200;
        let mut refs = Vec::with_capacity(count);

        for i in 0..count {
            let size = 512 + (i % 10) * 256;
            let value: Vec<u8> = (0..size).map(|b| ((b + i) % 256) as u8).collect();
            let vref = vlog.append(&value).unwrap();
            refs.push((vref, value));
        }

        for (i, (vref, expected)) in refs.iter().enumerate() {
            let read_back = vlog.read(vref).unwrap();
            assert_eq!(read_back, *expected, "stress value {i} mismatch");
            assert_eq!(vref.value_len as usize, expected.len());
        }
    }

    // ── Value size diversity ───────────────────────────────────────────

    #[test]
    fn test_value_size_diversity() {
        let vlog = VLogManager::open_memory().unwrap();

        // 从 1B 到 32KB 的各种大小
        let sizes: Vec<usize> = vec![
            1, 2, 3, 7, 15, 16, 31, 32, 63, 64, 127, 128, 255, 256,
            511, 512, 1023, 1024, 2048, 4095, 4096, 4097, 8192, 16384, 32768,
        ];

        let refs: Vec<(usize, VLogRef)> = sizes
            .iter()
            .map(|&size| {
                let value = vec![0xAB; size];
                let vref = vlog.append(&value).unwrap();
                (size, vref)
            })
            .collect();

        for (size, vref) in refs {
            let read_back = vlog.read(&vref).unwrap();
            assert_eq!(read_back.len(), size, "size {size} len mismatch");
            assert!(read_back.iter().all(|&b| b == 0xAB), "size {size} content mismatch");
        }
    }

    // ── Segment isolation with file-based mode ─────────────────────────

    #[test]
    fn test_segment_isolation_file_based() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("isolation.pksdb");
        let vlog = VLogManager::open(&path).unwrap();

        let value1 = vec![0x11; 4096];
        let value2 = vec![0x22; 4096];

        let ref1 = vlog.append(&value1).unwrap();
        let ref2 = vlog.append(&value2).unwrap();

        assert_eq!(ref1.segment_id, ref2.segment_id);
        assert_eq!(vlog.read(&ref1).unwrap(), value1);
        assert_eq!(vlog.read(&ref2).unwrap(), value2);
    }

    // ── Zero-length value append and read roundtrip ────────────────────

    #[test]
    fn test_zero_length_value_roundtrip() {
        let vlog = VLogManager::open_memory().unwrap();

        // 先追加正常值
        let normal = vec![0xFF; 512];
        let ref_normal = vlog.append(&normal).unwrap();

        // 追加空值
        let empty: Vec<u8> = vec![];
        let ref_empty = vlog.append(&empty).unwrap();
        assert_eq!(ref_empty.value_len, 0);

        // 再追加正常值
        let normal2 = vec![0x01; 512];
        let ref_normal2 = vlog.append(&normal2).unwrap();

        // 三个都能正确读回
        assert_eq!(vlog.read(&ref_normal).unwrap(), normal);
        assert!(vlog.read(&ref_empty).unwrap().is_empty());
        assert_eq!(vlog.read(&ref_normal2).unwrap(), normal2);
    }

    // ── Concurrent read/write safety ───────────────────────────────────

    #[test]
    fn test_concurrent_read_write() {
        use std::thread;

        let vlog = Arc::new(VLogManager::open_memory().unwrap());
        let writer_count = 4;
        let writes_per_thread = 50;
        let mut handles = Vec::new();

        // 并发写入
        for t in 0..writer_count {
            let vlog = Arc::clone(&vlog);
            handles.push(thread::spawn(move || {
                let mut refs = Vec::new();
                for i in 0..writes_per_thread {
                    let value = vec![(t * 100 + i) as u8; 1024];
                    let vref = vlog.append(&value).unwrap();
                    refs.push((vref, value));
                }
                refs
            }));
        }

        let all_refs: Vec<Vec<(VLogRef, Vec<u8>)>> =
            handles.into_iter().map(|h| h.join().unwrap()).collect();

        // 并发读取验证
        let mut read_handles = Vec::new();
        for refs in all_refs {
            let vlog = Arc::clone(&vlog);
            read_handles.push(thread::spawn(move || {
                for (vref, expected) in refs {
                    let read_back = vlog.read(&vref).unwrap();
                    assert_eq!(read_back, expected);
                }
            }));
        }

        for h in read_handles {
            h.join().unwrap();
        }
    }

    // ── Large value content verification (pattern-based) ───────────────

    #[test]
    fn test_large_value_content_verification() {
        let vlog = VLogManager::open_memory().unwrap();

        // 16KB pattern-based value
        let size = 16 * 1024;
        let value: Vec<u8> = (0..size).map(|i| (i ^ (i >> 8)) as u8).collect();
        let vref = vlog.append(&value).unwrap();

        assert_eq!(vref.value_len as usize, size);

        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back, value);
        // 验证内容不是全零
        assert!(read_back.iter().any(|&b| b != 0));
    }

    // ── Out-of-bounds VLogRef read returns error ───────────────────────

    #[test]
    fn test_read_out_of_bounds_vlogref() {
        let vlog = VLogManager::open_memory().unwrap();

        // 写入一条数据
        let value = vec![0x42; 256];
        let vref = vlog.append(&value).unwrap();

        // 构造一个超出文件范围的 VLogRef
        let bad_ref = VLogRef {
            segment_id: vref.segment_id,
            offset: vref.offset + 1024 * 1024, // 远超实际写入位置
            value_len: 128,
        };
        let result = vlog.read(&bad_ref);
        assert!(result.is_err());
    }
}
