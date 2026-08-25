//! Plan 9 测试迁移：secure_record::internal_provider 集成测试（迁移自
//! src/storage/secure_record/internal_provider.rs）。
//!
//! 覆盖 InternalProvider 的 SM4-GCM 加解密、SM2 签名/验签路径。

use pks_db::storage::secure_record::{CryptoProvider, InternalProvider};

#[test]
fn internal_provider_fixed_key_encrypt_decrypt_round_trip() {
    let key = [0x42u8; 16];
    let provider = InternalProvider::new_for_test(key).unwrap();
    assert_eq!(provider.provider_id(), "internal-sm");

    let plaintext = b"hello pks-db";
    let aad = b"test-aad";
    let blob = provider.sm4_gcm_encrypt(plaintext, aad).unwrap();
    let decrypted = provider.sm4_gcm_decrypt(&blob, aad).unwrap();
    assert_eq!(decrypted, plaintext);
}

#[test]
fn internal_provider_sm2_sign_verify_round_trip() {
    let key = [0x43u8; 16];
    let provider = InternalProvider::new_for_test(key).unwrap();

    let data = b"test data for signing";
    let sig = provider.sm2_sign(data).unwrap();
    let valid = provider.sm2_verify(data, &sig).unwrap();
    assert!(valid);

    let invalid = provider.sm2_verify(b"tampered data", &sig).unwrap();
    assert!(!invalid);
}
