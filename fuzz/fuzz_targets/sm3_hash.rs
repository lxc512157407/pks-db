//! SM3 哈希 Fuzz Harness
//!
//! 目标：100% 覆盖 SM3 核心哈希路径
//! - `Sm3Hasher::update()` - 流式更新
//! - `Sm3Hasher::finalize()` - 最终化
//! - `hmac_sm3()` - HMAC

#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm3::{Sm3Hasher, sm3, hmac_sm3};

fuzz_target!(|data: &[u8]| {
    // 单次哈希
    let hash1 = sm3(data);
    
    // 流式哈希
    let mut hasher = Sm3Hasher::new();
    hasher.update(data);
    let hash2 = hasher.finalize();
    assert_eq!(hash1, hash2, "单次 vs 流式应一致");
    
    // 分块哈希
    let mut hasher2 = Sm3Hasher::new();
    for chunk in data.chunks(64) {
        hasher2.update(chunk);
    }
    let hash3 = hasher2.finalize();
    assert_eq!(hash1, hash3, "分块应一致");
    
    // HMAC（使用简单派生 key）
    let key = if data.len() >= 16 { &data[..16] } else { b"0123456789abcdef" };
    let msg = if data.len() > 16 { &data[16..] } else { b"" };
    let hmac = hmac_sm3(key, msg);
    assert!(!hmac.is_empty(), "HMAC 应非空");
});
