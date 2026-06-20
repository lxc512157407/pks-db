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

/// PKS-DB 瀛樺偍鍚庣锛堝唴閮ㄤ娇鐢?emdb 寮曟搸锛?鈥?Bitcask + SkipMap 鏈夊簭绱㈠紩锛屽崟鍚庣鍏ㄥ満鏅鐩?pub struct PksBackend {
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

    /// 鎵撳紑鍐呭瓨鏁版嵁搴擄紙enable_range_scans 寮€鍚?SkipMap 鏈夊簭绱㈠紩锛?    pub fn open_memory() -> PksResult<Self> {
        let db = EmdbBuilder::new()
            .enable_range_scans(true)
            .build()
            .map_err(|e| PksError::DatabaseError(format!("emdb 鍐呭瓨鏁版嵁搴撳垱寤哄け璐? {}", e)))?;
        Ok(Self {
            db: Some(db),
            transactions: RwLock::new(HashMap::new()),
            cipher: Sm4Cipher::from_env(),
        })
    }

    /// 鎵撳紑鎸佷箙鍖栨暟鎹簱锛坋nable_range_scans + group commit锛?    pub fn open_path(path: &Path) -> PksResult<Self> {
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
            .ok_or_else(|| PksError::DatabaseError("鏁版嵁搴撴湭鎵撳紑".into()))
    }

    /// 鑾峰彇琛ㄧ殑 Namespace锛坋mdb v1.0 Focus - Arc 鍏变韩锛孋lone 寤変环锛?    pub(crate) fn ns(&self, table: &str) -> PksResult<Namespace> {
        Ok(self.db()?.namespace(table)?)
    }

    /// 閫忔槑鍔犲瘑锛堟湁 cipher 鏃跺姞瀵嗭紝鏃?cipher 鏃堕€忎紶锛?    pub(crate) fn maybe_encrypt(&self, data: Vec<u8>) -> Vec<u8> {
        match &self.cipher {
            Some(c) => c.encrypt(&data),
            None => data,
        }
    }

    /// 閫忔槑瑙ｅ瘑锛堟湁 cipher 鏃惰В瀵嗭紝瑙ｅ瘑澶辫触杩斿洖閿欒鑰岄潪闈欓粯杩斿洖鍙兘琚鏀圭殑瀵嗘枃锛?    pub(crate) fn maybe_decrypt(&self, data: Vec<u8>) -> PksResult<Vec<u8>> {
        match &self.cipher {
            Some(c) => c.decrypt(&data).ok_or_else(|| PksError::DatabaseError("SM4 瑙ｅ瘑澶辫触锛堟暟鎹彲鑳藉凡鎹熷潖锛?.into())),
            None => Ok(data),
        }
    }

    /// 灏嗗綋鍓嶈鏁版嵁淇濆瓨鍒版椿璺冧簨鍔＄殑蹇収涓紙鐢ㄤ簬鍥炴粴锛?    pub(crate) fn save_to_snapshot(&self, table: &str, key: i64, ns: &Namespace) -> PksResult<()> {
        let snapshot_key = format!("{}:{}", table, key);

        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;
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
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;
        for (_, txn) in txns.iter_mut() {
            if txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot.insert(snapshot_key.clone(), old_bytes.clone());
            }
        }
        Ok(())
    }

    /// 浜岃繘鍒舵柟寮忓弽搴忓垪鍖?Row锛堝唴閮ㄤ娇鐢級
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
