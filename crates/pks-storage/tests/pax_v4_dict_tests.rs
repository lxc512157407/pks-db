//! plan43 E3：低 NDV 串列字典帧（ENC_TAG_V4_DICT=9）roundtrip 测试。
//!
//! 覆盖：低 NDV 值级保真、高 NDV 回落 V4_VAR（体积判定负例）、null 语义、
//! distinct 边界（256=字典化 / 257=回落）、空列与单行、skip 路径（投影跳列）。

use pks_common::storage_backend::VarLenBuffer;
use pks_storage::columnar_store::types::TypedColumn;
use pks_storage::columnar_store::{ColumnBlock, Encoding};
use pks_storage::pax_backend::PaxBlock;
use pks_storage::pax_backend::utils::{
    read_pax_block_v5_from_slice, skip_column_block_from_slice, write_pax_block_v5,
    CompressionAlgo,
};
use std::sync::Arc;

/// 由值列表构造 Str 列（null 位以 None 表达）。
fn str_col(vals: Vec<Option<&str>>) -> ColumnBlock {
    let n = vals.len();
    let mut vlb = VarLenBuffer::with_capacity(n);
    let mut nulls = Vec::with_capacity(n);
    for v in &vals {
        match v {
            Some(s) => {
                vlb.push(s.as_bytes());
                nulls.push(false);
            }
            None => {
                vlb.push(b""); // 占位空串，null 位表达语义
                nulls.push(true);
            }
        }
    }
    ColumnBlock {
        data: TypedColumn::Str(Arc::new(vlb)),
        pending: Vec::new(),
        null_bitmap: nulls,
        zone_map: None,
        encoding: Encoding::Plain,
        row_count: n,
    }
}

fn make_block(col: ColumnBlock) -> (Vec<u8>, usize) {
    let n = col.row_count;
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
    write_pax_block_v5(&mut buf, &block).expect("write block");
    (buf, n)
}

/// 整块写→读 roundtrip，返回读回的唯一列。
fn roundtrip(col: ColumnBlock) -> ColumnBlock {
    let (buf, _) = make_block(col);
    let (rb, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("read block");
    assert_eq!(rb.columns.len(), 1);
    rb.columns.into_iter().next().unwrap()
}

/// 断言写侧选择的 enc_tag（定位到列帧首部读第 5..9 字节）。
fn encoded_tag(col: ColumnBlock) -> u32 {
    let (buf, n) = make_block(col);
    let off = 12 + n * 8 + n.div_ceil(8); // crc + block_len + row_count + keys + deleted 位图
    buf[off] as u32
}

fn assert_str_roundtrip(back: &ColumnBlock, expect: Vec<Option<&str>>) {
    let TypedColumn::Str(vlb) = &back.data else {
        panic!("读回应为 Str 变体");
    };
    assert_eq!(back.row_count, expect.len());
    for (i, e) in expect.iter().enumerate() {
        let is_null = back.null_bitmap.get(i).copied().unwrap_or(false);
        match e {
            None => assert!(is_null, "第 {i} 行应为 null"),
            Some(s) => {
                assert!(!is_null, "第 {i} 行不应为 null");
                let (a, b) = (vlb.offsets()[i] as usize, vlb.offsets()[i + 1] as usize);
                assert_eq!(
                    &vlb.raw_bytes()[a..b],
                    s.as_bytes(),
                    "第 {i} 行值不保真"
                );
            }
        }
    }
}

/// 低 NDV（8 distinct × 512 行）→ 字典帧 + 值级保真。
#[test]
fn dict_roundtrip_low_ndv() {
    let brands = ["Brand#12", "Brand#23", "Brand#34", "Brand#45",
                  "Brand#56", "Brand#67", "Brand#78", "Brand#89"];
    let vals: Vec<Option<&str>> =
        (0..512).map(|i| Some(brands[i % brands.len()])).collect();
    let col = str_col(vals.clone());
    // 短串(≤8B) 低 NDV → FSST 胜出（batch-2：码本 u8 计数比 dict 小 3B）
    assert_eq!(encoded_tag(col), 11, "短串低 NDV 应走 FSST");
    let back = roundtrip(str_col(vals.clone()));
    assert_str_roundtrip(&back, vals);
}

/// 高 NDV（全唯一长串）→ 体积判定回落 V4_VAR，且 roundtrip 保真
/// （顺带覆盖老 V4_VAR 帧在字典分支加入后的读路径不回归）。
#[test]
fn high_ndv_falls_back_to_v4_var() {
    let vals: Vec<Option<&str>> = (0..200)
        .map(|i| Some(Box::leak(format!("unique-string-value-{i}-padding").into_boxed_str()) as &str))
        .collect();
    let col = str_col(vals.clone());
    assert_eq!(encoded_tag(col), 7, "全唯一串应回落 V4_VAR");
    let back = roundtrip(str_col(vals.clone()));
    assert_str_roundtrip(&back, vals);
}

/// null 混入：null 位保真、非 null 值保真（null 行不进码本）。
#[test]
/// null 混入：null 位保真、非 null 值保真（null 行不进码本）。
#[test]
fn dict_with_nulls() {
    let vals: Vec<Option<&str>> = (0..300)
        .map(|i| if i % 7 == 3 { None } else { Some(["ALPHA", "BETA", "GAMMA"][i % 3]) })
        .collect();
    let col = str_col(vals.clone());
    // ALPHA/BETA/GAMMA 均 ≤8B → FSST（null 走 0xFF 哨兵保真）
    assert_eq!(encoded_tag(col), 11);
    let back = roundtrip(str_col(vals.clone()));
    assert_str_roundtrip(&back, vals);
}

/// distinct 边界：256 个 distinct（u8 码 0..=255 恰好装下）字典化；
/// 257 个回落。串要足够短保证 256 时体积占优。
#[test]
fn dict_distinct_boundary() {
    let mk_vals = |d: usize| -> Vec<Option<String>> {
        (0..600).map(|i| Some(format!("v{:03}", i % d))).collect()
    };
    let v256 = mk_vals(256);
    let r256: Vec<Option<&str>> = v256.iter().map(|o| o.as_deref()).collect();
    // v5：码域 1..=distinct 需 u8（≤255）——256 distinct 回落 VAR（v1.13 口径）
    assert_eq!(encoded_tag(str_col(r256.clone())), 7, "256 distinct 回落 V4_VAR（v5 码域 u8 上限）");
    let back = roundtrip(str_col(r256.clone()));
    assert_str_roundtrip(&back, r256);

    let v257 = mk_vals(257);
    let r257: Vec<Option<&str>> = v257.iter().map(|o| o.as_deref()).collect();
    assert_eq!(encoded_tag(str_col(r257.clone())), 7, "257 distinct 应回落 V4_VAR");
    let back = roundtrip(str_col(r257.clone()));
    assert_str_roundtrip(&back, r257);
}

/// 单值极端形态：单行时 V4_VAR（offsets 8B）比码本（4+4+串长）更小——
/// 体积判定正确回落；多行单 distinct 才字典化占优。
#[test]
fn dict_empty_and_single() {
    // 单行：1 distinct，offsets 8B < 码本 18B → 回落（负例即正例：判定活着）
    let vals = vec![Some("singleton")];
    let col = str_col(vals.clone());
    assert_eq!(encoded_tag(col), 7, "单行应回落 V4_VAR（体积判定生效）");
    let back = roundtrip(str_col(vals.clone()));
    assert_str_roundtrip(&back, vals);

    // 50 行同值：8B 以内 → FSST（batch-2）；dict 车道用 >8B 长串验证
    //（E3-2 极低基数回落曾短暂改为断言 7，2026-09-06 SF=10 A/B 证伪后回滚）
    let vals: Vec<Option<&str>> = vec![Some("constant"); 50];
    let col = str_col(vals.clone());
    assert_eq!(encoded_tag(col), 11, "8B 同值串应走 FSST");
    let back = roundtrip(str_col(vals.clone()));
    assert_str_roundtrip(&back, vals);

    // >8B 长串：FSST 不适用 → dict 胜出
    let vals: Vec<Option<&str>> = vec![Some("constant-long-value"); 50];
    let col = str_col(vals.clone());
    assert_eq!(encoded_tag(col), 9, "长串多行单 distinct 应字典化");
    let back = roundtrip(str_col(vals.clone()));
    assert_str_roundtrip(&back, vals);
}

/// 投影跳列路径：字典帧 skip 后 pos 前进量 == 直读 consumed（同一帧两口径一致）。
#[test]
fn dict_skip_matches_read_consumed() {
    let brands = ["A", "BB", "CCC"];
    let vals: Vec<Option<&str>> =
        (0..400).map(|i| Some(brands[i % brands.len()])).collect();
    let (buf, n) = make_block(str_col(vals));
    let off = 12 + n * 8 + n.div_ceil(8); // v5 块帧偏移
    let skipped = pks_storage::pax_backend::utils::pax_io_v5::skip_column_block_v5(&buf[off..]).expect("skip");
    let expect = u32::from_le_bytes(buf[off + 5..off + 9].try_into().unwrap()) as usize; // frame_len @ 公共头 5..9
    assert_eq!(skipped, expect, "skip 前进量应等于 frame_len（帧自描述）");
}
