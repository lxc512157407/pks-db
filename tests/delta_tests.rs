//! pax_incremental/delta.rs 专项覆盖测试
//!
//! 覆盖 encode_delta_payload / decode_delta_payload / BitPatch::diff /
//! BitPatch::apply 全部 public API 的正常路径 + 边界 + 错误路径，以及
//! coalesce_run_length / encoded_run_length_size / flush_literal 私有函数
//! 的全部分支（通过 encode 间接触发）。

use pks_db::storage::pax_incremental::delta::{
    BitPatch, decode_delta_payload, encode_delta_payload,
};

/// 拼接一个 RLE 编码帧（magic + tag + original_len + run_count + runs）
fn build_rle_frame(original_len: u32, runs: &[(u8, u32, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"PDR2");
    out.push(1u8); // TAG_RUN_LENGTH
    out.extend_from_slice(&original_len.to_le_bytes());
    out.extend_from_slice(&(runs.len() as u32).to_le_bytes());
    for (tag, len, payload) in runs {
        out.push(*tag);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(payload);
    }
    out
}

// ═══════════════════════════════════════════════════════════════════════
//  encode_delta_payload
// ═══════════════════════════════════════════════════════════════════════

/// 空输入：run_length_size(13) >= raw.len()(0) → 返回原始空 Vec
#[test]
fn encode_empty_returns_raw_empty() {
    let out = encode_delta_payload(&[]);
    assert!(out.is_empty(), "空输入应返回空 Vec（RLE 无收益）");
}

/// 短输入（<4 重复）：RLE 帧头开销 13 字节 >= raw.len() → 返回原始
#[test]
fn encode_short_input_returns_raw_when_rle_no_gain() {
    let raw = [1u8, 2, 3];
    let out = encode_delta_payload(&raw);
    assert_eq!(out, raw, "短输入 RLE 无收益应返回原始字节");
}

/// 输入恰为 3 字节相同（< MIN_REPEAT_RUN=4）→ 走 literal，帧开销 > 原始 → 返回原始
#[test]
fn encode_three_repeat_below_threshold_returns_raw() {
    let raw = [7u8, 7, 7];
    let out = encode_delta_payload(&raw);
    assert_eq!(out, raw, "3 个重复（<4）不应触发 RLE");
}

/// 20 个连续相同字节（>= MIN_REPEAT_RUN 且 RLE 帧大小 18 < 20）触发 RLE 压缩
#[test]
fn encode_large_repeat_triggers_rle() {
    let raw = vec![9u8; 20];
    let out = encode_delta_payload(&raw);
    assert_eq!(&out[..4], b"PDR2", "应以 magic 开头");
    assert_eq!(out[4], 1, "tag 应为 TAG_RUN_LENGTH");
    // original_len = 20
    assert_eq!(u32::from_le_bytes(out[5..9].try_into().unwrap()), 20);
    // run_count = 1
    assert_eq!(u32::from_le_bytes(out[9..13].try_into().unwrap()), 1);
    // run: tag=1(Repeat), len=20, byte=9
    assert_eq!(out[13], 1);
    assert_eq!(u32::from_le_bytes(out[14..18].try_into().unwrap()), 20);
    assert_eq!(out[18], 9);
    // 解码还原
    let decoded = decode_delta_payload(&out).expect("解码失败");
    assert_eq!(decoded, raw);
}

/// 混合输入：literal + repeat + literal，验证 coalesce 分段（足够长以触发 RLE 压缩）
#[test]
fn encode_mixed_literal_repeat_literal() {
    // [1,2] literal(2) + [8×20] repeat(20) + [5,6,7] literal(3) = 25 bytes
    // RLE 帧大小 = 13 + (5+2) + (5+1) + (5+3) = 34 > 25 → 不压缩
    // 需要更大 repeat：[1,2] + [8×40] + [5,6,7] = 45 bytes
    // RLE 帧大小 = 13 + 7 + 6 + 8 = 34 < 45 → 压缩
    let mut raw = vec![1u8, 2];
    raw.extend_from_slice(&[8u8; 40]);
    raw.extend_from_slice(&[5, 6, 7]);
    let out = encode_delta_payload(&raw);
    assert_eq!(&out[..4], b"PDR2");
    // 应有 3 个 run：Literal(2) + Repeat(40) + Literal(3)
    assert_eq!(u32::from_le_bytes(out[9..13].try_into().unwrap()), 3);
    let decoded = decode_delta_payload(&out).expect("解码失败");
    assert_eq!(decoded, raw);
}

/// 全部 literal（无 >=4 重复）且长度 > 13 → 触发 RLE 但全 literal run
#[test]
fn encode_all_literal_long_input() {
    // 20 个不同字节 → 单个 literal run(20)，帧大小=13+5+20=38 > 20 → 返回原始
    let raw: Vec<u8> = (0..20u8).collect();
    let out = encode_delta_payload(&raw);
    // RLE 无收益（38 > 20）→ 返回原始
    assert_eq!(out, raw);
}

/// 大量重复触发 RLE 显著压缩
#[test]
fn encode_large_repeat_compresses_well() {
    let raw = vec![42u8; 1000];
    let out = encode_delta_payload(&raw);
    assert!(out.len() < raw.len(), "RLE 应显著压缩");
    assert_eq!(&out[..4], b"PDR2");
    let decoded = decode_delta_payload(&out).expect("解码失败");
    assert_eq!(decoded, raw);
}

/// 连续两个 repeat run（中间无 literal）边界
#[test]
fn encode_two_adjacent_repeat_runs() {
    // [0,0,0,0] + [1,1,1,1]：理论可合并为更长 run，但 coalesce 按"相同字节"分段
    // 因字节不同，分成两个 Repeat run
    let raw = vec![0u8, 0, 0, 0, 1, 1, 1, 1];
    let out = encode_delta_payload(&raw);
    let decoded = decode_delta_payload(&out).expect("解码失败");
    assert_eq!(decoded, raw);
}

// ═══════════════════════════════════════════════════════════════════════
//  decode_delta_payload — 正常路径
// ═══════════════════════════════════════════════════════════════════════

/// 非 magic 前缀：直接返回 stored 副本
#[test]
fn decode_non_magic_returns_copy() {
    let stored = [1u8, 2, 3, 4, 5];
    let out = decode_delta_payload(&stored).expect("解码失败");
    assert_eq!(out, stored);
}

/// 解码纯 repeat run
#[test]
fn decode_repeat_run_only() {
    let frame = build_rle_frame(5, &[(1, 5, &[9u8])]);
    let out = decode_delta_payload(&frame).expect("解码失败");
    assert_eq!(out, vec![9u8; 5]);
}

/// 解码纯 literal run
#[test]
fn decode_literal_run_only() {
    let frame = build_rle_frame(3, &[(0, 3, &[1u8, 2, 3])]);
    let out = decode_delta_payload(&frame).expect("解码失败");
    assert_eq!(out, vec![1u8, 2, 3]);
}

/// 解码多 run 混合
#[test]
fn decode_mixed_runs() {
    let frame = build_rle_frame(
        9,
        &[
            (0, 2, &[1u8, 2]),    // Literal(2)
            (1, 4, &[8u8]),       // Repeat(4)
            (0, 3, &[5u8, 6, 7]), // Literal(3)
        ],
    );
    let out = decode_delta_payload(&frame).expect("解码失败");
    assert_eq!(out, vec![1u8, 2, 8, 8, 8, 8, 5, 6, 7]);
}

/// 解码 run_count=0（空 payload，original_len=0）
#[test]
fn decode_zero_runs() {
    let frame = build_rle_frame(0, &[]);
    let out = decode_delta_payload(&frame).expect("解码失败");
    assert!(out.is_empty());
}

// ═══════════════════════════════════════════════════════════════════════
//  decode_delta_payload — 错误路径
// ═══════════════════════════════════════════════════════════════════════

/// magic 前缀但 header < 13 字节 → truncated header 错误
#[test]
fn decode_truncated_header_returns_err() {
    let mut short = b"PDR2".to_vec();
    short.extend_from_slice(&[1u8, 2, 3]); // 仅 7 字节 < 13
    let err = decode_delta_payload(&short).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// magic + tag 错误（tag=2 非 TAG_RUN_LENGTH）→ unsupported tag
#[test]
fn decode_unsupported_tag_returns_err() {
    let mut bad = Vec::new();
    bad.extend_from_slice(b"PDR2");
    bad.push(2u8); // 错误 tag
    bad.extend_from_slice(&10u32.to_le_bytes()); // original_len
    bad.extend_from_slice(&0u32.to_le_bytes()); // run_count
    let err = decode_delta_payload(&bad).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// run header 截断（pos+5 > stored.len()）→ run header truncated
#[test]
fn decode_run_header_truncated_returns_err() {
    // 声明 1 个 run 但无 run 数据
    let mut bad = Vec::new();
    bad.extend_from_slice(b"PDR2");
    bad.push(1u8);
    bad.extend_from_slice(&10u32.to_le_bytes()); // original_len
    bad.extend_from_slice(&1u32.to_le_bytes()); // run_count=1，但无 run 体
    let err = decode_delta_payload(&bad).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// literal run 截断（pos+len > stored.len()）→ literal run truncated
#[test]
fn decode_literal_run_truncated_returns_err() {
    // 声明 Literal len=5 但只提供 2 字节 payload
    let mut bad = Vec::new();
    bad.extend_from_slice(b"PDR2");
    bad.push(1u8);
    bad.extend_from_slice(&5u32.to_le_bytes()); // original_len=5
    bad.extend_from_slice(&1u32.to_le_bytes()); // run_count=1
    bad.push(0u8); // Literal tag
    bad.extend_from_slice(&5u32.to_le_bytes()); // len=5
    bad.extend_from_slice(&[1u8, 2]); // 仅 2 字节 < 5
    let err = decode_delta_payload(&bad).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// repeat run 截断（pos >= stored.len()，缺少 byte）→ repeat run truncated
#[test]
fn decode_repeat_run_truncated_returns_err() {
    let mut bad = Vec::new();
    bad.extend_from_slice(b"PDR2");
    bad.push(1u8);
    bad.extend_from_slice(&5u32.to_le_bytes()); // original_len=5
    bad.extend_from_slice(&1u32.to_le_bytes()); // run_count=1
    bad.push(1u8); // Repeat tag
    bad.extend_from_slice(&5u32.to_le_bytes()); // len=5
    // 缺少 repeat byte
    let err = decode_delta_payload(&bad).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// 无效 run tag（tag=5）→ invalid delta run tag
#[test]
fn decode_invalid_run_tag_returns_err() {
    let mut bad = Vec::new();
    bad.extend_from_slice(b"PDR2");
    bad.push(1u8);
    bad.extend_from_slice(&5u32.to_le_bytes()); // original_len=5
    bad.extend_from_slice(&1u32.to_le_bytes()); // run_count=1
    bad.push(5u8); // 无效 tag
    bad.extend_from_slice(&5u32.to_le_bytes()); // len=5
    bad.push(9u8); // byte
    let err = decode_delta_payload(&bad).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// 解码后长度与 original_len 不符 → length mismatch
#[test]
fn decode_length_mismatch_returns_err() {
    // 声明 original_len=10 但实际 run 只产出 5 字节
    let frame = build_rle_frame(10, &[(1, 5, &[9u8])]);
    let err = decode_delta_payload(&frame).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

// ═══════════════════════════════════════════════════════════════════════
//  BitPatch::diff / apply
// ═══════════════════════════════════════════════════════════════════════

/// diff 长度不匹配 → None
#[test]
fn bitpatch_diff_length_mismatch_returns_none() {
    let base = [1u8, 2, 3];
    let target = [1u8, 2];
    assert!(BitPatch::diff(&base, &target).is_none());
}

/// diff 完全相同 → flips 为空
#[test]
fn bitpatch_diff_identical_yields_empty_flips() {
    let base = [1u8, 2, 3];
    let patch = BitPatch::diff(&base, &base).expect("应返回 Some");
    assert!(patch.flips.is_empty());
    assert_eq!(patch.len, 3);
}

/// diff 部分字节不同 → flips 记录 bit_mask
#[test]
fn bitpatch_diff_records_bit_flips() {
    let base = [0b0000_0001u8, 0b0000_0000, 0b1111_0000];
    let target = [0b0000_0011u8, 0b0000_0000, 0b1111_1111];
    let patch = BitPatch::diff(&base, &target).expect("应返回 Some");
    // 第 0 字节 XOR=0b0000_0010，第 1 字节无变化，第 2 字节 XOR=0b0000_1111
    assert_eq!(patch.flips.len(), 2);
    assert_eq!(patch.flips[0].byte_offset, 0);
    assert_eq!(patch.flips[0].bit_mask, 0b0000_0010);
    assert_eq!(patch.flips[1].byte_offset, 2);
    assert_eq!(patch.flips[1].bit_mask, 0b0000_1111);
}

/// apply 长度不匹配 → None
#[test]
fn bitpatch_apply_length_mismatch_returns_none() {
    let base = [1u8, 2, 3];
    let target = [4u8, 5, 6];
    let patch = BitPatch::diff(&base, &target).expect("diff");
    let wrong_base = [1u8, 2];
    assert!(patch.apply(&wrong_base).is_none());
}

/// diff→apply 往返还原 target
#[test]
fn bitpatch_diff_apply_roundtrip() {
    let base = [0u8; 8];
    let target = [0u8, 1, 0, 2, 0, 4, 0, 8];
    let patch = BitPatch::diff(&base, &target).expect("diff");
    let restored = patch.apply(&base).expect("apply");
    assert_eq!(restored, target);
}

/// apply 应用到不同 base 产生组合效果（XOR 语义）
#[test]
fn bitpatch_apply_xor_semantics() {
    // base=0x00, target=0xFF → mask=0xFF
    let base = [0u8];
    let target = [255u8];
    let patch = BitPatch::diff(&base, &target).expect("diff");
    // 应用到 0x0F → 0x0F ^ 0xFF = 0xF0
    let other_base = [0b0000_1111u8];
    let result = patch.apply(&other_base).expect("apply");
    assert_eq!(result, vec![0b1111_0000u8]);
}

/// diff 空输入 → 空 flips
#[test]
fn bitpatch_diff_empty_inputs() {
    let patch = BitPatch::diff(&[], &[]).expect("空输入应返回 Some");
    assert_eq!(patch.len, 0);
    assert!(patch.flips.is_empty());
    let restored = patch.apply(&[]).expect("apply");
    assert!(restored.is_empty());
}

/// apply 遇到 byte_offset >= out.len() 的损坏 flip → None（防御路径）
#[test]
fn bitpatch_apply_out_of_bounds_offset_returns_none() {
    use pks_db::storage::pax_incremental::delta::BitFlip;
    // 构造 len=2 但 flip 指向 offset 10（越界）
    let corrupted = BitPatch {
        len: 2,
        flips: vec![BitFlip {
            byte_offset: 10,
            bit_mask: 0xFF,
        }],
    };
    let base = [0u8, 0];
    assert!(corrupted.apply(&base).is_none(), "越界 flip 应返回 None");
}

// ═══════════════════════════════════════════════════════════════════════
//  往返不变量（proptest）
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn proptest_encode_decode_roundtrip() {
    use proptest::prelude::*;

    proptest!(
        |(raw in proptest::collection::vec(any::<u8>(), 0..512))| {
            let encoded = encode_delta_payload(&raw);
            let decoded = decode_delta_payload(&encoded).expect("decode 应成功");
            prop_assert_eq!(decoded, raw);
        }
    )
}

#[test]
fn proptest_encode_smaller_or_equal_when_large_repeat() {
    use proptest::prelude::*;

    // 当 raw 是大块重复时，编码后必然不大于原始
    proptest!(
        |(byte in any::<u8>(), len in 64usize..2048)| {
            let raw = vec![byte; len];
            let encoded = encode_delta_payload(&raw);
            prop_assert!(encoded.len() <= raw.len());
        }
    )
}

#[test]
fn proptest_bitpatch_diff_apply_roundtrip() {
    use proptest::prelude::*;

    proptest!(
        |(base in proptest::collection::vec(any::<u8>(), 0..256),
          mask_seed in any::<u64>())| {
            // xorshift 从种子生成等长 mask，避免 prop_assume 拒绝率过高
            let mut state = mask_seed;
            let target: Vec<u8> = base
                .iter()
                .map(|&b| {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    b ^ (state as u8)
                })
                .collect();
            let patch = BitPatch::diff(&base, &target).expect("diff");
            let restored = patch.apply(&base).expect("apply");
            prop_assert_eq!(restored, target);
        }
    )
}
