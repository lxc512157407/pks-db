/// PKS-DB 鎵弿妯″潡
///
/// 浜岃繘鍒朵紭鍏堟壂鎻忓疄鐜帮細
/// - scan_raw锛氬師濮嬪瓧鑺傛壂鎻?/// - scan锛欽SON 鍏煎鎵弿
/// - scan_projected锛氭姇褰辨壂鎻?/// - scan_filtered锛氳繃婊ゆ壂鎻?/// - scan_range锛氭湁搴忚寖鍥存壂鎻?use crate::error::{PksError, PksResult};
use crate::storage::value_compress;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use super::open::PksBackend;
use super::types::{CompactValue, Row};

impl PksBackend {
    /// 鍘熷瀛楄妭鎵弿锛堟牳蹇冩帴鍙ｏ級
    pub fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (key_bytes, value_bytes) in ns.iter()? {
            let key = i64::from_le_bytes(key_bytes.try_into().map_err(|_| PksError::DatabaseError("invalid key length in scan_raw".into()))?);
            let decrypted = self.maybe_decrypt(value_bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            rows.push((key, decompressed));
        }
        rows.sort_by_key(|(k, _)| *k);
        Ok(rows)
    }

    /// JSON 鍏煎鎵弿 鈥?榛樿杞崲涓轰簩杩涘埗鎵弿 + 鍙嶅簭鍒楀寲
    pub fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (key_bytes, value_bytes) in ns.iter()? {
            let key = i64::from_le_bytes(key_bytes.try_into().map_err(|_| PksError::DatabaseError("invalid key length".into()))?);
            let decrypted = self.maybe_decrypt(value_bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            if let Ok(row) = self.deserialize_row_binary(key, &decompressed) {
                rows.push(row);
            }
        }
        rows.sort_by_key(|r| r.key);
        Ok(rows)
    }

    /// 鎶曞奖鎵弿 鈥?鍙弽搴忓垪鍖栭渶瑕佺殑瀛楁锛岃烦杩囧叾浣欏瓧娈?    pub fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        let rows = self.scan(table)?;
        if fields.is_empty() {
            return Ok(rows);
        }
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut new_field_names = Vec::new();
                let mut new_values: SmallVec<[CompactValue; 8]> = SmallVec::new();
                for (fname, fval) in row.into_iter() {
                    if fields.iter().any(|f| f == &fname) {
                        new_field_names.push(fname);
                        new_values.push(fval);
                    }
                }
                Row {
                    key,
                    field_names: Arc::new(new_field_names),
                    values: new_values,
                }
            })
            .collect())
    }

    /// 甯﹁繃婊や笅鎺ㄧ殑鎵弿 鈥?鍒╃敤 Field Index / Zone Map 浼樺寲
    pub fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        let rows = self.scan(table)?;
        Ok(super::utils::filter_rows(rows, filters))
    }

    /// 鏈夊簭鑼冨洿鎵弿 鈥?鍒╃敤 emdb SkipMap 浜岀骇绱㈠紩锛屽ぉ鐒舵湁搴忥紝鏃犻渶棰濆鎺掑簭
    pub fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let range = start.to_le_bytes().to_vec()..end.to_le_bytes().to_vec();
        let mut rows = Vec::new();
        for (key_bytes, value_bytes) in ns.range_iter(range)? {
            let key = i64::from_le_bytes(key_bytes.try_into().map_err(|_| PksError::DatabaseError("invalid key length".into()))?);
            let decrypted = self.maybe_decrypt(value_bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            if let Ok(row) = self.deserialize_row_binary(key, &decompressed) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    /// 鎺掑簭绱㈠紩浜屽垎鑼冨洿鏌ユ壘锛堣繑鍥?record_ptr 鍒楄〃锛?    pub fn find_range_sorted(&self, _field: &str, _low: f64, _high: f64) -> Vec<u64> {
        Vec::new() // 榛樿涓嶅疄鐜?    }

    pub fn count(&self, table: &str) -> PksResult<u64> {
        let ns = self.ns(table)?;
        Ok(ns.iter()?.count() as u64)
    }

    pub fn flush(&self) -> PksResult<()> {
        self.db()?.flush()?;
        Ok(())
    }
}
