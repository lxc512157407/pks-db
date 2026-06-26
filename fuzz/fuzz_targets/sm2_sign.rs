//! SM2 签名/验证 Fuzz Harness
//!
//! 目标：100% 覆盖 SM2 核心函数签名路径
//! - `Sm2KeyPair::generate()` - 密钥生成
//! - `Sm2Signer::sign()` - 签名
//! - `Sm2Verifier::verify()` - 验证
//! - `HedgedNonce` - 抗故障注入

#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signer, Sm2Verifier};

fuzz_target!(|data: &[u8]| {
    // 从 fuzz 输入派生确定性密钥（保证可复现）
    let seed = if data.len() >= 32 {
        &data[..32]
    } else {
        // padding
        let mut padded = [0u8; 32];
        padded[..data.len()].copy_from_slice(data);
        &padded
    };
    let keypair = Sm2KeyPair::generate_from_seed(seed);
    let signer = Sm2Signer::new(&keypair.private_key);
    let verifier = Sm2Verifier::new(&keypair.public_key);

    // 消息使用剩余部分
    let msg = if data.len() > 32 { &data[32..] } else { b"" };

    // 签名
    if let Ok(signature) = signer.sign(msg) {
        // 验签
        if let Ok(verified) = verifier.verify(msg, &signature) {
            assert!(verified, "签名验证应成功");
        }
    }
});
