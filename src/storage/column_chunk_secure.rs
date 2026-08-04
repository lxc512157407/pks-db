//! ColumnChunkSecureRecord：PAX 列块持久化安全封装
//!
//! 只作用于 .pax 文件里的列块字节，不改变内存中的 ColumnBlock 结构，避免破坏列裁剪和向量化扫描。

use crate::error::{PksError, PksResult};
use crate::storage::secure_record::{
    CryptoProvider, open_record, provider_from_env, seal_record,
};
use std::io;
use std::sync::OnceLock;

const COLUMN_CHUNK_MAGIC: &[u8; 4] = b"PKSC";
const HEADER_LEN: usize = 8;

/// 🔴-1 修复（审计报告 25）：进程级缓存的 PAX Secure Provider。
///
/// 原实现 seal/open 路径每次 I/O 都调 `provider_from_env()`，而默认的
/// `GmCryptoProvider::from_env()` 会在 `CryptoGuard::new()` 中生成**新的随机 SM2
/// 签名密钥对**——导致一个调用密封的记录无法被另一个调用（用不同 SM2 key）验签，
/// PAX 路径下密封记录读取时验签必然失败。对比 bitcask_backend 在 open 时缓存
/// provider（生命周期稳定），只有 PAX 路径有此 bug。
///
/// 修复：用 OnceLock 在进程内缓存首个成功构造的 provider，保证同一进程内 seal
/// 与 open 共享同一组签名密钥。（CryptoProvider: Send + Sync，Arc<dyn> 可安全
/// 放入 OnceLock。）
static PAX_PROVIDER: OnceLock<Option<crate::storage::secure_record::SharedCryptoProvider>> =
    OnceLock::new();

fn cached_pax_provider() -> Option<crate::storage::secure_record::SharedCryptoProvider> {
    PAX_PROVIDER
        .get_or_init(provider_from_env)
        .clone()
}

/// 判断是否为 ColumnChunkSecureRecord。
pub fn is_column_chunk_secure(data: &[u8]) -> bool {
    data.len() >= HEADER_LEN && &data[..4] == COLUMN_CHUNK_MAGIC
}

/// 环境变量开关：PKSDB_SECURE_PAX=1。
pub fn secure_pax_enabled() -> bool {
    std::env::var("PKSDB_SECURE_PAX").ok().as_deref() == Some("1")
}

/// 使用环境 Provider 封装列块；未启用时返回原始字节。
pub fn seal_column_chunk_if_enabled(raw: &[u8]) -> io::Result<Vec<u8>> {
    if !secure_pax_enabled() {
        return Ok(raw.to_vec());
    }
    let provider =
        cached_pax_provider().ok_or_else(|| io::Error::other("缺少 PAX Secure Provider"))?;
    seal_column_chunk(provider.as_ref(), raw).map_err(to_io_error)
}

/// 使用环境 Provider 解封列块；普通列块原样返回。
pub fn open_column_chunk_if_secure(data: &[u8]) -> io::Result<Option<(Vec<u8>, usize)>> {
    if !is_column_chunk_secure(data) {
        return Ok(None);
    }
    let payload_len = read_payload_len(data)?;
    let end = HEADER_LEN + payload_len;
    if data.len() < end {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "ColumnChunkSecureRecord truncated",
        ));
    }
    let provider =
        cached_pax_provider().ok_or_else(|| io::Error::other("缺少 PAX Secure Provider"))?;
    let opened = open_column_chunk(Some(provider.as_ref()), &data[..end]).map_err(to_io_error)?;
    Ok(Some((opened, end)))
}

/// 使用指定 Provider 封装列块。
pub fn seal_column_chunk(provider: &dyn CryptoProvider, raw: &[u8]) -> PksResult<Vec<u8>> {
    let sealed = seal_record(provider, raw)?;
    let mut out = Vec::with_capacity(HEADER_LEN + sealed.len());
    out.extend_from_slice(COLUMN_CHUNK_MAGIC);
    out.extend_from_slice(&(sealed.len() as u32).to_le_bytes());
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// 使用指定 Provider 解封列块。
pub fn open_column_chunk(provider: Option<&dyn CryptoProvider>, data: &[u8]) -> PksResult<Vec<u8>> {
    if !is_column_chunk_secure(data) {
        return Ok(data.to_vec());
    }
    let payload_len = read_payload_len(data).map_err(|e| PksError::StorageError(e.to_string()))?;
    let end = HEADER_LEN + payload_len;
    if data.len() < end {
        return Err(PksError::StorageError(
            "ColumnChunkSecureRecord 截断".into(),
        ));
    }
    open_record(provider, &data[HEADER_LEN..end])
}

fn read_payload_len(data: &[u8]) -> io::Result<usize> {
    if data.len() < HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "ColumnChunkSecureRecord header truncated",
        ));
    }
    Ok(u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize)
}

fn to_io_error(err: PksError) -> io::Error {
    io::Error::other(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::secure_record::provider_for_test;

    #[test]
    fn test_column_chunk_secure_roundtrip() {
        let provider = provider_for_test([9u8; 16]).unwrap();
        let raw = b"column-bytes";
        let sealed = seal_column_chunk(provider.as_ref(), raw).unwrap();
        assert!(is_column_chunk_secure(&sealed));
        let opened = open_column_chunk(Some(provider.as_ref()), &sealed).unwrap();
        assert_eq!(opened, raw);
    }
}
