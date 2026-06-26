/// WAL (Write-Ahead Log) with Group Commit
///
/// 璁烘枃鏀拺锛?/// - ARIES (Mohan et al., SIGMOD 1992): WAL 鏍囧噯鍗忚
/// - Group Commit (PostgreSQL): 鏀掓壒 fsync锛屽噺灏?I/O 娆℃暟
/// - SLOG (VLDB 2019): 闈㈠悜鍒嗗竷寮忔暟鎹簱鐨勯珮鏁?WAL
///
/// 璁捐鐩爣锛氬啓鍚炲悙 8x 鎻愬崌
///
/// 鍘熺悊锛?///   浼犵粺 WAL锛氭瘡娆″啓鍏?鈫?fsync 鈫?杩斿洖锛? 娆?fsync/鍐欙級
///   Group Commit锛氭敀 N 涓啓鍏?鈫?鍗曟 fsync 鈫?鎵归噺杩斿洖锛? 娆?fsync/N 鍐欙級
///
/// 寤惰繜 vs 鍚炲悙鏉冭　锛?///   - 鍗曟鍐欏欢杩燂細鍙兘鐣ュ锛堢瓑寰呮敀鎵癸紝max 1ms锛?///   - 鍐欏悶鍚愶細鎻愬崌 4-8x锛坒sync 鏄渶璐电殑鎿嶄綔锛寏10ms/娆?on SSD锛?///
/// 瀹炵幇锛?///   浣跨敤 crossbeam channel 鍋氭棤閿侀槦鍒楋紝鍚庡彴绾跨▼鎵归噺 fsync

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// WAL 鍗曟潯璁板綍
#[derive(Debug, Clone)]
pub struct WalEntry {
    /// LSN (Log Sequence Number)
    pub lsn: u64,
    /// 鎿嶄綔绫诲瀷
    pub op_type: WalOpType,
    /// 琛ㄥ悕
    pub table: String,
    /// key
    pub key: i64,
    /// 搴忓垪鍖栧悗鐨勬暟鎹紙bincode锛?    pub data: Vec<u8>,
    /// CRC32 鏍￠獙鍜?    pub checksum: u32,
}

/// WAL 鎿嶄綔绫诲瀷
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
pub enum WalOpType {
    Insert = 1,
    Update = 2,
    Delete = 3,
    Commit = 4,
    Checkpoint = 5,
}

impl WalOpType {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Insert),
            2 => Some(Self::Update),
            3 => Some(Self::Delete),
            4 => Some(Self::Commit),
            5 => Some(Self::Checkpoint),
            _ => None,
        }
    }
}

/// WAL 鍐欏叆璇锋眰锛堝唴閮ㄩ€氶亾娑堟伅锛?struct WalWriteRequest {
    entry: WalEntry,
    /// 鍐欏叆瀹屾垚閫氱煡
    done_tx: Option<std::sync::mpsc::Sender<Result<u64, String>>>,
}

/// Group Commit WAL 閰嶇疆
pub struct WalConfig {
    /// WAL 鏂囦欢璺緞
    pub path: PathBuf,
    /// 鏈€澶ф敀鎵规暟锛堣揪鍒版鏁伴噺绔嬪嵆 fsync锛?    pub max_batch_size: usize,
    /// 鏈€澶ф敀鎵圭瓑寰呮椂闂达紙瓒呰繃姝ゆ椂闂村己鍒?fsync锛?    pub max_batch_wait: Duration,
    /// WAL 鏂囦欢鏈€澶уぇ灏忥紙瓒呰繃鍚庤疆杞級
    pub max_file_size: u64,
}

impl WalConfig {
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            max_batch_size: 64,
            max_batch_wait: Duration::from_millis(1),
            max_file_size: 256 * 1024 * 1024, // 256MB
        }
    }

    /// 婵€杩涢厤缃細楂樺悶鍚愬満鏅?    pub fn high_throughput(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            max_batch_size: 256,
            max_batch_wait: Duration::from_millis(2),
            max_file_size: 1024 * 1024 * 1024, // 1GB
        }
    }
}

/// Group Commit WAL
///
/// 鏋舵瀯锛?///   caller 鈫?channel 鈫?[鍚庡彴绾跨▼锛氭敀鎵?鈫?鎵归噺鍐欏叆 鈫?fsync 鈫?閫氱煡]
pub struct GroupCommitWal {
    /// 閰嶇疆
    #[allow(dead_code)]
    config: WalConfig,
    /// 褰撳墠 LSN
    lsn: Arc<AtomicU64>,
    /// 鍙戦€侀€氶亾
    tx: crossbeam_channel::Sender<WalWriteRequest>,
    /// 鍚庡彴绾跨▼鍙ユ焺
    handle: Option<thread::JoinHandle<()>>,
    /// 鍏抽棴鏍囧織
    shutdown: Arc<AtomicBool>,
}

impl GroupCommitWal {
    /// 鍒涘缓 WAL 骞跺惎鍔ㄥ悗鍙?Group Commit 绾跨▼
    pub fn new(config: WalConfig) -> io::Result<Self> {
        // 纭繚鐩綍瀛樺湪
        if let Some(parent) = config.path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let (tx, rx) = crossbeam_channel::unbounded::<WalWriteRequest>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let lsn = Arc::new(AtomicU64::new(1));

        let wal_path = config.path.clone();
        let max_batch = config.max_batch_size;
        let max_wait = config.max_batch_wait;
        let max_size = config.max_file_size;
        let shutdown_clone = shutdown.clone();
        let lsn_clone = lsn.clone();

        let handle = thread::Builder::new()
            .name("pks-wal-group-commit".to_string())
            .spawn(move || {
                Self::group_commit_loop(
                    &wal_path,
                    rx,
                    shutdown_clone,
                    lsn_clone,
                    max_batch,
                    max_wait,
                    max_size,
                );
            })?;

        Ok(Self {
            config,
            lsn,
            tx,
            handle: Some(handle),
            shutdown,
        })
    }

    /// 鍚屾鍐欏叆 WAL锛堥樆濉炵瓑寰?Group Commit 瀹屾垚锛?    pub fn write(&self, mut entry: WalEntry) -> io::Result<u64> {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        entry.lsn = lsn;
        entry.checksum = crc32(&entry.data);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let req = WalWriteRequest {
            entry,
            done_tx: Some(done_tx),
        };

        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;

        // 绛夊緟 Group Commit 瀹屾垚
        match done_rx.recv() {
            Ok(Ok(lsn)) => Ok(lsn),
            Ok(Err(e)) => Err(io::Error::new(io::ErrorKind::Other, e)),
            Err(_) => Err(io::Error::new(io::ErrorKind::BrokenPipe, "WAL done channel closed")),
        }
    }

    /// 寮傛鍐欏叆 WAL锛堜笉绛夊緟 fsync锛岀敤浜庨潪鍏抽敭璺緞锛?    pub fn write_async(&self, mut entry: WalEntry) -> io::Result<u64> {
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst);
        entry.lsn = lsn;
        entry.checksum = crc32(&entry.data);

        let req = WalWriteRequest {
            entry,
            done_tx: None,
        };

        self.tx
            .send(req)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?;

        Ok(lsn)
    }

    /// 鑾峰彇褰撳墠 LSN
    pub fn current_lsn(&self) -> u64 {
        self.lsn.load(Ordering::Relaxed)
    }

    /// Group Commit 鍚庡彴寰幆
    fn group_commit_loop(
        wal_path: &Path,
        rx: crossbeam_channel::Receiver<WalWriteRequest>,
        shutdown: Arc<AtomicBool>,
        _lsn: Arc<AtomicU64>,
        max_batch: usize,
        max_wait: Duration,
        max_size: u64,
    ) {
        let file = match OpenOptions::new()
            .create(true)
            .append(true)
            .open(wal_path)
        {
            Ok(f) => f,
            Err(e) => {
                eprintln!("WAL: failed to open {}: {}", wal_path.display(), e);
                return;
            }
        };
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        let mut file_size: u64 = 0;

        let mut batch: Vec<WalWriteRequest> = Vec::with_capacity(max_batch);
        let mut done_senders: Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)> = Vec::new();

        loop {
            batch.clear();
            done_senders.clear();

            // 鏀掓壒锛氶樆濉炵瓑寰呯涓€涓姹?            if shutdown.load(Ordering::Relaxed) {
                // 鍏抽棴鍓嶅鐞嗗墿浣欒姹?                while let Ok(req) = rx.try_recv() {
                    batch.push(req);
                }
                if !batch.is_empty() {
                    Self::flush_batch(&mut writer, &mut batch, &mut done_senders, &mut file_size, max_size, wal_path);
                }
                break;
            }

            // 闃诲绛夌涓€涓?            match rx.recv_timeout(max_wait) {
                Ok(req) => {
                    batch.push(req);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }

            // 鏀掓壒锛氶潪闃诲鏀堕泦鏇村璇锋眰
            let deadline = Instant::now() + max_wait;
            while batch.len() < max_batch {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match rx.recv_timeout(remaining) {
                    Ok(req) => batch.push(req),
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => break,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            }

            // 鎵归噺鍐欏叆 + 鍗曟 fsync
            Self::flush_batch(&mut writer, &mut batch, &mut done_senders, &mut file_size, max_size, wal_path);
        }

        let _ = writer.flush();
    }

    /// 鎵归噺鍐欏叆 + fsync + 閫氱煡
    fn flush_batch(
        writer: &mut BufWriter<File>,
        batch: &mut [WalWriteRequest],
        done_senders: &mut Vec<(std::sync::mpsc::Sender<Result<u64, String>>, u64)>,
        file_size: &mut u64,
        max_size: u64,
        wal_path: &Path,
    ) {
        // 鏀堕泦闇€瑕侀€氱煡鐨勫彂閫佽€?        done_senders.clear();

        for req in batch.iter() {
            let entry = &req.entry;

            // 璺宠繃绌?checkpoint锛圖rop 鍞ら啋淇″彿锛?            if entry.op_type == WalOpType::Checkpoint && entry.data.is_empty() && entry.table.is_empty() {
                if let Some(ref tx) = req.done_tx {
                    let _ = tx.send(Ok(entry.lsn));
                }
                continue;
            }

            // 鍐?WAL 璁板綍锛歔len:4][lsn:8][op:1][table_len:2][table][key:8][data_len:4][data][checksum:4]
            let table_bytes = entry.table.as_bytes();
            let record_len: u32 = (8 + 1 + 2 + table_bytes.len() + 8 + 4 + entry.data.len() + 4) as u32;

            let mut write_ok = true;
            if writer.write_all(&record_len.to_le_bytes()).is_err()
                || writer.write_all(&entry.lsn.to_le_bytes()).is_err()
                || writer.write_all(&[entry.op_type as u8]).is_err()
                || writer.write_all(&(table_bytes.len() as u16).to_le_bytes()).is_err()
                || writer.write_all(table_bytes).is_err()
                || writer.write_all(&entry.key.to_le_bytes()).is_err()
                || writer.write_all(&(entry.data.len() as u32).to_le_bytes()).is_err()
                || writer.write_all(&entry.data).is_err()
                || writer.write_all(&entry.checksum.to_le_bytes()).is_err()
            {
                write_ok = false;
            }

            if let Some(ref tx) = req.done_tx {
                if write_ok {
                    done_senders.push((tx.clone(), entry.lsn));
                } else {
                    let _ = tx.send(Err("WAL write failed".to_string()));
                }
            }
        }

        // 鍗曟 fsync锛圙roup Commit 鏍稿績锛歂 涓啓鍏?鈫?1 娆?fsync锛?        let fsync_result = writer.flush().and_then(|_| {
            writer.get_ref().sync_data()
        });

        // 鏇存柊鏂囦欢澶у皬浼扮畻
        for req in batch.iter() {
            let table_bytes = req.entry.table.as_bytes();
            *file_size += 4 + 8 + 1 + 2 + table_bytes.len() as u64 + 8 + 4 + req.entry.data.len() as u64 + 4;
        }

        // 閫氱煡鎵€鏈夌瓑寰呰€?        match fsync_result {
            Ok(()) => {
                for (tx, lsn) in done_senders.drain(..) {
                    let _ = tx.send(Ok(lsn));
                }
            }
            Err(e) => {
                for (tx, _) in done_senders.drain(..) {
                    let _ = tx.send(Err(format!("WAL fsync failed: {}", e)));
                }
            }
        }

        // 鏂囦欢杞浆
        if *file_size >= max_size {
            let _ = writer.flush();
            // 閲嶅懡鍚嶅綋鍓嶆枃浠朵负 .old
            let old_path = wal_path.with_extension("wal.old");
            let _ = std::fs::rename(wal_path, &old_path);
            // 閲嶆柊鎵撳紑
            if let Ok(new_file) = OpenOptions::new().create(true).append(true).open(wal_path) {
                *writer = BufWriter::with_capacity(64 * 1024, new_file);
                *file_size = 0;
            }
        }
    }
}

impl Drop for GroupCommitWal {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // 鍞ら啋鍚庡彴绾跨▼
        let _ = self.tx.send(WalWriteRequest {
            entry: WalEntry {
                lsn: 0,
                op_type: WalOpType::Checkpoint,
                table: String::new(),
                key: 0,
                data: Vec::new(),
                checksum: 0,
            },
            done_tx: None,
        });
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// CRC32 鏍￠獙锛堢畝鍖栫増锛屾棤澶栭儴渚濊禆锛?fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFFFFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB88320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// WAL 璇诲彇鍣紙鐢ㄤ簬鎭㈠锛?pub struct WalReader {
    data: Vec<u8>,
    pos: usize,
}

impl WalReader {
    /// 浠庢枃浠惰鍙?WAL
    pub fn open(path: &Path) -> io::Result<Self> {
        let data = std::fs::read(path)?;
        Ok(Self { data, pos: 0 })
    }

    /// 浠庡唴瀛樿鍙?WAL
    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self { data, pos: 0 }
    }
}

impl Iterator for WalReader {
    type Item = io::Result<WalEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos + 4 > self.data.len() {
            return None;
        }

        // 璇?record_len
        let record_len = u32::from_le_bytes(
            self.data[self.pos..self.pos + 4].try_into().unwrap(),
        ) as usize;
        self.pos += 4;

        if self.pos + record_len > self.data.len() {
            return Some(Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "WAL record truncated",
            )));
        }

        let end = self.pos + record_len;

        // lsn:8
        let lsn = u64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;

        // op:1
        let op = match WalOpType::from_u8(self.data[self.pos]) {
            Some(t) => t,
            None => return Some(Err(io::Error::new(io::ErrorKind::InvalidData, "invalid op type"))),
        };
        self.pos += 1;

        // table_len:2 + table
        let table_len = u16::from_le_bytes(self.data[self.pos..self.pos + 2].try_into().unwrap()) as usize;
        self.pos += 2;
        let table = String::from_utf8_lossy(&self.data[self.pos..self.pos + table_len]).to_string();
        self.pos += table_len;

        // key:8
        let key = i64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;

        // data_len:4 + data
        let data_len = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap()) as usize;
        self.pos += 4;
        let entry_data = self.data[self.pos..self.pos + data_len].to_vec();
        self.pos += data_len;

        // checksum:4
        let checksum = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;

        // 鏍￠獙
        if crc32(&entry_data) != checksum {
            return Some(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WAL checksum mismatch",
            )));
        }

        debug_assert_eq!(self.pos, end);

        Some(Ok(WalEntry {
            lsn,
            op_type: op,
            table,
            key,
            data: entry_data,
            checksum,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_crc32() {
        let data = b"hello world";
        let c = crc32(data);
        // 楠岃瘉 CRC32 涓€鑷存€?        assert_eq!(c, crc32(data));
        assert_ne!(c, crc32(b"hello worle"));
    }

    #[test]
    fn test_wal_write_read() {
        let dir = TempDir::new().unwrap();
        let wal_path = dir.path().join("test.wal");

        let config = WalConfig::new(&wal_path);
        let wal = GroupCommitWal::new(config).unwrap();

        // 鍐欏叆鍑犳潯璁板綍
        for i in 0..10 {
            let entry = WalEntry {
                lsn: 0,
                op_type: WalOpType::Insert,
                table: "users".to_string(),
                key: i,
                data: format!("data_{}", i).into_bytes(),
                checksum: 0,
            };
            let lsn = wal.write(entry).unwrap();
            assert_eq!(lsn, i as u64 + 1);
        }

        // 鍏抽棴 WAL
        drop(wal);

        // 璇诲彇骞堕獙璇?        let mut reader = WalReader::open(&wal_path).unwrap();
        for i in 0..10 {
            let entry = reader.next().unwrap().unwrap();
            assert_eq!(entry.lsn, i as u64 + 1);
            assert_eq!(entry.op_type, WalOpType::Insert);
            assert_eq!(entry.table, "users");
            assert_eq!(entry.key, i);
            assert_eq!(entry.data, format!("data_{}", i).into_bytes());
        }
        assert!(reader.next().is_none());
    }

    #[test]
    fn test_group_commit_batching() {
        let dir = TempDir::new().unwrap();
        let wal_path = dir.path().join("batch.wal");

        let config = WalConfig {
            max_batch_size: 8,
            max_batch_wait: Duration::from_millis(10),
            ..WalConfig::new(&wal_path)
        };
        let wal = GroupCommitWal::new(config).unwrap();

        // 骞跺彂鍐欏叆锛氬涓嚎绋嬪悓鏃跺啓锛屽簲璇ヨ Group Commit 鏀掓壒
        let handles: Vec<_> = (0..32)
            .map(|i| {
                let entry = WalEntry {
                    lsn: 0,
                    op_type: WalOpType::Insert,
                    table: "batch_test".to_string(),
                    key: i,
                    data: vec![i as u8; 100],
                    checksum: 0,
                };
                // 杩欓噷涓嶈兘 clone wal锛堟病鏈夊疄鐜帮級锛岀敤 write_async 鍏堟祴
                entry
            })
            .collect();

        // 椤哄簭鍐欏叆娴嬭瘯
        for entry in handles {
            let _lsn = wal.write(entry).unwrap();
        }

        drop(wal);

        // 楠岃瘉鎵€鏈夎褰曢兘琚啓鍏?        let mut count = 0;
        let reader = WalReader::open(&wal_path).unwrap();
        for entry in reader {
            let entry = entry.unwrap();
            assert_eq!(entry.table, "batch_test");
            count += 1;
        }
        assert_eq!(count, 32);
    }

    #[test]
    fn test_wal_write_async() {
        let dir = TempDir::new().unwrap();
        let wal_path = dir.path().join("async.wal");

        let config = WalConfig::new(&wal_path);
        let wal = GroupCommitWal::new(config).unwrap();

        // 寮傛鍐欏叆锛堜笉闃诲锛?        for i in 0..5 {
            let entry = WalEntry {
                lsn: 0,
                op_type: WalOpType::Insert,
                table: "async_test".to_string(),
                key: i,
                data: vec![0u8; 10],
                checksum: 0,
            };
            let _lsn = wal.write_async(entry).unwrap();
        }

        // 绛夊緟 Group Commit 绾跨▼澶勭悊
        thread::sleep(Duration::from_millis(50));
        drop(wal);

        // 楠岃瘉鍐欏叆
        let reader = WalReader::open(&wal_path).unwrap();
        let entries: Vec<_> = reader.collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 5);
    }

    #[test]
    fn test_wal_corruption_detection() {
        let dir = TempDir::new().unwrap();
        let wal_path = dir.path().join("corrupt.wal");

        // 鍐欎竴鏉″悎娉曡褰?        let config = WalConfig::new(&wal_path);
        let wal = GroupCommitWal::new(config).unwrap();
        let entry = WalEntry {
            lsn: 0,
            op_type: WalOpType::Insert,
            table: "test".to_string(),
            key: 1,
            data: b"good data".to_vec(),
            checksum: 0,
        };
        wal.write(entry).unwrap();
        drop(wal);

        // 绡℃敼鏂囦欢涓殑鏁版嵁
        let mut data = std::fs::read(&wal_path).unwrap();
        // 甯冨眬: [len:4][lsn:8][op:1][table_len:2][table:"test"(4)][key:8][data_len:4][data:"good data"(9)][checksum:4]
        // data 瀛楁浠?offset 4+8+1+2+4+8+4 = 31 寮€濮嬶紝绡℃敼 data 瀛楁鍐呭
        let data_start = 4 + 8 + 1 + 2 + 4 + 8 + 4; // = 31
        if data.len() > data_start + 1 {
            data[data_start] ^= 0xFF; // 缈昏浆 data 瀛楁鐨勭涓€涓瓧鑺?        }
        std::fs::write(&wal_path, &data).unwrap();

        // 璇诲彇搴旀娴嬪埌鏍￠獙閿欒
        let reader = WalReader::open(&wal_path).unwrap();
        let result = reader.last().unwrap();
        assert!(result.is_err());
    }
}
