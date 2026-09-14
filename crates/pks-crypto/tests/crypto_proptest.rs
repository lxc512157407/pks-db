//! pks-crypto 密码学原语属性测试
//!
//! Plan41 §11.18 第二轮：密码学域深水区——SM3 流式哈希 / HMAC-SM3 / SM4-GCM
//! 的密码学不变式（crates 内已有 683 单测，本文件补**属性契约**面）。
//!
//! 属性清单：
//! 1. SM3 分块不变式：任意消息任意切分方式流式 update，摘要与一次性 hash 相同
//!    （Merkle–Damgård 结构的正确性契约，padding 边界 55/56/63/64 字节全探索）
//! 2. SM3 确定性 + 雪花效应（输入 1 bit 翻转 → 摘要大幅变化）
//! 3. HMAC-SM3 结构性质：不同 key 不同 tag；同 key 同消息确定
//! 4. SM4-GCM 往返：encrypt→decrypt 还原明文（任意 key/nonce/aad/明文长度）
//! 5. SM4-GCM AAD 完整性：AAD 篡改 → 解密拒绝；密文篡改 → 拒绝；tag 篡改 → 拒绝
//! 6. SM4-GCM 确定性：同 (key, nonce) 同明文同密文；nonce 变化 → 密文变化
//!
//! crypto 模块在 `crypto-gm` feature 门后，无 feature 时本文件空编译。
#![cfg(feature = "crypto-gm")]

use pks_crypto::crypto::sm3::{hmac_sm3, Sm3Hash};
use pks_crypto::crypto::sm4::gcm::{sm4_gcm_decrypt, sm4_gcm_encrypt};
use proptest::prelude::*;

fn any_bytes(max_len: usize) -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(proptest::num::u8::ANY, 0..max_len)
}

fn any_key() -> impl Strategy<Value = [u8; 16]> {
    proptest::collection::vec(proptest::num::u8::ANY, 16)
        .prop_map(|v| v.try_into().unwrap())
}

fn any_nonce() -> impl Strategy<Value = [u8; 12]> {
    proptest::collection::vec(proptest::num::u8::ANY, 12)
        .prop_map(|v| v.try_into().unwrap())
}

proptest! {
    /// 属性 1：SM3 分块不变式——任意切分方式流式 update == 一次性 hash
    /// 切分点集合精心覆盖 padding 边界（55/56/63/64 的块边界家族）
    #[test]
    fn prop_sm3_chunking_invariant(
        msg in any_bytes(200),
        cut1 in 0usize..130,
        cut2 in 0usize..130,
    ) {
        let one_shot = Sm3Hash::hash(&msg);

        // 三段流式（cut1 <= cut2 由排序保证覆盖乱序输入的等价性）
        let (a, b) = (cut1.min(cut2), cut1.max(cut2));
        let a = a.min(msg.len());
        let b = b.min(msg.len());
        let mut h = Sm3Hash::new();
        h.update(&msg[..a]);
        h.update(&msg[a..b]);
        h.update(&msg[b..]);
        prop_assert_eq!(h.finalize(), one_shot, "3-chunk streaming must equal one-shot");

        // 逐字节流式（极端切分：每字节一次 update）
        let mut h = Sm3Hash::new();
        for byte in &msg {
            h.update(std::slice::from_ref(byte));
        }
        prop_assert_eq!(h.finalize(), one_shot, "byte-by-byte streaming must equal one-shot");

        // 64 字节整块流式（块边界对齐）
        let mut h = Sm3Hash::new();
        for chunk in msg.chunks(64) {
            h.update(chunk);
        }
        prop_assert_eq!(h.finalize(), one_shot, "64B-aligned streaming must equal one-shot");
    }

    /// 属性 1b：padding 边界族枚举（55/56/63/64 精确长度）
    #[test]
    fn prop_sm3_padding_boundaries(
        pad_len in 54usize..66,
        suffix in any_bytes(70),
    ) {
        // 消息长度精确落在 padding 边界：len < 56 单块 / >= 56 双块
        let msg: Vec<u8> = std::iter::repeat(0xA5u8).take(pad_len).chain(suffix).collect();
        let one_shot = Sm3Hash::hash(&msg);

        let mut h = Sm3Hash::new();
        h.update(&msg[..pad_len]);
        h.update(&msg[pad_len..]);
        prop_assert_eq!(h.finalize(), one_shot, "split at padding boundary");
    }

    /// 属性 2：SM3 确定性 + 雪花效应
    #[test]
    fn prop_sm3_deterministic_avalanche(
        msg in any_bytes(100),
        flip_pos in 0usize..100,
    ) {
        let d1 = Sm3Hash::hash(&msg);
        let d2 = Sm3Hash::hash(&msg);
        prop_assert_eq!(d1, d2, "hash must be deterministic");

        // 翻转一个 bit → 摘要汉明距离应显著大于 0（雪花效应，阈值取宽松 40/256）
        let mut flipped = msg.clone();
        if flip_pos < flipped.len() {
            flipped[flip_pos] ^= 0x01;
            let df = Sm3Hash::hash(&flipped);
            let hamming: u32 = d1
                .iter()
                .zip(df.iter())
                .map(|(a, b)| (a ^ b).count_ones())
                .sum();
            prop_assert!(hamming > 40, "avalanche too weak: {hamming}/256 bits differ");
        }
    }

    /// 属性 3：HMAC-SM3——确定性 + key 敏感性
    #[test]
    fn prop_hmac_key_sensitivity(
        key1 in any_bytes(64),
        key2 in any_bytes(64),
        msg in any_bytes(128),
    ) {
        let t1a = hmac_sm3(&key1, &msg);
        let t1b = hmac_sm3(&key1, &msg);
        prop_assert_eq!(t1a, t1b, "HMAC must be deterministic for same key+msg");

        // 不同 key（确保确实不同）→ 不同 tag（碰撞概率 2^-256 可忽略）
        proptest::prop_assume!(key1 != key2);
        let t2 = hmac_sm3(&key2, &msg);
        prop_assert_ne!(t1a, t2, "different keys must produce different tags");

        // 不同消息 → 不同 tag
        let mut other = msg.clone();
        if !other.is_empty() {
            other[0] ^= 0xFF;
            let t3 = hmac_sm3(&key1, &other);
            prop_assert_ne!(t1a, t3, "different messages must produce different tags");
        }
    }

    /// 属性 4：SM4-GCM 往返——encrypt→decrypt 还原明文
    #[test]
    fn prop_gcm_roundtrip(
        key in any_key(),
        nonce in any_nonce(),
        aad in any_bytes(64),
        plaintext in any_bytes(300),
    ) {
        let Some((ciphertext, tag)) = sm4_gcm_encrypt(&key, &nonce, &aad, &plaintext) else {
            panic!("encrypt rejected valid inputs (aad {} pt {})", aad.len(), plaintext.len());
        };
        let decrypted = sm4_gcm_decrypt(&key, &nonce, &aad, &ciphertext, &tag);
        prop_assert_eq!(decrypted.as_deref(), Some(plaintext.as_slice()), "GCM roundtrip must restore plaintext");
    }

    /// 属性 5：SM4-GCM 认证——AAD/密文/tag 任一篡改 → 解密拒绝
    #[test]
    fn prop_gcm_tamper_rejected(
        key in any_key(),
        nonce in any_nonce(),
        aad in any_bytes(48),
        plaintext in any_bytes(128),
        tamper_pos in 0usize..200,
    ) {
        let Some((ct, tag)) = sm4_gcm_encrypt(&key, &nonce, &aad, &plaintext) else {
            panic!("encrypt rejected valid inputs");
        };

        // 篡改 AAD
        if !aad.is_empty() {
            let mut bad_aad = aad.clone();
            let idx = tamper_pos % bad_aad.len();
            bad_aad[idx] ^= 0x01;
            prop_assert!(sm4_gcm_decrypt(&key, &nonce, &bad_aad, &ct, &tag).is_none(), "tampered AAD must be rejected");
        }
        // 篡改密文
        if !ct.is_empty() {
            let mut bad_ct = ct.clone();
            let idx = tamper_pos % bad_ct.len();
            bad_ct[idx] ^= 0x01;
            prop_assert!(sm4_gcm_decrypt(&key, &nonce, &aad, &bad_ct, &tag).is_none(), "tampered ciphertext must be rejected");
        }
        // 篡改 tag
        let mut bad_tag = tag;
        bad_tag[tamper_pos % 16] ^= 0x01;
        prop_assert!(sm4_gcm_decrypt(&key, &nonce, &aad, &ct, &bad_tag).is_none(), "tampered tag must be rejected");
        // 阴性对照：未篡改必须成功（防全拒假阳性）
        prop_assert!(sm4_gcm_decrypt(&key, &nonce, &aad, &ct, &tag).is_some());
    }

    /// 属性 6：SM4-GCM 确定性 + nonce 敏感性
    /// GCM 是流密码：空明文密文恒空，nonce 差异体现在 tag 上——
    /// 比较 (ciphertext, tag) 二元组而非裸密文
    #[test]
    fn prop_gcm_determinism_nonce_sensitivity(
        key in any_key(),
        nonce1 in any_nonce(),
        nonce2 in any_nonce(),
        plaintext in any_bytes(128),
    ) {
        let r1 = sm4_gcm_encrypt(&key, &nonce1, b"", &plaintext).unwrap();
        let r2 = sm4_gcm_encrypt(&key, &nonce1, b"", &plaintext).unwrap();
        prop_assert_eq!(r1.clone(), r2, "same key+nonce must be deterministic");

        proptest::prop_assume!(nonce1 != nonce2);
        let r3 = sm4_gcm_encrypt(&key, &nonce2, b"", &plaintext).unwrap();
        prop_assert_ne!(r1, r3, "nonce reuse detection: different nonces must differ");
    }
}
