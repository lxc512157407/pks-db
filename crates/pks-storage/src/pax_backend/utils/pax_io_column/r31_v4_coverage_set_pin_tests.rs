//! r31_v4_coverage_set_pin_tests（自 pax_io_column.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::columnar_store::ColumnBlock;
use crate::columnar_store::types::TypedColumn;
use std::sync::Arc;

/// 单列块写盘 → 读回列帧头 enc_tag。
/// v5 块帧：[crc][block_len][row_count][keys n×8][deleted ⌈n/8⌉][列帧...]；
/// 列帧公共头 enc_tag u8 在列帧起始（= 12 + n×8 + ⌈n/8⌉ 处）。
fn enc_tag_of_block(col: &ColumnBlock) -> u32 {
    let mut buf: Vec<u8> = Vec::new();
    crate::pax_backend::utils::pax_io_v5::write_pax_block_v5(&mut buf, &block_of(col.clone()))
        .expect("写块");
    let n = col.row_count;
    let p = 12 + n * 8 + n.div_ceil(8);
    buf[p] as u32
}

fn block_of(col: ColumnBlock) -> crate::pax_backend::pax_blocks::PaxBlock {
    let n = col.row_count;
    crate::pax_backend::pax_blocks::PaxBlock {
        keys: (0..n as i64).collect(),
        deleted: vec![false; n],
        columns: vec![col],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
            sorted_by_pk: false,
    }
}

/// v4 族 16 项车道钉死 + FORBP 车道补钉：宽域 12（定宽 10 + Str/Bytes 变长 2）
/// + 窄域补钉 4（I64/U64/Time/Timestamp）。
///
/// r31-🔴-1 修复:原矩阵 I64/U64/Time/Timestamp 四项误配窄域数据却断言 FIXED——
/// 窄域列 FORBP 优先胜出是 plan38 S1 的设计行为（span 位宽 < 原宽×0.75 即 FORBP），
/// 非覆盖集漂移。现改为宽域数据钉 FIXED 车道 + 窄域数据钉 FORBP 车道，
/// 8 个 FORBP 候选类型（I64/I32/U64/U32/Date/Time/Timestamp/Dec128）双车道全钉。
#[test]
fn r31_v4_family_pins() {
    let n = 24usize;
    // 宽域步长：span 位宽 ≥ 原宽×8×0.75，逼 FORBP 退场落 FIXED 车道
    let wide_i64 = i64::MAX / n as i64;
    let wide_u64 = u64::MAX / n as u64;
    let wide_t = (1i64 << 48) / n as i64; // 8B 宽阈值 = 48bit
    let cases: Vec<(&str, ColumnBlock, u32)> = vec![
        (
            "I64",
            cb(TypedColumn::I64(Arc::new(
                (0..n as i64).map(|i| i * wide_i64).collect(),
            ))),
            ENC_TAG_V4_FIXED,
        ),
        // F64 步进数列高位稳定 → FLOAT_XOR 胜出（batch-2 车道；宽域随机 F64 仍 FIXED）
        (
            "F64",
            cb(TypedColumn::F64(Arc::new(
                (0..n as i64).map(|i| i as f64 * 0.5).collect(),
            ))),
            10,
        ),
        (
            "I32",
            cb(TypedColumn::I32(Arc::new((0..n as i32).collect()))),
            ENC_TAG_V5_FORBP,
        ),
        (
            "U64",
            cb(TypedColumn::U64(Arc::new(
                (0..n as u64).map(|i| i * wide_u64).collect(),
            ))),
            ENC_TAG_V4_FIXED,
        ),
        (
            "U32",
            cb(TypedColumn::U32((0..n as u32).map(|i| i * 7).collect())),
            ENC_TAG_V5_FORBP,
        ),
        (
            "Date",
            cb(TypedColumn::Date(Arc::new(
                (19000..19000 + n as i32).collect(),
            ))),
            ENC_TAG_V5_FORBP,
        ),
        (
            "Time",
            cb(TypedColumn::Time(Arc::new(
                (0..n as i64)
                    .map(|i| 86_399_000_000i64 + i * wide_t)
                    .collect(),
            ))),
            ENC_TAG_V4_FIXED,
        ),
        (
            "Timestamp",
            cb(TypedColumn::Timestamp(Arc::new(
                (0..n as i64)
                    .map(|i| 1_700_000_000_000i64 + i * wide_t)
                    .collect(),
            ))),
            ENC_TAG_V4_FIXED,
        ),
        (
            "Bool",
            cb(TypedColumn::Bool(Arc::new(
                (0..n).map(|i| i % 2 == 0).collect(),
            ))),
            ENC_TAG_V4_FIXED,
        ),
        (
            "Dec128",
            cb(TypedColumn::Decimal128(
                Arc::new((0..n as i128).map(|i| i * 1000).collect()),
                0,
            )),
            ENC_TAG_V5_FORBP,
        ),
        // Str 短重复串(≤8B) → FSST 胜出（batch-2 车道顺序：FSST 先于 dict）
        ("Str", cb_str(vec!["aa"; n]), 11),
        ("Bytes", cb_bytes(n), ENC_TAG_V4_VAR),
        // 窄域补钉：同为 I64/U64/Time/Timestamp，span 位宽 < 阈值时 FORBP 必须胜出
        (
            "I64·窄域",
            cb(TypedColumn::I64(Arc::new((0..n as i64).collect()))),
            ENC_TAG_V5_FORBP,
        ),
        (
            "U64·窄域",
            cb(TypedColumn::U64(Arc::new(
                (0..n as u64).map(|i| i * 100).collect(),
            ))),
            ENC_TAG_V5_FORBP,
        ),
        (
            "Time·窄域",
            cb(TypedColumn::Time(Arc::new(
                (86_399_000_000i64..86_399_000_000 + n as i64).collect(),
            ))),
            ENC_TAG_V5_FORBP,
        ),
        (
            "Timestamp·窄域",
            cb(TypedColumn::Timestamp(Arc::new(
                (1_700_000_000_000i64..1_700_000_000_000 + n as i64).collect(),
            ))),
            ENC_TAG_V5_FORBP,
        ),
    ];
    for (name, col, expect) in cases {
        let tag = enc_tag_of_block(&col);
        assert_eq!(
            tag, expect,
            "{name} 覆盖集漂移：期望 enc {expect} 实得 {tag}"
        );
    }
}

/// Phase A-2 后钉死：原 13 回退变体全部入帧（plan46 §8.2 扩容批，
/// PHYS 12-24 与附录 C 对齐）——12 定宽落 V4_FIXED，Json 落 V4_VAR。
/// r31-🔴-2 修复:原断言"全部落老 cv 流（tag 0）"随覆盖集扩容作废；
/// 窄整数族暂不参与 FORBP（try_forbp_raw 覆盖集未含），若未来扩入
/// 需改此断言。
#[test]
fn r31_fallback_family_pins() {
    let n = 24usize;
    let cases: Vec<(&str, ColumnBlock, u32)> = vec![
        (
            "I4",
            cb_vals(
                (0..n)
                    .map(|i| crate::columnar_store::ColumnValue::I4((i % 12) as i8 - 6))
                    .collect(),
            ),
            ENC_TAG_V4_FIXED,
        ),
        (
            "I8",
            cb(TypedColumn::I8((0..n as i8).collect())),
            ENC_TAG_V4_FIXED,
        ),
        (
            "I16",
            cb(TypedColumn::I16((0..n as i16).collect())),
            ENC_TAG_V4_FIXED,
        ),
        (
            "U8",
            cb(TypedColumn::U8((0..n as u8).collect())),
            ENC_TAG_V4_FIXED,
        ),
        (
            "U16",
            cb(TypedColumn::U16((0..n as u16).collect())),
            ENC_TAG_V4_FIXED,
        ),
        // F32 步进数列 → FLOAT_XOR（batch-2 车道演化）
        (
            "F32",
            cb(TypedColumn::F32((0..n).map(|i| i as f32 * 0.25).collect())),
            10,
        ),
        (
            "Uuid",
            cb(TypedColumn::Uuid((0..n as u128).collect())),
            ENC_TAG_V4_FIXED,
        ),
        (
            "IPv4",
            cb(TypedColumn::IPv4((0..n as u32).collect())),
            ENC_TAG_V4_FIXED,
        ),
        (
            "IPv6",
            cb(TypedColumn::IPv6((0..n as u128).map(|i| i << 96).collect())),
            ENC_TAG_V4_FIXED,
        ),
        (
            "MacAddr",
            cb(TypedColumn::MacAddr((0..n as u64).collect())),
            ENC_TAG_V4_FIXED,
        ),
        (
            "Point",
            cb(TypedColumn::Point(
                (0..n).map(|i| [i as f64, i as f64 * 2.0]).collect(),
            )),
            ENC_TAG_V4_FIXED,
        ),
        (
            "Rect",
            cb(TypedColumn::Rect(
                (0..n)
                    .map(|i| [i as f64, 0.0, i as f64 + 1.0, 1.0])
                    .collect(),
            )),
            ENC_TAG_V4_FIXED,
        ),
        (
            "Json",
            cb_vals(
                (0..n)
                    .map(|i| {
                        crate::columnar_store::ColumnValue::Json(
                            format!("{{\"k\":{i}}}").into_bytes(),
                        )
                    })
                    .collect(),
            ),
            ENC_TAG_V4_VAR,
        ),
    ];
    for (name, col, expect) in cases {
        let tag = enc_tag_of_block(&col);
        assert_eq!(
            tag, expect,
            "{name} 覆盖集漂移：期望 enc {expect} 实得 {tag}"
        );
    }
}

/// 通用值构造（I4/Json 等需经 from_values 归一化的变体用）。
fn cb_vals(cvs: Vec<crate::columnar_store::ColumnValue>) -> ColumnBlock {
    let n = cvs.len();
    let (data, null_bitmap) = TypedColumn::from_values(&cvs);
    ColumnBlock {
        data,
        pending: Vec::new(),
        null_bitmap,
        zone_map: None,
            gin: None,
        encoding: crate::columnar_store::Encoding::Plain,
        row_count: n,
    }
}

fn cb(t: TypedColumn) -> ColumnBlock {
    let n = t.len();
    ColumnBlock {
        data: t,
        pending: Vec::new(),
        null_bitmap: vec![false; n],
        zone_map: None,
            gin: None,
        encoding: crate::columnar_store::Encoding::Plain,
        row_count: n,
    }
}

fn cb_str(vals: Vec<&str>) -> ColumnBlock {
    let cvs: Vec<_> = vals
        .into_iter()
        .map(|s| crate::columnar_store::ColumnValue::Str(s.to_string()))
        .collect();
    let n = cvs.len();
    let (data, null_bitmap) = TypedColumn::from_values(&cvs);
    ColumnBlock {
        data,
        pending: Vec::new(),
        null_bitmap,
        zone_map: None,
            gin: None,
        encoding: crate::columnar_store::Encoding::Plain,
        row_count: n,
    }
}

fn cb_bytes(n: usize) -> ColumnBlock {
    // n 条定长 3B 二进制：offsets 0,3,6,...（from_raw 自校验单调性）
    let bytes: Vec<u8> = (0..n * 3).map(|i| (i % 251) as u8).collect();
    let offsets: Vec<u32> = (0..=n).map(|i| (i * 3) as u32).collect();
    let vlb =
        pks_common::storage_backend::VarLenBuffer::from_raw(bytes, offsets).expect("合法 vlb");
    cb(TypedColumn::Bytes(vlb))
}

/// Phase A-2 交付测试：13 新变体写读 roundtrip（plan46 §7.3——每个帧
/// 布局一个 roundtrip 锚定）。I4 含奇数行（尾部 nibble padding 路径）。
#[test]
fn r31_new_variants_roundtrip() {
    let n = 25usize; // 奇数：I4 尾部 padding 路径必踩
    let roundtrip = |col: ColumnBlock| -> ColumnBlock {
        let mut buf: Vec<u8> = Vec::new();
        crate::pax_backend::utils::pax_io_v5::write_pax_block_v5(&mut buf, &block_of(col))
            .expect("写块");
        let (back, _) =
            crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&buf, 1, None)
                .expect("读回");
        back.columns.into_iter().next().unwrap()
    };

    // I4：奇数行 nibble 打包/解包 roundtrip（-8..7 值域含负数）
    let i4_col = cb_vals(
        (0..n)
            .map(|i| crate::columnar_store::ColumnValue::I4((i % 12) as i8 - 6))
            .collect(),
    );
    match roundtrip(i4_col).data {
        TypedColumn::I4(back) => {
            assert_eq!(back.len(), n, "I4 行数");
            let tc = TypedColumn::I4(back);
            for i in 0..n {
                let expect = (i % 12) as i8 - 6;
                assert_eq!(
                    tc.get(i),
                    Some(crate::columnar_store::ColumnValue::I4(expect)),
                    "I4 row {i}"
                );
            }
        }
        other => panic!("I4 读回变体错: {other:?}"),
    }

    // I8/I16/U8/U16/F32：标量族 roundtrip
    match roundtrip(cb(TypedColumn::I8((0..n as i8).collect()))).data {
        TypedColumn::I8(v) => assert_eq!(v.len(), n),
        other => panic!("I8 读回变体错: {other:?}"),
    }
    match roundtrip(cb(TypedColumn::I16((-100..-100 + n as i16).collect()))).data {
        TypedColumn::I16(v) => {
            assert_eq!(v[0], -100);
            assert_eq!(v[n - 1], -100 + n as i16 - 1);
        }
        other => panic!("I16 读回变体错: {other:?}"),
    }
    match roundtrip(cb(TypedColumn::U8((0..n as u8).map(|i| i + 200).collect()))).data {
        TypedColumn::U8(v) => {
            assert_eq!(v[0], 200);
            assert_eq!(v[n - 1], 200 + n as u8 - 1);
        }
        other => panic!("U8 读回变体错: {other:?}"),
    }
    match roundtrip(cb(TypedColumn::U16(
        (0..n as u16).map(|i| i + 60_000).collect(),
    )))
    .data
    {
        TypedColumn::U16(v) => {
            assert_eq!(v[0], 60_000);
            assert_eq!(v[n - 1], 60_000 + n as u16 - 1);
        }
        other => panic!("U16 读回变体错: {other:?}"),
    }
    match roundtrip(cb(TypedColumn::F32(
        (0..n).map(|i| i as f32 * 0.25 - 3.0).collect(),
    )))
    .data
    {
        TypedColumn::F32(v) => {
            assert_eq!(v[0], -3.0);
            assert_eq!(v[n - 1], (n - 1) as f32 * 0.25 - 3.0);
        }
        other => panic!("F32 读回变体错: {other:?}"),
    }

    // Uuid/IPv6（u128）、IPv4（u32）、MacAddr（u64）
    let uuids: Vec<u128> = (0..n as u128)
        .map(|i| i * 0x0101_0101_0101_0101_0101_0101_0101_0101)
        .collect();
    match roundtrip(cb(TypedColumn::Uuid(uuids.clone()))).data {
        TypedColumn::Uuid(v) => assert_eq!(v, uuids),
        other => panic!("Uuid 读回变体错: {other:?}"),
    }
    let ipv4s: Vec<u32> = (0..n as u32).map(|i| 0xC000_0000 + i).collect();
    match roundtrip(cb(TypedColumn::IPv4(ipv4s.clone()))).data {
        TypedColumn::IPv4(v) => assert_eq!(v, ipv4s),
        other => panic!("IPv4 读回变体错: {other:?}"),
    }
    let ipv6s: Vec<u128> = (0..n as u128).map(|i| 0x2001_0DB8 << 96 | i).collect();
    match roundtrip(cb(TypedColumn::IPv6(ipv6s.clone()))).data {
        TypedColumn::IPv6(v) => assert_eq!(v, ipv6s),
        other => panic!("IPv6 读回变体错: {other:?}"),
    }
    let macs: Vec<u64> = (0..n as u64).map(|i| 0xAABB_CCDD_EE00 + i).collect();
    match roundtrip(cb(TypedColumn::MacAddr(macs.clone()))).data {
        TypedColumn::MacAddr(v) => assert_eq!(v, macs),
        other => panic!("MacAddr 读回变体错: {other:?}"),
    }

    // Point/Rect：f64 平铺 roundtrip
    let pts: Vec<[f64; 2]> = (0..n)
        .map(|i| [i as f64 * 1.5, -(i as f64) * 0.5])
        .collect();
    match roundtrip(cb(TypedColumn::Point(pts.clone()))).data {
        TypedColumn::Point(v) => assert_eq!(v, pts),
        other => panic!("Point 读回变体错: {other:?}"),
    }
    let rects: Vec<[f64; 4]> = (0..n)
        .map(|i| [i as f64, i as f64 * 2.0, i as f64 + 10.0, -(i as f64)])
        .collect();
    match roundtrip(cb(TypedColumn::Rect(rects.clone()))).data {
        TypedColumn::Rect(v) => assert_eq!(v, rects),
        other => panic!("Rect 读回变体错: {other:?}"),
    }

    // Json：变长车道 roundtrip
    let jsons: Vec<Vec<u8>> = (0..n)
        .map(|i| format!("{{\"k\":{i}}}").into_bytes())
        .collect();
    let json_col = cb_vals(
        jsons
            .iter()
            .map(|b| crate::columnar_store::ColumnValue::Json(b.clone()))
            .collect(),
    );
    match roundtrip(json_col).data {
        TypedColumn::Json(vlb) => {
            for (i, want) in jsons.iter().enumerate() {
                assert_eq!(vlb.get(i), Some(want.as_slice()), "Json row {i}");
            }
        }
        other => panic!("Json 读回变体错: {other:?}"),
    }
}
