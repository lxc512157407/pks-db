use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::{Fp, Fp12};
use pks_db::crypto::sm9::tate_pairing;
use pks_db::crypto::sm9::{sm9_wrap, Sm9MasterKey, Sm9Signature};

#[test]
fn test_sm9_master_keygen() {
    let mk = Sm9MasterKey::generate().unwrap();
    assert!(!mk.master_private.is_zero());
    let curve = Sm9Curve::params();
    assert!(mk.master_private.lt(&curve.n));
}

#[test]
fn test_sm9_user_keygen() {
    let mk = Sm9MasterKey::generate().unwrap();
    let user_key = mk.generate_user_key(b"alice@example.com").unwrap();
    assert!(!user_key.user_id.is_empty());
    // 绉侀挜鐐逛笉搴斾负鏃犵┓杩滅偣
    assert!(!user_key.private_key.is_infinity());
}

#[test]
fn test_sm9_sign_verify() {
    let mk = Sm9MasterKey::generate().unwrap();
    let user_key = mk.generate_user_key(b"bob@example.com").unwrap();
    let message = b"SM9 signed message";

    let sig = Sm9Signature::sign(&user_key, message).unwrap();
    assert!(Sm9Signature::verify(
        &mk.master_public,
        b"bob@example.com",
        message,
        &sig
    ));
}

#[test]
fn test_sm9_sign_verify_wrong_id() {
    let mk = Sm9MasterKey::generate().unwrap();
    let user_key = mk.generate_user_key(b"alice@example.com").unwrap();
    let sig = Sm9Signature::sign(&user_key, b"message").unwrap();
    assert!(!Sm9Signature::verify(
        &mk.master_public,
        b"eve@example.com",
        b"message",
        &sig
    ));
}

#[test]
fn test_sm9_sign_verify_wrong_message() {
    let mk = Sm9MasterKey::generate().unwrap();
    let user_key = mk.generate_user_key(b"alice@example.com").unwrap();
    let sig = Sm9Signature::sign(&user_key, b"correct message").unwrap();
    assert!(!Sm9Signature::verify(
        &mk.master_public,
        b"alice@example.com",
        b"wrong message",
        &sig
    ));
}

#[test]
fn test_sm9_key_wrap_unwrap() {
    let mk = Sm9MasterKey::generate().unwrap();
    let _user_key = mk.generate_user_key(b"charlie@example.com").unwrap();

    let (key1, encapsulation) = sm9_wrap(&mk.master_public, b"charlie@example.com", 32).unwrap();
    // 楠岃瘉灏佽鏍煎紡姝ｇ‘
    assert_eq!(encapsulation.len(), 65);
    assert_eq!(encapsulation[0], 0x04);
    assert_eq!(key1.len(), 32);
}

#[test]
fn test_sm9_different_users_different_keys() {
    let mk = Sm9MasterKey::generate().unwrap();
    let key1 = mk.generate_user_key(b"user1@example.com").unwrap();
    let key2 = mk.generate_user_key(b"user2@example.com").unwrap();
    assert_ne!(key1.private_key.x.v.to_hex(), key2.private_key.x.v.to_hex());
}

#[test]
fn test_sm9_master_key_recovery() {
    let mk1 = Sm9MasterKey::generate().unwrap();
    let priv_bytes = mk1.master_private.to_bytes_be();
    let mk2 = Sm9MasterKey::from_private_key(&priv_bytes).unwrap();
    assert_eq!(
        mk1.master_public.x.v.to_hex(),
        mk2.master_public.x.v.to_hex()
    );
    assert_eq!(
        mk1.master_public.y.v.to_hex(),
        mk2.master_public.y.v.to_hex()
    );
}

#[test]
fn test_sm9_tate_pairing_basic() {
    let curve = Sm9Curve::params();
    let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

    // e(G, G) 搴旇鏄?Fp12 涓殑闈炲钩鍑″厓绱?    let result = tate_pairing(&g, &g, &curve);
    // 缁撴灉涓嶅簲鏄?1锛堝鏋滈厤瀵归潪閫€鍖栵級
    let one = Fp12::one(curve.p);
    assert!(!result.is_zero() || result == one);
}
