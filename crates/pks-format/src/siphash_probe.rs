// 临时探针（对拍后删）
fn sipround(v0: &mut u64, v1: &mut u64, v2: &mut u64, v3: &mut u64) {
    *v0 = v0.wrapping_add(*v1);
    *v1 = v1.rotate_left(13);
    *v1 ^= *v0;
    *v0 = v0.rotate_left(32);
    *v2 = v2.wrapping_add(*v3);
    *v3 = v3.rotate_left(16);
    *v3 ^= *v2;
    *v0 = v0.wrapping_add(*v3);
    *v3 = v3.rotate_left(21);
    *v3 ^= *v0;
    *v2 = v2.wrapping_add(*v1);
    *v1 = v1.rotate_left(17);
    *v1 ^= *v2;
    *v2 = v2.rotate_left(32);
}
fn variant(k0: u64, k1: u64, data: &[u8], c: usize, d: usize, fin: u64) -> u64 {
    let mut v0 = k0 ^ 0x736f6d6570736575;
    let mut v1 = k1 ^ 0x646f72616e646f6d;
    let mut v2 = k0 ^ 0x6c7967656e657261;
    let mut v3 = k1 ^ 0x74657374696e6721;
    for ch in data.chunks_exact(8) {
        let m = u64::from_le_bytes(ch.try_into().unwrap());
        v3 ^= m;
        for _ in 0..c { sipround(&mut v0, &mut v1, &mut v2, &mut v3); }
        v0 ^= m;
    }
    let mut last = [0u8; 8];
    let rem = data.chunks_exact(8).remainder();
    last[..rem.len()].copy_from_slice(rem);
    last[7] = data.len() as u8;
    let m = u64::from_le_bytes(last);
    v3 ^= m;
    for _ in 0..c { sipround(&mut v0, &mut v1, &mut v2, &mut v3); }
    v0 ^= m;
    v2 ^= fin;
    for _ in 0..d { sipround(&mut v0, &mut v1, &mut v2, &mut v3); }
    v0 ^ v1 ^ v2 ^ v3
}
#[test]
fn probe_variants() {
    println!("c1d3/ff: {:016x}", variant(0, 0, &[], 1, 3, 0xff));
    println!("c2d4/ff: {:016x}  (std 锚 726fdb47dd0e0e31)", variant(0, 0, &[], 2, 4, 0xff));
    println!("c1d3/ee: {:016x}", variant(0, 0, &[], 1, 3, 0xee));
}
