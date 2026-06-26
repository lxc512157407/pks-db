//! 临时调试测试：打印 SM9 user key 派生的中间值

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::sm9::Sm9MasterKey;
use pks_db::crypto::sm9::hash::hash_to_scalar;

fn hex_to_bytes(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).unwrap())
        .collect()
}

fn show(label: &str, v: &U256) {
    let bytes = v.to_bytes_be();
    let hex: String = bytes.iter().map(|b| format!("{:02X}", b)).collect();
    println!("{} = 0x{}", label, hex);
}

#[test]
fn debug_user_key_intermediate_values() {
    let curve = Sm9Curve::params();
    let ks_hex = "000130E78459D78545CB54C587E02CF480CE0B66340F319F348A1D5B1F2DC5F4";
    let ks_bytes = hex_to_bytes(ks_hex);
    let ks = U256::from_bytes_be(&ks_bytes).expect("ks");

    show("ks", &ks);
    show("n ", &curve.n);
    show("p ", &curve.p);
    show("gx", &curve.gx);
    show("gy", &curve.gy);

    // h1 = H1("Alice" || 0x01)
    let mut h1_input = b"Alice".to_vec();
    h1_input.push(0x01);
    let h1 = hash_to_scalar(&h1_input, &curve.n).expect("h1");
    show("h1", &h1);

    let h1_expected_hex = "2acc468c3926b0bdb2767e99ff26e084de9ced8dbc7d5fbf418027b667862fab";
    let h1_expected = U256::from_bytes_be(&hex_to_bytes(h1_expected_hex)).unwrap();
    show("h1_expected", &h1_expected);
    assert_eq!(h1.to_bytes_be(), h1_expected.to_bytes_be(), "h1 不匹配");

    // t1 = (ks + h1) mod n
    let t1 = ks.add_mod(&h1, &curve.n);
    show("t1 = (ks + h1) mod n", &t1);

    // t2 = t1^-1 mod n
    let t2 = t1.inv_mod(&curve.n);
    show("t2 = t1^-1 mod n", &t2);

    // 验证 t2 * t1 == 1 mod n
    let verify = t2.mul_mod(&t1, &curve.n);
    show("t2 * t1 mod n (应为 1)", &verify);

    // 通过 generate_user_key API 验证
    let master = Sm9MasterKey::from_private_key(&ks_bytes).expect("master");
    let user = master.generate_user_key(b"Alice").expect("user");
    show("[via API] dB.x", &user.private_key.x.v);
    show("[via API] dB.y", &user.private_key.y.v);

    println!("Expected dB.x = 0xA5702F05CF1315305E2D6EB64B0DEB923DB1A0BCF0CAFF90523AC8754AA69820");
    println!("Expected dB.y = 0x78559A844411F9825C109F5EE3F52D720DD01785392A727BB1556952B2B013D3");
}
