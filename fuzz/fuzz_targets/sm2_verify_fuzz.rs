//! Fuzz target: SM2 签名解析与验签路径
//!
//! 经典密码学 fuzz 面：对任意 64 字节签名 + 任意长度公钥/消息：
//! - Sm2Signature::from_bytes 永不 panic（Ok/Err 均可）；
//! - Sm2KeyPair::from_public_key_bytes 永不 panic；
//! - 两者均解析成功时，kp.verify(msg, &sig) 必须返回 bool 而不 panic
//!   （畸形点/签名应安全返回 false，而非崩溃）。
//!
//!   cargo +nightly fuzz run sm2_verify_fuzz -- -runs=200000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_crypto::crypto::sm2::{Sm2KeyPair, Sm2Signature};

fuzz_target!(|data: &[u8]| {
    if data.len() < 64 {
        return;
    }
    let mut sig_bytes = [0u8; 64];
    sig_bytes.copy_from_slice(&data[0..64]);
    let sig = match Sm2Signature::from_bytes(&sig_bytes) {
        Ok(s) => s,
        Err(_) => return, // 畸形签名：不 panic 即可
    };

    let rest = &data[64..];
    let kp = match Sm2KeyPair::from_public_key_bytes(rest) {
        Ok(k) => k,
        Err(_) => return,
    };

    // 永不 panic：畸形点/签名应安全返回 bool
    let _result: bool = kp.verify(rest, &sig);
});
