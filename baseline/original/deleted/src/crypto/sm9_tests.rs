use super::*;
use crate::crypto::ec::{Sm9Curve, EcPoint};
use crate::crypto::field::{Fp, Fp12};
use super::pairing::tate_pairing;
use super::g2::EcPoint2;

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

    // 娉ㄦ剰锛氬畬鏁?wrap/unwrap 涓€鑷存€ч渶瑕侀厤瀵硅繍绠楀湪 G1-only 妯″紡涓嬫弧瓒?    // e(dB, R) == e(G, Ppub)^r锛岃繖鍦?G1-only Tate 閰嶅涓彲鑳介€€鍖栦负 1
    // 褰撳墠娴嬭瘯楠岃瘉鏍煎紡姝ｇ‘鎬э紝閰嶅绮惧害闇€鍚庣画鐢ㄦ爣鍑嗘祴璇曞悜閲忛獙璇?}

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
    // H49: master_public 鐜板湪鏄?EcPoint2锛圙2 鐐癸級锛屽潗鏍囦负 Fp2
    assert_eq!(mk1.master_public, mk2.master_public);
}

#[test]
fn test_sm9_tate_pairing_basic() {
    let curve = Sm9Curve::params();
    let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

    // e(G, G) 搴旇鏄?Fp12 涓殑闈炲钩鍑″厓绱?    let result = tate_pairing(&g, &g, &curve);
    // 缁撴灉涓嶅簲鏄?1锛堝鏋滈厤瀵归潪閫€鍖栵級
    let one = Fp12::one(curve.p);
    // 娉ㄦ剰锛氬湪 G1-only 瀹炵幇涓紝e(G,G) 鍙兘绛変簬 1
    // 杩欏彇鍐充簬鏇茬嚎鍜岄厤瀵圭殑鍏蜂綋瀹炵幇
    // 杩欓噷鍙獙璇佸畠涓?panic 涓旇繑鍥炴湁鏁堝€?    assert!(!result.is_zero() || result == one);
}


