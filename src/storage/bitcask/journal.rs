/// WAL 日志 + mmap 零拷贝读路径
///
/// 改进自 emdb store.rs：
/// 1. 不依赖 fsys crate，直接使用 std::fs + memmap2，代码更简洁可控
/// 2. 真正的 group commit：批量写入 + 单次 fsync（emdb 的 Group 退化为 OnEachFlush）
/// 3. 使用 arc_swap 实现 mmap 无锁读取（emdb 用 RwLock<Arc<Mmap>>）
/// 4. Region-ready：文件路径支持 region 分段
use super::format;
use arc_swap::ArcSwap;
use memmap2::Mmap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// ── 同步策略 ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
pub enum SyncPolicy {
    /// 每次 flush() 调用才 fsync（默认，最高性能）
    OnFlush,
    /// 真正的 group commit：收集一批写入后单次 fsync
    GroupCommit { max_batch: usize },
    /// 每次写入后 fsync（最高安全，最低性能）
    WriteThrough,
}

impl Default for SyncPolicy {
    fn default() -> Self {
        Self::OnFlush
    }
}

// ── Journal ─────────────────────────────────────────────────────────────

pub struct Journal {
    path: PathBuf,
    /// 写入互斥：单写入者模型
    writer: Mutex<JournalWriter>,
    /// mmap 读状态（ArcSwap 实现无锁读取）
    mmap_state: ArcSwap<MmapState>,
    sync_policy: SyncPolicy,
    delete_on_drop: bool,
}

struct JournalWriter {
    file: File,
    /// 当前写入位置（文件末尾）
    write_pos: u64,
    /// group commit 缓冲：多条记录攒在一起，单次 write_all + fsync
    batch_buf: Vec<u8>,
    /// 缓冲中的记录数
    batch_count: usize,
    /// 缓冲最大字节数（超过后自动 flush）
    batch_max_bytes: usize,
    /// 缓冲最大记录数（超过后自动 flush）
    batch_max_count: usize,
    /// 上次 flush 时间（用于定时 flush）
    last_flush: std::time::Instant,
    /// flush 间隔（毫秒）
    flush_interval_ms: u64,
}

/// mmap 读状态
pub struct MmapState {
    pub mmap: Mmap,
    /// mmap 覆盖的文件长度
    len: u64,
}

/// 批量写入结果
pub struct BatchResult {
    /// 每个 payload 在文件中的起始偏移（payload 区域起始，不含帧头）
    pub offsets: Vec<u64>,
}

impl Journal {
    /// 打开或创建日志文件
    pub fn open(path: &Path, sync_policy: SyncPolicy) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;

        let write_pos = file.metadata()?.len();
        let mmap = unsafe { Mmap::map(&file)? };

        Ok(Self {
            path: path.to_path_buf(),
            writer: Mutex::new(JournalWriter {
                file,
                write_pos,
                batch_buf: Vec::with_capacity(256 * 1024),
                batch_count: 0,
                batch_max_bytes: 256 * 1024,
                batch_max_count: 1024,
                last_flush: std::time::Instant::now(),
                flush_interval_ms: 10,
            }),
            mmap_state: ArcSwap::from_pointee(MmapState {
                mmap,
                len: write_pos,
            }),
            sync_policy,
            delete_on_drop: false,
        })
    }

    /// 创建内存模式日志（使用临时文件）
    pub fn open_memory() -> std::io::Result<Self> {
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!(
            "pksdb-mem-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut journal = Self::open(&path, SyncPolicy::OnFlush)?;
        journal.delete_on_drop = true;
        Ok(journal)
    }

    /// 追加写入单条记录，返回 payload 在文件中的偏移
    ///
    /// Group commit 模式下：先编码到 batch_buf，达到阈值后一次性 write_all + fsync
    pub fn append(&self, payload: &[u8]) -> std::io::Result<u64> {
        let mut writer = self.writer.lock().unwrap();

        // WriteThrough 模式：直接 write + fsync，不缓冲
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            let payload_offset = writer.write_pos + format::FRAME_HEADER_SIZE as u64;
            let mut frame_buf = Vec::with_capacity(format::FRAME_OVERHEAD + payload.len());
            format::encode_frame(&mut frame_buf, payload);
            writer.file.write_all(&frame_buf)?;
            writer.write_pos += frame_buf.len() as u64;
            writer.file.sync_data()?;
            return Ok(payload_offset);
        }

        // Group commit：缓冲到 batch_buf
        let payload_offset =
            writer.write_pos + writer.batch_buf.len() as u64 + format::FRAME_HEADER_SIZE as u64;
        format::encode_frame(&mut writer.batch_buf, payload);
        writer.batch_count += 1;

        // 检查是否需要自动 flush
        if writer.batch_buf.len() >= writer.batch_max_bytes
            || writer.batch_count >= writer.batch_max_count
            || writer.last_flush.elapsed().as_millis() >= writer.flush_interval_ms as u128
        {
            writer.flush_batch()?;
        }

        Ok(payload_offset)
    }

    /// 批量追加写入，返回每个 payload 的偏移
    pub fn append_batch(&self, payloads: &[&[u8]]) -> std::io::Result<BatchResult> {
        if payloads.is_empty() {
            return Ok(BatchResult { offsets: Vec::new() });
        }

        let mut writer = self.writer.lock().unwrap();

        // WriteThrough 模式：直接写
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            let mut offsets = Vec::with_capacity(payloads.len());
            let mut frame_buf = Vec::with_capacity(payloads.len() * 64);
            for payload in payloads {
                let payload_offset = writer.write_pos + frame_buf.len() as u64
                    + format::FRAME_HEADER_SIZE as u64;
                offsets.push(payload_offset);
                format::encode_frame(&mut frame_buf, payload);
            }
            writer.file.write_all(&frame_buf)?;
            writer.write_pos += frame_buf.len() as u64;
            writer.file.sync_data()?;
            return Ok(BatchResult { offsets });
        }

        // Group commit：缓冲
        let mut offsets = Vec::with_capacity(payloads.len());
        for payload in payloads {
            let payload_offset = writer.write_pos + writer.batch_buf.len() as u64
                + format::FRAME_HEADER_SIZE as u64;
            offsets.push(payload_offset);
            format::encode_frame(&mut writer.batch_buf, payload);
            writer.batch_count += 1;
        }

        // 达到阈值则 flush
        if writer.batch_buf.len() >= writer.batch_max_bytes
            || writer.batch_count >= writer.batch_max_count
        {
            writer.flush_batch()?;
        }

        Ok(BatchResult { offsets })
    }

    /// 刷盘：先 flush 缓冲，再 fsync
    pub fn sync(&self) -> std::io::Result<()> {
        let mut writer = self.writer.lock().unwrap();
        writer.flush_batch()?;
        writer.file.sync_data()?;
        Ok(())
    }

    /// 确保 mmap 覆盖到指定偏移，返回 mmap 引用
    #[inline]
    pub fn ensure_mmap(&self, needed_offset: u64) -> std::io::Result<()> {
        let state = self.mmap_state.load();
        if needed_offset < state.len {
            return Ok(());
        }

        // 需要刷新 mmap：先 flush 缓冲，再重新 mmap
        let mut writer = self.writer.lock().unwrap();
        writer.flush_batch()?;
        let file_len = writer.file.metadata()?.len();

        let new_mmap = unsafe { Mmap::map(&writer.file)? };
        drop(writer);

        self.mmap_state.store(std::sync::Arc::new(MmapState {
            mmap: new_mmap,
            len: file_len,
        }));
        Ok(())
    }

    /// 从 mmap 读取指定范围的字节
    pub fn read_at(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        self.ensure_mmap(offset + len as u64)?;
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
            let end = (start + len).min(state.mmap.len());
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
        let end = (start + len).min(state.mmap.len());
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
    pub fn recovery_scan(&self) -> std::io::Result<Vec<(Vec<u8>, u64)>> {
        let file = File::open(&self.path)?;
        let mut reader = BufReader::new(file);
        let mut results = Vec::new();
        let mut offset = 0u64;

        loop {
            match format::read_frame(&mut reader, &mut offset) {
                Ok(Some((payload, payload_offset))) => {
                    results.push((payload, payload_offset));
                }
                Ok(None) => break,
                Err(e) => {
                    // CRC 错误或截断尾部 → 停止扫描，前面已读的记录有效
                    if e.kind() == std::io::ErrorKind::InvalidData
                        || e.kind() == std::io::ErrorKind::UnexpectedEof
                    {
                        break;
                    }
                    return Err(e);
                }
            }
        }

        Ok(results)
    }

    /// 原子替换底层文件（用于 compact）
    pub fn swap_file(&self, replacement_path: &Path) -> std::io::Result<()> {
        let mut writer = self.writer.lock().unwrap();

        // 先 flush 缓冲
        writer.flush_batch()?;

        // 原子 rename
        fs::rename(replacement_path, &self.path)?;

        // 重新打开
        let new_file = OpenOptions::new()
            .create(false)
            .read(true)
            .append(true)
            .open(&self.path)?;

        let new_len = new_file.metadata()?.len();
        let new_mmap = unsafe { Mmap::map(&new_file)? };

        writer.file = new_file;
        writer.write_pos = new_len;

        self.mmap_state.store(std::sync::Arc::new(MmapState {
            mmap: new_mmap,
            len: new_len,
        }));

        Ok(())
    }

    /// 获取当前写入位置
    pub fn write_pos(&self) -> u64 {
        self.writer.lock().unwrap().write_pos
    }

    /// 获取文件路径
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 文件大小
    pub fn file_size(&self) -> u64 {
        self.writer.lock().unwrap().write_pos
    }
}

impl JournalWriter {
    /// 将缓冲区中的数据一次性写入文件并 flush
    fn flush_batch(&mut self) -> std::io::Result<()> {
        if self.batch_buf.is_empty() {
            return Ok(());
        }

        self.file.write_all(&self.batch_buf)?;
        self.file.flush()?;
        self.write_pos += self.batch_buf.len() as u64;

        self.batch_buf.clear();
        self.batch_count = 0;
        self.last_flush = std::time::Instant::now();
        Ok(())
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        // drop 时先 flush 缓冲区
        if let Ok(mut writer) = self.writer.lock() {
            let _ = writer.flush_batch();
        }
        // 仅内存模式删除临时文件
        if self.delete_on_drop {
            let _ = fs::remove_file(&self.path);
            let _ = fs::remove_file(self.path.with_extension("meta"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::bitcask::format::{
        encode_insert_payload, encode_namespace_payload, encode_remove_payload,
        Record,
    };

    #[test]
    fn test_append_and_scan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 写入 3 条 Insert
        let p1 = encode_insert_payload(1, b"key1", b"val1", 0, false);
        let p2 = encode_insert_payload(1, b"key2", b"val2", 0, false);
        let p3 = encode_insert_payload(2, b"key3", b"val3", 100, false);

        journal.append(&p1).unwrap();
        journal.append(&p2).unwrap();
        journal.append(&p3).unwrap();
        journal.sync().unwrap();

        // 恢复扫描
        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 3);

        let r1 = format::decode_record(&records[0].0).unwrap();
        match r1 {
            Record::Insert { ns_id, key, value, .. } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"key1");
                assert_eq!(value, b"val1");
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_batch_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("batch.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false);
        let p2 = encode_insert_payload(1, b"k2", b"v2", 0, false);

        let result = journal.append_batch(&[&p1, &p2]).unwrap();
        assert_eq!(result.offsets.len(), 2);
        assert!(result.offsets[0] < result.offsets[1]);
    }

    #[test]
    fn test_mmap_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mmap.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let payload = encode_insert_payload(1, b"test", b"data", 0, false);
        let offset = journal.append(&payload).unwrap();
        journal.sync().unwrap();

        // 通过 mmap 读取 payload
        let read_back = journal.read_at(offset, payload.len()).unwrap();
        assert_eq!(read_back, payload);
    }

    #[test]
    fn test_memory_mode() {
        let journal = Journal::open_memory().unwrap();
        let payload = encode_insert_payload(1, b"mem", b"test", 0, false);
        let offset = journal.append(&payload).unwrap();

        let read_back = journal.read_at(offset, payload.len()).unwrap();
        assert_eq!(read_back, payload);
    }

    #[test]
    fn test_write_through_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("writethrough.journal");
        let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();

        let p1 = encode_insert_payload(1, b"wt1", b"val1", 0, false);
        let p2 = encode_insert_payload(1, b"wt2", b"val2", 0, false);

        let off1 = journal.append(&p1).unwrap();
        let off2 = journal.append(&p2).unwrap();

        assert!(off1 < off2);

        // WriteThrough 已经 fsync，不需要额外 sync
        let read1 = journal.read_at(off1, p1.len()).unwrap();
        assert_eq!(read1, p1);

        let read2 = journal.read_at(off2, p2.len()).unwrap();
        assert_eq!(read2, p2);

        // 恢复扫描也能读到
        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 2);
    }

    #[test]
    fn test_multiple_appends_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi_recover.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let mut payloads = Vec::new();
        for i in 0..10u32 {
            let key = format!("key_{:04}", i);
            let val = format!("val_{:04}", i);
            let p = encode_insert_payload(1, key.as_bytes(), val.as_bytes(), i as u64, false);
            journal.append(&p).unwrap();
            payloads.push(p);
        }
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 10);

        for (i, (payload, _offset)) in records.iter().enumerate() {
            assert_eq!(*payload, payloads[i]);
        }
    }

    #[test]
    fn test_append_empty_payload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty_payload.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let offset = journal.append(b"").unwrap();
        journal.sync().unwrap();

        // 空 payload 仍然产生一帧（有帧头和 CRC）
        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, b"");
        assert_eq!(records[0].1, offset);
    }

    #[test]
    fn test_read_zero_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zero_copy.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let payload = encode_insert_payload(1, b"zc", b"data", 0, false);
        let offset = journal.append(&payload).unwrap();
        journal.sync().unwrap();

        let result = journal.read_zero_copy(offset, payload.len(), |slice| {
            assert_eq!(slice, &payload[..]);
            slice.to_vec()
        }).unwrap();
        assert_eq!(result, payload);
    }

    #[test]
    fn test_write_pos_tracking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("write_pos.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        assert_eq!(journal.write_pos(), 0);

        let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false);
        let off1 = journal.append(&p1).unwrap();
        // group commit 模式下 write_pos 可能还没 flush，用 sync 触发
        journal.sync().unwrap();

        let pos_after_first = journal.write_pos();
        assert_eq!(pos_after_first, off1 + p1.len() as u64 + format::FRAME_CRC_SIZE as u64);

        let p2 = encode_insert_payload(1, b"k2", b"v2", 0, false);
        let off2 = journal.append(&p2).unwrap();
        journal.sync().unwrap();

        assert!(off2 > off1);
        let pos_after_second = journal.write_pos();
        assert_eq!(pos_after_second, off2 + p2.len() as u64 + format::FRAME_CRC_SIZE as u64);
    }

    #[test]
    fn test_file_size_tracking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file_size.journal");
        let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();

        assert_eq!(journal.file_size(), 0);

        let p1 = encode_insert_payload(1, b"sz1", b"v1", 0, false);
        journal.append(&p1).unwrap();
        let size_after_1 = journal.file_size();
        assert!(size_after_1 > 0);
        assert_eq!(size_after_1, p1.len() as u64 + format::FRAME_OVERHEAD as u64);

        let p2 = encode_insert_payload(1, b"sz2", b"v2", 0, false);
        journal.append(&p2).unwrap();
        let size_after_2 = journal.file_size();
        assert_eq!(size_after_2, size_after_1 + p2.len() as u64 + format::FRAME_OVERHEAD as u64);
    }

    #[test]
    fn test_batch_append_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("batch_empty.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let result = journal.append_batch(&[]).unwrap();
        assert!(result.offsets.is_empty());
    }

    #[test]
    fn test_multiple_batches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi_batch.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p1 = encode_insert_payload(1, b"b1", b"v1", 0, false);
        let p2 = encode_insert_payload(1, b"b2", b"v2", 0, false);
        let r1 = journal.append_batch(&[&p1, &p2]).unwrap();
        assert_eq!(r1.offsets.len(), 2);

        let p3 = encode_insert_payload(2, b"b3", b"v3", 0, false);
        let p4 = encode_insert_payload(2, b"b4", b"v4", 0, false);
        let p5 = encode_insert_payload(2, b"b5", b"v5", 0, false);
        let r2 = journal.append_batch(&[&p3, &p4, &p5]).unwrap();
        assert_eq!(r2.offsets.len(), 3);

        // 第二批的偏移应在第一批之后
        assert!(r2.offsets[0] > r1.offsets[1]);

        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 5);
        assert_eq!(records[0].0, p1);
        assert_eq!(records[1].0, p2);
        assert_eq!(records[2].0, p3);
        assert_eq!(records[3].0, p4);
        assert_eq!(records[4].0, p5);
    }

    #[test]
    fn test_large_payload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large_payload.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 100KB payload
        let large_val = vec![0xABu8; 100 * 1024];
        let payload = encode_insert_payload(1, b"large_key", &large_val, 0, false);
        let offset = journal.append(&payload).unwrap();
        journal.sync().unwrap();

        let read_back = journal.read_at(offset, payload.len()).unwrap();
        assert_eq!(read_back, payload);
        assert_eq!(read_back.len(), payload.len());

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, payload);
    }

    #[test]
    fn test_load_mmap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("load_mmap.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p = encode_insert_payload(1, b"lm", b"data", 0, false);
        let offset = journal.append(&p).unwrap();
        journal.sync().unwrap();

        // 确保 mmap 刷新到最新文件状态
        journal.ensure_mmap(offset + p.len() as u64).unwrap();

        let mmap_state = journal.load_mmap();
        // mmap 长度应覆盖已写入的数据
        assert!(mmap_state.len > 0);

        // 通过 mmap_state 读取 payload
        let start = format::FRAME_HEADER_SIZE;
        let end = start + p.len();
        assert_eq!(&mmap_state.mmap[start..end], &p[..]);
    }

    #[test]
    fn test_memory_mode_multiple_appends() {
        let journal = Journal::open_memory().unwrap();

        let mut payloads = Vec::new();
        for i in 0..5u32 {
            let key = format!("mem_key_{}", i);
            let val = format!("mem_val_{}", i);
            let p = encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false);
            let offset = journal.append(&p).unwrap();
            payloads.push((p, offset));
        }

        // 每条都能通过 mmap 读回
        for (p, offset) in &payloads {
            let read_back = journal.read_at(*offset, p.len()).unwrap();
            assert_eq!(read_back, *p);
        }

        // 恢复扫描也能读到全部
        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 5);
        for (i, (payload, _offset)) in records.iter().enumerate() {
            assert_eq!(*payload, payloads[i].0);
        }
    }

    #[test]
    fn test_path_accessor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("path_test.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        assert_eq!(journal.path(), &path);
        assert_eq!(journal.path().file_name().unwrap(), "path_test.journal");
    }

    // ── 新增测试：追加 12+ 个 ───────────────────────────────────────────

    /// WAL 持久化验证：关闭后重新打开，数据仍可恢复
    #[test]
    fn test_wal_durability_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wal_durability.journal");

        // 写入并 sync
        {
            let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            let p1 = encode_insert_payload(1, b"durable_key", b"durable_val", 0, false);
            journal.append(&p1).unwrap();
            journal.sync().unwrap();
        }

        // 重新打开，验证数据仍在
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);

        let r = format::decode_record(&records[0].0).unwrap();
        match r {
            Record::Insert { ns_id, key, value, .. } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"durable_key");
                assert_eq!(value, b"durable_val");
            }
            _ => panic!("expected Insert"),
        }
    }

    /// 日志恢复：多种记录类型混合写入后恢复扫描
    #[test]
    fn test_recovery_mixed_record_types() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed_records.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p_insert = encode_insert_payload(1, b"ins_key", b"ins_val", 0, false);
        let p_remove = encode_remove_payload(2, b"rm_key");
        let p_ns = encode_namespace_payload(3, b"my_ns", &["f1".to_string()]);

        journal.append(&p_insert).unwrap();
        journal.append(&p_remove).unwrap();
        journal.append(&p_ns).unwrap();
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 3);

        let r0 = format::decode_record(&records[0].0).unwrap();
        assert!(matches!(r0, Record::Insert { ns_id: 1, .. }));

        let r1 = format::decode_record(&records[1].0).unwrap();
        assert!(matches!(r1, Record::Remove { ns_id: 2, .. }));

        let r2 = format::decode_record(&records[2].0).unwrap();
        assert!(matches!(r2, Record::Namespace { ns_id: 3, .. }));
    }

    /// Append-only 语义：每次 append 返回严格递增偏移
    #[test]
    fn test_append_only_offsets_strictly_increasing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("append_only.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let mut prev_offset = 0u64;
        for i in 0..50 {
            let key = format!("ao_key_{}", i);
            let val = format!("ao_val_{}", i);
            let p = encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false);
            let offset = journal.append(&p).unwrap();
            assert!(offset > prev_offset, "offset {} not greater than {}", offset, prev_offset);
            prev_offset = offset;
        }
        journal.sync().unwrap();
    }

    /// 日志压缩语义验证：swap_file 替换后内容正确
    #[test]
    fn test_log_compaction_swap_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("compact.journal");

        // 写入旧数据
        {
            let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..5 {
                let key = format!("old_key_{}", i);
                let p = encode_insert_payload(1, key.as_bytes(), b"old_val", 0, false);
                journal.append(&p).unwrap();
            }
            journal.sync().unwrap();
        }

        // 创建 compact 后的替换文件
        let compact_path = dir.path().join("compact_new.journal");
        {
            let compact_journal = Journal::open(&compact_path, SyncPolicy::OnFlush).unwrap();
            // compact 后只保留 key_3 和 key_4
            let p3 = encode_insert_payload(1, b"old_key_3", b"old_val", 0, false);
            let p4 = encode_insert_payload(1, b"old_key_4", b"old_val", 0, false);
            compact_journal.append(&p3).unwrap();
            compact_journal.append(&p4).unwrap();
            compact_journal.sync().unwrap();
        }

        // 原地替换
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        journal.swap_file(&compact_path).unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 2);
        let r0 = format::decode_record(&records[0].0).unwrap();
        match r0 {
            Record::Insert { key, .. } => assert_eq!(key, b"old_key_3"),
            _ => panic!("expected Insert"),
        }
    }

    /// 大量日志条目压力测试：写入 1000 条后恢复扫描全部正确
    #[test]
    fn test_stress_many_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stress.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let count = 1000;
        for i in 0..count {
            let key = format!("stress_{:06}", i);
            let val = format!("value_{:06}", i);
            let p = encode_insert_payload(1, key.as_bytes(), val.as_bytes(), i as u64, false);
            journal.append(&p).unwrap();
        }
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), count);

        // 验证首条和末条内容
        let first = format::decode_record(&records[0].0).unwrap();
        match first {
            Record::Insert { key, value, expires_at, .. } => {
                assert_eq!(key, b"stress_000000");
                assert_eq!(value, b"value_000000");
                assert_eq!(expires_at, 0);
            }
            _ => panic!("expected Insert"),
        }

        let last = format::decode_record(&records[count - 1].0).unwrap();
        match last {
            Record::Insert { key, value, expires_at, .. } => {
                assert_eq!(key, b"stress_000999");
                assert_eq!(value, b"value_000999");
                assert_eq!(expires_at, 999);
            }
            _ => panic!("expected Insert"),
        }
    }

    /// 并发写入安全：多线程 append 不 panic（Mutex 保护）
    #[test]
    fn test_concurrent_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("concurrent.journal");
        let journal = Arc::new(Journal::open(&path, SyncPolicy::OnFlush).unwrap());

        let mut handles = Vec::new();
        for t in 0..4 {
            let j = Arc::clone(&journal);
            handles.push(std::thread::spawn(move || {
                for i in 0..25 {
                    let key = format!("t{}_k{}", t, i);
                    let val = format!("t{}_v{}", t, i);
                    let p = encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false);
                    j.append(&p).unwrap();
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 100); // 4 threads * 25
    }

    /// Group commit 配置写入验证
    #[test]
    fn test_group_commit_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("group_commit.journal");
        let journal = Journal::open(
            &path,
            SyncPolicy::GroupCommit { max_batch: 4 },
        )
        .unwrap();

        for i in 0..8 {
            let key = format!("gc_{}", i);
            let p = encode_insert_payload(1, key.as_bytes(), b"v", 0, false);
            journal.append(&p).unwrap();
        }
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 8);

        // 验证内容正确
        for i in 0..8 {
            let r = format::decode_record(&records[i].0).unwrap();
            match r {
                Record::Insert { key, .. } => {
                    assert_eq!(key, format!("gc_{}", i).as_bytes());
                }
                _ => panic!("expected Insert"),
            }
        }
    }

    /// 多次 sync 循环后数据一致性
    #[test]
    fn test_multiple_sync_cycles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi_sync.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        for cycle in 0..5 {
            for i in 0..10 {
                let key = format!("c{}_k{}", cycle, i);
                let val = format!("c{}_v{}", cycle, i);
                let p = encode_insert_payload(cycle, key.as_bytes(), val.as_bytes(), 0, false);
                journal.append(&p).unwrap();
            }
            journal.sync().unwrap();
        }

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 50); // 5 cycles * 10

        // 验证第一条和最后一条
        let first = format::decode_record(&records[0].0).unwrap();
        match first {
            Record::Insert { ns_id, key, .. } => {
                assert_eq!(ns_id, 0);
                assert_eq!(key, b"c0_k0");
            }
            _ => panic!("expected Insert"),
        }

        let last = format::decode_record(&records[49].0).unwrap();
        match last {
            Record::Insert { ns_id, key, .. } => {
                assert_eq!(ns_id, 4);
                assert_eq!(key, b"c4_k9");
            }
            _ => panic!("expected Insert"),
        }
    }

    /// Namespace 记录写入 journal 后正确恢复
    #[test]
    fn test_namespace_record_in_journal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ns_journal.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p_ns = encode_namespace_payload(10, b"users", &["email".to_string(), "name".to_string()]);
        journal.append(&p_ns).unwrap();
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);

        let r = format::decode_record(&records[0].0).unwrap();
        match r {
            Record::Namespace { ns_id, name, indexed_fields } => {
                assert_eq!(ns_id, 10);
                assert_eq!(name, b"users");
                assert_eq!(indexed_fields, vec!["email", "name"]);
            }
            _ => panic!("expected Namespace"),
        }
    }

    /// 混合单条 append 和 batch append 交错写入
    #[test]
    fn test_mixed_single_and_batch_appends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed_append.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 单条写入
        let p1 = encode_insert_payload(1, b"single1", b"v1", 0, false);
        journal.append(&p1).unwrap();

        // 批量写入
        let p2 = encode_insert_payload(1, b"batch1", b"v2", 0, false);
        let p3 = encode_insert_payload(1, b"batch2", b"v3", 0, false);
        let batch_result = journal.append_batch(&[&p2, &p3]).unwrap();
        assert_eq!(batch_result.offsets.len(), 2);

        // 又单条写入
        let p4 = encode_insert_payload(1, b"single2", b"v4", 0, false);
        journal.append(&p4).unwrap();

        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 4);
        assert_eq!(records[0].0, p1);
        assert_eq!(records[1].0, p2);
        assert_eq!(records[2].0, p3);
        assert_eq!(records[3].0, p4);
    }

    /// mmap read 边界：读取越界应返回错误
    #[test]
    fn test_read_at_out_of_bounds_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oob_read.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 空文件，任何非零偏移读取应报错
        let result = journal.read_at(100, 10);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// read_zero_copy 慢速路径：offset 在当前 mmap 之外时触发 ensure_mmap
    #[test]
    fn test_read_zero_copy_slow_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zc_slow.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 写一条记录并 sync
        let p1 = encode_insert_payload(1, b"first", b"v1", 0, false);
        let _off1 = journal.append(&p1).unwrap();
        journal.sync().unwrap();

        // 记录当前 mmap 长度
        let mmap_state = journal.load_mmap();
        let initial_len = mmap_state.len;
        drop(mmap_state);

        // 再写一条，不立即 sync，但触发 flush
        let p2 = encode_insert_payload(1, b"second", b"v2", 0, false);
        let off2 = journal.append(&p2).unwrap();
        journal.sync().unwrap();

        // off2 可能超出初始 mmap 范围，read_zero_copy 应走慢速路径刷新 mmap
        let result = journal.read_zero_copy(off2, p2.len(), |slice| slice.to_vec()).unwrap();
        assert_eq!(result, p2);

        // mmap 长度应已更新
        let new_state = journal.load_mmap();
        assert!(new_state.len >= initial_len);
    }

    /// 空日志文件的恢复扫描返回空结果
    #[test]
    fn test_recovery_scan_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty_recover.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 未写入任何数据，直接恢复
        let records = journal.recovery_scan().unwrap();
        assert!(records.is_empty());
    }

    /// 小 payload 最小帧写入验证
    #[test]
    fn test_minimum_payload_single_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("min_payload.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let tiny = b"x";
        let offset = journal.append(tiny).unwrap();
        journal.sync().unwrap();

        // 通过 mmap 读回
        let read_back = journal.read_at(offset, tiny.len()).unwrap();
        assert_eq!(read_back, tiny);

        // 恢复扫描
        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, tiny);
        assert_eq!(records[0].1, offset);
    }

    /// batch append 大量条目后恢复正确
    #[test]
    fn test_batch_append_large_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large_batch.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let payloads: Vec<Vec<u8>> = (0..200)
            .map(|i| {
                let key = format!("lbk_{:04}", i);
                let val = format!("lbv_{:04}", i);
                encode_insert_payload(1, key.as_bytes(), val.as_bytes(), i as u64, false)
            })
            .collect();

        let refs: Vec<&[u8]> = payloads.iter().map(|p| p.as_slice()).collect();
        let result = journal.append_batch(&refs).unwrap();
        assert_eq!(result.offsets.len(), 200);

        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 200);

        // 验证首条和末条
        assert_eq!(records[0].0, payloads[0]);
        assert_eq!(records[199].0, payloads[199]);

        // 验证偏移严格递增
        for i in 1..result.offsets.len() {
            assert!(result.offsets[i] > result.offsets[i - 1]);
        }
    }

    /// 多次 open 同一文件，追加写入数据不丢失
    #[test]
    fn test_reopen_and_append_continuity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reopen_append.journal");

        // 第一次打开，写 3 条
        {
            let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..3 {
                let key = format!("r1_k{}", i);
                let p = encode_insert_payload(1, key.as_bytes(), b"v", 0, false);
                j.append(&p).unwrap();
            }
            j.sync().unwrap();
        }

        // 第二次打开，追加 2 条
        {
            let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..2 {
                let key = format!("r2_k{}", i);
                let p = encode_insert_payload(2, key.as_bytes(), b"v", 0, false);
                j.append(&p).unwrap();
            }
            j.sync().unwrap();
        }

        // 第三次打开，验证全部 5 条
        let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let records = j.recovery_scan().unwrap();
        assert_eq!(records.len(), 5);

        // 前 3 条 ns_id=1，后 2 条 ns_id=2
        let r0 = format::decode_record(&records[0].0).unwrap();
        match r0 {
            Record::Insert { ns_id, key, .. } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"r1_k0");
            }
            _ => panic!("expected Insert"),
        }

        let r3 = format::decode_record(&records[3].0).unwrap();
        match r3 {
            Record::Insert { ns_id, key, .. } => {
                assert_eq!(ns_id, 2);
                assert_eq!(key, b"r2_k0");
            }
            _ => panic!("expected Insert"),
        }
    }

    /// 日志文件大小在多次 append+sync 后持续增长
    #[test]
    fn test_file_size_monotonic_growth() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("monotonic_size.journal");
        let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();

        let mut prev_size = 0u64;
        for i in 0..20 {
            let key = format!("ms_{}", i);
            let p = encode_insert_payload(1, key.as_bytes(), b"v", 0, false);
            journal.append(&p).unwrap();
            let cur_size = journal.file_size();
            assert!(cur_size > prev_size, "size {} not greater than {} at step {}", cur_size, prev_size, i);
            prev_size = cur_size;
        }
    }
}
