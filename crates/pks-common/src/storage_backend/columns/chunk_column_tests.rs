use super::*;



fn nm(bits: &[bool]) -> NullMask {

    NullMask::new(bits.to_vec())

}



#[test]

fn i64_column_get_compact_and_nulls() {

    let col = ChunkColumn::I64 {

        values: vec![1, 2, 3],

        nulls: nm(&[false, true, false]),

    };

    assert_eq!(col.len(), 3);

    assert!(!col.is_empty());

    assert_eq!(col.null_count(), 1);

    assert_eq!(col.get_compact(0), CompactValue::I64(1));

    assert_eq!(col.get_compact(1), CompactValue::Null, "null 位返回 Null");

    assert_eq!(col.get_compact(2), CompactValue::I64(3));

}



#[test]

fn compact_fallback_column() {

    let col = ChunkColumn::Compact(vec![

        CompactValue::I64(10),

        CompactValue::Null,

        CompactValue::SmallStr(SmallStr::new("x").unwrap()),

    ]);

    assert_eq!(col.len(), 3);

    assert_eq!(col.get_compact(0), CompactValue::I64(10));

    assert_eq!(col.get_compact(1), CompactValue::Null);

    assert!(matches!(col.get_compact(2), CompactValue::SmallStr(_)));

}



#[test]

fn shared_i64_zero_copy_semantics() {

    // plan32 G0：Arc 共享列与 owned 语义逐一相同

    let owned = ChunkColumn::I64 {

        values: vec![5, 6],

        nulls: nm(&[false, false]),

    };

    let shared = ChunkColumn::SharedI64 {

        values: std::sync::Arc::new(vec![5, 6]),

        nulls: std::sync::Arc::new(nm(&[false, false])),

    };

    assert_eq!(owned.get_compact(0), shared.get_compact(0));

    assert_eq!(owned.get_compact(1), shared.get_compact(1));

    assert_eq!(shared.len(), 2);

}



#[test]

fn varstr_column_slice_access() {

    // bytes="abcd" offsets=[0,2,4] → "ab","cd"

    let col = ChunkColumn::VarStr {

        bytes: b"abcd".to_vec(),

        offsets: vec![0, 2, 4],

        nulls: nm(&[false, false]),

    };

    assert_eq!(col.get_compact(0), CompactValue::SmallStr(SmallStr::new("ab").unwrap()));

    assert_eq!(col.get_compact(1), CompactValue::SmallStr(SmallStr::new("cd").unwrap()));

}



#[test]

fn from_rows_builds_consistent_chunk() {

    let rows = vec![

        Row {

            key: 1,

            field_names: std::sync::Arc::new(vec!["id".into()]),

            values: smallvec::smallvec![CompactValue::I64(1)],

         system_values: std::collections::HashMap::new()},

        Row {

            key: 2,

            field_names: std::sync::Arc::new(vec!["id".into()]),

            values: smallvec::smallvec![CompactValue::I64(2)],

         system_values: std::collections::HashMap::new()},

    ];

    let chunk = ColumnarChunk::from_rows(rows, &["id".to_string()]);

    assert_eq!(chunk.num_rows(), 2);

    assert!(chunk.is_consistent(), "行块一致");

}

