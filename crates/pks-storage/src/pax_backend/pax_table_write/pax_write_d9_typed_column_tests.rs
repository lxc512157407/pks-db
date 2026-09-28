use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn json_block(
    rows: Vec<(i64, Vec<Value>)>,
    names: &[&str],
    types: &[FieldType],
) -> super::super::pax_blocks::PaxBlock {
    let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    crate::pax_backend::PaxTable::build_block_from_values(&rows, &names, types)
}

fn compact_block(
    rows: Vec<(i64, Vec<CompactValue>)>,
    names: &[&str],
    types: &[FieldType],
) -> super::super::pax_blocks::PaxBlock {
    let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    crate::pax_backend::PaxTable::build_block_only(rows, &names, types)
}

fn col0(b: &super::super::pax_blocks::PaxBlock) -> &TypedColumn {
    &b.columns[0].data
}

fn nulls0(b: &super::super::pax_blocks::PaxBlock) -> &[bool] {
    &b.columns[0].null_bitmap
}

/// JSON 路径：Date 列 ISO 串 → TypedColumn::Date（days），脏值标 null。
#[test]
fn d9_json_date_typed_column() {
    let b = json_block(
        vec![
            (1, vec![serde_json::json!("2013-06-15")]),
            (2, vec![serde_json::json!("2024-02-29")]),
            (3, vec![serde_json::json!("not-a-date")]),
            (4, vec![serde_json::Value::Null]),
        ],
        &["d"],
        &[FieldType::Date],
    );
    match col0(&b) {
        TypedColumn::Date(v) => {
            // epoch days 口径（node Date.UTC 实证，与既有 temporal 测试同源）
            assert_eq!(v[0], 15_871);
            assert_eq!(v[1], 19_782); // 2024-02-29
            assert_eq!(v[2], 0);
            assert_eq!(v[3], 0);
        }
        other => panic!("期望 Date 列，实际 {other:?}"),
    }
    assert_eq!(nulls0(&b), &[false, false, true, true], "脏值/缺省标 null");
}

/// JSON 路径：Time/Timestamp 列 → 专属 TypedColumn（us / secs）。
#[test]
fn d9_json_time_timestamp_typed_column() {
    let b = json_block(
        vec![
            (1, vec![serde_json::json!("12:30:00")]),
            (2, vec![serde_json::json!("23:59:59.5")]),
        ],
        &["t"],
        &[FieldType::Time],
    );
    match col0(&b) {
        TypedColumn::Time(v) => {
            assert_eq!(v[0], 45_000_000_000, "12:30:00 → us");
            assert_eq!(
                v[1], 86_399_500_000,
                "23:59:59.5 → us（%.f 毫秒，node 实证）"
            );
        }
        other => panic!("期望 Time 列，实际 {other:?}"),
    }
    let b2 = json_block(
        vec![
            (1, vec![serde_json::json!("2019-01-02 03:04:05")]),
            (2, vec![serde_json::json!(1_546_000_000)]),
        ],
        &["ts"],
        &[FieldType::Timestamp],
    );
    match col0(&b2) {
        TypedColumn::Timestamp(v) => {
            assert_eq!(v[0], 1_546_398_245, "ISO 串 → epoch secs（与旧口径同值）");
            assert_eq!(v[1], 1_546_000_000, "Number 直通");
        }
        other => panic!("期望 Timestamp 列，实际 {other:?}"),
    }
}

/// JSON 路径：Uuid 列 → TypedColumn::Uuid（u128），非法串标 null。
#[test]
fn d9_json_uuid_typed_column() {
    let b = json_block(
        vec![
            (
                1,
                vec![serde_json::json!("550e8400-e29b-41d4-a716-446655440000")],
            ),
            (2, vec![serde_json::json!("zzz")]),
        ],
        &["u"],
        &[FieldType::Uuid],
    );
    match col0(&b) {
        TypedColumn::Uuid(v) => {
            assert_eq!(v[0], 0x550e8400e29b41d4a716446655440000u128);
            assert_eq!(v[1], 0);
        }
        other => panic!("期望 Uuid 列，实际 {other:?}"),
    }
    assert!(nulls0(&b)[1], "非法 UUID 标 null");
}

/// JSON 路径：Vector 列 JSON 数组 → TypedColumn::Vector（f32），
/// 非数组脏值标 null（不再落 I64 垃圾路径）。
#[test]
fn d9_json_vector_typed_column() {
    let b = json_block(
        vec![
            (1, vec![serde_json::json!([0.5, -1.0, 2.0])]),
            (2, vec![serde_json::json!([1.0, 2.0, 3.0])]),
            (3, vec![serde_json::json!("garbage")]),
        ],
        &["v"],
        &[FieldType::Vector { dim: 3 }],
    );
    match col0(&b) {
        TypedColumn::Vector(v) => {
            assert_eq!(&*v[0], &[0.5f32, -1.0, 2.0]);
            assert_eq!(&*v[1], &[1.0f32, 2.0, 3.0]);
            assert!(v[2].is_empty(), "脏值空 Box 占位");
        }
        other => panic!("期望 Vector 列，实际 {other:?}"),
    }
    assert_eq!(nulls0(&b), &[false, false, true]);
}

/// CompactValue 路径：temporal 列 → 专属 TypedColumn + zone_map 专属变体
/// （signed_int_of 已覆盖三族，剪枝从 rank 放行变 i128 精确比）。
#[test]
fn d9_compact_temporal_typed_column_and_zone() {
    let rows = vec![
        (
            1,
            vec![CompactValue::SmallStr(
                pks_common::value::SmallStr::new("2019-01-02").unwrap(),
            )],
        ),
        (
            2,
            vec![CompactValue::SmallStr(
                pks_common::value::SmallStr::new("2020-03-04").unwrap(),
            )],
        ),
    ];
    let b = compact_block(rows, &["d"], &[FieldType::Date]);
    match col0(&b) {
        TypedColumn::Date(v) => {
            assert_eq!(v[0], 17_898); // 2019-01-02
            assert_eq!(v[1], 18_325); // 2020-03-04
        }
        other => panic!("期望 Date 列，实际 {other:?}"),
    }
    let zm = b.columns[0]
        .zone_map
        .as_ref()
        .expect("Date 列应有 zone_map");
    match (&zm.min, &zm.max) {
        (
            pks_common::column_value::ColumnValue::Date(lo),
            pks_common::column_value::ColumnValue::Date(hi),
        ) => {
            assert_eq!((*lo, *hi), (17_898, 18_325), "zone 专属变体 Date");
        }
        (lo, hi) => panic!("期望 Date zone 变体，实际 {lo:?}/{hi:?}"),
    }
}

/// CompactValue 路径：Vector 直通 + Uuid 字符串解析 + 非法值标 null。
#[test]
fn d9_compact_vector_uuid_typed_column() {
    let rows = vec![
        (1, vec![CompactValue::Vector(Box::new([1.0f32, 2.0]))]),
        (2, vec![CompactValue::I64(999)]), // 类型错位 → null（不静默转）
    ];
    let b = compact_block(rows, &["v"], &[FieldType::Vector { dim: 2 }]);
    match col0(&b) {
        TypedColumn::Vector(v) => {
            assert_eq!(&*v[0], &[1.0f32, 2.0]);
            assert!(v[1].is_empty());
        }
        other => panic!("期望 Vector 列，实际 {other:?}"),
    }
    assert!(nulls0(&b)[1], "类型错位标 null");

    let rows2 = vec![(
        1,
        // UUID 文本 36 字符（带连字符）> SmallStr 22B 内联上限——bitcask
        // scan 物化产出的是 CompactValue::String（堆串），本测试同构。
        // SmallStr 形态（≤22B，如无连字符 32hex 也 32>22 装不下）实际
        // 装不下合法 UUID，build_gen_col_uuid 的 SmallStr 臂按防御保留。
        vec![CompactValue::String(
            "550e8400-e29b-41d4-a716-446655440000".to_string(),
        )],
    )];
    let b2 = compact_block(rows2, &["u"], &[FieldType::Uuid]);
    match col0(&b2) {
        TypedColumn::Uuid(v) => assert_eq!(v[0], 0x550e8400e29b41d4a716446655440000u128),
        other => panic!("期望 Uuid 列，实际 {other:?}"),
    }
}

/// scan_rows 往返：值语义零漂移（Date 读回 I64(days)，与升级前 JSON
/// 路径的 temporal 值同口径——typed_get_compact 对专属变体产 I64）。
#[test]
fn d9_scan_roundtrip_value_semantics_unchanged() {
    let b = json_block(
        vec![
            (1, vec![serde_json::json!("2019-01-02")]),
            (2, vec![serde_json::json!("2020-03-04")]),
        ],
        &["d"],
        &[FieldType::Date],
    );
    let names = vec!["d".to_string()];
    let back = b.scan_rows(&names);
    assert_eq!(back.len(), 2);
    assert_eq!(back[0].values[0], CompactValue::I64(17_898));
    assert_eq!(back[1].values[0], CompactValue::I64(18_325));
}

/// 存量兼容：升级前写入的 I64 承载 Date 列（手构 TypedColumn::I64 +
/// FieldType::Date schema）读回仍解——读侧 typed_get_compact 按
/// TypedColumn 变体分派，I64 列照旧产 CompactValue::I64。
#[test]
fn d9_legacy_i64_date_block_still_readable() {
    let mut b = super::super::pax_blocks::PaxBlock::new(1);
    b.row_count = 2;
    b.keys = vec![1, 2];
    b.deleted = vec![false, false];
    b.columns[0].row_count = 2;
    b.columns[0].data = TypedColumn::I64(std::sync::Arc::new(vec![17_898, 18_325]));
    b.columns[0].null_bitmap = vec![false, false];
    let names = vec!["d".to_string()];
    let back = b.scan_rows(&names);
    assert_eq!(
        back[0].values[0],
        CompactValue::I64(17_898),
        "存量 I64 块读回不坏"
    );
}

/// v5 落盘往返（D9 实锤"重启读回不坏"）：JSON 写产专属 TypedColumn →
/// PaxBlock → build_v5_frame 走专属车道（Date→PHYS_DATE fixed / Vector→
/// enc12 VECTOR）→ v5 列帧读回 → TypedColumn 变体 + 值级一致。
/// Date 尾数丢失回归：D9 前 JSON 路径落 I64(0)，与旋转路径同列双 PHYS
/// 分叉（plan54 §2.3 D7 表）；本测试钉死统一后的专属车道。
#[test]
fn d9_v5_frame_roundtrip_typed_columns() {
    use crate::pax_backend::utils::pax_io_v5::{build_v5_frame, read_column_block_v5_from_slice};

    // Date：JSON 写 → 专属 TypedColumn::Date → fixed 车道（PHYS_DATE 4B）
    let jb = json_block(
        vec![
            (1, vec![serde_json::json!("2019-01-02")]),
            (2, vec![serde_json::json!("2020-03-04")]),
        ],
        &["d"],
        &[FieldType::Date],
    );
    let mut col = crate::columnar_store::ColumnBlock::from_values(
        vec![pks_common::column_value::ColumnValue::Null; 0],
    );
    col.data = jb.columns[0].data.clone();
    col.row_count = 2;
    col.null_bitmap = jb.columns[0].null_bitmap.clone();
    col.finalize();
    let frame = build_v5_frame(&col).expect("date frame");
    let (back, _) = read_column_block_v5_from_slice(&frame).expect("date read back");
    match &back.data {
        TypedColumn::Date(v) => assert_eq!(&**v, &[17_898, 18_325], "Date 值级往返"),
        other => panic!("期望 Date，得到 {other:?}"),
    }

    // Vector：JSON 数组写 → TypedColumn::Vector → enc12 VECTOR 车道
    let vb = json_block(
        vec![
            (1, vec![serde_json::json!([1.0, 2.0, 3.0])]),
            (2, vec![serde_json::json!([4.0, 5.0, 6.0])]),
        ],
        &["v"],
        &[FieldType::Vector { dim: 3 }],
    );
    let mut vcol = crate::columnar_store::ColumnBlock::from_values(
        vec![pks_common::column_value::ColumnValue::Null; 0],
    );
    vcol.data = vb.columns[0].data.clone();
    vcol.row_count = 2;
    vcol.null_bitmap = vb.columns[0].null_bitmap.clone();
    vcol.finalize();
    let vframe = build_v5_frame(&vcol).expect("vector frame");
    let (vback, _) = read_column_block_v5_from_slice(&vframe).expect("vector read back");
    match &vback.data {
        TypedColumn::Vector(v) => {
            assert_eq!(&*v[0], &[1.0f32, 2.0, 3.0]);
            assert_eq!(&*v[1], &[4.0f32, 5.0, 6.0]);
        }
        other => panic!("期望 Vector，得到 {other:?}"),
    }

    // Uuid：JSON 写 → TypedColumn::Uuid → fixed 车道（PHYS_UUID 16B）
    let ub = json_block(
        vec![(
            1,
            vec![serde_json::json!("550e8400-e29b-41d4-a716-446655440000")],
        )],
        &["u"],
        &[FieldType::Uuid],
    );
    let mut ucol = crate::columnar_store::ColumnBlock::from_values(
        vec![pks_common::column_value::ColumnValue::Null; 0],
    );
    ucol.data = ub.columns[0].data.clone();
    ucol.row_count = 1;
    ucol.null_bitmap = ub.columns[0].null_bitmap.clone();
    ucol.finalize();
    let uframe = build_v5_frame(&ucol).expect("uuid frame");
    let (uback, _) = read_column_block_v5_from_slice(&uframe).expect("uuid read back");
    match &uback.data {
        TypedColumn::Uuid(v) => assert_eq!(v[0], 0x550e8400e29b41d4a716446655440000u128),
        other => panic!("期望 Uuid，得到 {other:?}"),
    }
}
