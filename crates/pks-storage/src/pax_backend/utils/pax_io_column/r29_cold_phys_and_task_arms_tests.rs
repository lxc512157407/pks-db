//! r29_cold_phys_and_task_arms_tests（自 pax_io_column.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::ColumnBlock;
use std::sync::Arc;

fn region_bytes(payload: &[u8]) -> Vec<u8> {
    let mut r = Vec::with_capacity(payload.len() + 9);
    r.push(0u8);
    r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    r.extend_from_slice(payload);
    r
}

/// v4-fixed 帧（width 显式给定——绕开写侧自动选道，直打冷 PHYS 解码臂）。
fn v4_fixed(phys: u8, width: u8, validity: &[u8], raw: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(phys);
    body.push(width);
    body.extend_from_slice(&region_bytes(validity));
    body.extend_from_slice(&region_bytes(raw));
    body.push(0u8); // zm 无
    let mut f = Vec::new();
    f.extend_from_slice(&1u32.to_le_bytes()); // data_count 由外层定
    f.extend_from_slice(&ENC_TAG_V4_FIXED.to_le_bytes());
    f.extend_from_slice(&(body.len() as u32).to_le_bytes());
    f.extend_from_slice(&body);
    f
}

/// DATE(5,w4) / TIME(6,w8) / BOOL(8,w1) / DEC128(9,w16) 四冷臂直读。
#[test]
fn r29_v4_fixed_cold_phys_decode() {
    // DATE：i32 LE ×2 行
    let mut raw = Vec::new();
    for d in [19000i32, 19007] {
        raw.extend_from_slice(&d.to_le_bytes());
    }
    let f = {
        let mut f = v4_fixed(PHYS_DATE, 4, &[0u8], &raw);
        f[0..4].copy_from_slice(&2u32.to_le_bytes());
        f
    };
    let (blk, _) = read_column_block_from_slice(&f).expect("DATE 读回");
    match blk.data {
        TypedColumn::Date(v) => assert_eq!(v.as_ref(), &[19000, 19007]),
        other => panic!("DATE 变体错: {other:?}"),
    }
    // TIME：i64 LE ×2
    let mut raw = Vec::new();
    for t in [86_399_000_000i64, 86_399_000_001] {
        raw.extend_from_slice(&t.to_le_bytes());
    }
    let mut f = v4_fixed(PHYS_TIME, 8, &[0u8], &raw);
    f[0..4].copy_from_slice(&2u32.to_le_bytes());
    let (blk, _) = read_column_block_from_slice(&f).expect("TIME 读回");
    match blk.data {
        TypedColumn::Time(v) => assert_eq!(v.as_ref(), &[86_399_000_000, 86_399_000_001]),
        other => panic!("TIME 变体错: {other:?}"),
    }
    // BOOL：u8 → bool
    let mut f = v4_fixed(PHYS_BOOL, 1, &[0u8], &[1, 0]);
    f[0..4].copy_from_slice(&2u32.to_le_bytes());
    let (blk, _) = read_column_block_from_slice(&f).expect("BOOL 读回");
    match blk.data {
        TypedColumn::Bool(v) => assert_eq!(v.as_ref(), &[true, false]),
        other => panic!("BOOL 变体错: {other:?}"),
    }
    // DEC128：i128 LE ×1（scale 占位 0——schema 是权威）
    let mut raw = Vec::new();
    raw.extend_from_slice(&250i128.to_le_bytes());
    let mut f = v4_fixed(PHYS_DEC128, 16, &[0u8], &raw);
    f[0..4].copy_from_slice(&1u32.to_le_bytes());
    let (blk, _) = read_column_block_from_slice(&f).expect("DEC128 读回");
    match blk.data {
        TypedColumn::Decimal128(v, s) => {
            assert_eq!(v.as_ref(), &[250]);
            assert_eq!(s, 0, "scale 占位 0");
        }
        other => panic!("DEC128 变体错: {other:?}"),
    }
    // 冷 PHYS 宽度失配（DATE w8）→ unknown phys/width
    let f = v4_fixed(PHYS_DATE, 8, &[0u8], &[0u8; 16]);
    assert!(read_column_block_from_slice(&f).is_err(), "宽度失配应拒");
}

/// BATCH1-🔴-6（测试面）：原 r29_execute_task_zstd_lz4_arms /
/// r29_skip_enc45_guards 两测随 ColumnParseTask 机制与 enc 4/5 跳帧臂
/// 删除——被测对象已不存在（全 v4 盘上无该格式数据）。

/// read_cv_from_slice 直调：类型往返 + 消费字节数对齐（原 r30 模块保活
/// 迁入——read_cv_from_slice 是 v4 帧 zone_map 解析的现役依赖）。
#[test]
fn r29_read_cv_roundtrip_direct() {
    use crate::columnar_store::ColumnValue;
    for cv in [
        ColumnValue::I64(-7),
        ColumnValue::F64(2.5),
        ColumnValue::Str("sv".into()),
        ColumnValue::Bool(false),
        ColumnValue::Null,
    ] {
        let mut buf = Vec::new();
        crate::pax_backend::utils::pax_io::write_cv_to_vec(&mut buf, &cv);
        let (back, consumed) = read_cv_from_slice(&buf).expect("cv 读回");
        assert_eq!(back, cv, "cv 往返失真");
        assert_eq!(consumed, buf.len(), "消费字节数应等于编码长");
    }
    // 空输入 → Err
    assert!(read_cv_from_slice(&[]).is_err());
}

/// 退役格式响亮报错钉死（BATCH1-🔴-6 交付断言）：enc_tag 0/4/5 与未知值
/// 在 read 与 skip 两条入口都必须 Err，禁止静默解析。
#[test]
fn r29_retired_enc_tags_rejected() {
    for bad_tag in [0u32, 1, 2, 3, 4, 5, 13, 99] {
        let mut f = Vec::new();
        f.extend_from_slice(&1u32.to_le_bytes()); // data_count
        f.extend_from_slice(&bad_tag.to_le_bytes()); // enc_tag
        f.extend_from_slice(&[0u8; 32]); // 占位
        let err = match read_column_block_from_slice(&f) {
            Err(e) => e,
            Ok(_) => panic!("enc {bad_tag} 读侧应报退役错误"),
        };
        assert!(
            err.to_string().contains("retired format"),
            "enc {bad_tag} 读侧应报退役错误，实际: {err}"
        );
        let err = match skip_column_block_from_slice(&f) {
            Err(e) => e,
            Ok(_) => panic!("enc {bad_tag} 跳帧侧应报退役错误"),
        };
        assert!(
            err.to_string().contains("retired format"),
            "enc {bad_tag} 跳帧侧应报退役错误，实际: {err}"
        );
    }
}

/// 空 ColumnBlock roundtrip 不变量（Row 接口冒烟）。
#[test]
fn r29_column_block_default_smoke() {
    let c = ColumnBlock::new();
    assert_eq!(c.row_count, 0);
    assert!(c.zone_map.is_none());
    let _ = Arc::new(0i64); // 占位防 unused import
}
