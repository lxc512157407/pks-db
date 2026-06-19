//! SecureRecord 二进制结构定义
//!
//! 该模块只定义落盘格式常量和轻量结构，保持内部二进制优先。

/// H99 修复：SecureRecord 魔数扩展到 8 字节，降低碰撞概率。
/// 原 4 字节 "PKSR" 碰撞概率 ~1/2^32，8 字节 "PKSRSEC\0" 碰撞概率 ~1/2^64。
pub const SECURE_MAGIC: &[u8; 8] = b"PKSRSEC\x00";

/// SecureRecord 当前版本，v2 增加 SM9 DEK 封装字段。
pub const SECURE_VERSION: u8 = 2;

/// v1 头部长度（H99: 魔数扩展到 8 字节，偏移量 +4）。
pub const V1_HEADER_LEN: usize = 8 + 1 + 1 + 1 + 2 + 4 + 32 + 4;

/// v2 头部长度（H100: 增加 nonce_len 2 字段）。
pub const V2_HEADER_LEN: usize = V1_HEADER_LEN + 4 + 2 + 2;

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
    /// H100 修复：防重放 nonce（16 字节随机值），包含在 hash 计算中。
    /// 相同明文 + 不同 nonce → 不同 hash，防止重放攻击。
    pub nonce: Vec<u8>,
}
