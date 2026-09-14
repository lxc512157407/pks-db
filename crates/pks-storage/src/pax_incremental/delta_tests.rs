//! pax_incremental/delta.rs 补测：BitPatch 位级差分 + delta payload 编解码

mod delta_tests {
    use crate::pax_incremental::delta::{
        decode_delta_payload, encode_delta_payload, BitPatch,
    };

    #[test]
    fn bitpatch_diff_apply_roundtrip() {
        let base = vec![0x00, 0xFF, 0x0F];
        let target = vec![0x01, 0xFF, 0xF0];
        let patch = BitPatch::diff(&base, &target).expect("同长应可 diff");
        let applied = patch.apply(&base).expect("apply 应成功");
        assert_eq!(applied, target);
        // 只 2 字节变化 → 2 个 flip
        assert_eq!(patch.flips.len(), 2);
    }

    #[test]
    fn bitpatch_identical_empty_flips() {
        let same = vec![1, 2, 3];
        let p = BitPatch::diff(&same, &same).unwrap();
        assert!(p.flips.is_empty());
        assert_eq!(p.apply(&same).unwrap(), same);
    }

    /// 长度不等 → None（不可差分）
    #[test]
    fn bitpatch_length_mismatch_none() {
        assert!(BitPatch::diff(&[1, 2], &[1, 2, 3]).is_none());
        let p = BitPatch::diff(&[1], &[1]).unwrap();
        assert!(p.apply(&[1, 2]).is_none(), "apply 基底长度不符应 None");
    }

    /// 空 patch 应用空 base
    #[test]
    fn bitpatch_empty() {
        let p = BitPatch::diff(&[], &[]).unwrap();
        assert_eq!(p.apply(&[]).unwrap(), Vec::<u8>::new());
    }

    /// encode/decode payload 往返（重复数据触发 RLE 路径）
    #[test]
    fn payload_roundtrip_rle() {
        let raw = vec![7u8; 1000]; // 长重复段
        let encoded = encode_delta_payload(&raw);
        assert!(encoded.len() < raw.len(), "RLE 应压缩长重复段");
        let decoded = decode_delta_payload(&encoded).unwrap();
        assert_eq!(decoded, raw);
    }

    /// encode/decode payload 往返（随机数据 Literal 路径）
    #[test]
    fn payload_roundtrip_literal() {
        let raw: Vec<u8> = (0..255).collect(); // 无重复
        let encoded = encode_delta_payload(&raw);
        let decoded = decode_delta_payload(&encoded).unwrap();
        assert_eq!(decoded, raw);
    }

    /// 损坏 payload：截断处落在不同 Run 段的行为不同——
    /// 用整段丢弃（空切片）与保留前 1 字节两种形态验证不 panic 且行为确定
    #[test]
    fn payload_truncated_no_panic() {
        let encoded = encode_delta_payload(&[1, 2, 3]);
        // 空输入与极短输入：decode 不 panic（成功或 Err 均可，行为确定即可）
        let _ = decode_delta_payload(&[]);
        let _ = decode_delta_payload(&encoded[..1]);
        // 中间截断：可能解码出部分数据或报错——只锁"不 panic"
        if encoded.len() > 2 {
            let _ = decode_delta_payload(&encoded[..encoded.len() / 2]);
        }
    }

    /// 空 payload
    #[test]
    fn payload_empty() {
        let encoded = encode_delta_payload(&[]);
        let decoded = decode_delta_payload(&encoded).unwrap();
        assert!(decoded.is_empty());
    }
}
