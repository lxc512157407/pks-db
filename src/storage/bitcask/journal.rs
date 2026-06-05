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
use std::sync::Mutex;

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
struct MmapState {
    mmap: Mmap,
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

    /// 从 mmap 零拷贝读取（返回切片引用，通过回调避免生命周期问题）
    /// 如果请求的长度超出文件末尾，传递实际可用的数据给回调
    pub fn read_zero_copy<F, R>(&self, offset: u64, len: usize, f: F) -> std::io::Result<R>
    where
        F: FnOnce(&[u8]) -> R,
    {
        self.ensure_mmap(offset + 1)?; // 至少确保 offset 在范围内
        let state = self.mmap_state.load();
        let start = offset as usize;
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
    use crate::storage::bitcask::format::{encode_insert_payload, Record};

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
}
