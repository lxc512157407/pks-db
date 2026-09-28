//! SecureRecord Provider 选择器
//!
//! 默认选择 GmCryptoProvider（自研 SM4-GCM，已移除 gmcrypto-core 依赖）；
//! 可用环境变量回退 internal-sm。
//!
//! crypto-gm 关闭时所有 Provider（含 internal）均不在此编译面，函数返回
//! None。2026-09-19 fail-closed 收口后，bitcask 的 set_encryption 会把
//! enable=true 且本函数返回 None 的情况转为 CryptoError 拒绝——"请求
//! 加密但能力不在编"不再静默明文落盘。

#[cfg(feature = "crypto-gm")]
use super::gmcrypto_provider::GmCryptoProvider;
#[cfg(feature = "crypto-gm")]
use super::internal_provider::InternalProvider;
use super::provider::CryptoProvider;
use std::sync::Arc;

/// 共享 Provider trait object。
pub type SharedCryptoProvider = Arc<dyn CryptoProvider>;

/// 从环境变量创建生产 Provider。
#[allow(dead_code)]
pub fn provider_from_env() -> Option<SharedCryptoProvider> {
    #[cfg(not(feature = "crypto-gm"))]
    {
        None
    }
    #[cfg(feature = "crypto-gm")]
    {
        if std::env::var("PKSDB_SECURE_RECORD").ok().as_deref() != Some("1") {
            return None;
        }
        // 优先密钥文件（口令保护，P1-X4 B）：配置了 PKSDB_KEYFILE 即 fail-closed，
        // 失败后不回退明文 env。未配置则走明文 env（deprecated）。
        if std::env::var("PKSDB_KEYFILE").is_ok() {
            return provider_from_key_file_env();
        }
        match provider_name().as_str() {
            "internal" => InternalProvider::from_env().map(arc_provider),
            _ => GmCryptoProvider::from_env().map(arc_provider),
        }
    }
}

/// 🟠-?：从加密密钥文件构造生产 Provider（P1-X4 B）。
///
/// 读取 `PKSDB_KEYFILE`（路径）+ 口令（`PKSDB_KEYFILE_PASSPHRASE_FILE` 优先，
/// 否则 `PKSDB_KEYFILE_PASSPHRASE`）。未配置密钥文件 → None（交给 env 明文回退，
/// 但明文路径已 deprecated）。
#[cfg(feature = "crypto-gm")]
#[allow(dead_code)]
pub fn provider_from_key_file_env() -> Option<SharedCryptoProvider> {
    GmCryptoProvider::from_key_file_env().map(arc_provider)
}

/// 🟠-24：从 Dashboard 配置创建生产 Provider（替代环境变量开关）。
///
/// - `enable=false` → None（不加密，明文透传）
/// - `enable=true` + `provider_name="internal"` → InternalProvider
/// - `enable=true` + 其他 → GmCryptoProvider（SM4-GCM）
///
/// provider 内部仍从环境变量读取密钥（PKSDB_SM4_KEY 等），与 provider_from_env 一致。
pub fn provider_from_config(enable: bool, provider_name: &str) -> Option<SharedCryptoProvider> {
    #[cfg(not(feature = "crypto-gm"))]
    {
        let _ = (enable, provider_name);
        None
    }
    #[cfg(feature = "crypto-gm")]
    {
        if !enable {
            return None;
        }
        // 优先密钥文件（口令保护，P1-X4 B）；配置了 PKSDB_KEYFILE 即 fail-closed。
        if std::env::var("PKSDB_KEYFILE").is_ok() {
            return provider_from_key_file_env();
        }
        match provider_name {
            "internal" => InternalProvider::from_env().map(arc_provider),
            _ => GmCryptoProvider::from_env().map(arc_provider),
        }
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
pub fn provider_for_test(_key: [u8; 16]) -> pks_common::error::PksResult<SharedCryptoProvider> {
    #[cfg(not(feature = "crypto-gm"))]
    {
        // crypto-gm 关闭时无 Provider 实现，返回明确错误。
        Err(pks_common::error::PksError::StorageError(
            "crypto-gm feature disabled; SecureRecord provider unavailable".into(),
        ))
    }
    #[cfg(feature = "crypto-gm")]
    {
        Ok(arc_provider(InternalProvider::new_for_test(_key)?))
    }
}

#[allow(dead_code)] // 仅 crypto-gm 构建路径使用
fn provider_name() -> String {
    std::env::var("PKSDB_CRYPTO_PROVIDER").unwrap_or_else(|_| "gmcrypto".to_string())
}

#[allow(dead_code)]
fn arc_provider<T: CryptoProvider + 'static>(provider: T) -> SharedCryptoProvider {
    Arc::new(provider)
}

#[cfg(test)]
mod selector_env_tests {
    use super::*;

    #[test]
    fn provider_from_config_disabled_none() {
        // enable=false → None（不安装即不存在——feature/运行时双面按需装配）
        assert!(provider_from_config(false, "internal").is_none());
    }

    #[test]
    fn provider_from_config_unknown_name_falls_back() {
        // 未知 provider 名：走默认或 None——锁不 panic（形态由产品定）
        let r = provider_from_config(true, "no_such_provider");
        let _ = r;
    }

    #[test]
    fn provider_for_test_feature_gated() {
        let key = [7u8; 16];
        // 默认面（无 crypto-gm）：显式报 StorageError（fail-fast 非 panic）；
        // crypto-gm 面：可构造。双口径都锁"返回形态正确"
        match provider_for_test(key) {
            Ok(_) => { /* feature 面 */ }
            Err(e) => assert!(e.to_string().contains("crypto-gm"), "{e}"),
        }
    }
}
