use pks_db::crypto::big_int::U256;
use pks_db::crypto::sm9::hash::h1;

#[test]
fn h1_alice_matches_gmsm() {
    let expected = "2acc468c3926b0bdb2767e99ff26e084de9ced8dbc7d5fbf418027b667862fab";

    let n =
        hex::decode("FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFF").unwrap();
    let n = U256::from_bytes_be(&n).unwrap();

    let input: Vec<u8> = [b"Alice".as_slice(), &[0x01u8]].concat();
    let h1_result = h1(&input, &n).expect("H1 computation");

    let result_hex = hex::encode(h1_result.to_bytes_be());
    assert_eq!(
        result_hex,
        expected.to_lowercase(),
        "H1(Alice||0x01) must match gmsm reference"
    );
}
