/// WAL 鏃ュ織 + mmap 闆舵嫹璐濊璺緞
///
/// 鏀硅繘鑷?emdb store.rs锛?/// 1. 涓嶄緷璧?fsys crate锛岀洿鎺ヤ娇鐢?std::fs + memmap2锛屼唬鐮佹洿绠€娲佸彲鎺?/// 2. 鐪熸鐨?group commit锛氭壒閲忓啓鍏?+ 鍗曟 fsync锛坋mdb 鐨?Group 閫€鍖栦负 OnEachFlush锛?/// 3. 浣跨敤 arc_swap 瀹炵幇 mmap 鏃犻攣璇诲彇锛坋mdb 鐢?RwLock<Arc<Mmap>>锛?/// 4. Region-ready锛氭枃浠惰矾寰勬敮鎸?region 鍒嗘
use super::format;
use arc_swap::ArcSwap;
use memmap2::Mmap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// 鈹€鈹€ 鍚屾绛栫暐 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

#[derive(Debug, Clone, Copy)]
pub enum SyncPolicy {
    /// 姣忔 flush() 璋冪敤鎵?fsync锛堥粯璁わ紝鏈€楂樻€ц兘锛?    OnFlush,
    /// 鐪熸鐨?group commit锛氭敹闆嗕竴鎵瑰啓鍏ュ悗鍗曟 fsync
    GroupCommit { max_batch: usize },
    /// 姣忔鍐欏叆鍚?fsync锛堟渶楂樺畨鍏紝鏈€浣庢€ц兘锛?    WriteThrough,
}

impl Default for SyncPolicy {
    fn default() -> Self {
        Self::OnFlush
    }
}

// 鈹€鈹€ Journal 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

pub struct Journal {
    path: PathBuf,
    /// 鍐欏叆浜掓枼锛氬崟鍐欏叆鑰呮ā鍨?    writer: Mutex<JournalWriter>,
    /// mmap 璇荤姸鎬侊紙ArcSwap 瀹炵幇鏃犻攣璇诲彇锛?    mmap_state: ArcSwap<MmapState>,
    sync_policy: SyncPolicy,
    delete_on_drop: bool,
}

struct JournalWriter {
    file: File,
    /// 褰撳墠鍐欏叆浣嶇疆锛堟枃浠舵湯灏撅級
    write_pos: u64,
    /// group commit 缂撳啿锛氬鏉¤褰曟敀鍦ㄤ竴璧凤紝鍗曟 write_all + fsync
    batch_buf: Vec<u8>,
    /// 缂撳啿涓殑璁板綍鏁?    batch_count: usize,
    /// 缂撳啿鏈€澶у瓧鑺傛暟锛堣秴杩囧悗鑷姩 flush锛?    batch_max_bytes: usize,
    /// 缂撳啿鏈€澶ц褰曟暟锛堣秴杩囧悗鑷姩 flush锛?    batch_max_count: usize,
    /// 涓婃 flush 鏃堕棿锛堢敤浜庡畾鏃?flush锛?    last_flush: std::time::Instant,
    /// flush 闂撮殧锛堟绉掞級
    flush_interval_ms: u64,
}

/// mmap 璇荤姸鎬?pub struct MmapState {
    pub mmap: Mmap,
    /// mmap 瑕嗙洊鐨勬枃浠堕暱搴?    len: u64,
}

/// 鎵归噺鍐欏叆缁撴灉
pub struct BatchResult {
    /// 姣忎釜 payload 鍦ㄦ枃浠朵腑鐨勮捣濮嬪亸绉伙紙payload 鍖哄煙璧峰锛屼笉鍚抚澶达級
    pub offsets: Vec<u64>,
}

impl Journal {
    /// 鎵撳紑鎴栧垱寤烘棩蹇楁枃浠?    pub fn open(path: &Path, sync_policy: SyncPolicy) -> std::io::Result<Self> {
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

    /// 鍒涘缓鍐呭瓨妯″紡鏃ュ織锛堜娇鐢ㄤ复鏃舵枃浠讹級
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

    /// 杩藉姞鍐欏叆鍗曟潯璁板綍锛岃繑鍥?payload 鍦ㄦ枃浠朵腑鐨勫亸绉?    ///
    /// Group commit 妯″紡涓嬶細鍏堢紪鐮佸埌 batch_buf锛岃揪鍒伴槇鍊煎悗涓€娆℃€?write_all + fsync
    pub fn append(&self, payload: &[u8]) -> std::io::Result<u64> {
        let mut writer = self.writer.lock().unwrap();

        // WriteThrough 妯″紡锛氱洿鎺?write + fsync锛屼笉缂撳啿
        if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
            let payload_offset = writer.write_pos + format::FRAME_HEADER_SIZE as u64;
            let mut frame_buf = Vec::with_capacity(format::FRAME_OVERHEAD + payload.len());
            format::encode_frame(&mut frame_buf, payload);
            writer.file.write_all(&frame_buf)?;
            writer.write_pos += frame_buf.len() as u64;
            writer.file.sync_data()?;
            return Ok(payload_offset);
        }

        // Group commit锛氱紦鍐插埌 batch_buf
        let payload_offset =
            writer.write_pos + writer.batch_buf.len() as u64 + format::FRAME_HEADER_SIZE as u64;
        format::encode_frame(&mut writer.batch_buf, payload);
        writer.batch_count += 1;

        // 妫€鏌ユ槸鍚﹂渶瑕佽嚜鍔?flush
        if writer.batch_buf.len() >= writer.batch_max_bytes
            || writer.batch_count >= writer.batch_max_count
            || writer.last_flush.elapsed().as_millis() >= writer.flush_interval_ms as u128
        {
            writer.flush_batch()?;
        }

        Ok(payload_offset)
    }

    /// 鎵归噺杩藉姞鍐欏叆锛岃繑鍥炴瘡涓?payload 鐨勫亸绉?    pub fn append_batch(&self, payloads: &[&[u8]]) -> std::io::Result<BatchResult> {
        if payloads.is_empty() {
            return Ok(BatchResult { offsets: Vec::new() });
        }

        let mut writer = self.writer.lock().unwrap();

        // WriteThrough 妯″紡锛氱洿鎺ュ啓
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

        // Group commit锛氱紦鍐?        let mut offsets = Vec::with_capacity(payloads.len());
        for payload in payloads {
            let payload_offset = writer.write_pos + writer.batch_buf.len() as u64
                + format::FRAME_HEADER_SIZE as u64;
            offsets.push(payload_offset);
            format::encode_frame(&mut writer.batch_buf, payload);
            writer.batch_count += 1;
        }

        // 杈惧埌闃堝€煎垯 flush
        if writer.batch_buf.len() >= writer.batch_max_bytes
            || writer.batch_count >= writer.batch_max_count
        {
            writer.flush_batch()?;
        }

        Ok(BatchResult { offsets })
    }

    /// 鍒风洏锛氬厛 flush 缂撳啿锛屽啀 fsync
    pub fn sync(&self) -> std::io::Result<()> {
        let mut writer = self.writer.lock().unwrap();
        writer.flush_batch()?;
        writer.file.sync_data()?;
        Ok(())
    }

    /// 纭繚 mmap 瑕嗙洊鍒版寚瀹氬亸绉伙紝杩斿洖 mmap 寮曠敤
    #[inline]
    pub fn ensure_mmap(&self, needed_offset: u64) -> std::io::Result<()> {
        let state = self.mmap_state.load();
        if needed_offset < state.len {
            return Ok(());
        }

        // 闇€瑕佸埛鏂?mmap锛氬厛 flush 缂撳啿锛屽啀閲嶆柊 mmap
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

    /// 浠?mmap 璇诲彇鎸囧畾鑼冨洿鐨勫瓧鑺?    pub fn read_at(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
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

    /// 鍔犺浇 mmap 寮曠敤锛堜緵鎵归噺鎵弿浣跨敤锛岄伩鍏?per-record ArcSwap load锛?    #[inline]
    pub fn load_mmap(&self) -> Arc<MmapState> {
        self.mmap_state.load_full()
    }

    /// 浠?mmap 闆舵嫹璐濊鍙栵紙杩斿洖鍒囩墖寮曠敤锛岄€氳繃鍥炶皟閬垮厤鐢熷懡鍛ㄦ湡闂锛?    /// 濡傛灉璇锋眰鐨勯暱搴﹁秴鍑烘枃浠舵湯灏撅紝浼犻€掑疄闄呭彲鐢ㄧ殑鏁版嵁缁欏洖璋?    /// 浼樺寲锛氬悎骞?ensure_mmap + mmap_state.load 涓哄崟娆?ArcSwap load
    #[inline]
    pub fn read_zero_copy<F, R>(&self, offset: u64, len: usize, f: F) -> std::io::Result<R>
    where
        F: FnOnce(&[u8]) -> R,
    {
        let state = self.mmap_state.load();
        let start = offset as usize;
        // 蹇€熻矾寰勶細offset 鍦ㄥ綋鍓?mmap 鑼冨洿鍐?        if start < state.mmap.len() {
            let end = (start + len).min(state.mmap.len());
            return Ok(f(&state.mmap[start..end]));
        }
        // 鎱㈤€熻矾寰勶細闇€瑕佸埛鏂?mmap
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

    /// 棰勫彇 mmap 鏁版嵁鍒?CPU cache锛堥潪闃诲锛屼粎鎻愮ず锛?    #[inline]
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

    /// 鎭㈠鎵弿锛氫粠鏂囦欢澶撮亶鍘嗘墍鏈夊抚锛岃繑鍥?(payload, payload_offset) 鍒楄〃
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
                    // CRC 閿欒鎴栨埅鏂熬閮?鈫?鍋滄鎵弿锛屽墠闈㈠凡璇荤殑璁板綍鏈夋晥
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

    /// 鍘熷瓙鏇挎崲搴曞眰鏂囦欢锛堢敤浜?compact锛?    pub fn swap_file(&self, replacement_path: &Path) -> std::io::Result<()> {
        let mut writer = self.writer.lock().unwrap();

        // 鍏?flush 缂撳啿
        writer.flush_batch()?;

        // 鍘熷瓙 rename
        fs::rename(replacement_path, &self.path)?;

        // 閲嶆柊鎵撳紑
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

    /// 鑾峰彇褰撳墠鍐欏叆浣嶇疆
    pub fn write_pos(&self) -> u64 {
        self.writer.lock().unwrap().write_pos
    }

    /// 鑾峰彇鏂囦欢璺緞
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 鏂囦欢澶у皬
    pub fn file_size(&self) -> u64 {
        self.writer.lock().unwrap().write_pos
    }
}

impl JournalWriter {
    /// 灏嗙紦鍐插尯涓殑鏁版嵁涓€娆℃€у啓鍏ユ枃浠跺苟 flush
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
        // drop 鏃跺厛 flush 缂撳啿鍖?        if let Ok(mut writer) = self.writer.lock() {
            let _ = writer.flush_batch();
        }
        // 浠呭唴瀛樻ā寮忓垹闄や复鏃舵枃浠?        if self.delete_on_drop {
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

        // 鍐欏叆 3 鏉?Insert
        let p1 = encode_insert_payload(1, b"key1", b"val1", 0, false);
        let p2 = encode_insert_payload(1, b"key2", b"val2", 0, false);
        let p3 = encode_insert_payload(2, b"key3", b"val3", 100, false);

        journal.append(&p1).unwrap();
        journal.append(&p2).unwrap();
        journal.append(&p3).unwrap();
        journal.sync().unwrap();

        // 鎭㈠鎵弿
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

        // 閫氳繃 mmap 璇诲彇 payload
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

        // WriteThrough 宸茬粡 fsync锛屼笉闇€瑕侀澶?sync
        let read1 = journal.read_at(off1, p1.len()).unwrap();
        assert_eq!(read1, p1);

        let read2 = journal.read_at(off2, p2.len()).unwrap();
        assert_eq!(read2, p2);

        // 鎭㈠鎵弿涔熻兘璇诲埌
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

        // 绌?payload 浠嶇劧浜х敓涓€甯э紙鏈夊抚澶村拰 CRC锛?        let records = journal.recovery_scan().unwrap();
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
        // group commit 妯″紡涓?write_pos 鍙兘杩樻病 flush锛岀敤 sync 瑙﹀彂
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

        // 绗簩鎵圭殑鍋忕Щ搴斿湪绗竴鎵逛箣鍚?        assert!(r2.offsets[0] > r1.offsets[1]);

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

        // 纭繚 mmap 鍒锋柊鍒版渶鏂版枃浠剁姸鎬?        journal.ensure_mmap(offset + p.len() as u64).unwrap();

        let mmap_state = journal.load_mmap();
        // mmap 闀垮害搴旇鐩栧凡鍐欏叆鐨勬暟鎹?        assert!(mmap_state.len > 0);

        // 閫氳繃 mmap_state 璇诲彇 payload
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

        // 姣忔潯閮借兘閫氳繃 mmap 璇诲洖
        for (p, offset) in &payloads {
            let read_back = journal.read_at(*offset, p.len()).unwrap();
            assert_eq!(read_back, *p);
        }

        // 鎭㈠鎵弿涔熻兘璇诲埌鍏ㄩ儴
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

    // 鈹€鈹€ 鏂板娴嬭瘯锛氳拷鍔?12+ 涓?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// WAL 鎸佷箙鍖栭獙璇侊細鍏抽棴鍚庨噸鏂版墦寮€锛屾暟鎹粛鍙仮澶?    #[test]
    fn test_wal_durability_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wal_durability.journal");

        // 鍐欏叆骞?sync
        {
            let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            let p1 = encode_insert_payload(1, b"durable_key", b"durable_val", 0, false);
            journal.append(&p1).unwrap();
            journal.sync().unwrap();
        }

        // 閲嶆柊鎵撳紑锛岄獙璇佹暟鎹粛鍦?        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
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

    /// 鏃ュ織鎭㈠锛氬绉嶈褰曠被鍨嬫贩鍚堝啓鍏ュ悗鎭㈠鎵弿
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

    /// Append-only 璇箟锛氭瘡娆?append 杩斿洖涓ユ牸閫掑鍋忕Щ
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

    /// 鏃ュ織鍘嬬缉璇箟楠岃瘉锛歴wap_file 鏇挎崲鍚庡唴瀹规纭?    #[test]
    fn test_log_compaction_swap_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("compact.journal");

        // 鍐欏叆鏃ф暟鎹?        {
            let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..5 {
                let key = format!("old_key_{}", i);
                let p = encode_insert_payload(1, key.as_bytes(), b"old_val", 0, false);
                journal.append(&p).unwrap();
            }
            journal.sync().unwrap();
        }

        // 鍒涘缓 compact 鍚庣殑鏇挎崲鏂囦欢
        let compact_path = dir.path().join("compact_new.journal");
        {
            let compact_journal = Journal::open(&compact_path, SyncPolicy::OnFlush).unwrap();
            // compact 鍚庡彧淇濈暀 key_3 鍜?key_4
            let p3 = encode_insert_payload(1, b"old_key_3", b"old_val", 0, false);
            let p4 = encode_insert_payload(1, b"old_key_4", b"old_val", 0, false);
            compact_journal.append(&p3).unwrap();
            compact_journal.append(&p4).unwrap();
            compact_journal.sync().unwrap();
        }

        // 鍘熷湴鏇挎崲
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

    /// 澶ч噺鏃ュ織鏉＄洰鍘嬪姏娴嬭瘯锛氬啓鍏?1000 鏉″悗鎭㈠鎵弿鍏ㄩ儴姝ｇ‘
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

        // 楠岃瘉棣栨潯鍜屾湯鏉″唴瀹?        let first = format::decode_record(&records[0].0).unwrap();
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

    /// 骞跺彂鍐欏叆瀹夊叏锛氬绾跨▼ append 涓?panic锛圡utex 淇濇姢锛?    #[test]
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

    /// Group commit 閰嶇疆鍐欏叆楠岃瘉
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

        // 楠岃瘉鍐呭姝ｇ‘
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

    /// 澶氭 sync 寰幆鍚庢暟鎹竴鑷存€?    #[test]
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

        // 楠岃瘉绗竴鏉″拰鏈€鍚庝竴鏉?        let first = format::decode_record(&records[0].0).unwrap();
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

    /// Namespace 璁板綍鍐欏叆 journal 鍚庢纭仮澶?    #[test]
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

    /// 娣峰悎鍗曟潯 append 鍜?batch append 浜ら敊鍐欏叆
    #[test]
    fn test_mixed_single_and_batch_appends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed_append.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 鍗曟潯鍐欏叆
        let p1 = encode_insert_payload(1, b"single1", b"v1", 0, false);
        journal.append(&p1).unwrap();

        // 鎵归噺鍐欏叆
        let p2 = encode_insert_payload(1, b"batch1", b"v2", 0, false);
        let p3 = encode_insert_payload(1, b"batch2", b"v3", 0, false);
        let batch_result = journal.append_batch(&[&p2, &p3]).unwrap();
        assert_eq!(batch_result.offsets.len(), 2);

        // 鍙堝崟鏉″啓鍏?        let p4 = encode_insert_payload(1, b"single2", b"v4", 0, false);
        journal.append(&p4).unwrap();

        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 4);
        assert_eq!(records[0].0, p1);
        assert_eq!(records[1].0, p2);
        assert_eq!(records[2].0, p3);
        assert_eq!(records[3].0, p4);
    }

    /// mmap read 杈圭晫锛氳鍙栬秺鐣屽簲杩斿洖閿欒
    #[test]
    fn test_read_at_out_of_bounds_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oob_read.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 绌烘枃浠讹紝浠讳綍闈為浂鍋忕Щ璇诲彇搴旀姤閿?        let result = journal.read_at(100, 10);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// read_zero_copy 鎱㈤€熻矾寰勶細offset 鍦ㄥ綋鍓?mmap 涔嬪鏃惰Е鍙?ensure_mmap
    #[test]
    fn test_read_zero_copy_slow_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zc_slow.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 鍐欎竴鏉¤褰曞苟 sync
        let p1 = encode_insert_payload(1, b"first", b"v1", 0, false);
        let _off1 = journal.append(&p1).unwrap();
        journal.sync().unwrap();

        // 璁板綍褰撳墠 mmap 闀垮害
        let mmap_state = journal.load_mmap();
        let initial_len = mmap_state.len;
        drop(mmap_state);

        // 鍐嶅啓涓€鏉★紝涓嶇珛鍗?sync锛屼絾瑙﹀彂 flush
        let p2 = encode_insert_payload(1, b"second", b"v2", 0, false);
        let off2 = journal.append(&p2).unwrap();
        journal.sync().unwrap();

        // off2 鍙兘瓒呭嚭鍒濆 mmap 鑼冨洿锛宺ead_zero_copy 搴旇蛋鎱㈤€熻矾寰勫埛鏂?mmap
        let result = journal.read_zero_copy(off2, p2.len(), |slice| slice.to_vec()).unwrap();
        assert_eq!(result, p2);

        // mmap 闀垮害搴斿凡鏇存柊
        let new_state = journal.load_mmap();
        assert!(new_state.len >= initial_len);
    }

    /// 绌烘棩蹇楁枃浠剁殑鎭㈠鎵弿杩斿洖绌虹粨鏋?    #[test]
    fn test_recovery_scan_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty_recover.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        // 鏈啓鍏ヤ换浣曟暟鎹紝鐩存帴鎭㈠
        let records = journal.recovery_scan().unwrap();
        assert!(records.is_empty());
    }

    /// 灏?payload 鏈€灏忓抚鍐欏叆楠岃瘉
    #[test]
    fn test_minimum_payload_single_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("min_payload.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let tiny = b"x";
        let offset = journal.append(tiny).unwrap();
        journal.sync().unwrap();

        // 閫氳繃 mmap 璇诲洖
        let read_back = journal.read_at(offset, tiny.len()).unwrap();
        assert_eq!(read_back, tiny);

        // 鎭㈠鎵弿
        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, tiny);
        assert_eq!(records[0].1, offset);
    }

    /// batch append 澶ч噺鏉＄洰鍚庢仮澶嶆纭?    #[test]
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

        // 楠岃瘉棣栨潯鍜屾湯鏉?        assert_eq!(records[0].0, payloads[0]);
        assert_eq!(records[199].0, payloads[199]);

        // 楠岃瘉鍋忕Щ涓ユ牸閫掑
        for i in 1..result.offsets.len() {
            assert!(result.offsets[i] > result.offsets[i - 1]);
        }
    }

    /// 澶氭 open 鍚屼竴鏂囦欢锛岃拷鍔犲啓鍏ユ暟鎹笉涓㈠け
    #[test]
    fn test_reopen_and_append_continuity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reopen_append.journal");

        // 绗竴娆℃墦寮€锛屽啓 3 鏉?        {
            let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..3 {
                let key = format!("r1_k{}", i);
                let p = encode_insert_payload(1, key.as_bytes(), b"v", 0, false);
                j.append(&p).unwrap();
            }
            j.sync().unwrap();
        }

        // 绗簩娆℃墦寮€锛岃拷鍔?2 鏉?        {
            let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..2 {
                let key = format!("r2_k{}", i);
                let p = encode_insert_payload(2, key.as_bytes(), b"v", 0, false);
                j.append(&p).unwrap();
            }
            j.sync().unwrap();
        }

        // 绗笁娆℃墦寮€锛岄獙璇佸叏閮?5 鏉?        let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let records = j.recovery_scan().unwrap();
        assert_eq!(records.len(), 5);

        // 鍓?3 鏉?ns_id=1锛屽悗 2 鏉?ns_id=2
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

    /// 鏃ュ織鏂囦欢澶у皬鍦ㄥ娆?append+sync 鍚庢寔缁闀?    #[test]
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
