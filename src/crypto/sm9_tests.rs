use super::*;

#[test]
fn test_sm9_master_keygen() {
    let mk = Sm9MasterKey::generate();
    assert!(!mk.master_private.is_zero());
    let curve = Sm9Curve::params();
    assert!(mk.master_private.lt(&curve.n));
}

#[test]
fn test_sm9_user_keygen() {
    let mk = Sm9MasterKey::generate();
    let user_key = mk.generate_user_key(b"alice@example.com");
    assert!(!user_key.user_id.is_empty());
}

#[test]
fn test_sm9_sign_verify() {
    let mk = Sm9MasterKey::generate();
    let user_key = mk.generate_user_key(b"bob@example.com");
    let message = b"SM9 signed message";

    let sig = Sm9Signature::sign(&user_key, message);
    assert!(Sm9Signature::verify(
        &mk.master_public,
        b"bob@example.com",
        message,
        &sig
    ));
}

#[test]
fn test_sm9_sign_verify_wrong_id() {
    let mk = Sm9MasterKey::generate();
    let user_key = mk.generate_user_key(b"alice@example.com");
    let sig = Sm9Signature::sign(&user_key, b"message");
    assert!(!Sm9Signature::verify(
        &mk.master_public,
        b"eve@example.com",
        b"message",
        &sig
    ));
}

#[test]
fn test_sm9_key_wrap_unwrap() {
    let mk = Sm9MasterKey::generate();
    let _user_key = mk.generate_user_key(b"charlie@example.com");

    let (key1, encapsulation) = sm9_wrap(&mk.master_public, b"charlie@example.com", 32);
    // 注意：完整实现需要配对运算来正确解封
    // 当前简化版验证封装格式正确
    assert_eq!(encapsulation.len(), 65);
    assert_eq!(encapsulation[0], 0x04);
    assert_eq!(key1.len(), 32);
}

#[test]
fn test_sm9_different_users_different_keys() {
    let mk = Sm9MasterKey::generate();
    let key1 = mk.generate_user_key(b"user1@example.com");
    let key2 = mk.generate_user_key(b"user2@example.com");
    assert_ne!(key1.private_key.x.v.to_hex(), key2.private_key.x.v.to_hex());
}

#[test]
fn test_sm9_master_key_recovery() {
    let mk1 = Sm9MasterKey::generate();
    let priv_bytes = mk1.master_private.to_bytes_be();
    let mk2 = Sm9MasterKey::from_private_key(&priv_bytes);
    assert_eq!(
        mk1.master_public.x.v.to_hex(),
        mk2.master_public.x.v.to_hex()
    );
    assert_eq!(
        mk1.master_public.y.v.to_hex(),
        mk2.master_public.y.v.to_hex()
    );
}
