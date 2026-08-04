//! crypto 派生与杂凑集成测试（kdf / retry / sm3-hmac / sm4-padding / sm9-hash）
//! 目标：kdf.rs (0%) / retry.rs (0%) / sm3/hash_helpers.rs (0%) / sm4/padding.rs (0%) / sm9/hash.rs (0%)

use pks_db::crypto::big_int::U256;
use pks_db::crypto::kdf::kdf;
use pks_db::crypto::retry::{MAX_RETRIES, crypto_retry};
use pks_db::crypto::sm3::hmac_sm3;
use pks_db::crypto::sm4::{pkcs7_pad, pkcs7_unpad};
use pks_db::crypto::sm9::hash::{HashMode, h1, h2, hash, hash_to_scalar};
use pks_db::error::PksError;

// ---------------- kdf.rs ----------------

#[test]
fn kdf_zero_len_returns_empty() {
    assert_eq!(kdf(b"material", 0).unwrap().len(), 0);
}

#[test]
fn kdf_single_round_and_partial() {
    // 1 轮（32 字节）
    let one = kdf(b"material", 32).unwrap();
    assert_eq!(one.len(), 32);
    // 不足一轮：33 字节 = 2 轮后截断，且前 32 字节与单轮一致
    let partial = kdf(b"material", 33).unwrap();
    assert_eq!(partial.len(), 33);
    assert_eq!(&partial[..32], &one[..]);
}

#[test]
fn kdf_multi_round_and_determinism() {
    let a = kdf(b"k", 100).unwrap();
    let b = kdf(b"k", 100).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.len(), 100);
    // 不同密钥材料产生不同输出
    let c = kdf(b"K", 100).unwrap();
    assert_ne!(a, c);
}

#[test]
fn kdf_empty_material() {
    let out = kdf(&[], 32).unwrap();
    assert_eq!(out.len(), 32);
}

// ---------------- retry.rs ----------------

#[test]
fn retry_succeeds_first_try() {
    let val = crypto_retry(3, "ctx", || Ok::<u32, Option<PksError>>(42u32)).unwrap();
    assert_eq!(val, 42);
}

#[test]
fn retry_recovers_after_none() {
    let mut calls = 0;
    let val = crypto_retry(5, "ctx", || {
        calls += 1;
        if calls < 3 {
            Err(None) // 需重试
        } else {
            Ok(7u32)
        }
    })
    .unwrap();
    assert_eq!(val, 7);
    assert_eq!(calls, 3);
}

#[test]
fn retry_fatal_error_propagates_immediately() {
    let mut calls = 0;
    let res = crypto_retry::<u32, _>(5, "ctx", || {
        calls += 1;
        Err(Some(PksError::CryptoError("fatal".into())))
    });
    assert!(res.is_err());
    // 致命错误立即返回，只调用一次
    assert_eq!(calls, 1);
}

#[test]
fn retry_exhausts_returns_crypto_error() {
    let mut calls = 0;
    let res = crypto_retry::<u32, _>(4, "SM2 签名", || {
        calls += 1;
        Err(None)
    });
    assert!(matches!(res, Err(PksError::CryptoError(_))));
    assert_eq!(calls, 4);
    // 错误消息包含上下文与次数
    if let Err(PksError::CryptoError(msg)) = res {
        assert!(msg.contains("SM2 签名"));
        assert!(msg.contains('4'));
    }
}

#[test]
fn retry_max_retries_const() {
    assert_eq!(MAX_RETRIES, 100);
}

// ---------------- sm3/hash_helpers.rs ----------------

#[test]
fn hmac_sm3_key_le_block() {
    // key <= 64 字节路径
    let mac = hmac_sm3(b"key", b"data");
    assert_eq!(mac.len(), 32);
    // 确定性
    assert_eq!(mac, hmac_sm3(b"key", b"data"));
    // 不同 data 不同结果
    assert_ne!(mac, hmac_sm3(b"key", b"data2"));
}

#[test]
fn hmac_sm3_key_gt_block() {
    // key > 64 字节路径：先哈希再 pad
    let long_key = vec![0xabu8; 100];
    let mac = hmac_sm3(&long_key, b"msg");
    assert_eq!(mac.len(), 32);
    // 不同长 key 不同结果
    assert_ne!(mac, hmac_sm3(&vec![0xabu8; 64], b"msg"));
}

#[test]
fn hmac_sm3_empty_inputs() {
    let m1 = hmac_sm3(&[], b"");
    let m2 = hmac_sm3(b"", b"x");
    assert_eq!(m1.len(), 32);
    assert_ne!(m1, m2);
    // 空 key + 空 data 不应全零（ipad/opad 引入非零）
    assert!(m1.iter().any(|&b| b != 0));
}

// ---------------- sm4/padding.rs ----------------

#[test]
fn pkcs7_pad_empty_full_block() {
    let p = pkcs7_pad(&[], 16);
    assert_eq!(p.len(), 16);
    assert!(p.iter().all(|&b| b == 16));
}

#[test]
fn pkcs7_pad_aligned_adds_full_block() {
    let data = b"1234567890123456"; // 16 字节，已对齐
    let p = pkcs7_pad(data, 16);
    assert_eq!(p.len(), 32);
    assert_eq!(&p[..16], data);
    assert!(p[16..].iter().all(|&b| b == 16));
}

#[test]
fn pkcs7_pad_unaligned() {
    let p = pkcs7_pad(b"abc", 16);
    assert_eq!(p.len(), 16);
    assert_eq!(&p[..3], b"abc");
    assert!(p[3..].iter().all(|&b| b == 13));
}

#[test]
fn pkcs7_roundtrip_various() {
    for (data, bs) in [
        (b"".as_slice(), 16usize),
        (b"abc".as_slice(), 16),
        (b"1234567890123456".as_slice(), 16),
        (b"hello world".as_slice(), 8),
    ] {
        let padded = pkcs7_pad(data, bs);
        let mut buf = padded.clone();
        let unpadded = pkcs7_unpad(&mut buf).unwrap();
        assert_eq!(unpadded, data);
    }
}

#[test]
fn pkcs7_unpad_invalid_returns_none() {
    // 空数据
    let mut empty: Vec<u8> = vec![];
    assert!(pkcs7_unpad(&mut empty).is_none());
    // pad_len=0
    let mut bad0 = vec![5u8, 5, 5, 0];
    assert!(pkcs7_unpad(&mut bad0).is_none());
    // pad_len > len
    let mut bad_big = vec![9u8];
    assert!(pkcs7_unpad(&mut bad_big).is_none());
    // 填充字节不一致：last=3 → pad_len=3，但 data[0]=9 != 3
    let mut bad_inc = vec![9u8, 3, 3];
    assert!(pkcs7_unpad(&mut bad_inc).is_none());
}

#[test]
#[should_panic(expected = "PKCS7 block_size")]
fn pkcs7_pad_zero_block_panics() {
    let _ = pkcs7_pad(b"x", 0);
}

#[test]
#[should_panic(expected = "PKCS7 block_size")]
fn pkcs7_pad_oversized_block_panics() {
    let _ = pkcs7_pad(b"x", 256);
}

// ---------------- sm9/hash.rs ----------------

fn small_modulus() -> U256 {
    // n = 255（>1），用于触发 hash_to_scalar 的 mod (n-1)+1 逻辑
    let mut nb = [0u8; 32];
    nb[31] = 0xFF;
    U256::from_bytes_be(&nb).unwrap()
}

#[test]
fn sm9_hash_h1_h2_produce_output() {
    let z = b"hello sm9";
    let h1out = hash(z, HashMode::H1);
    let h2out = hash(z, HashMode::H2);
    assert!(!h1out.is_empty());
    assert!(!h2out.is_empty());
    // 不同 mode 产生不同输出（mode 字节参与哈希）
    assert_ne!(h1out, h2out);
    // 确定性
    assert_eq!(h1out, hash(z, HashMode::H1));
}

#[test]
fn sm9_hash_to_scalar_in_range_nonzero() {
    let n = small_modulus();
    let s = hash_to_scalar(b"material", &n).unwrap();
    // 结果应在 [1, n-1]，非零
    assert!(!s.is_zero());
}

#[test]
fn sm9_h1_h2_to_scalar_nonzero() {
    let n = small_modulus();
    let a = h1(b"abc", &n).unwrap();
    let b = h2(b"abc", &n).unwrap();
    assert!(!a.is_zero());
    assert!(!b.is_zero());
    // H1/H2 用不同 mode，结果应不同
    assert_ne!(a.to_bytes_be(), b.to_bytes_be());
}
