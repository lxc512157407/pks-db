/// WalLayer — WAL（Write-Ahead Log）管道层
///
/// 职责：在写入 Core 前，先将操作记录到 WAL 日志，保证崩溃恢复
///
/// 数据流：
/// ```text
///   写入：put(k,v) → [记录 WAL: PUT k v] → Core.put(k, v)
///   读取：get(k)   → Core.get(k)（WAL 不参与读取）
/// ```
use pks_common::error::PksResult;
use pks_bitcask::core::StorageCore;
use parking_lot::Mutex;
use std::sync::Arc;

/// WAL 日志条目类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalOp {
    Put,
    Delete,
}

/// WAL 日志条目
#[derive(Debug, Clone)]
pub struct WalEntry {
    pub op: WalOp,
    pub key: Vec<u8>,
    pub value: Option<Vec<u8>>,
    pub seq: u64,
}

/// WAL 存储后端 trait（可替换为文件、内存等实现）
pub trait WalStore: Send + Sync {
    fn append(&self, entry: &WalEntry) -> PksResult<()>;
    fn flush(&self) -> PksResult<()>;
}

/// 内存 WAL 存储（测试和默认实现）
pub struct InMemoryWal {
    entries: Mutex<Vec<WalEntry>>,
    seq: Mutex<u64>,
}

impl InMemoryWal {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
            seq: Mutex::new(0),
        }
    }

    /// 获取所有日志条目（用于测试验证）
    pub fn entries(&self) -> Vec<WalEntry> {
        self.entries.lock().clone()
    }

    /// 获取当前序列号
    pub fn current_seq(&self) -> u64 {
        *self.seq.lock()
    }
}

impl Default for InMemoryWal {
    fn default() -> Self {
        Self::new()
    }
}

impl WalStore for InMemoryWal {
    fn append(&self, entry: &WalEntry) -> PksResult<()> {
        let mut entries = self.entries.lock();
        let mut seq = self.seq.lock();
        *seq += 1;
        let mut e = entry.clone();
        e.seq = *seq;
        entries.push(e);
        Ok(())
    }

    fn flush(&self) -> PksResult<()> {
        Ok(())
    }
}

/// WalLayer — 使用动态分发的 WAL 层
///
/// 持有 Box<dyn StorageCore>，在写入前记录 WAL 日志。
pub struct WalLayer {
    inner: Box<dyn StorageCore>,
    wal: Arc<dyn WalStore>,
}

impl WalLayer {
    pub fn new(inner: Box<dyn StorageCore>, wal: Arc<dyn WalStore>) -> Self {
        Self { inner, wal }
    }

    /// 获取 WAL 引用（用于测试和恢复）
    pub fn wal(&self) -> &Arc<dyn WalStore> {
        &self.wal
    }
}

impl StorageCore for WalLayer {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        self.inner.get_raw(key)
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        // 先写 WAL，再写 Core
        let entry = WalEntry {
            op: WalOp::Put,
            key: key.to_vec(),
            value: Some(value.to_vec()),
            seq: 0,
        };
        self.wal.append(&entry)?;
        self.inner.put_raw(key, value)
    }

    fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
        let entry = WalEntry {
            op: WalOp::Delete,
            key: key.to_vec(),
            value: None,
            seq: 0,
        };
        self.wal.append(&entry)?;
        self.inner.delete_raw(key)
    }

    fn exists_raw(&self, key: &[u8]) -> PksResult<bool> {
        self.inner.exists_raw(key)
    }

    fn flush(&self) -> PksResult<()> {
        self.wal.flush()?;
        self.inner.flush()
    }

    fn engine_name(&self) -> &str {
        "wal_layer"
    }
}
