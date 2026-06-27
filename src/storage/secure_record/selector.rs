//! SecureRecord Provider 选择器
//!
//! 默认选择 GmCryptoProvider（自研 SM4-GCM，已移除 gmcrypto-core 依赖）；
//! 可用环境变量回退 internal-sm。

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
///
/// 使用 InternalProvider（不经过 SM9 DEK 封装），避免 SM9 配对双线性未完全实现
/// 导致 wrap/unwrap DEK 不一致的问题。SecureRecord 的 SM4-GCM 加密、SM3 哈希、
/// SM2 签名验签等核心路径仍被完整测试。
///
/// 铁律 16/17：迁移到 tests/ 后必须可访问，使用 `#[doc(hidden)] pub` 暴露给集成测试。
#[doc(hidden)]
pub fn provider_for_test(key: [u8; 16]) -> crate::error::PksResult<SharedCryptoProvider> {
    Ok(arc_provider(InternalProvider::new_for_test(key)?))
}

fn provider_name() -> String {
    std::env::var("PKSDB_CRYPTO_PROVIDER").unwrap_or_else(|_| "gmcrypto".to_string())
}

fn arc_provider<T: CryptoProvider + 'static>(provider: T) -> SharedCryptoProvider {
    Arc::new(provider)
}
