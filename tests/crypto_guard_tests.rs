#![cfg(feature = "crypto-gm")]
use pks_db::storage::{CryptoGuard, IntegrityRecord, SM3_HASH_SIZE};

#[test]
fn test_sm3_hash() {
    let guard = CryptoGuard::new().unwrap();
    let data = b"Hello, PKS-DB!";
    let hash = guard.hash_data(data);
    assert_eq!(hash.len(), SM3_HASH_SIZE);
    // 相同数据产生相同哈希
    assert_eq!(hash, guard.hash_data(data));
    // 不同数据产生不同哈希
    assert_ne!(hash, guard.hash_data(b"Different data"));
}

#[test]
fn test_sm2_sign_verify() {
    let guard = CryptoGuard::new().unwrap();
    let data = b"Important data to sign";
    let sig = guard.sign(data).unwrap();
    assert!(guard.verify(data, &sig));
    // 篡改数据后验签失败
    assert!(!guard.verify(b"Tampered data", &sig));
}

#[test]
fn test_sm9_user_key() {
    let guard = CryptoGuard::new().unwrap();
    let user_id = b"user@example.com";
    let _user_key = guard.generate_user_key(user_id).unwrap();
    // 生成用户密钥成功（不崩溃即可）
}

#[test]
fn test_integrity_record() {
    let guard = CryptoGuard::new().unwrap();
    let data = b"Test data for integrity";
    let hash = guard.hash_data(data);
    let sig = guard.sign(data).unwrap();

    // 带签名的记录
    let record = IntegrityRecord::new(hash, Some(sig.to_bytes()));
    let bytes = record.to_bytes();
    let decoded = IntegrityRecord::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.hash, hash);
    assert!(decoded.signature.is_some());

    // 不带签名的记录
    let record = IntegrityRecord::new(hash, None);
    let bytes = record.to_bytes();
    let decoded = IntegrityRecord::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.hash, hash);
    assert!(decoded.signature.is_none());
}

#[test]
fn test_batch_hash() {
    let guard = CryptoGuard::new().unwrap();
    let data: Vec<&[u8]> = vec![b"row1", b"row2", b"row3"];
    let hashes = guard.batch_hash(&data);
    assert_eq!(hashes.len(), 3);
    // 每个哈希都不同
    assert_ne!(hashes[0], hashes[1]);
    assert_ne!(hashes[1], hashes[2]);
}

#[test]
fn test_batch_sign() {
    let guard = CryptoGuard::new().unwrap();
    let messages: Vec<&[u8]> = vec![b"msg1", b"msg2", b"msg3"];
    let sigs = guard.batch_sign(&messages).unwrap();
    assert_eq!(sigs.len(), 3);
    // 每个签名都能通过验签
    for (i, sig) in sigs.iter().enumerate() {
        assert!(
            guard.verify(messages[i], sig),
            "batch_sign signature {} failed verification",
            i
        );
    }
    // 不同消息产生不同签名
    assert_ne!(sigs[0].r, sigs[1].r);
}

#[test]
fn test_batch_wrap_key() {
    let guard = CryptoGuard::new().unwrap();
    let user_ids: Vec<&[u8]> = vec![
        b"alice@example.com",
        b"bob@example.com",
        b"charlie@example.com",
    ];
    let results = guard.batch_wrap_key(&user_ids, 32).unwrap();
    assert_eq!(results.len(), 3);
    for (i, (key, enc)) in results.iter().enumerate() {
        assert_eq!(key.len(), 32, "key {} length mismatch", i);
        assert_eq!(enc.len(), 65, "encapsulation {} length mismatch", i);
        assert_eq!(enc[0], 0x04, "encapsulation {} format byte mismatch", i);
    }
    assert_ne!(results[0].1, results[1].1);
}
