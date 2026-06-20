use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::sm2::{sm2_decrypt, sm2_ecdh, sm2_encrypt, Sm2KeyPair, Sm2Signature};

#[test]
fn test_sm2_keygen_and_curve() {
    let kp = Sm2KeyPair::generate().unwrap();
    let curve = Sm2Curve::params();
    assert!(curve.is_on_curve(&kp.public_key));
    assert!(!kp.private_key.is_zero());
    assert!(kp.private_key.lt(&curve.n));
}

#[test]
fn test_sm2_sign_verify() {
    let kp = Sm2KeyPair::generate().unwrap();
    let message = b"Hello, SM2 digital signature!";

    let sig = Sm2Signature::sign(&kp, message).unwrap();
    assert!(Sm2Signature::verify(&kp.public_key, message, &sig));
}

#[test]
fn test_sm2_sign_verify_wrong_message() {
    let kp = Sm2KeyPair::generate().unwrap();
    let sig = Sm2Signature::sign(&kp, b"correct message").unwrap();
    assert!(!Sm2Signature::verify(
        &kp.public_key,
        b"wrong message",
        &sig
    ));
}

#[test]
fn test_sm2_sign_verify_wrong_key() {
    let kp1 = Sm2KeyPair::generate().unwrap();
    let kp2 = Sm2KeyPair::generate().unwrap();
    let sig = Sm2Signature::sign(&kp1, b"message").unwrap();
    assert!(!Sm2Signature::verify(&kp2.public_key, b"message", &sig));
}

#[test]
fn test_sm2_signature_serialization() {
    let kp = Sm2KeyPair::generate().unwrap();
    let sig = Sm2Signature::sign(&kp, b"serialization test").unwrap();
    let bytes = sig.to_bytes();
    let sig2 = Sm2Signature::from_bytes(&bytes).unwrap();
    assert!(Sm2Signature::verify(
        &kp.public_key,
        b"serialization test",
        &sig2
    ));
}

#[test]
fn test_sm2_encrypt_decrypt() {
    let kp = Sm2KeyPair::generate().unwrap();
    let plaintext = b"SM2 public key encryption test data";
    let encrypted = sm2_encrypt(&kp.public_key, plaintext).unwrap();
    let decrypted = sm2_decrypt(&kp, &encrypted).unwrap();
    assert_eq!(decrypted, plaintext);
}

#[test]
fn test_sm2_encrypt_decrypt_wrong_key() {
    let kp1 = Sm2KeyPair::generate().unwrap();
    let kp2 = Sm2KeyPair::generate().unwrap();
    let encrypted = sm2_encrypt(&kp1.public_key, b"secret").unwrap();
    assert!(sm2_decrypt(&kp2, &encrypted).is_none());
}

#[test]
fn test_sm2_ecdh() {
    let kp1 = Sm2KeyPair::generate().unwrap();
    let kp2 = Sm2KeyPair::generate().unwrap();
    let shared1 = sm2_ecdh(&kp1, &kp2.public_key);
    let shared2 = sm2_ecdh(&kp2, &kp1.public_key);
    assert_eq!(shared1, shared2, "ECDH 鍙屾柟搴斿緱鍒扮浉鍚岀殑鍏变韩瀵嗛挜");
}

#[test]
fn test_sm2_export_import() {
    let kp = Sm2KeyPair::generate().unwrap();
    let priv_bytes = kp.export_private_key();
    let kp2 = Sm2KeyPair::from_private_key(&priv_bytes).unwrap();
    assert_eq!(kp.export_public_key(), kp2.export_public_key());
}
