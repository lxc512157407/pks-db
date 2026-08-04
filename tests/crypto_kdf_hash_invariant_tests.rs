//! crypto 派生/杂凑/填充不变量测试（铁律 29 阶段 2 加固）
//! proptest ≥3：kdf 长度+确定性、hmac 确定性、pkcs7 往返（所有合法 block_size）。
//! crypto 阶段 3 豁免；真·GM/T KAT（sm3/sm4 国标向量）应单列 *_kat_tests.rs，本文件做结构不变量。

use proptest::prelude::*;

use pks_db::crypto::kdf::kdf;
use pks_db::crypto::sm3::hmac_sm3;
use pks_db::crypto::sm4::{pkcs7_pad, pkcs7_unpad};

proptest! {
    /// 不变量 1：kdf 输出长度精确等于请求长度
    #[test]
    fn kdf_output_length_matches_request(
        km in "[a-z]{0,20}",
        len in 0usize..256usize,
    ) {
        prop_assert_eq!(kdf(km.as_bytes(), len).unwrap().len(), len);
    }

    /// 不变量 2：kdf 确定性（相同输入 → 相同输出）
    #[test]
    fn kdf_is_deterministic(
        km in "[a-z]{0,20}",
        len in 0usize..256usize,
    ) {
        prop_assert_eq!(kdf(km.as_bytes(), len).unwrap(), kdf(km.as_bytes(), len).unwrap());
    }

    /// 不变量 3：pkcs7 pad→unpad 往返恢复原文（所有合法 block_size 1..=255）
    #[test]
    fn pkcs7_pad_unpad_roundtrip(
        data in "[a-z0-9]{0,60}",
        bs in 1u8..=255u8,
    ) {
        let padded = pkcs7_pad(data.as_bytes(), bs as usize);
        let mut buf = padded.clone();
        let unpadded = pkcs7_unpad(&mut buf).expect("合法填充应可去填充");
        prop_assert_eq!(unpadded.as_slice(), data.as_bytes());
    }

    /// 不变量 4：hmac-sm3 确定性（key 跨 64 字节阈值，覆盖两条 pad 路径）
    #[test]
    fn hmac_sm3_is_deterministic(
        key in "[a-z]{0,70}",
        msg in "[a-z]{0,40}",
    ) {
        prop_assert_eq!(
            hmac_sm3(key.as_bytes(), msg.as_bytes()),
            hmac_sm3(key.as_bytes(), msg.as_bytes())
        );
    }

    /// 不变量 5：kdf 输出前缀包含关系（连续轮次 SM3 拼接）——
    /// len 扩展时，前 len 字节与较短请求一致（计数器模式特性）
    #[test]
    fn kdf_extending_length_preserves_prefix(
        km in "[a-z]{1,10}",
        short in 1usize..32usize,
    ) {
        let s = kdf(km.as_bytes(), short).unwrap();
        let l = kdf(km.as_bytes(), short * 3).unwrap();
        prop_assert_eq!(&l[..short], &s[..]);
    }
}
