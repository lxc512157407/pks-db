//! SecureRecord 二进制结构定义
//!
//! 该模块只定义落盘格式常量和轻量结构，保持内部二进制优先。

/// SecureRecord 魔数，避免误解普通行格式。
pub const SECURE_MAGIC: &[u8; 4] = b"PKSR";

/// SecureRecord 当前版本，v2 增加 SM9 DEK 封装字段。
pub const SECURE_VERSION: u8 = 2;

/// v1 头部长度。
pub const V1_HEADER_LEN: usize = 4 + 1 + 1 + 1 + 2 + 4 + 32 + 4;

/// v2 头部长度。
pub const V2_HEADER_LEN: usize = V1_HEADER_LEN + 4 + 2;

/// 签名算法：无签名。
pub const SIG_NONE: u8 = 0;

/// 签名算法：SM2。
pub const SIG_SM2: u8 = 1;

/// 加密算法：SM4-GCM。
pub const ENC_SM4_GCM: u8 = 1;

/// 加密结果，ciphertext 内含 nonce + 密文 + tag。
#[derive(Debug, Clone)]
pub struct EncryptedBlob {
    /// 加密算法标识。
    pub alg: u8,
    /// 密文字节。
    pub ciphertext: Vec<u8>,
}

/// 解码后的 SecureRecord。
#[derive(Debug, Clone)]
pub struct SecureRecord {
    /// Provider 标识。
    pub provider_id: String,
    /// 加密结果。
    pub encrypted: EncryptedBlob,
    /// 明文 SM3 摘要。
    pub sm3_hash: [u8; 32],
    /// 签名算法。
    pub signature_alg: u8,
    /// 签名字节。
    pub signature: Vec<u8>,
    /// SM9 用户标识。
    pub sm9_user_id: Vec<u8>,
    /// SM9 封装后的 DEK 材料。
    pub wrapped_dek: Vec<u8>,
}
