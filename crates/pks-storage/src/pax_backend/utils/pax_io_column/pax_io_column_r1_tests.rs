//! pax_io_column_r1_tests（自 pax_io_column.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::pax_backend::utils::pax_io::write_cv_to_vec;

fn enc(cv: &ColumnValue) -> Vec<u8> {
    let mut buf = Vec::new();
    write_cv_to_vec(&mut buf, cv);
    buf
}

#[test]
fn cv_roundtrip_six_variants() {
    for cv in [
        ColumnValue::Null,
        ColumnValue::I64(-12345),
        ColumnValue::I64(i64::MIN),
        ColumnValue::F64(2.718281828),
        ColumnValue::Str("数据库 pks".into()),
        ColumnValue::Str(String::new()),
        ColumnValue::Bool(true),
        ColumnValue::Bool(false),
    ] {
        let (back, consumed) = read_cv_from_slice(&enc(&cv)).expect("解码");
        assert_eq!(consumed, enc(&cv).len(), "消费字节 = 编码长度");
        assert_eq!(back, cv, "往返闭合");
    }
}

#[test]
fn cv_decimal128_scale_zero_placeholder() {
    // 盘格式只存 16B 裸 i128（scale 权威在 schema）——读回 scale=0 占位
    let (back, consumed) = read_cv_from_slice(&enc(&ColumnValue::Decimal128(-42, 4))).unwrap();
    assert_eq!(consumed, 17);
    assert_eq!(
        back,
        ColumnValue::Decimal128(-42, 0),
        "scale 占位 0（语义锚：scan/Arrow 层穿透真实 scale）"
    );
}

#[test]
fn cv_consumed_sizes_exact() {
    // 各变体帧长：Null=1 / I64=9 / F64=9 / Bool=2 / Str=5+len / Dec=17
    assert_eq!(read_cv_from_slice(&enc(&ColumnValue::Null)).unwrap().1, 1);
    assert_eq!(read_cv_from_slice(&enc(&ColumnValue::I64(1))).unwrap().1, 9);
    assert_eq!(
        read_cv_from_slice(&enc(&ColumnValue::F64(1.0))).unwrap().1,
        9
    );
    assert_eq!(
        read_cv_from_slice(&enc(&ColumnValue::Bool(true)))
            .unwrap()
            .1,
        2
    );
    assert_eq!(
        read_cv_from_slice(&enc(&ColumnValue::Str("abc".into())))
            .unwrap()
            .1,
        8
    );
}

#[test]
fn cv_truncation_errors_not_panics() {
    // 逐级截断五变体（write_cv 支持面 I64/F64/Str/Bool/Decimal128）：绝不 panic（截断 → Err）
    for cv in [
        ColumnValue::I64(7),
        ColumnValue::F64(7.0),
        ColumnValue::Str("hello".into()),
        ColumnValue::Bool(true),
        ColumnValue::Decimal128(7, 0),
    ] {
        let full = enc(&cv);
        for cut in 0..full.len() {
            let r = read_cv_from_slice(&full[..cut]);
            assert!(r.is_err(), "{cv:?} cut={cut} 应 Err（截断）");
        }
    }
    assert!(read_cv_from_slice(&[]).is_err());
}

#[test]
fn cv_unknown_tag_tolerated_as_null() {
    // 未知 tag → Null 容错（前向兼容：老 reader 读新格式的安全网）
    let (back, consumed) = read_cv_from_slice(&[0xFE, 0xFF]).unwrap();
    assert_eq!(back, ColumnValue::Null);
    assert_eq!(consumed, 1, "只消费 tag 字节");
}

#[test]
fn cv_invalid_utf8_string_err() {
    let mut buf = vec![CV_STRING];
    buf.extend_from_slice(&3u32.to_le_bytes());
    buf.extend_from_slice(&[0xFF, 0xFE, 0xFD]); // 非 UTF-8
    assert!(read_cv_from_slice(&buf).is_err(), "非法 UTF-8 拒");
}

#[test]
fn read_block_roundtrip_via_parallel_reader() {
    // 单列 3 行块经 v3 帧编码 → 并行读回（读路径主入口闭环）
    let mut block = crate::pax_backend::pax_blocks::PaxBlock::new(1);
    block.row_count = 3;
    block.keys = vec![1, 2, 3];
    block.deleted = vec![false; 3];
    let mut col = crate::columnar_store::ColumnBlock::new();
    for v in [10i64, 20, 30] {
        col.push(crate::columnar_store::ColumnValue::I64(v));
    }
    col.finalize();
    col.compute_zone_map();
    block.columns[0] = col;
    let mut data: Vec<u8> = Vec::new();
    crate::pax_backend::utils::pax_io_v5::write_pax_block_v5(&mut data, &block).expect("块编码");
    // v3 帧 [crc32:u32][payload]——并行读器吃裸 payload，跳过 4B CRC 头
    let (back, consumed) =
        crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&data, 1, None)
            .expect("并行读");
    assert_eq!(back.row_count, 3);
    assert_eq!(back.keys, vec![1, 2, 3]);
    assert_eq!(consumed, data.len(), "消费全部字节（v5 全帧口径）");
    // 投影空集：0 列但行数保持
    let (proj, _) =
        crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&data, 1, Some(&[]))
            .expect("投影读");
    assert_eq!(proj.row_count, 3);
}

#[test]
fn read_block_corrupt_row_count_rejected() {
    // v5 块帧：[crc][block_len][row_count]——row_count 守卫在 CRC 校验之后，
    // 构造"合法 CRC + 坏 row_count"帧来精确命中 row_count 守卫
    // row_count 超 MAX_ROWS（1<<20）
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(&8u32.to_le_bytes()); // block_len 占位
    body.extend_from_slice(&((1u32 << 20) + 1).to_le_bytes()); // 坏 row_count
    let crc = crc32fast::hash(&body);
    let mut bad = crc.to_le_bytes().to_vec();
    bad.extend_from_slice(&body);
    assert!(
        crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&bad, 1, None).is_err()
    );
    // row_count 0 → InvalidData（空块禁令 §4.1.1）
    let mut body0: Vec<u8> = Vec::new();
    body0.extend_from_slice(&8u32.to_le_bytes());
    body0.extend_from_slice(&0u32.to_le_bytes());
    let crc0 = crc32fast::hash(&body0);
    let mut zero = crc0.to_le_bytes().to_vec();
    zero.extend_from_slice(&body0);
    assert!(
        crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&zero, 1, None).is_err()
    );
}
