use pks_db::crypto::Sm3Hash;

fn bytes_to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

#[test]
fn debug_h1_sm3_rounds() {
    let data = b"Alice\x01";
    let prefix = 0x01u8;
    let ct: u32 = 1;

    // Round 1: SM3(0x01 || "Alice\x01" || 0x00000001)
    let mut h1 = Sm3Hash::new();
    h1.update(&[prefix]);
    h1.update(data);
    h1.update(&ct.to_be_bytes());
    let r1 = h1.finalize();
    eprintln!("Round 1 SM3: {}", bytes_to_hex(&r1));

    // Round 2: SM3(0x01 || "Alice\x01" || 0x00000002)
    let mut h2 = Sm3Hash::new();
    h2.update(&[prefix]);
    h2.update(data);
    h2.update(&2u32.to_be_bytes());
    let r2 = h2.finalize();
    eprintln!("Round 2 SM3: {}", bytes_to_hex(&r2));

    // Combined ha[0..40]
    let mut ha = [0u8; 40];
    ha[..32].copy_from_slice(&r1);
    ha[32..40].copy_from_slice(&r2[..8]);
    eprintln!("ha[0..40]: {}", bytes_to_hex(&ha));

    // Now reduce_40bytes
    let n = pks_db::crypto::ec::Sm9Curve::params().n;
    eprintln!("n: {}", bytes_to_hex(&n.to_bytes_be()));

    // Use hash_to_scalar (API changed: 2 args now)
    use pks_db::crypto::sm9::hash::hash_to_scalar;
    let result = hash_to_scalar(data, &n).expect("hash_to_scalar");
    eprintln!("Result: {}", bytes_to_hex(&result.to_bytes_be()));
    eprintln!("Expected: 2acc468c3926b0bdb2767e99ff26e084de9ced8dbc7d5fbf418027b667862fab");

    // Also test with the hasher directly computing SM3 input bytes
    // to compare with expected hash output
    let input = [prefix]
        .iter()
        .chain(data.iter())
        .chain(&ct.to_be_bytes())
        .copied()
        .collect::<Vec<u8>>();
    eprintln!("SM3 input ({:?}): {}", input.len(), bytes_to_hex(&input));

    // Try: what if the standard actually uses SM3(0x01 || ct || data)?
    // Let's test both orders
    let mut h_alt = Sm3Hash::new();
    h_alt.update(&[prefix]);
    h_alt.update(&ct.to_be_bytes());
    h_alt.update(data);
    let r_alt = h_alt.finalize();
    eprintln!(
        "Alt order (prefix||ct||data) SM3 r1: {}",
        bytes_to_hex(&r_alt)
    );

    // Try: what if ct is also prepended with 0 byte padding?
    // i.e., ct is sent as exactly 4 bytes, not big-endian
    // Already tested: ct.to_be_bytes() = [0, 0, 0, 1]

    // Also let me check if maybe gmsm uses a different padding scheme
    // or the byte order is different
}
