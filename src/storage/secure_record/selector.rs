//! SecureRecord Provider 选择器
//!
//! 默认选择纯 Rust gmcrypto-core Provider；可用环境变量回退 internal-sm。

use super::gmcrypto_provider::GmCryptoProvider;
use super::internal_provider::InternalProvider;
use super::provider::CryptoProvider;
use std::sync::Arc;

/// 共享 Provider trait object。
pub type SharedCryptoProvider = Arc<dyn CryptoProvider>;

/// 从环境变量创建生产 Provider。
pub fn provider_from_env() -> Option<SharedCryptoProvider> {
    if std::env::var("PKSDB_SECURE_RECORD").ok().as_deref() != Some("1") {
        return None;
    }
    match provider_name().as_str() {
        "internal" => InternalProvider::from_env().map(arc_provider),
        _ => GmCryptoProvider::from_env().map(arc_provider),
    }
}

/// 创建测试 Provider。
#[cfg(test)]
pub(crate) fn provider_for_test(key: [u8; 16]) -> crate::error::PksResult<SharedCryptoProvider> {
    Ok(arc_provider(GmCryptoProvider::new_for_test(key)?))
}

fn provider_name() -> String {
    std::env::var("PKSDB_CRYPTO_PROVIDER").unwrap_or_else(|_| "gmcrypto".to_string())
}

fn arc_provider<T: CryptoProvider + 'static>(provider: T) -> SharedCryptoProvider {
    Arc::new(provider)
}
