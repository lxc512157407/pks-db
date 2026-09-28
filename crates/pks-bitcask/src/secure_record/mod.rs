//! 行级 SecureRecord 存储安全层
//!
//! 该模块提供可插拔 Provider 与二进制 SecureRecord，供存储后端在落盘字节层透明封装。

mod codec;
#[cfg(feature = "crypto-gm")]
mod gmcrypto_provider;
#[cfg(feature = "crypto-gm")]
mod internal_provider;
mod provider;
pub(crate) mod provider_utils;
mod record_ops;
mod selector;
mod types;

pub use codec::{decode_record, encode_record, is_secure_record};
#[cfg(feature = "crypto-gm")]
pub use gmcrypto_provider::GmCryptoProvider;
#[cfg(feature = "crypto-gm")]
pub use internal_provider::InternalProvider;
pub use provider::CryptoProvider;
pub use record_ops::{open_record, seal_record};
#[doc(hidden)]
pub use selector::provider_for_test;
pub use selector::{SharedCryptoProvider, provider_from_config, provider_from_env};
// provider_from_key_file_env 本身在 selector.rs 内以
// `#[cfg(feature = "crypto-gm")]` 门控；此处 re-export 必须同步门控，
// 否则 crypto-gm 关闭时整 crate 触发 E0432（未配置项被无条件引用）。
#[cfg(feature = "crypto-gm")]
pub use selector::provider_from_key_file_env;
pub use types::{ENC_SM4_GCM, EncryptedBlob, SIG_NONE, SIG_SM2, SecureRecord};