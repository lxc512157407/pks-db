use pks_db::crypto::big_int::U256;

#[test]
fn test_basic_arithmetic() {
    let a = U256::new(100, 0, 0, 0);
    let b = U256::new(200, 0, 0, 0);
    let sum = a.add_mod256(&b);
    assert_eq!(sum.words[0], 300);

    let diff = b.sub_mod256(&a);
    assert_eq!(diff.words[0], 100);
}

#[test]
fn test_from_bytes_be() {
    // "abc" = 0x616263
    let val = U256::from_bytes_be(&[0x61, 0x62, 0x63]).unwrap();
    assert_eq!(val.words[0], 0x616263);
    assert_eq!(
        val.to_hex(),
        "0000000000000000000000000000000000000000000000000000000000616263"
    );
}

#[test]
fn test_mod_arithmetic() {
    let p = U256::new(23, 0, 0, 0); // p = 23
    let a = U256::new(17, 0, 0, 0);
    let b = U256::new(19, 0, 0, 0);
    // (17 + 19) mod 23 = 36 mod 23 = 13
    let sum = a.add_mod(&b, &p);
    assert_eq!(sum.words[0], 13);
    // (17 * 19) mod 23 = 323 mod 23 = 1
    let prod = a.mul_mod(&b, &p);
    assert_eq!(prod.words[0], 1);
}

#[test]
fn test_inv_mod() {
    let p = U256::new(23, 0, 0, 0);
    let a = U256::new(7, 0, 0, 0);
    let inv = a.inv_mod(&p);
    // 7 * inv 鈮?1 (mod 23) 鈫?inv = 10 (鍥犱负 7*10=70=3*23+1)
    assert_eq!(inv.words[0], 10);
}

#[test]
fn test_mul_mod_large() {
    // SM2 妯℃暟 p 鐨勪綆 64 浣?    let p = U256::new(
        0xFFFFFFFF_00000000,
        0xFFFFFFFF_FFFFFFFF,
        0xFFFFFFFE_FFFFFFFF,
        0xFFFFFFFE_FFFFFFFF,
    );
    let a = U256::new(0x12345678_9ABCDEF0, 0, 0, 0);
    let b = U256::new(0xFEDCBA98_76543210, 0, 0, 0);
    let prod = a.mul_mod(&b, &p);
    assert!(!prod.is_zero());
    assert!(prod.lt(&p));
}
