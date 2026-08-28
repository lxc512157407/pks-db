//! plan38 S1：FOR+bitpack 定宽帧（ENC_TAG_V5_FORBP=8）roundtrip 测试。
//!
//! 覆盖：各定宽 typed 变体的写→读值级保真、null 语义、全同值（bit_width=0）、
//! 窄值域 Decimal128（Q1 主场景：16B 存 2 位小数）、位打包跨字节边界、
//! 宽值域不适用回落（不产 v5 帧的负例）。

use pks_storage::columnar_store::types::TypedColumn;
use pks_storage::columnar_store::ColumnBlock;
use pks_storage::pax_backend::PaxBlock;
use pks_storage::pax_backend::utils::{
    read_column_block_from_slice, read_pax_block_v3_parallel, write_pax_block_with, CompressionAlgo,
};
use std::sync::Arc;

/// 构造一个含单列的块并整体序列化（块头+keys+deleted+列帧），再整块读回。
/// 单列直读 read_column_block_from_slice 验证 enc_tag 分发与帧体解析。
fn roundtrip_block(col: ColumnBlock, n: usize) -> ColumnBlock {
    let block = PaxBlock {
        keys: (1..=n as i64).collect(),
        columns: vec![col],
        deleted: vec![false; n],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
    };
    let mut buf = Vec::new();
    write_pax_block_with(&mut buf, &block, CompressionAlgo::None).expect("write block");
    // 读回整块（v3 帧带 CRC，走 read_pax_block_parallel 的 enc_tag 分发）
    let (rb, _) =
        read_pax_block_v3_parallel(&buf, 1, None)
            .expect("read block");
    assert_eq!(rb.columns.len(), 1);
    rb.columns.into_iter().next().unwrap()
}

/// 断言读回列是 v5 帧（写侧确实走了 FORBP 而非 v4-fixed 回落）：
/// 直接序列化单列帧看 enc_tag。
fn assert_encoded_as_v5(col: &ColumnBlock) {
    // 复用 roundtrip_block 的写路径，但检查字节：v3 帧 [crc:4][row_count:4]
    // [keys][deleted][col_frame]——col_frame 首部 data_count:4 + enc_tag:4。
    let block = PaxBlock {
        keys: (1..=col.row_count as i64).collect(),
        columns: vec![unsafe_col_clone(col)],
        deleted: vec![false; col.row_count],
        row_count: col.row_count,
        bloom: None,
        evicted: false,
        estimated_size: 0,
    };
    let mut buf = Vec::new();
    write_pax_block_with(&mut buf, &block, CompressionAlgo::None).expect("write");
    // 定位列帧起点：4(crc)+4(row_count)+n*8(keys)+n(deleted)
    let n = col.row_count;
    let mut off = 4 + 4 + n * 8 + n;
    let enc_tag = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap());
    assert_eq!(
        enc_tag, 8,
        "列未走 FORBP 编码（enc_tag={enc_tag}，期望 8）——检查写侧适用判定"
    );
}

/// 测试辅助：浅拷贝列（测试内独占，无并发写）
fn unsafe_col_clone(col: &ColumnBlock) -> ColumnBlock {
    ColumnBlock {
        data: clone_typed(&col.data),
        pending: Vec::new(),
        null_bitmap: col.null_bitmap.clone(),
        zone_map: None,
        encoding: col.encoding.clone(),
        row_count: col.row_count,
    }
}

fn clone_typed(t: &TypedColumn) -> TypedColumn {
    use TypedColumn::*;
    match t {
        I64(v) => I64(Arc::new(v.as_ref().clone())),
        I32(v) => I32(Arc::new(v.as_ref().clone())),
        U64(v) => U64(Arc::new(v.as_ref().clone())),
        U32(v) => U32(v.clone()),
        Date(v) => Date(Arc::new(v.as_ref().clone())),
        Time(v) => Time(Arc::new(v.as_ref().clone())),
        Timestamp(v) => Timestamp(Arc::new(v.as_ref().clone())),
        Decimal128(v, s) => Decimal128(Arc::new(v.as_ref().clone()), *s),
        Str(v) => Str(Arc::new(pks_common_if_needed(v))),
        _ => panic!("clone_typed: 未覆盖变体"),
    }
}

fn pks_common_if_needed(
    v: &pks_common::storage_backend::VarLenBuffer,
) -> pks_common::storage_backend::VarLenBuffer {
    v.clone()
}

/// 构造带 null 位图的定宽列（null 行值为默认 0，validity 标记）
fn fixed_col(data: TypedColumn, nulls: Vec<bool>) -> ColumnBlock {
    let n = match &data {
        TypedColumn::I64(v) => v.len(),
        TypedColumn::Decimal128(v, _) => v.len(),
        TypedColumn::I32(v) => v.len(),
        TypedColumn::Timestamp(v) => v.len(),
        _ => panic!("fixed_col: 请按变体补 len"),
    };
    ColumnBlock {
        data,
        pending: Vec::new(),
        null_bitmap: nulls,
        zone_map: None,
        encoding: pks_storage::columnar_store::Encoding::Plain,
        row_count: n,
    }
}

// =============================================================================
// 一、值级保真（主场景）
// =============================================================================

#[test]
fn forbp_decimal128_narrow_range_q1_scenario() {
    // Q1 主场景：l_discount unscaled 值域 0~100（0.00~1.00），16B → 7bit
    let vals: Vec<i128> = (0..1024).map(|i| (i % 101) as i128).collect();
    let col = fixed_col(TypedColumn::Decimal128(Arc::new(vals.clone()), 0), vec![false; 1024]);
    assert_encoded_as_v5(&col);
    let rb = roundtrip_block(col, 1024);
    match rb.data {
        TypedColumn::Decimal128(v, _) => {
            assert_eq!(v.as_ref(), &vals);
        }
        other => panic!("读回变体错: {other:?}"),
    }
    assert!(rb.null_bitmap.iter().all(|&b| !b));
}

#[test]
fn forbp_all_same_values_bitwidth_zero() {
    // 全同值：bit_width=0，packed 空，全部值 = base
    let vals: Vec<i128> = vec![1234567; 3000];
    let col = fixed_col(TypedColumn::Decimal128(Arc::new(vals.clone()), 0), vec![false; 3000]);
    assert_encoded_as_v5(&col);
    let rb = roundtrip_block(col, 3000);
    match rb.data {
        TypedColumn::Decimal128(v, _) => assert_eq!(v.as_ref(), &vals),
        other => panic!("读回变体错: {other:?}"),
    }
}

#[test]
fn forbp_i64_with_nulls_preserved() {
    // null 语义：null 行差值位无意义，validity 必须保真
    let vals: Vec<i64> = (0..999).map(|i| 1_000_000 + (i as i64 % 300)).collect();
    let nulls: Vec<bool> = (0..999).map(|i| i % 7 == 3).collect();
    let col = fixed_col(TypedColumn::I64(Arc::new(vals.clone())), nulls.clone());
    assert_encoded_as_v5(&col);
    let rb = roundtrip_block(col, 999);
    match rb.data {
        TypedColumn::I64(v) => {
            for (i, (&got, &expect)) in v.iter().zip(vals.iter()).enumerate() {
                if nulls[i] {
                    continue; // null 位置值不校验
                }
                assert_eq!(got, expect, "行 {i}");
            }
        }
        other => panic!("读回变体错: {other:?}"),
    }
    assert_eq!(rb.null_bitmap, nulls, "validity 位图必须保真");
}

#[test]
fn forbp_bitpacking_crosses_byte_boundaries() {
    // 5bit 位宽 × 1000 值：位流跨字节边界（5 与 8 不整除）
    let vals: Vec<i64> = (0..1000).map(|i| 500 + (i as i64 % 32)).collect(); // span 31 → 5bit
    let col = fixed_col(TypedColumn::I64(Arc::new(vals.clone())), vec![false; 1000]);
    assert_encoded_as_v5(&col);
    let rb = roundtrip_block(col, 1000);
    match rb.data {
        TypedColumn::I64(v) => assert_eq!(v.as_ref(), &vals),
        other => panic!("读回变体错: {other:?}"),
    }
}

#[test]
fn forbp_negative_i64_values() {
    // 负值：i64 → i128 → u128 重解释后是巨大无符号数，min/max 照样收敛
    // （u128 域内 FOR 数学一致），读回 u128 → i128 → i64 截断还原。
    // span=200 → 8bit。
    let vals: Vec<i64> = (0..500).map(|i| -100 + (i as i64 % 100)).collect();
    let col = fixed_col(TypedColumn::I64(Arc::new(vals.clone())), vec![false; 500]);
    assert_encoded_as_v5(&col);
    let rb = roundtrip_block(col, 500);
    match rb.data {
        TypedColumn::I64(v) => assert_eq!(v.as_ref(), &vals),
        other => panic!("读回变体错: {other:?}"),
    }
}

// =============================================================================
// 二、负例（不适用 → 回落 v4-fixed，不产 v5 帧）
// =============================================================================

#[test]
fn forbp_wide_range_falls_back_to_v4() {
    // 宽值域：[0, 2^50] 交错 → span=2^50 → 51bit ≥ 48（0.75×64）不适用
    // → v4-fixed（enc_tag=6）。（不用乘法散列值——那种值域会让
    // pax_compress::delta_encoding 的相邻差 i64 溢出 panic，pre-existing
    // 风险与本项无关，已记录待另立修复。）
    let vals: Vec<i64> = (0..500).map(|i| if i % 2 == 0 { 0 } else { 1i64 << 50 }).collect();
    let col = fixed_col(TypedColumn::I64(Arc::new(vals.clone())), vec![false; 500]);
    let block = PaxBlock {
        keys: (1..=500).collect(),
        columns: vec![unsafe_col_clone(&col)],
        deleted: vec![false; 500],
        row_count: 500,
        bloom: None,
        evicted: false,
        estimated_size: 0,
    };
    let mut buf = Vec::new();
    write_pax_block_with(&mut buf, &block, CompressionAlgo::None).expect("write");
    let mut off = 4 + 4 + 500 * 8 + 500;
    let enc_tag = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap());
    // 宽值域可能仍满足 <0.75 门槛（乘法散列 span 极大，必然不满足）——
    // 断言非 8 即可（回落 v4-fixed=6）
    assert_ne!(enc_tag, 8, "宽值域不应走 FORBP");
    // 值仍要读对
    let (rb, _) =
        read_pax_block_v3_parallel(&buf, 1, None)
            .expect("read");
    match &rb.columns[0].data {
        TypedColumn::I64(v) => assert_eq!(v.as_ref(), &vals),
        other => panic!("读回变体错: {other:?}"),
    }
}

// =============================================================================
// 三、杂项变体保真
// =============================================================================

#[test]
fn forbp_timestamp_and_i32() {
    // Timestamp(8B) 与 I32(4B) 快速保真。ts 用非单调值（(i*7)%97 打散）——
    // 单调序列会被 write 侧 optimize_column_encoding 判定为 Delta 候选重编码
    // （既有 B2 行为），那不是 FORBP 的靶场景，避开以测本路。
    let ts: Vec<i64> = (0..300).map(|i| 1_700_000_000 + (i as i64 * 7) % 97).collect();
    let col = fixed_col(TypedColumn::Timestamp(Arc::new(ts.clone())), vec![false; 300]);
    assert_encoded_as_v5(&col);
    let rb = roundtrip_block(col, 300);
    match rb.data {
        TypedColumn::Timestamp(v) => assert_eq!(v.as_ref(), &ts),
        other => panic!("读回变体错: {other:?}"),
    }

    let i32s: Vec<i32> = (0..300).map(|i| -50 + (i as i32 % 100)).collect();
    let col = fixed_col(TypedColumn::I32(Arc::new(i32s.clone())), vec![false; 300]);
    assert_encoded_as_v5(&col);
    let rb = roundtrip_block(col, 300);
    match rb.data {
        TypedColumn::I32(v) => assert_eq!(v.as_ref(), &i32s),
        other => panic!("读回变体错: {other:?}"),
    }
}

#[test]
fn forbp_single_value_column() {
    // 单值列：bit_width=0（全同值），最简形态
    let vals = vec![42i64];
    let col = fixed_col(TypedColumn::I64(Arc::new(vals.clone())), vec![false; 1]);
    assert_encoded_as_v5(&col);
    let rb = roundtrip_block(col, 1);
    match rb.data {
        TypedColumn::I64(v) => assert_eq!(v.as_ref(), &vals),
        other => panic!("读回变体错: {other:?}"),
    }
}

/// 独立验证单列帧直读入口（read_column_block_from_slice 的 enc_tag=8 分发）
#[test]
fn forbp_single_column_frame_direct_read() {
    let vals: Vec<i128> = (0..64).map(|i| (i % 16) as i128).collect();
    let col = fixed_col(TypedColumn::Decimal128(Arc::new(vals.clone()), 0), vec![false; 64]);
    let block = PaxBlock {
        keys: (1..=64).collect(),
        columns: vec![unsafe_col_clone(&col)],
        deleted: vec![false; 64],
        row_count: 64,
        bloom: None,
        evicted: false,
        estimated_size: 0,
    };
    let mut buf = Vec::new();
    write_pax_block_with(&mut buf, &block, CompressionAlgo::None).expect("write");
    // 单列帧起点
    let mut off = 4 + 4 + 64 * 8 + 64;
    let (rb_col, consumed) =
        read_column_block_from_slice(&buf[off..]).expect("direct column read");
    match rb_col.data {
        TypedColumn::Decimal128(v, _) => assert_eq!(v.as_ref(), &vals),
        other => panic!("读回变体错: {other:?}"),
    }
    // 消费完剩余数据（帧边界自洽）
    off += consumed;
    assert_eq!(off, buf.len(), "列帧消费后应到块尾");
}
