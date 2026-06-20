/// PKS-DB 鏇存柊妯″潡
///
/// 浜岃繘鍒朵紭鍏堟洿鏂板疄鐜帮細
/// - update_binary锛氬叏浜岃繘鍒舵洿鏂?/// - update锛欽SON 鍏煎鏇存柊
/// - update_atomic锛氬師瀛愭洿鏂帮紙浜嬪姟涓娇鐢級
use crate::error::PksResult;
use crate::storage::value_compress;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use super::types::{CompactValue, Row};

impl super::open::PksBackend {
    /// 鍏ㄤ簩杩涘埗鏇存柊锛堟牳蹇冩帴鍙ｏ級
    pub fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 淇濆瓨鏃у€煎埌浜嬪姟蹇収
        self.save_to_snapshot(table, key, &ns)?;

        // 鐩存帴鍐欏叆鏇存柊鍚庣殑浜岃繘鍒舵暟鎹?        let mut buf = Vec::with_capacity(updates.len() * 16);
        for val in updates {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    /// JSON 鍏煎鏇存柊 鈥?榛樿杞崲涓轰簩杩涘埗鏇存柊
    pub fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let ns = self.ns(table)?;
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let shared_fn = Arc::new(field_names);

        // 鑾峰彇鐜版湁琛屾垨鍒涘缓鏂拌
        let mut row = if let Some(bytes) = ns.get(key.to_le_bytes())? {
            let decrypted = self.maybe_decrypt(bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            self.deserialize_row_binary(key, &decompressed)?
        } else {
            Row {
                key,
                field_names: shared_fn.clone(),
                values: SmallVec::new(),
            }
        };

        // 淇濆瓨鏃у€煎埌浜嬪姟蹇収
        self.save_to_snapshot(table, key, &ns)?;

        // 鏇存柊瀛楁
        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        // 浜岃繘鍒剁紪鐮佸啓鍏?        let mut buf = Vec::with_capacity(row.values.len() * 16);
        for val in row.values.iter() {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }

    /// 鍘熷瓙鏇存柊锛堜簨鍔′腑浣跨敤锛?    pub fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        let ns = self.ns(table)?;
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let shared_fn = Arc::new(field_names);

        let mut row = if let Some(bytes) = ns.get(key.to_le_bytes())? {
            let decrypted = self.maybe_decrypt(bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            self.deserialize_row_binary(key, &decompressed).map_err(|e| {
                crate::error::PksError::DatabaseError(format!("鍙嶅簭鍒楀寲澶辫触 key={}: {:?}", key, e))
            })?
        } else {
            Row {
                key,
                field_names: shared_fn.clone(),
                values: SmallVec::new(),
            }
        };

        // 淇濆瓨鏃у€煎埌浜嬪姟蹇収
        self.save_to_snapshot(table, key, &ns)?;

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_update_operation(v) {
                if let Some(existing_val) = row.get_mut(k) {
                    super::utils::apply_update_operation_to_value(existing_val, &op)?;
                }
            } else {
                row.set(k, CompactValue::from_json_value(v.clone()));
            }
        }

        // 浣跨敤浜岃繘鍒剁紪鐮佸啓鍏?        let mut buf = Vec::with_capacity(row.values.len() * 16);
        for val in row.values.iter() {
            crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
        }

        let compressed = value_compress::compress(&buf);
        let stored = self.maybe_encrypt(compressed);
        ns.insert(key.to_le_bytes(), stored)?;
        Ok(())
    }
}
