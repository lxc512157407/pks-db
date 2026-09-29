//! Fuzz target: SM4 分组密码 roundtrip
//!
//! 对任意 16 字节密钥 + 16 字节明文块：
//! - ECB 单块 encrypt→decrypt 必须还原原文；
//! - CBC 模式 encrypt→decrypt 必须还原原文（PKCS7 填充）。
//! 验证 SM4 加解密实现不 panic 且满足可逆性。
//!
//!   cargo +nightly fuzz run sm4_roundtrip_fuzz -- -runs=100000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_crypto::crypto::sm4::Sm4Cipher;

fuzz_target!(|data: &[u8]| {
    if data.len() < 32 {
        return;
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(&data[0..16]);
    let mut block = [0u8; 16];
    block.copy_from_slice(&data[16..32]);

    let cipher = Sm4Cipher::new(&key);

    // ECB 单块 roundtrip
    let ct = cipher.encrypt_block(&block);
    let pt = cipher.decrypt_block(&ct);
    assert_eq!(pt, block, "SM4 ECB 单块 encrypt→decrypt 必须还原原文");

    // CBC 模式：若 data 余下至少 16 字节作 IV，否则用零 IV
    let mut iv = [0u8; 16];
    if data.len() >= 48 {
        iv.copy_from_slice(&data[32..48]);
    }
    let cbc_ct = cipher.encrypt_cbc(&iv, &block);
    let cbc_pt = cipher.decrypt_cbc(&iv, &cbc_ct);
    assert_eq!(
        cbc_pt.as_deref(),
        Some(&block[..]),
        "SM4 CBC encrypt→decrypt 必须还原原文"
    );
});
