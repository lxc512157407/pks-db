/// PKS-DB 涓婚敭鏌ヨ妯″潡
///
/// 浜岃繘鍒朵紭鍏堟煡璇㈠疄鐜帮細
/// - get_raw锛氬師濮嬪瓧鑺傛煡璇?/// - get锛欽SON 鍏煎鏌ヨ锛堣嚜鍔ㄥ弽搴忓垪鍖栵級
use crate::error::PksResult;
use crate::storage::value_compress;
use std::sync::Arc;

use super::types::Row;

impl super::open::PksBackend {
    /// 鍏ㄤ簩杩涘埗璇诲彇锛堟牳蹇冩帴鍙ｏ紝闆跺弽搴忓垪鍖栵級
    pub fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let ns = self.ns(table)?;
        match ns.get(key.to_le_bytes())? {
            Some(bytes) => {
                let decrypted = self.maybe_decrypt(bytes)?;
                let decompressed = value_compress::decompress(&decrypted);
                Ok(Some(Arc::new(decompressed)))
            }
            None => Ok(None),
        }
    }

    /// JSON 鍏煎璇诲彇 鈥?榛樿杞崲涓轰簩杩涘埗璇诲彇 + 鍙嶅簭鍒楀寲
    pub fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let ns = self.ns(table)?;
        match ns.get(key.to_le_bytes())? {
            Some(bytes) => {
                let decrypted = self.maybe_decrypt(bytes)?;
                let decompressed = value_compress::decompress(&decrypted);
                let row = self.deserialize_row_binary(key, &decompressed)?;
                Ok(Some(Arc::new(row)))
            }
            None => Ok(None),
        }
    }
}
