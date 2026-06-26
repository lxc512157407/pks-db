//! Bitcask SecureRecord 适配层
//!
//! 在 Bitcask 写入值字节前封装 SecureRecord，读取后解封为原始行二进制。

use crate::error::PksResult;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::secure_record::{open_record, seal_record};

impl BitcaskBackend {
    /// 写入前按配置封装 SecureRecord。
    pub(crate) fn seal_value_bytes(&self, data: &[u8]) -> PksResult<Vec<u8>> {
        match self.secure_provider.as_deref() {
            Some(provider) => seal_record(provider, data),
            None => Ok(data.to_vec()),
        }
    }

    /// 读取后解封 SecureRecord。
    pub(crate) fn open_value_bytes(&self, data: &[u8]) -> PksResult<Vec<u8>> {
        open_record(
            self.secure_provider
                .as_deref()
                .map(|provider| provider as &dyn crate::storage::secure_record::CryptoProvider),
            data,
        )
    }
}
