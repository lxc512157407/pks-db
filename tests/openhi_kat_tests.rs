//! openHiTLS KAT regression tests for Plan 14 S14.7.
//!
//! These tests execute the checked-in openHiTLS reference vectors instead of
//! relying on documentation claims.

use pks_db::crypto::big_int::U256;
use pks_db::crypto::sm2::{compute_za, Sm2KeyPair, Sm2Signature};
use pks_db::crypto::{Sm3Hash, Sm4Cipher};

const SM2_ID: &[u8] = b"1234567812345678";

#[test]
fn sm2_signature_matches_openhitls_vectors() {
    let d = hex32("3945208F7B2144B13F36E38AC6D39F95889393692860B51A42FB81EF4DF7C5B8");
    let k = hex32("59276E27D506861A16680F3AD9C02DCCEF3CC1FA3CDBE4CE6D54B80DEAC1BC21");
    let expected_r = hex32("F5A03B0648D2C4630EEAC513E1BB81A15944DA3827D5B74143AC7EACEEE720B3");
    let expected_s = hex32("B1B6AA29DF212FD8763182BC0D421CA1BB9038FD1F7F42D4840B69C485BBC1AA");

    let keypair = Sm2KeyPair::from_private_key(&d).expect("openHiTLS SM2 private key must parse");
    let sig = Sm2Signature::sign_deterministic(
        &keypair,
        b"message digest",
        &U256::from_bytes_be(&k).expect("openHiTLS SM2 k must parse"),
        SM2_ID,
    )
    .expect("openHiTLS SM2 vector must sign");

    assert_eq!(sig.r.to_bytes_be(), expected_r);
    assert_eq!(sig.s.to_bytes_be(), expected_s);
}

#[test]
fn sm2_za_matches_openhitls_vectors() {
    let d = hex32("3945208F7B2144B13F36E38AC6D39F95889393692860B51A42FB81EF4DF7C5B8");
    let expected_za = hex32("B2E14C5C79C6DF5B85F4FE7ED8DB7A262B9DA7E07CCB0EA9F4747B8CCDA8A4F3");

    let keypair = Sm2KeyPair::from_private_key(&d).expect("openHiTLS SM2 private key must parse");
    let za = compute_za(&keypair.public_key, SM2_ID).expect("openHiTLS SM2 ZA must compute");

    assert_eq!(za, expected_za);
}

#[test]
fn sm3_hash_matches_openhitls_vectors() {
    assert_eq!(
        Sm3Hash::hash(b"abc"),
        hex32("66C7F0F462EEEDD9D1F2D46BDC10E4E24167C4875CF2F7A2297DA02B8F4BA8E0")
    );
    assert_eq!(
        Sm3Hash::hash(b""),
        hex32("1AB21D8355CFA17F8E61194831E81A8F22BEC8C728FEFB747ED035EB5082AA2B")
    );
}

#[test]
fn sm4_block_encrypt_matches_openhitls_vectors() {
    let key = hex16("0123456789ABCDEFFEDCBA9876543210");
    let plaintext = hex16("0123456789ABCDEFFEDCBA9876543210");
    let expected = hex16("681EDF34D206965E86B3E94F536E4246");

    let cipher = Sm4Cipher::new(&key);

    assert_eq!(cipher.encrypt_block(&plaintext), expected);
    assert_eq!(cipher.decrypt_block(&expected), plaintext);
}

fn hex16(input: &str) -> [u8; 16] {
    let bytes = decode_hex(input);
    bytes.try_into().expect("hex input must be 16 bytes")
}

fn hex32(input: &str) -> [u8; 32] {
    let bytes = decode_hex(input);
    bytes.try_into().expect("hex input must be 32 bytes")
}

fn decode_hex(input: &str) -> Vec<u8> {
    assert!(input.len().is_multiple_of(2), "hex length must be even");
    input
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let high = hex_nibble(pair[0]);
            let low = hex_nibble(pair[1]);
            (high << 4) | low
        })
        .collect()
}

fn hex_nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => panic!("invalid hex byte: {byte}"),
    }
}
