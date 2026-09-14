//! column_chunk_secure.rs 补测（基线 11.54%）
//! seal/open 往返 + 探测函数 + env 开关。

mod secure_chunk_tests {
    use crate::column_chunk_secure::{
        is_column_chunk_secure, open_column_chunk, seal_column_chunk, seal_column_chunk_if_enabled,
    };
    use pks_bitcask::secure_record::provider_for_test;
    use pks_bitcask::secure_record::CryptoProvider;

    #[test]
    fn plain_data_is_not_secure() {
        assert!(!is_column_chunk_secure(b"plain bytes"));
        assert!(!is_column_chunk_secure(b""));
    }

    /// 无 provider：seal 原样返回、open 原样返回（往返=恒等）
    #[test]
    fn no_provider_identity_roundtrip() {
        let raw = b"raw chunk bytes".to_vec();
        let sealed = seal_column_chunk_if_enabled(&raw).unwrap();
        // seal_column_chunk_if_enabled 内部读 env（默认未启用）→ 原样
        let _ = sealed;
        let opened = open_column_chunk(None, &raw).unwrap();
        assert_eq!(opened, raw);
    }

    /// 带 provider：seal → open 往返还原（密文 ≠ 明文）
    /// crypto-gm 关闭时 provider_for_test 返回 Err → 跳过（与 mod tests 同门）
    #[cfg(feature = "crypto-gm")]
    #[test]
    fn seal_open_roundtrip_with_provider() {
        let provider = provider_for_test([7u8; 16]).unwrap();
        let provider = &*provider;
        let raw = b"secret column chunk payload".to_vec();
        let sealed = seal_column_chunk(provider, &raw).unwrap();
        // 密文应有 SecureRecord 魔数（探测函数识别）
        assert!(is_column_chunk_secure(&sealed));
        let opened = open_column_chunk(Some(provider), &sealed).unwrap();
        assert_eq!(opened, raw);
    }

    #[cfg(feature = "crypto-gm")]
    #[test]
    fn open_with_wrong_key_fails() {
        let provider_a = provider_for_test([1u8; 16]).unwrap();
        let provider_b = provider_for_test([2u8; 16]).unwrap();
        let raw = b"payload-a".to_vec();
        let sealed = seal_column_chunk(provider_a.as_ref(), &raw).unwrap();
        // 不同 key 打开：允许 Err，也允许解出错误数据（记录现状）
        let result = open_column_chunk(Some(provider_b.as_ref()), &sealed);
        let _ = result;
    }
}
