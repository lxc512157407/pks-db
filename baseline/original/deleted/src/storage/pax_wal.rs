/// WAL 涓?PaxBackend 闆嗘垚 + 鐭ヨ瘑娴佽闃咃紙绾簩杩涘埗缂栬В鐮侊級
///
/// 浜岃繘鍒剁紪鐮佹牸寮忥紙闆?JSON 搴忓垪鍖栵級锛?///   PaxWalEntry:
///     [table_len:u16][table_bytes][key:i64][op_tag:u8][op_data...]
///   PaxWalOp::Insert/Update:
///     [tag:0x01/0x02][num_fields:u16]([name_len:u16][name_bytes][value_tag+value_data]...)
///   PaxWalOp::Delete:
///     [tag:0x03]
///   Value 缂栫爜:
///     Null鈫抂0x00] Bool鈫抂0x01][0|1] I64鈫抂0x02][8B] F64鈫抂0x03][8B] String鈫抂0x04][len:u16][bytes]
use crate::storage::wal::{GroupCommitWal, WalConfig, WalEntry, WalOpType, WalReader};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;

// ========================================================================
// 浜岃繘鍒剁紪瑙ｇ爜
// ========================================================================

const TAG_NULL: u8 = 0x00;
const TAG_BOOL: u8 = 0x01;
const TAG_I64: u8 = 0x02;
const TAG_F64: u8 = 0x03;
const TAG_STRING: u8 = 0x04;
const OP_INSERT: u8 = 0x01;
const OP_UPDATE: u8 = 0x02;
const OP_DELETE: u8 = 0x03;

fn encode_value(buf: &mut Vec<u8>, v: &serde_json::Value) {
    match v {
        serde_json::Value::Null => buf.push(TAG_NULL),
        serde_json::Value::Bool(b) => { buf.push(TAG_BOOL); buf.push(if *b { 1 } else { 0 }); }
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() { buf.push(TAG_I64); buf.extend_from_slice(&i.to_le_bytes()); }
            else if let Some(f) = n.as_f64() { buf.push(TAG_F64); buf.extend_from_slice(&f.to_le_bytes()); }
            else { buf.push(TAG_NULL); }
        }
        serde_json::Value::String(s) => {
            buf.push(TAG_STRING);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u16).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        other => {
            buf.push(TAG_STRING);
            let json_str = other.to_string();
            let jb = json_str.as_bytes();
            buf.extend_from_slice(&(jb.len() as u16).to_le_bytes());
            buf.extend_from_slice(jb);
        }
    }
}

fn decode_value(data: &[u8], pos: &mut usize) -> io::Result<serde_json::Value> {
    if *pos >= data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tag")); }
    let tag = data[*pos]; *pos += 1;
    match tag {
        TAG_NULL => Ok(serde_json::Value::Null),
        TAG_BOOL => { if *pos >= data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "bool")); } let b = data[*pos] != 0; *pos += 1; Ok(serde_json::Value::Bool(b)) }
        TAG_I64 => { if *pos + 8 > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "i64")); } let v = i64::from_le_bytes(data[*pos..*pos+8].try_into().unwrap()); *pos += 8; Ok(serde_json::Value::Number(v.into())) }
        TAG_F64 => { if *pos + 8 > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "f64")); } let v = f64::from_le_bytes(data[*pos..*pos+8].try_into().unwrap()); *pos += 8; Ok(serde_json::Number::from_f64(v).map(serde_json::Value::Number).unwrap_or(serde_json::Value::Null)) }
        TAG_STRING => {
            if *pos + 2 > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "len")); }
            let len = u16::from_le_bytes(data[*pos..*pos+2].try_into().unwrap()) as usize; *pos += 2;
            if *pos + len > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "str")); }
            let s = String::from_utf8_lossy(&data[*pos..*pos+len]).to_string(); *pos += len;
            if s.starts_with('{') || s.starts_with('[') {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&s) { return Ok(parsed); }
            }
            Ok(serde_json::Value::String(s))
        }
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, format!("bad tag {}", tag))),
    }
}

fn encode_fields(buf: &mut Vec<u8>, fields: &HashMap<String, serde_json::Value>) {
    buf.extend_from_slice(&(fields.len() as u16).to_le_bytes());
    for (name, value) in fields {
        let nb = name.as_bytes();
        buf.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        buf.extend_from_slice(nb);
        encode_value(buf, value);
    }
}

fn decode_fields(data: &[u8], pos: &mut usize) -> io::Result<HashMap<String, serde_json::Value>> {
    if *pos + 2 > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "nfields")); }
    let num = u16::from_le_bytes(data[*pos..*pos+2].try_into().unwrap()) as usize; *pos += 2;
    let mut fields = HashMap::with_capacity(num);
    for _ in 0..num {
        if *pos + 2 > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "nlen")); }
        let nlen = u16::from_le_bytes(data[*pos..*pos+2].try_into().unwrap()) as usize; *pos += 2;
        if *pos + nlen > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "name")); }
        let name = String::from_utf8_lossy(&data[*pos..*pos+nlen]).to_string(); *pos += nlen;
        let value = decode_value(data, pos)?;
        fields.insert(name, value);
    }
    Ok(fields)
}

// ========================================================================
// 鏁版嵁缁撴瀯
// ========================================================================

#[derive(Debug, Clone)]
pub struct PaxWalEntry {
    pub table: String,
    pub key: i64,
    pub op: PaxWalOp,
}

#[derive(Debug, Clone)]
pub enum PaxWalOp {
    Insert(HashMap<String, serde_json::Value>),
    Update(HashMap<String, serde_json::Value>),
    Delete,
}

impl PaxWalEntry {
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(128);
        let tb = self.table.as_bytes();
        buf.extend_from_slice(&(tb.len() as u16).to_le_bytes());
        buf.extend_from_slice(tb);
        buf.extend_from_slice(&self.key.to_le_bytes());
        match &self.op {
            PaxWalOp::Insert(f) => { buf.push(OP_INSERT); encode_fields(&mut buf, f); }
            PaxWalOp::Update(f) => { buf.push(OP_UPDATE); encode_fields(&mut buf, f); }
            PaxWalOp::Delete => buf.push(OP_DELETE),
        }
        buf
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let mut pos = 0;
        if data.len() < 2 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tlen")); }
        let tlen = u16::from_le_bytes(data[pos..pos+2].try_into().unwrap()) as usize; pos += 2;
        if pos + tlen > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tbl")); }
        let table = String::from_utf8_lossy(&data[pos..pos+tlen]).to_string(); pos += tlen;
        if pos + 8 > data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "key")); }
        let key = i64::from_le_bytes(data[pos..pos+8].try_into().unwrap()); pos += 8;
        if pos >= data.len() { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "op")); }
        let op_tag = data[pos]; pos += 1;
        let op = match op_tag {
            OP_INSERT => PaxWalOp::Insert(decode_fields(data, &mut pos)?),
            OP_UPDATE => PaxWalOp::Update(decode_fields(data, &mut pos)?),
            OP_DELETE => PaxWalOp::Delete,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("bad op {}", op_tag))),
        };
        Ok(PaxWalEntry { table, key, op })
    }
}

#[derive(Debug, Clone)]
pub struct ChangeNotification {
    pub table: String,
    pub key: i64,
    pub op: PaxWalOp,
    pub lsn: u64,
}

pub trait ChangeSubscriber: Send + Sync {
    fn on_change(&self, event: &ChangeNotification);
}

// ========================================================================
// PaxWalManager
// ========================================================================

#[allow(dead_code)]
pub struct PaxWalManager {
    wal: Option<GroupCommitWal>,
    data_dir: PathBuf,
    subscribers: Vec<Arc<dyn ChangeSubscriber>>,
    checkpoint_running: AtomicBool,
    last_checkpoint_lsn: AtomicU64,
    checkpoint_handle: Option<thread::JoinHandle<()>>,
    shutdown: Arc<AtomicBool>,
}

impl PaxWalManager {
    pub fn new_in_memory() -> Self {
        PaxWalManager { wal: None, data_dir: PathBuf::new(), subscribers: Vec::new(), checkpoint_running: AtomicBool::new(false), last_checkpoint_lsn: AtomicU64::new(0), checkpoint_handle: None, shutdown: Arc::new(AtomicBool::new(false)) }
    }

    pub fn new_with_wal(data_dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let wal = GroupCommitWal::new(WalConfig::new(&dir.join("pax.wal")))?;
        Ok(PaxWalManager { wal: Some(wal), data_dir: dir, subscribers: Vec::new(), checkpoint_running: AtomicBool::new(false), last_checkpoint_lsn: AtomicU64::new(0), checkpoint_handle: None, shutdown: Arc::new(AtomicBool::new(false)) })
    }

    pub fn is_enabled(&self) -> bool { self.wal.is_some() }

    pub fn wal_append(&self, table: &str, key: i64, op: PaxWalOp) -> io::Result<u64> {
        if let Some(ref wal) = self.wal {
            let entry = PaxWalEntry { table: table.to_string(), key, op };
            let data = entry.encode();
            let wal_op = match &entry.op { PaxWalOp::Insert(_) => WalOpType::Insert, PaxWalOp::Update(_) => WalOpType::Update, PaxWalOp::Delete => WalOpType::Delete };
            let lsn = wal.write_async(WalEntry { lsn: 0, op_type: wal_op, table: table.to_string(), key, data, checksum: 0 })?;
            if !self.subscribers.is_empty() {
                let n = ChangeNotification { table: table.to_string(), key, op: entry.op, lsn };
                for s in &self.subscribers { s.on_change(&n); }
            }
            return Ok(lsn);
        }
        Ok(0)
    }

    pub fn wal_append_batch(&self, entries: Vec<(String, i64, PaxWalOp)>) -> io::Result<u64> {
        if let Some(ref wal) = self.wal {
            let mut last_lsn = 0u64;
            for (table, key, op) in entries {
                let entry = PaxWalEntry { table, key, op };
                let data = entry.encode();
                let wal_op = match &entry.op { PaxWalOp::Insert(_) => WalOpType::Insert, PaxWalOp::Update(_) => WalOpType::Update, PaxWalOp::Delete => WalOpType::Delete };
                last_lsn = wal.write_async(WalEntry { lsn: 0, op_type: wal_op, table: entry.table.clone(), key: entry.key, data, checksum: 0 })?;
                if !self.subscribers.is_empty() {
                    let n = ChangeNotification { table: entry.table, key: entry.key, op: entry.op, lsn: last_lsn };
                    for s in &self.subscribers { s.on_change(&n); }
                }
            }
            return Ok(last_lsn);
        }
        Ok(0)
    }

    pub fn wal_replay<F>(&self, mut apply_fn: F) -> io::Result<usize>
    where F: FnMut(&str, i64, &PaxWalOp) {
        let wal_path = self.data_dir.join("pax.wal");
        if !wal_path.exists() { return Ok(0); }
        let reader = WalReader::open(&wal_path)?;
        let mut count = 0;
        for entry in reader {
            let entry = match entry { Ok(e) => e, Err(_) => continue };
            let pax_entry = match PaxWalEntry::decode(&entry.data) { Ok(e) => e, Err(_) => continue };
            apply_fn(&pax_entry.table, pax_entry.key, &pax_entry.op);
            count += 1;
        }
        Ok(count)
    }

    pub fn subscribe(&mut self, subscriber: Arc<dyn ChangeSubscriber>) { self.subscribers.push(subscriber); }
    pub fn current_lsn(&self) -> u64 { self.wal.as_ref().map_or(0, |w| w.current_lsn()) }

    pub fn checkpoint(&self) -> io::Result<()> {
        if let Some(ref wal) = self.wal {
            let lsn = wal.write(WalEntry { lsn: 0, op_type: WalOpType::Checkpoint, table: String::new(), key: 0, data: Vec::new(), checksum: 0 })?;
            self.last_checkpoint_lsn.store(lsn, Ordering::Relaxed);
            let wal_path = self.data_dir.join("pax.wal");
            if wal_path.exists() { let _ = std::fs::rename(&wal_path, self.data_dir.join("pax.wal.old")); }
        }
        Ok(())
    }

    pub fn data_dir(&self) -> &Path { &self.data_dir }
}

impl Drop for PaxWalManager {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(h) = self.checkpoint_handle.take() { let _ = h.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_binary_roundtrip_insert() {
        let e = PaxWalEntry { table: "users".into(), key: 42, op: PaxWalOp::Insert(HashMap::from([
            ("name".into(), serde_json::json!("Alice")), ("age".into(), serde_json::json!(30)),
            ("score".into(), serde_json::json!(95.5)), ("active".into(), serde_json::json!(true)),
            ("note".into(), serde_json::Value::Null),
        ])) };
        let d = PaxWalEntry::decode(&e.encode()).unwrap();
        assert_eq!(d.table, "users"); assert_eq!(d.key, 42);
        match d.op { PaxWalOp::Insert(f) => { assert_eq!(f.len(), 5); assert_eq!(f["name"], serde_json::json!("Alice")); assert_eq!(f["age"], serde_json::json!(30)); } _ => panic!() }
    }

    #[test]
    fn test_binary_roundtrip_update() {
        let e = PaxWalEntry { table: "orders".into(), key: 100, op: PaxWalOp::Update(HashMap::from([("status".into(), serde_json::json!("shipped"))])) };
        let d = PaxWalEntry::decode(&e.encode()).unwrap();
        assert_eq!(d.table, "orders"); assert_eq!(d.key, 100);
        match d.op { PaxWalOp::Update(f) => assert_eq!(f["status"], serde_json::json!("shipped")), _ => panic!() }
    }

    #[test]
    fn test_binary_roundtrip_delete() {
        let e = PaxWalEntry { table: "logs".into(), key: 999, op: PaxWalOp::Delete };
        let d = PaxWalEntry::decode(&e.encode()).unwrap();
        assert_eq!(d.table, "logs"); assert_eq!(d.key, 999);
        assert!(matches!(d.op, PaxWalOp::Delete));
    }

    #[test]
    fn test_binary_size_compact() {
        let e = PaxWalEntry { table: "users".into(), key: 42, op: PaxWalOp::Insert(HashMap::from([
            ("name".into(), serde_json::json!("Alice")), ("age".into(), serde_json::json!(30)), ("score".into(), serde_json::json!(95.5)),
        ])) };
        assert!(e.encode().len() < 80);
        let del = PaxWalEntry { table: "x".into(), key: 1, op: PaxWalOp::Delete };
        assert_eq!(del.encode().len(), 12); // 1+2 + 8 + 1
    }

    #[test]
    fn test_wal_append_and_replay() {
        let dir = TempDir::new().unwrap();
        let wal_path = dir.path().join("pax.wal");
        {
            let mgr = PaxWalManager::new_with_wal(dir.path()).unwrap();
            mgr.wal_append("users", 1, PaxWalOp::Insert(HashMap::from([("name".into(), serde_json::json!("Alice")), ("age".into(), serde_json::json!(30))]))).unwrap();
            mgr.wal_append("users", 1, PaxWalOp::Update(HashMap::from([("age".into(), serde_json::json!(31))]))).unwrap();
            mgr.wal_append("users", 2, PaxWalOp::Delete).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        assert!(wal_path.exists());
        let reader = WalReader::open(&wal_path).unwrap();
        let mut replayed = Vec::new();
        for entry in reader { let e = entry.unwrap(); let p = PaxWalEntry::decode(&e.data).unwrap(); replayed.push((p.table, p.key)); }
        assert!(replayed.len() >= 3);
    }

    #[test]
    fn test_wal_batch_append() {
        let dir = TempDir::new().unwrap();
        let mgr = PaxWalManager::new_with_wal(dir.path()).unwrap();
        let batch: Vec<_> = (0..100).map(|i| ("users".into(), i, PaxWalOp::Insert(HashMap::from([("name".into(), serde_json::json!(format!("u{}", i))), ("age".into(), serde_json::json!(20+i))])))).collect();
        assert!(mgr.wal_append_batch(batch).unwrap() > 0);
    }

    #[test]
    fn test_knowledge_stream() {
        struct Mock { n: std::sync::Mutex<Vec<ChangeNotification>> }
        impl ChangeSubscriber for Mock { fn on_change(&self, e: &ChangeNotification) { self.n.lock().unwrap().push(e.clone()); } }
        let dir = TempDir::new().unwrap();
        let mut mgr = PaxWalManager::new_with_wal(dir.path()).unwrap();
        let sub = Arc::new(Mock { n: std::sync::Mutex::new(Vec::new()) });
        mgr.subscribe(sub.clone());
        mgr.wal_append("users", 1, PaxWalOp::Insert(HashMap::from([("name".into(), serde_json::json!("test"))]))).unwrap();
        assert_eq!(sub.n.lock().unwrap().len(), 1);
    }

    #[test]
    fn test_in_memory_mode() {
        let mgr = PaxWalManager::new_in_memory();
        assert!(!mgr.is_enabled());
        assert_eq!(mgr.wal_append("t", 1, PaxWalOp::Delete).unwrap(), 0);
    }
}
