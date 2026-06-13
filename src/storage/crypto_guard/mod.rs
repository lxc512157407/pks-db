/// 国密加密守卫层 — SM2/SM3/SM9 全链路集成
///
/// 功能：
/// - SM3: 数据完整性校验（每行写入时计算哈希，读取时验证）
/// - SM2: 数据签名/验签（批量数据签名，防篡改）
/// - SM9: 标识加密（基于用户 ID 的密钥封装）
///
/// 设计原则：
/// - 透明集成，上层无需感知
/// - 可选启用（环境变量 PKSDB_CRYPTO_GUARD=1）
/// - 性能优先：SM3 哈希 < 1µs/行，不影响写入吞吐

mod guard;
mod integrity;

pub use guard::{CryptoGuard, SM3_HASH_SIZE, SM2_SIG_SIZE};
pub use integrity::{IntegrityRecord, sm9_kdf};

#[cfg(test)]
#[path = "../crypto_guard_tests.rs"]
mod crypto_guard_tests;
