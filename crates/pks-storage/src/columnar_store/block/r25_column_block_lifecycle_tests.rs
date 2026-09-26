use super::*;
use crate::columnar_store::ColumnValue;

/// new/default/is_full/is_finalized + push→finalize 生命周期。
#[test]
fn r25_lifecycle_basics() {
    let _ = ColumnBlock::default();
    let mut c = ColumnBlock::new();
    assert!(!c.is_finalized(), "空块未 finalize");
    assert!(!c.is_full());
    c.push(ColumnValue::I64(1));
    c.push(ColumnValue::I64(2));
    assert!(!c.is_finalized(), "pending 非空未 finalize");
    c.finalize();
    assert!(c.is_finalized(), "pending 清空后有数据即 finalized");
    assert_eq!(c.get(1), Some(ColumnValue::I64(2)));
    assert!(!c.is_full());
    // finalize 幂等：pending 已空时保留既有 null_bitmap（110-115 臂）
    c.finalize();
    assert!(c.is_finalized());
}

/// zone map 基础 + 空列早退（323-324）+ 混 null 跳过臂。
#[test]
fn r25_zone_map_basics_and_nulls() {
    let mut empty = ColumnBlock::from_values(vec![]);
    empty.compute_zone_map();
    assert!(empty.zone_map.is_none(), "空列早退不产 zone map");

    let mut mixed = ColumnBlock::from_values(vec![
        ColumnValue::I64(5),
        ColumnValue::Null,
        ColumnValue::I64(9),
    ]);
    mixed.compute_zone_map();
    let zm = mixed.zone_map.expect("非空列应有 zone map");
    assert_eq!(zm.min, ColumnValue::I64(5));
    assert_eq!(zm.max, ColumnValue::I64(9));
}

/// fused i64 车道三决策：RLE / BitPack（窄域）/ Plain（宽域）+ 全 Null。
#[test]
fn r25_fused_i64_decisions() {
    // 低 runs 比例 → RLE
    let mut rle = ColumnBlock::from_values(vec![ColumnValue::I64(7); 8]);
    rle.compute_zone_map_and_encode();
    assert!(
        matches!(rle.encoding, Encoding::RLE { .. }),
        "高重复列应选 RLE，实际 {:?}",
        rle.encoding
    );
    // 窄域全异 → BitPack（0..8 位宽恰 3）
    let mut packed = ColumnBlock::from_values((0..8).map(ColumnValue::I64).collect());
    packed.compute_zone_map_and_encode();
    assert_eq!(
        packed.encoding,
        Encoding::BitPacked { bit_width: 3 },
        "窄域列应 BitPack"
    );
    // 大跨度两侧实测：位宽 41 仍 BitPack，位宽 63 落 Plain
    // （阈值介于两者间，两侧行为各自钉死）
    let mut mid = ColumnBlock::from_values(vec![ColumnValue::I64(0), ColumnValue::I64(1 << 40)]);
    mid.compute_zone_map_and_encode();
    assert_eq!(mid.encoding, Encoding::BitPacked { bit_width: 41 }, "位宽 41 实测 BitPack");
    let mut plain = ColumnBlock::from_values(vec![ColumnValue::I64(0), ColumnValue::I64(i64::MAX)]);
    plain.compute_zone_map_and_encode();
    assert_eq!(plain.encoding, Encoding::Plain, "位宽 63 实测 Plain");
    // 全 Null → Null zone map
    let mut nulls = ColumnBlock::from_values(vec![ColumnValue::Null; 4]);
    nulls.compute_zone_map_and_encode();
    let zm = nulls.zone_map.expect("全 Null 也应有 zone map");
    assert_eq!(zm.min, ColumnValue::Null);
    assert_eq!(zm.distinct_count, 0);
}

/// fused f64 车道：混合 null + RLE/Plain 决策（391-392 / 407-426）。
#[test]
fn r25_fused_f64_decisions() {
    let mut col = ColumnBlock::from_values(vec![
        ColumnValue::F64(1.0),
        ColumnValue::F64(1.0),
        ColumnValue::Null,
        ColumnValue::F64(2.5),
    ]);
    col.compute_zone_map_and_encode();
    let zm = col.zone_map.expect("f64 列应有 zone map");
    assert_eq!(zm.min, ColumnValue::F64(1.0));
    assert_eq!(zm.max, ColumnValue::F64(2.5));
    let mut rep = ColumnBlock::from_values(vec![ColumnValue::F64(3.0); 8]);
    rep.compute_zone_map_and_encode();
    assert!(matches!(rep.encoding, Encoding::RLE { .. } | Encoding::Plain));
}

/// fused str 车道：min/max 索引比较 + 全 Null（419-426 起）。
#[test]
fn r25_fused_str_decisions() {
    let mut col = ColumnBlock::from_values(vec![
        ColumnValue::Str("m".into()),
        ColumnValue::Str("a".into()),
        ColumnValue::Str("z".into()),
    ]);
    col.compute_zone_map_and_encode();
    let zm = col.zone_map.expect("str 列应有 zone map");
    assert_eq!(zm.min, ColumnValue::Str("a".into()));
    assert_eq!(zm.max, ColumnValue::Str("z".into()));

    let mut nulls = ColumnBlock::from_values(vec![ColumnValue::Null; 3]);
    nulls.compute_zone_map_and_encode();
    let zm = nulls.zone_map.expect("全 Null str 也应有 zone map");
    assert_eq!(zm.min, ColumnValue::Null);
}

/// auto_encode 只做编码决策不产 zone map（实测钉死）。
#[test]
fn r25_auto_encode_and_combo() {
    let mut col = ColumnBlock::from_values((0..16).map(ColumnValue::I64).collect());
    assert!(col.zone_map.is_none());
    col.auto_encode();
    assert!(col.zone_map.is_none(), "auto_encode 不产 zone map");
    assert!(
        matches!(col.encoding, Encoding::BitPacked { .. } | Encoding::Plain),
        "窄域 auto_encode 落 BitPack/Plain，实际 {:?}",
        col.encoding
    );
    let mut combo = ColumnBlock::from_values(vec![ColumnValue::I64(4); 6]);
    combo.compute_zone_map_and_encode();
    assert!(combo.zone_map.is_some());
    assert_eq!(combo.get(0), Some(ColumnValue::I64(4)));
}

/// 空列早退：compute_zone_map_and_encode（331）与 auto_encode（357-360）。
#[test]
fn r25_empty_column_early_returns() {
    let mut c = ColumnBlock::from_values(vec![]);
    c.compute_zone_map_and_encode();
    assert!(c.zone_map.is_none());
    c.auto_encode();
    assert!(c.zone_map.is_none());
}

/// fused F64/Str 全空臂（479-486 / 549-562）：手工 Str backing + 全 null 位图。
#[test]
fn r25_fused_all_null_f64_and_str() {
    // F64 全空
    let mut f = ColumnBlock::from_values(vec![ColumnValue::Null; 3]);
    f.compute_zone_map_and_encode();
    let zm = f.zone_map.expect("全空 f64 也应有 zone map");
    assert_eq!(zm.min, ColumnValue::Null);
    assert_eq!(f.encoding, Encoding::Plain);
    // Str backing + 全 null（from_values 全 Null 会落 I64 backing，须手工装）
    let mut s = ColumnBlock::new();
    for _ in 0..3 {
        s.push(ColumnValue::Str("x".into()));
    }
    s.null_bitmap = vec![true; 3];
    s.row_count = 3;
    s.finalize();
    s.compute_zone_map_and_encode();
    let zm = s.zone_map.expect("全空 str 应有 zone map");
    assert_eq!(zm.min, ColumnValue::Null);
    assert_eq!(zm.distinct_count, 0);
}

/// min_value/max_value 五路：pending / I64 slice / F64 slice / 非数值回退 / 全 null。
#[test]
fn r25_min_max_value_paths() {
    // pending 未 finalize 路径
    let mut p = ColumnBlock::new();
    p.push(ColumnValue::I64(2));
    p.push(ColumnValue::I64(1));
    assert_eq!(p.min_value(), Some(ColumnValue::I64(1)));
    assert_eq!(p.max_value(), Some(ColumnValue::I64(2)));
    // I64 slice 快路径
    let i = ColumnBlock::from_values(vec![ColumnValue::I64(3), ColumnValue::I64(-2)]);
    assert_eq!(i.min_value(), Some(ColumnValue::I64(-2)));
    assert_eq!(i.max_value(), Some(ColumnValue::I64(3)));
    // F64 slice 快路径
    let f = ColumnBlock::from_values(vec![ColumnValue::F64(1.5), ColumnValue::F64(0.5)]);
    assert_eq!(f.min_value(), Some(ColumnValue::F64(0.5)));
    assert_eq!(f.max_value(), Some(ColumnValue::F64(1.5)));
    // 非数值列 → compare_values 兜底
    let s = ColumnBlock::from_values(vec![ColumnValue::Str("b".into()), ColumnValue::Str("a".into())]);
    assert_eq!(s.min_value(), Some(ColumnValue::Str("a".into())));
    assert_eq!(s.max_value(), Some(ColumnValue::Str("b".into())));
    // 全 null → None
    let n = ColumnBlock::from_values(vec![ColumnValue::Null, ColumnValue::Null]);
    assert_eq!(n.min_value(), None);
    assert_eq!(n.max_value(), None);
}
