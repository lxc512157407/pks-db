//! type_enc_matrix_tests（自 pax_io_v5.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::columnar_store::ColumnBlock;
use crate::columnar_store::ColumnValue;

fn roundtrip_col(vals: Vec<ColumnValue>) -> Vec<ColumnValue> {
    let mut col = ColumnBlock::from_values(vals);
    col.finalize();
    col.compute_zone_map();
    let n = col.row_count;
    let block = crate::pax_backend::pax_blocks::PaxBlock {
        keys: (0..n as i64).collect(),
        deleted: vec![false; n],
        columns: vec![col],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
            sorted_by_pk: false,
    };
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    (0..n)
        .map(|i| back.columns[0].get(i).unwrap_or(ColumnValue::Null))
        .collect()
}

fn assert_roundtrip(vals: Vec<ColumnValue>) {
    let n = vals.len();
    let got = roundtrip_col(vals.clone());
    assert_eq!(got.len(), n, "行数保真");
    for (i, (g, w)) in got.iter().zip(vals.iter()).enumerate() {
        assert_eq!(g, w, "row {i} 值保真");
    }
}

#[test]
fn matrix_int_family() {
    let narrow: Vec<ColumnValue> = (0..64).map(|i| ColumnValue::I64(i)).collect();
    assert_roundtrip(narrow);
    let wide: Vec<ColumnValue> = (0..64)
        .map(|i| ColumnValue::I64(i * (i64::MAX / 64)))
        .collect();
    assert_roundtrip(wide);
    let i32s: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::I32(i * 3)).collect();
    assert_roundtrip(i32s);
    let u64s: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::U64(i as u64 * 7)).collect();
    assert_roundtrip(u64s);
    let i16s: Vec<ColumnValue> = (0..16).map(|i| ColumnValue::I16(i as i16)).collect();
    assert_roundtrip(i16s);
    let u8s: Vec<ColumnValue> = (0..16).map(|i| ColumnValue::U8(i as u8)).collect();
    assert_roundtrip(u8s);
}

#[test]
fn matrix_float_family() {
    let f64_step: Vec<ColumnValue> = (0..128)
        .map(|i| ColumnValue::F64(i as f64 * 0.25))
        .collect();
    assert_roundtrip(f64_step);
    let f32_step: Vec<ColumnValue> = (0..64).map(|i| ColumnValue::F32(i as f32 * 0.5)).collect();
    assert_roundtrip(f32_step);
    let mut s = 0x1234_5678_9ABC_DEF0u64;
    let f64_rand: Vec<ColumnValue> = (0..64)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            ColumnValue::F64(f64::from_bits(s))
        })
        .collect();
    assert_roundtrip(f64_rand);
}

#[test]
fn matrix_bool_date_dec() {
    let bools: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Bool(i % 2 == 0)).collect();
    assert_roundtrip(bools);
    let dates: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Date(19000 + i)).collect();
    assert_roundtrip(dates);
    let times: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::Time(86_400_000_000i64 + i as i64 * 1000))
        .collect();
    assert_roundtrip(times);
    let stamps: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::Timestamp(1_700_000_000_000i64 + i as i64 * 60_000))
        .collect();
    assert_roundtrip(stamps);
    let dec_narrow: Vec<ColumnValue> = (0..64)
        .map(|i| ColumnValue::Decimal128(i as i128 * 100, 2))
        .collect();
    assert_roundtrip(dec_narrow);
    let dec_wide: Vec<ColumnValue> = (0..64)
        .map(|i| ColumnValue::Decimal128(i as i128 * (i128::MAX / 64), 2))
        .collect();
    assert_roundtrip(dec_wide);
}

#[test]
fn matrix_varlen_family() {
    let _var_zstd_off = VarZstdOff::new();
    let kinds = ["aa", "bb", "cc", "dd"];
    let short: Vec<ColumnValue> = (0..100)
        .map(|i| ColumnValue::Str(kinds[i % 4].into()))
        .collect();
    assert_roundtrip(short);
    let long: Vec<ColumnValue> = (0..100)
        .map(|i| {
            ColumnValue::Str(
                if i % 2 == 0 {
                    "long-alpha-value-001"
                } else {
                    "long-beta-value__002"
                }
                .into(),
            )
        })
        .collect();
    assert_roundtrip(long);
    let uniq: Vec<ColumnValue> = (0..100)
        .map(|i| ColumnValue::Str(format!("unique-{i}-{}", i * 7)))
        .collect();
    assert_roundtrip(uniq);
    let bytes: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::Bytes(vec![i as u8; i % 8 + 1]))
        .collect();
    assert_roundtrip(bytes);
    let jsons: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::Json(format!("{{\"k\":{i}}}").into_bytes()))
        .collect();
    assert_roundtrip(jsons);
}

#[test]
fn matrix_identifiers() {
    let uuids: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Uuid(i as u128)).collect();
    assert_roundtrip(uuids);
    let ip4s: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::IPv4(0xC0A8_0000 + i as u32))
        .collect();
    assert_roundtrip(ip4s);
    let ip6s: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::IPv6((i as u128) << 96))
        .collect();
    assert_roundtrip(ip6s);
    let macs: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::MacAddr(0xAABB_CCDD_EE00 + i as u64))
        .collect();
    assert_roundtrip(macs);
}

#[test]
fn matrix_geometry() {
    let points: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::Point(i as f64, i as f64 * 2.0))
        .collect();
    assert_roundtrip(points);
    let rects: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::Rect(i as f64, 0.0, i as f64 + 1.0, 1.0))
        .collect();
    assert_roundtrip(rects);
}

#[test]
fn matrix_i4_nibble() {
    let i4s: Vec<ColumnValue> = (0..33)
        .map(|i| ColumnValue::I4((i % 12) as i8 - 6))
        .collect();
    assert_roundtrip(i4s);
}

#[test]
fn matrix_illegal_combo_rejected() {
    let mut col =
        ColumnBlock::from_values((0..64).map(|i| ColumnValue::F64(i as f64 * 0.25)).collect());
    col.finalize();
    col.compute_zone_map();
    let n = col.row_count;
    let block = crate::pax_backend::pax_blocks::PaxBlock {
        keys: (0..n as i64).collect(),
        deleted: vec![false; n],
        columns: vec![col],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
            sorted_by_pk: false,
    };
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    let off = 12 + 8 * n + n.div_ceil(8);
    assert_eq!(buf[off], 10, "浮点列应落 FLOAT_XOR（抽验前提）");
    buf[off + 9] = 0; // phys 篡改为 0（I64 PHYS——矩阵非法）
    let crc = crc32fast::hash(&buf[4..]);
    buf[0..4].copy_from_slice(&crc.to_le_bytes());
    let r = read_pax_block_v5_from_slice(&buf, 1, None);
    let err = r.err().expect("非法组合应报错");
    assert!(
        err.to_string().contains("phys") || err.to_string().contains("float"),
        "错误应指向 phys 非法：{err}"
    );
}
