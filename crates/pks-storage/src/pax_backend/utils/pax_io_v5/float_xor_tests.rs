//! float_xor_tests（自 pax_io_v5.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::columnar_store::ColumnBlock;
use crate::columnar_store::types::TypedColumn;
use std::sync::Arc;

fn f64_col(vals: Vec<f64>) -> ColumnBlock {
    let mut col = ColumnBlock::from_values(
        vals.iter()
            .cloned()
            .map(crate::columnar_store::ColumnValue::F64)
            .collect(),
    );
    col.finalize();
    col.compute_zone_map();
    col
}

fn f32_col(vals: Vec<f32>) -> ColumnBlock {
    let mut col = ColumnBlock::from_values(
        vals.iter()
            .cloned()
            .map(crate::columnar_store::ColumnValue::F32)
            .collect(),
    );
    col.finalize();
    col.compute_zone_map();
    col
}

/// 完整 .pax 字节流（pax_stream 产文件 → 读回）：40B 头 + 字段名表 + v5 块帧
fn full_pax_bytes(block: &crate::pax_backend::pax_blocks::PaxBlock) -> Vec<u8> {
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    // 并发安全：路径掺线程 id + 计数器（同线程多次调用也不撞）
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let uniq = format!(
        "fxor_{}_{:?}_{}",
        std::process::id(),
        std::thread::current().id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let dir = std::env::temp_dir().join(uniq);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.pax");
    let entity = EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "c0".into(),
            field_type: FieldType::F64,
            nullable: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
        &path,
        &entity,
        block.row_count as u64,
        crate::pax_backend::utils::CompressionAlgo::Zstd,
        false,
    )
    .expect("流创建");
    w.write_block(block.clone()).expect("写块");
    w.finish().expect("finish");
    let bytes = std::fs::read(&path).expect("读回");
    let _ = std::fs::remove_dir_all(&dir);
    bytes
}

/// 块帧写出 → enc_tag 断言 FLOAT_XOR → pks-format 参考读侧独立解码值级对拍
fn xor_roundtrip_f64(vals: Vec<f64>, expect_lane: u8) {
    let n = vals.len();
    let block = crate::pax_backend::pax_blocks::PaxBlock {
        keys: (0..n as i64).collect(),
        deleted: vec![false; n],
        columns: vec![f64_col(vals.clone())],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
            sorted_by_pk: false,
    };
    let mut raw = Vec::new();
    write_pax_block_v5(&mut raw, &block).expect("写块");
    let off = 12 + n * 8 + n.div_ceil(8);
    assert_eq!(raw[off], expect_lane, "车道断言（F64 {} 值）", vals.len());

    // pks-format 参考读侧：整文件解析 → 首列 decoded 值级对拍
    let buf = full_pax_bytes(&block);
    let pf = pks_format::pax::PaxFile::parse_pax(&buf).expect("pax-format 解析");
    let mut blk = pf.iter_blocks().remove(0).expect("块解析");
    blk.parse_columns(1).expect("列帧解析");
    if let pks_format::pax::DecodedColumn::F64(v) = &blk.column_frames[0].decoded {
        assert_eq!(v.len(), n);
        for (i, (got, want)) in v.iter().zip(vals.iter()).enumerate() {
            let want_bits = want.to_bits();
            let got_bits = got.unwrap_or(f64::NAN).to_bits();
            assert_eq!(
                got_bits, want_bits,
                "F64 row {i} 位模式逐位相等（NaN payload 保留）"
            );
        }
    } else {
        panic!("参考读侧应解出 F64");
    }
}

#[test]
fn xor_random_falls_back_to_fixed() {
    // 随机位模式无收益 → 回落 fixed（车道判活负例）
    let mut s = 88172645463325252u64;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let junk: Vec<f64> = (0..500).map(|_| f64::from_bits(rnd())).collect();
    xor_roundtrip_f64(junk, 6);
}

#[test]
fn xor_nan_payload_preserved() {
    // NaN payload 逐位保留（不同 payload 的 NaN 混合）
    let vals = vec![
        1.5,
        f64::from_bits(0x7FF8_0000_0000_0001),
        f64::from_bits(0x7FF8_0000_0000_0002),
        1.5,
        f64::NAN,
    ];
    xor_roundtrip_f64(vals, 10);
}

#[test]
fn xor_f32_lane() {
    let vals: Vec<f32> = (0..300).map(|i| 3.14 + (i as f32) * 0.01).collect();
    let n = vals.len();
    let block = crate::pax_backend::pax_blocks::PaxBlock {
        keys: (0..n as i64).collect(),
        deleted: vec![false; n],
        columns: vec![f32_col(vals.clone())],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
            sorted_by_pk: false,
    };
    let mut raw = Vec::new();
    write_pax_block_v5(&mut raw, &block).expect("写块");
    let off = 12 + n * 8 + n.div_ceil(8);
    assert_eq!(raw[off], 10, "F32 时序数据应落 FLOAT_XOR");
    let buf = full_pax_bytes(&block);
    let pf = pks_format::pax::PaxFile::parse_pax(&buf).expect("pax-format");
    let mut blk = pf.iter_blocks().remove(0).expect("块解析");
    blk.parse_columns(1).expect("列帧解析");
    // 参考读侧 F32 帧统一解到 F64 变体（值 = f32 as f64，位模式无损）
    if let pks_format::pax::DecodedColumn::F64(v) = &blk.column_frames[0].decoded {
        for (i, (got, want)) in v.iter().zip(vals.iter()).enumerate() {
            let back = got.unwrap() as f32;
            assert_eq!(back.to_bits(), want.to_bits(), "F32 row {i}");
        }
    } else {
        panic!("参考读侧应解出 F64（F32 帧统一变体）");
    }
}

#[test]
fn xor_compression_ratio_sanity() {
    // 压缩比 sanity：1000 值时序数据位流应显著小于裸 8KB（spec 预期 50-70%）
    let ts: Vec<f64> = (0..1000).map(|i| 1000.0 + (i as f64) * 0.001).collect();
    let (bits, w) = match &f64_col(ts.clone()).data {
        TypedColumn::F64(v) => (v.iter().map(|f| f.to_bits()).collect::<Vec<_>>(), 8u8),
        _ => unreachable!(),
    };
    let _ = w;
    let (spec, data) = try_float_xor_raw(&bits, 8).expect("时序数据应有收益");
    let total = spec.len() + data.len();
    let raw = 1000 * 8;
    assert!(
        (total as f64 / raw as f64) < 0.75,
        "压缩比 {total}/{raw} = {:.3} 应 < 0.75（spec 预期 50-70%，含帧头余量）",
        total as f64 / raw as f64
    );
}
