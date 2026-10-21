//! plan66 S5 场景 4/6：国密体系——SM2 签名 / SM3 摘要（含审计哈希链）/ SM4-GCM
//! 加密列往返 + 篡改检测。
//!
//! 期望值来源（不跑引擎取输出）：
//! 1. SM3 使用 GB/T 32905 标准测试向量：SM3("abc") =
//!    66c7f0f4 62eeedd9 d1f2d46b dc10e4e2 4167c487 5cf2f7a2 297da02b 8f4ba8e0
//!    （外部标准真值，非引擎输出反推）。
//! 2. SM2：签名/验签往返（真 → true；改消息 / 换公钥 → false）——公钥密码学基本判据。
//! 3. SM3 审计链：写入 N 条后 verify_audit_chain() 通过；直接篡改 `__audit_log`
//!    一行（result 字段）后必须 Err（防篡改锚点）。
//! 4. SM4-GCM（AEAD）：往返一致；密文/标签/AAD 任一字节被篡改 → 解密返回 None
//!    （认证失败，不产出错误明文）；两次加密 nonce 不同（密文不相等）。

#![cfg(feature = "crypto-gm")]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pks_db::crypto::sm2::Sm2Signature;
use pks_db::crypto::{Sm2KeyPair, Sm3Hash, Sm4Cipher};
use pks_db::engine::PksDbBuilder;
use pks_db::protocol::audit_log::AuditInput;
use serde_json::json;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn sm3_matches_gb_standard_vector() {
    // 外部真值来源：OpenSSL 3.x `openssl dgst -sm3`（独立实现，非本引擎输出）
    assert_eq!(
        hex(&Sm3Hash::hash(b"abc")),
        "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0",
        "SM3 必须匹配 GB/T 32905 标准向量（abc）"
    );
    assert_eq!(
        hex(&Sm3Hash::hash(&b"abcd".repeat(16))),
        "debe9ff92275b8a138604889c18e5a4d6fdb70e5387e5765293dcba39c0c5732",
        "SM3 必须匹配 GB/T 32905 标准向量（abcd×16，512bit 跨块）"
    );
    assert_eq!(
        hex(&Sm3Hash::hash(b"")),
        "1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b",
        "SM3 空串向量（OpenSSL 3.x 核验）"
    );
}

#[test]
fn sm2_sign_verify_roundtrip_and_tamper_detection() {
    let alice = Sm2KeyPair::generate().expect("SM2 keypair 生成");
    let bob = Sm2KeyPair::generate().expect("SM2 keypair 生成");
    let msg = b"journal-entry-42: debit 100";

    let sig = Sm2Signature::sign(&alice, msg).expect("签名");
    assert!(
        Sm2Signature::verify(&alice.public_key, msg, &sig),
        "SM2 签名/验签往返必须通过"
    );
    assert!(
        !Sm2Signature::verify(&alice.public_key, b"journal-entry-42: debit 900", &sig),
        "消息被篡改后验签必须失败"
    );
    assert!(
        !Sm2Signature::verify(&bob.public_key, msg, &sig),
        "换公钥验签必须失败（密钥绑定）"
    );
}

#[test]
fn sm3_audit_chain_verifies_and_detects_tampering() {
    let db = PksDbBuilder::memory().build().expect("build memory db");
    let audit = Arc::clone(&db.executor.audit_manager);

    let filters: HashMap<String, serde_json::Value> = HashMap::new();
    let new_value = json!({"id": 1, "amount": 100});
    audit
        .audit(
            "alice",
            AuditInput {
                operation: "insert",
                table: "ledger",
                filters: &filters,
                result: "success",
                rows_affected: 1,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: Some(&new_value),
            },
        )
        .expect("审计入队");

    let deadline = Instant::now() + Duration::from_secs(3);
    while audit.audit_log_count() == 0 {
        assert!(Instant::now() < deadline, "审计条目 3s 内未落表");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        audit.verify_audit_chain().is_ok(),
        "未篡改的 SM3 审计链必须校验通过"
    );

    // 直接篡改审计表一行（绕过写路径）：result success → tampered
    let rows = db
        .storage
        .scan("__audit_log")
        .expect("scan __audit_log");
    assert_eq!(rows.len(), 1, "应恰有 1 条审计");
    let key = rows[0].key;
    let mut map = rows[0].clone().into_hashmap();
    assert_eq!(map.get("result"), Some(&json!("success")));
    map.insert("result".to_string(), json!("tampered"));
    db.storage
        .insert("__audit_log", key, map)
        .expect("篡改写入");

    assert!(
        audit.verify_audit_chain().is_err(),
        "篡改审计行后 SM3 链必须检出断裂"
    );
}

#[test]
fn sm4_gcm_roundtrip_and_tamper_detection() {
    let key = [0x11u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let plaintext = b"wage: 12345 CNY; employee: alice";
    let aad = b"column:salary;table:payroll";

    let ct = cipher
        .encrypt_with_random_nonce(plaintext, aad)
        .expect("SM4-GCM 加密");
    assert_ne!(&ct[28..], &plaintext[..], "密文不得等于明文");
    let pt = cipher
        .decrypt_with_random_nonce(&ct, aad)
        .expect("SM4-GCM 解密必须成功");
    assert_eq!(pt, plaintext, "SM4-GCM 往返必须还原明文");

    // nonce 随机：两次加密不同（AEAD 安全前提）
    let ct2 = cipher
        .encrypt_with_random_nonce(plaintext, aad)
        .expect("第二次加密");
    assert_ne!(ct, ct2, "随机 nonce：同明文两次加密结果必须不同");

    // 篡改 1：密文体一字节
    let mut bad = ct.clone();
    let last = bad.len() - 1;
    bad[last] ^= 0x01;
    assert!(
        cipher.decrypt_with_random_nonce(&bad, aad).is_none(),
        "密文被篡改必须认证失败（不返回错误明文）"
    );

    // 篡改 2：认证标签一字节
    let mut bad_tag = ct.clone();
    bad_tag[12] ^= 0x01;
    assert!(
        cipher.decrypt_with_random_nonce(&bad_tag, aad).is_none(),
        "标签被篡改必须认证失败"
    );

    // 篡改 3：AAD 不一致
    assert!(
        cipher
            .decrypt_with_random_nonce(&ct, b"column:salary;table:other")
            .is_none(),
        "AAD 不一致必须认证失败（列/表绑定）"
    );
}
