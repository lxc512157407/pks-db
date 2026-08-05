//! 行级 SecureRecord 存储安全层
//!
//! 该模块提供可插拔 Provider 与二进制 SecureRecord，供存储后端在落盘字节层透明封装。

mod codec;
mod gmcrypto_provider;
mod internal_provider;
mod provider;
pub(crate) mod provider_utils;
mod record_ops;
mod selector;
mod types;

pub use codec::{decode_record, encode_record, is_secure_record};
pub use gmcrypto_provider::GmCryptoProvider;
pub use internal_provider::InternalProvider;
pub use provider::CryptoProvider;
pub use record_ops::{open_record, seal_record};
#[doc(hidden)]
pub use selector::provider_for_test;
pub use selector::{SharedCryptoProvider, provider_from_config, provider_from_env};
pub use types::{ENC_SM4_GCM, EncryptedBlob, SIG_NONE, SIG_SM2, SecureRecord};
