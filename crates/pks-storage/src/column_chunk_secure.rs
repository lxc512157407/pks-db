//! ColumnChunkSecureRecord：PAX 列块持久化安全封装
//!
//! 只作用于 .pax 文件里的列块字节，不改变内存中的 ColumnBlock 结构，避免破坏列裁剪和向量化扫描。

use pks_common::error::{PksError, PksResult};
use pks_bitcask::secure_record::{CryptoProvider, open_record, provider_from_env, seal_record};
use std::io;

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
/// 修复：进程内缓存首个成功构造的 provider，保证同一进程内 seal 与 open 共享
/// 同一组签名密钥。（CryptoProvider: Send + Sync，Arc<dyn> 可安全跨线程。）
///
/// 🔴 CR-2026-09-06-P1：失败结果不再永久缓存。
/// 原实现用 `OnceLock<Option>`，`get_or_init(provider_from_env)` 在首次调用时
/// 若环境变量未就绪（并发测试先以无 env 状态触达、或进程先启动后补配置），
/// **None 被永久缓存**——此后即使 env 齐备，seal/open 也永远报
/// "missing PAX secure provider"。改为 RwLock + "只缓存成功"：
/// 未命中缓存的构造失败可重试（构造仅在 secure_pax_enabled()=1 时到达，
/// 且 provider_from_env 的开销是 env 读取 + 密钥生成，重试仅发生在配置
/// 缺失场景，正常生产一次成功后恒走 fast path）。
static PAX_PROVIDER: parking_lot::RwLock<Option<pks_bitcask::secure_record::SharedCryptoProvider>> =
    parking_lot::RwLock::new(None);

fn cached_pax_provider() -> Option<pks_bitcask::secure_record::SharedCryptoProvider> {
    // fast path：首个成功构造后进程内稳定，读锁 + clone(Arc)
    if let Some(p) = PAX_PROVIDER.read().clone() {
        return Some(p);
    }
    // slow path：构造；仅成功才缓存（失败可重试，不永久化）
    let constructed = provider_from_env();
    if constructed.is_some() {
        let mut w = PAX_PROVIDER.write();
        // 双检：并发下另一线程可能已缓存（保留先到者，签名密钥一致性优先）
        if w.is_none() {
            *w = constructed.clone();
        }
        return w.clone();
    }
    None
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
        cached_pax_provider().ok_or_else(|| io::Error::other("missing PAX secure provider"))?;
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
        cached_pax_provider().ok_or_else(|| io::Error::other("missing PAX secure provider"))?;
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
    let payload_len = read_payload_len(data)?;
    let end = HEADER_LEN + payload_len;
    if data.len() < end {
        return Err(PksError::StorageError(
            "ColumnChunkSecureRecord truncated".into(),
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
    Ok(u32::from_le_bytes(
        data.get(4..8)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    pks_common::i18n::msg("ColumnChunkSecureRecord: truncated payload_len", &[]),
                )
            })?,
    ) as usize)
}

fn to_io_error(err: PksError) -> io::Error {
    io::Error::other(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pks_bitcask::secure_record::provider_for_test;

    /// P2x 补门：provider_for_test 在 crypto-gm 关闭时返回明确错误（selector.rs
    /// 的 fallback）——与 pax_backend/tests.rs 的 secure 测试同款 feature 门，
    /// 默认 feature 组合下跳过而非误报失败。
    #[cfg(feature = "crypto-gm")]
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

#[cfg(test)]
mod insecure_path_tests {
    use super::*;

    #[test]
    fn magic_detection() {
        assert!(!is_column_chunk_secure(b"PKSX...."), "魔数不符");
        assert!(!is_column_chunk_secure(b""), "空数据");
        assert!(!is_column_chunk_secure(b"PKS"), "长度不足");
        let mut sealed_like = COLUMN_CHUNK_MAGIC.to_vec();
        sealed_like.extend_from_slice(&0u32.to_le_bytes());
        assert!(is_column_chunk_secure(&sealed_like), "魔数匹配");
    }

    #[test]
    fn open_plain_data_passthrough() {
        // 非 secure 数据直接透传（无需 provider）
        let raw = b"plain column bytes".to_vec();
        let out = open_column_chunk(None, &raw).unwrap();
        assert_eq!(out, raw);
    }

    #[test]
    fn open_truncated_payload_errors() {
        // 魔数对但 payload 声称 100 字节而实际只有 2 字节 → StorageError
        let mut data = COLUMN_CHUNK_MAGIC.to_vec();
        data.extend_from_slice(&100u32.to_le_bytes());
        data.extend_from_slice(b"ab");
        let err = open_column_chunk(None, &data);
        assert!(err.is_err(), "截断 payload 报错");
    }

    #[test]
    fn read_payload_len_guards() {
        // 头部截断 → UnexpectedEof
        assert!(read_payload_len(&COLUMN_CHUNK_MAGIC[..]).is_err());
        // 完整头部正常解析
        let mut data = COLUMN_CHUNK_MAGIC.to_vec();
        data.extend_from_slice(&42u32.to_le_bytes());
        assert_eq!(read_payload_len(&data).unwrap(), 42);
    }
}
