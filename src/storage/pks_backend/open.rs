use crate::error::{PksError, PksResult};
use crate::storage::sm4_encrypt::Sm4Cipher;
use crate::storage::binary_codec;
use emdb::{Emdb, EmdbBuilder, Namespace};
use smallvec::SmallVec;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

use super::types::{CompactValue, Row};
use super::transaction::TransactionStatus;

/// PKS-DB 存储后端（内部使用 emdb 引擎） — Bitcask + SkipMap 有序索引，单后端全场景覆盖
pub struct PksBackend {
    db: Option<Emdb>,
    pub(crate) transactions: RwLock<HashMap<String, super::transaction::Transaction>>,
    cipher: Option<Sm4Cipher>,
}

impl PksBackend {
    pub fn new() -> Self {
        Self {
            db: None,
            transactions: RwLock::new(HashMap::new()),
            cipher: Sm4Cipher::from_env(),
        }
    }

    /// 打开内存数据库（enable_range_scans 开启 SkipMap 有序索引）
    pub fn open_memory() -> PksResult<Self> {
        let db = EmdbBuilder::new()
            .enable_range_scans(true)
            .build()
            .map_err(|e| PksError::DatabaseError(format!("emdb 内存数据库创建失败: {}", e)))?;
        Ok(Self {
            db: Some(db),
            transactions: RwLock::new(HashMap::new()),
            cipher: Sm4Cipher::from_env(),
        })
    }

    /// 打开持久化数据库（enable_range_scans + group commit）
    pub fn open_path(path: &Path) -> PksResult<Self> {
        let db = EmdbBuilder::new()
            .path(path)
            .enable_range_scans(true)
            .build()?;
        Ok(Self {
            db: Some(db),
            transactions: RwLock::new(HashMap::new()),
            cipher: Sm4Cipher::from_env(),
        })
    }

    pub(crate) fn db(&self) -> PksResult<&Emdb> {
        self.db
            .as_ref()
            .ok_or_else(|| PksError::DatabaseError("数据库未打开".into()))
    }

    /// 获取表的 Namespace（emdb v1.0 Focus - Arc 共享，Clone 廉价）
    pub(crate) fn ns(&self, table: &str) -> PksResult<Namespace> {
        Ok(self.db()?.namespace(table)?)
    }

    /// 透明加密（有 cipher 时加密，无 cipher 时透传）
    pub(crate) fn maybe_encrypt(&self, data: Vec<u8>) -> Vec<u8> {
        match &self.cipher {
            Some(c) => c.encrypt(&data),
            None => data,
        }
    }

    /// 透明解密（有 cipher 时解密，解密失败返回错误而非静默返回可能被篡改的密文）
    pub(crate) fn maybe_decrypt(&self, data: Vec<u8>) -> PksResult<Vec<u8>> {
        match &self.cipher {
            Some(c) => c.decrypt(&data).ok_or_else(|| PksError::DatabaseError("SM4 解密失败（数据可能已损坏）".into())),
            None => Ok(data),
        }
    }

    /// 将当前行数据保存到活跃事务的快照中（用于回滚）
    pub(crate) fn save_to_snapshot(&self, table: &str, key: i64, ns: &Namespace) -> PksResult<()> {
        let snapshot_key = format!("{}:{}", table, key);

        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
            txns.iter().any(|(_, txn)| {
                txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            })
        };

        if !has_active {
            return Ok(());
        }

        let old_bytes = match ns.get(key.to_le_bytes())? {
            Some(bytes) => bytes,
            None => return Ok(()),
        };

        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
        for (_, txn) in txns.iter_mut() {
            if txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot.insert(snapshot_key.clone(), old_bytes.clone());
            }
        }
        Ok(())
    }

    /// 二进制方式反序列化 Row（内部使用）
    pub(crate) fn deserialize_row_binary(&self, key: i64, data: &[u8]) -> PksResult<Row> {
        let field_names = vec![];
        let mut values: SmallVec<[CompactValue; 8]> = SmallVec::new();
        let mut pos = 0;

        while pos < data.len() {
            match binary_codec::decode_value_from_bytes(&data[pos..]) {
                Some((val, sz)) => {
                    values.push(val);
                    pos += sz;
                }
                None => break,
            }
        }

        Ok(Row {
            key,
            field_names: Arc::new(field_names),
            values,
        })
    }
}

impl Default for PksBackend {
    fn default() -> Self {
        Self::new()
    }
}
