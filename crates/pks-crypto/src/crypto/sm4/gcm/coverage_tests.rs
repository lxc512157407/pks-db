//! coverage_tests（自 gcm.rs 内联块外置，内容 1:1）。

#[cfg(test)]
// plan41 批 19：sm4/gcm.rs 补真空——proptest 已测属性面（往返/篡改/确定性），
// 本批补：长度校验边界/随机 nonce 封装往返/nonce 演化/空明文认证。

use super::*;

const KEY: [u8; 16] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
                       0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10];
const NONCE: [u8; 12] = [0u8; 12];

#[test]
fn encrypt_rejects_bad_nonce_length() {
    // 非 12 字节 nonce → None（try_into 失败）
    let bad: [u8; 11] = [0; 11];
    assert!(sm4_gcm_encrypt(&KEY, &bad, b"", b"pt").is_none());
    // 空切片也非 12
    assert!(sm4_gcm_encrypt(&KEY, &[], b"", b"pt").is_none());
}

#[test]
fn empty_plaintext_still_authenticated() {
    // 空明文 + AAD：tag 仍有效（GHASH 只覆盖 AAD）
    let (ct, tag) = sm4_gcm_encrypt(&KEY, &NONCE, b"aad-only", b"").unwrap();
    assert!(ct.is_empty());
    let pt = sm4_gcm_decrypt(&KEY, &NONCE, b"aad-only", &ct, &tag).unwrap();
    assert!(pt.is_empty());
    // 换 AAD → 认证失败
    assert!(sm4_gcm_decrypt(&KEY, &NONCE, b"other-aad", &ct, &tag).is_none());
}

#[test]
fn roundtrip_multiblock_lengths() {
    // 1/15/16/17/32/33/100 字节跨块边界
    for len in [1usize, 15, 16, 17, 32, 33, 100] {
        let pt: Vec<u8> = (0..len as u8).map(|i| i.wrapping_mul(7).wrapping_add(3)).collect();
        let (ct, tag) = sm4_gcm_encrypt(&KEY, &NONCE, b"hdr", &pt).unwrap();
        assert_eq!(ct.len(), pt.len(), "GCM 密文与明文等长（CTR 流密码）len={len}");
        let back = sm4_gcm_decrypt(&KEY, &NONCE, b"hdr", &ct, &tag).unwrap();
        assert_eq!(back, pt, "len={len} 往返");
    }
}

#[test]
fn ciphertext_bit_flip_rejected() {
    let pt = b"plan41 integrity check";
    let (mut ct, tag) = sm4_gcm_encrypt(&KEY, &NONCE, b"", pt).unwrap();
    ct[0] ^= 0x01;
    assert!(sm4_gcm_decrypt(&KEY, &NONCE, b"", &ct, &tag).is_none(), "密文 1bit 翻转拒绝");
}

#[test]
fn tag_bit_flip_rejected() {
    let pt = b"plan41 integrity check";
    let (ct, mut tag) = sm4_gcm_encrypt(&KEY, &NONCE, b"", pt).unwrap();
    tag[15] ^= 0x80;
    assert!(sm4_gcm_decrypt(&KEY, &NONCE, b"", &ct, &tag).is_none(), "tag 翻转拒绝");
}

#[test]
fn nonce_change_alters_ciphertext() {
    let pt = b"same plaintext";
    let (ct1, _) = sm4_gcm_encrypt(&KEY, &NONCE, b"", pt).unwrap();
    let nonce2: [u8; 12] = [1; 12];
    let (ct2, _) = sm4_gcm_encrypt(&KEY, &nonce2, b"", pt).unwrap();
    assert_ne!(ct1, ct2, "nonce 变化 → 密文变化（语义安全）");
    // 用错误 nonce 解密 → 认证失败
    let (_, tag2) = sm4_gcm_encrypt(&KEY, &nonce2, b"", pt).unwrap();
    assert!(sm4_gcm_decrypt(&KEY, &NONCE, b"", &ct2, &tag2).is_none());
}

#[test]
fn random_nonce_wrapper_roundtrip() {
    // 封装格式（nonce 打包进密文）往返
    let cipher = super::Sm4Cipher::new(&KEY);
    let pt = b"wrapped format roundtrip";
    let sealed = cipher.encrypt_with_random_nonce(pt, b"ctx").unwrap();
    let opened = cipher.decrypt_with_random_nonce(&sealed, b"ctx").unwrap();
    assert_eq!(opened, pt);
    // 两次加密 nonce 随机 → 密文不同
    let sealed2 = cipher.encrypt_with_random_nonce(pt, b"ctx").unwrap();
    assert_ne!(sealed, sealed2, "随机 nonce 不重用");
}
