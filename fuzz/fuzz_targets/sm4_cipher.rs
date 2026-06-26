//! SM4 加密/解密 Fuzz Harness
//!
//! 目标：100% 覆盖 SM4 核心路径
//! - `Sm4Cipher::new()` - 初始化
//! - `encrypt()` / `decrypt()` - 加解密
//! - ECB/CBC 模式

#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm4::{Sm4Cipher, Sm4Mode, Sm4Padding};

fuzz_target!(|data: &[u8]| {
    if data.len() < 32 {
        return; // key + 至少一块数据
    }
    
    // ECB 模式
    let key = &data[..16];
    let plaintext = &data[16..];
    
    let cipher_ebc = Sm4Cipher::new(key, Sm4Mode::Ecb, Sm4Padding::NoPadding);
    let ciphertext = cipher_ebc.encrypt(plaintext);
    let decrypted = cipher_ebc.decrypt(&ciphertext);
    assert_eq!(plaintext, decrypted.as_slice(), "ECB 加解密应一致");
    
    // CBC 模式（派生 iv）
    let iv = if data.len() >= 48 { &data[32..48] } else { &ciphertext[..16] };
    let cipher_cbc = Sm4Cipher::new(key, Sm4Mode::Cbc(iv.to_vec()), Sm4Padding::NoPadding);
    let ciphertext_cbc = cipher_cbc.encrypt(plaintext);
    let decrypted_cbc = cipher_cbc.decrypt(&ciphertext_cbc);
    assert_eq!(plaintext, decrypted_cbc.as_slice(), "CBC 加解密应一致");
});
