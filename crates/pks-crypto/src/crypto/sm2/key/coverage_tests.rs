//! coverage_tests（自 key.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

/// 密钥对生成 → 私钥导出 → 恢复 → 公钥一致
#[test]
fn sm2_keypair_export_recover_roundtrip() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let sk = kp.export_private_key();
    let kp2 = Sm2KeyPair::from_private_key(sk.as_ref()).expect("from_private_key");
    assert_eq!(kp.export_public_key(), kp2.export_public_key(), "同私钥恢复同公钥");
}

/// from_private_key 拒绝全零私钥（H51：d ∈ [1, n-1]）
#[test]
fn sm2_zero_private_key_rejected() {
    assert!(Sm2KeyPair::from_private_key(&[0u8; 32]).is_err(), "d=0 必须拒绝");
}

/// from_private_key 拒绝超界私钥（d ≥ n）
#[test]
fn sm2_out_of_range_private_key_rejected() {
    // SM2 曲线 n（GB/T 3295-2016 推荐曲线阶）
    let n_hex = "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFF7203DF6B21C6052B53BBF40939D54123";
    let mut n_bytes = [0u8; 32];
    for i in 0..32 {
        n_bytes[i] = u8::from_str_radix(&n_hex[2 * i..2 * i + 2], 16).unwrap();
    }
    assert!(Sm2KeyPair::from_private_key(&n_bytes).is_err(), "d=n 必须拒绝");
}

/// from_private_key 长度语义：短输入右对齐宽容解析（≤32B），超长拒绝
/// （U256::from_bytes_be 产品行为——31 字节补零有效，33 字节 Err）
#[test]
fn sm2_private_key_length_semantics() {
    let short = Sm2KeyPair::from_private_key(&[1u8; 31]);
    assert!(short.is_ok(), "短输入右对齐补零是宽容解析（产品行为）");
    assert!(Sm2KeyPair::from_private_key(&[1u8; 33]).is_err(), ">32 字节拒绝");
    // 31 字节 [1,1,...,1] 应等价于 32 字节 [0,1,1,...,1]
    if let Ok(kp) = short {
        let mut b32 = [0u8; 32];
        b32[1..].copy_from_slice(&[1u8; 31]);
        let kp_ref = Sm2KeyPair::from_private_key(&b32).expect("32B ref");
        assert_eq!(kp.export_public_key(), kp_ref.export_public_key(), "右对齐等价性");
    }
}

/// 公钥导入往返：export_public_key → from_public_key_bytes
#[test]
fn sm2_public_key_import_roundtrip() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let pk = kp.export_public_key();
    let imported = Sm2KeyPair::from_public_key_bytes(&pk).expect("from_public_key_bytes");
    assert_eq!(imported.export_public_key(), pk, "公钥导入导出幂等");
}

/// 私钥签名 → 同密钥对验签通过；公钥实例验签同过
#[test]
fn sm2_sign_verify_same_keypair() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let sig = Sm2Signature::sign(&kp, b"pks-db coverage message").expect("sign");
    assert!(kp.verify(b"pks-db coverage message", &sig), "同密钥对验签");
}

/// 篡改消息验签失败
#[test]
fn sm2_verify_tampered_message_fails() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let sig = Sm2Signature::sign(&kp, b"original").expect("sign");
    assert!(!kp.verify(b"tampered", &sig), "篡改消息必须拒");
}

/// 跨密钥验签失败（消息被 A 签，B 的公钥验）
#[test]
fn sm2_verify_wrong_key_fails() {
    let a = Sm2KeyPair::generate().expect("A");
    let b = Sm2KeyPair::generate().expect("B");
    let sig = Sm2Signature::sign(&a, b"cross key").expect("sign");
    assert!(!b.verify(b"cross key", &sig), "B 验 A 的签名必须失败");
}

/// 批量签名与批量验签：全部通过且与逐条一致
#[test]
fn sm2_batch_sign_verify_roundtrip() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let msgs: Vec<&[u8]> = vec![b"m1", b"m2", b"m3", b"m4"];
    let sigs = kp.batch_sign(&msgs).expect("batch_sign");
    assert_eq!(sigs.len(), 4);
    let results = kp.batch_verify_same_pubkey(&msgs, &sigs);
    assert!(results.iter().all(|&r| r), "同公钥批量验签全过");
    // 逐条与批量等值
    for ((m, s), r) in msgs.iter().zip(&sigs).zip(&results) {
        assert_eq!(kp.verify(m, s), *r);
    }
}

/// batch_verify 长度不匹配：按 zip 短板处理不 panic（行为锁）
#[test]
fn sm2_batch_verify_mismatched_lengths_no_panic() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let msgs: Vec<&[u8]> = vec![b"a", b"b"];
    let sigs = kp.batch_sign(&[b"a"]).expect("one sig");
    let out = kp.batch_verify_same_pubkey(&msgs, &sigs);
    // 不 panic 即契约（长度语义实现自定）
    assert!(out.len() <= 2);
}

/// za_default 确定性：同密钥 ZA 值稳定（SM9/SM2 签名预处理的基座）
#[test]
fn sm2_za_default_deterministic() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let za1 = kp.za_default().expect("za");
    let za2 = kp.za_default().expect("za again");
    assert_eq!(za1, za2, "ZA 值确定性");
    assert_eq!(za1.len(), 32, "ZA 是 SM3 摘要 32 字节");
}

/// 惰性派生缓存生效：one_plus_d_inv/neg_d 访问器返回一致引用
#[test]
fn sm2_lazy_derived_accessors_stable() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let a = kp.one_plus_d_inv();
    let b = kp.one_plus_d_inv();
    assert_eq!(a, b, "OnceLock 缓存值稳定");
    assert_eq!(kp.neg_d(), kp.neg_d());
}

/// 8-bit comb 预计算表：首次构建后稳定
#[test]
fn sm2_precomputed_tables_stable() {
    let kp = Sm2KeyPair::generate().expect("generate");
    let (xs1, ys1) = kp.p_table_8bit();
    let (xs2, ys2) = kp.p_table_8bit();
    assert_eq!(xs1.as_ptr(), xs2.as_ptr(), "表缓存共享（OnceLock）");
    assert_eq!(xs1.len(), 256);
    assert_eq!(ys1.len(), 256);
}
