//! 临时调试：打印 H1 各阶段中间值
use pks_db::crypto::Sm3Hash;
use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;

#[test]
fn debug_h1_intermediates() {
    let curve = Sm9Curve::params();
    let n = curve.n;
    eprintln!("n = {}", hex::encode(n.to_bytes_be()));

    // Z = "Alice" || 0x01
    let z: Vec<u8> = [b"Alice".as_slice(), &[0x01u8]].concat();
    eprintln!("Z = {}", hex::encode(&z));

    // SM3 block 1: Z || ct=1
    let mut h1 = Sm3Hash::new();
    h1.update(&z);
    h1.update(&1u32.to_be_bytes());
    let block1 = h1.finalize();
    eprintln!("SM3(Z||ct1) = {}", hex::encode(&block1));

    // SM3 block 2: Z || ct=2
    let mut h2 = Sm3Hash::new();
    h2.update(&z);
    h2.update(&2u32.to_be_bytes());
    let block2 = h2.finalize();
    eprintln!("SM3(Z||ct2) = {}", hex::encode(&block2));

    // 方法 A: h[0..40] = block1[0..32] || block2[0..8]
    let ha_a: Vec<u8> = block1[..32]
        .iter()
        .chain(block2[..8].iter())
        .copied()
        .collect();
    eprintln!("Ha A (h[0..40]) = {}", hex::encode(&ha_a));

    // 方法 B: h[24..64] = block1[24..32] || block2[0..32]
    let ha_b: Vec<u8> = block1[24..32]
        .iter()
        .chain(block2[..32].iter())
        .copied()
        .collect();
    eprintln!("Ha B (h[24..64]) = {}", hex::encode(&ha_b));

    // 方法 C: h[0..40] 但作为低 320 bit（反转拼接顺序）
    let ha_c: Vec<u8> = block2[..32]
        .iter()
        .chain(block1[..8].iter())
        .copied()
        .collect();
    eprintln!("Ha C (block2||block1[..8]) = {}", hex::encode(&ha_c));

    let n_minus_1 = n.sub_mod256(&U256::ONE);

    // 对三种 Ha 做 mod (n-1) + 1
    use pks_db::crypto::big_int::U512;
    for (name, ha) in [("A", &ha_a[..]), ("B", &ha_b[..]), ("C", &ha_c[..])] {
        let hi = U512::from_bytes_be(ha).unwrap();
        let hmod = hi.mod_reduce(&n_minus_1);
        let hfinal = hmod.add_mod256(&U256::ONE);
        eprintln!("H1 method {} = {}", name, hex::encode(hfinal.to_bytes_be()));
    }

    eprintln!("Expected:     2acc468c3926b0bdb2767e99ff26e084de9ced8dbc7d5fbf418027b667862fab");
}
