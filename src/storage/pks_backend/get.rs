/// PKS-DB 主键查询模块
///
/// 二进制优先查询实现：
/// - get_raw：原始字节查询
/// - get：JSON 兼容查询（自动反序列化）
use crate::error::PksResult;
use crate::storage::value_compress;
use std::sync::Arc;

use super::types::Row;

impl super::open::PksBackend {
    /// 全二进制读取（核心接口，零反序列化）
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

    /// JSON 兼容读取 — 默认转换为二进制读取 + 反序列化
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
