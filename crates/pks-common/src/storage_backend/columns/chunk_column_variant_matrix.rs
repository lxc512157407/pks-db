use super::*;

use std::sync::Arc as StdArc;



fn mask(flags: &[bool]) -> NullMask {

    NullMask::new(flags.to_vec())

}



fn varlen(items: &[Option<&str>]) -> VarLenBuffer {

    let mut vb = VarLenBuffer::with_capacity(items.len());

    for it in items {

        match it {

            Some(s) => vb.push(s.as_bytes()),

            None => vb.push(&[]),

        }

    }

    vb

}



#[test]

fn null_count_all_owned_variants() {

    let m = mask(&[false, true, false]);

    assert_eq!(

        ChunkColumn::I64 { values: vec![1, 0, 3], nulls: m }.null_count(),

        1

    );

    let m = mask(&[true, true]);

    assert_eq!(

        ChunkColumn::U64 { values: vec![0, 0], nulls: m }.null_count(),

        2

    );

    let m = mask(&[false]);

    assert_eq!(

        ChunkColumn::F64 { values: vec![1.0], nulls: m }.null_count(),

        0

    );

    let m = mask(&[false, true]);

    assert_eq!(

        ChunkColumn::Bool { values: vec![true, false], nulls: m }.null_count(),

        1

    );

    let m = mask(&[true]);

    assert_eq!(

        ChunkColumn::VarStr {

            bytes: b"a".to_vec(),

            offsets: vec![0, 1],

            nulls: m

        }

        .null_count(),

        1

    );

    let m = mask(&[false, false, true]);

    assert_eq!(

        ChunkColumn::Decimal128 {

            values: vec![1, 2, 0],

            scale: 2,

            nulls: m

        }

        .null_count(),

        1

    );

    // Compact 逐值回退：Null unit 计 1

    assert_eq!(

        ChunkColumn::Compact(vec![CompactValue::Null, CompactValue::I64(1)]).null_count(),

        1

    );

}



#[test]

fn null_count_shared_variants() {

    let m = StdArc::new(mask(&[false, true]));

    assert_eq!(

        ChunkColumn::SharedI64 {

            values: StdArc::new(vec![1, 0]),

            nulls: m

        }

        .null_count(),

        1

    );

    let m = StdArc::new(mask(&[true]));

    assert_eq!(

        ChunkColumn::SharedF64 {

            values: StdArc::new(vec![0.0]),

            nulls: m

        }

        .null_count(),

        1

    );

    let m = StdArc::new(mask(&[false, false]));

    assert_eq!(

        ChunkColumn::SharedBool {

            values: StdArc::new(vec![true, false]),

            nulls: m

        }

        .null_count(),

        0

    );

    let m = StdArc::new(mask(&[false]));

    assert_eq!(

        ChunkColumn::SharedDecimal128 {

            values: StdArc::new(vec![7]),

            scale: 0,

            nulls: m

        }

        .null_count(),

        0

    );

    let m = StdArc::new(mask(&[false]));

    assert_eq!(

        ChunkColumn::SharedVarStr {

            buf: StdArc::new(varlen(&[Some("x")])),

            nulls: m

        }

        .null_count(),

        0

    );

}



#[test]

fn len_covers_all_variants() {

    assert_eq!(

        ChunkColumn::I64 {

            values: vec![1, 2, 3],

            nulls: mask(&[false; 3])

        }

        .len(),

        3

    );

    assert_eq!(

        ChunkColumn::U64 {

            values: vec![1],

            nulls: mask(&[false])

        }

        .len(),

        1

    );

    assert_eq!(

        ChunkColumn::F64 {

            values: vec![1.0],

            nulls: mask(&[false])

        }

        .len(),

        1

    );

    assert_eq!(

        ChunkColumn::Bool {

            values: vec![true],

            nulls: mask(&[false])

        }

        .len(),

        1

    );

    // VarStr：offsets.len() == n+1

    assert_eq!(

        ChunkColumn::VarStr {

            bytes: b"abc".to_vec(),

            offsets: vec![0, 1, 3],

            nulls: mask(&[false, false])

        }

        .len(),

        2

    );

    assert_eq!(

        ChunkColumn::Decimal128 {

            values: vec![1, 2],

            scale: 0,

            nulls: mask(&[false, false])

        }

        .len(),

        2

    );

    assert_eq!(ChunkColumn::Compact(vec![CompactValue::Null]).len(), 1);

    assert_eq!(

        ChunkColumn::SharedI64 {

            values: StdArc::new(vec![1, 2]),

            nulls: StdArc::new(mask(&[false, false]))

        }

        .len(),

        2

    );

    assert_eq!(

        ChunkColumn::SharedF64 {

            values: StdArc::new(vec![]),

            nulls: StdArc::new(mask(&[]))

        }

        .len(),

        0

    );

    assert_eq!(

        ChunkColumn::SharedBool {

            values: StdArc::new(vec![true]),

            nulls: StdArc::new(mask(&[false]))

        }

        .len(),

        1

    );

    assert_eq!(

        ChunkColumn::SharedDecimal128 {

            values: StdArc::new(vec![5]),

            scale: 1,

            nulls: StdArc::new(mask(&[false]))

        }

        .len(),

        1

    );

    assert_eq!(

        ChunkColumn::SharedVarStr {

            buf: StdArc::new(varlen(&[Some("ab"), None])),

            nulls: StdArc::new(mask(&[false, true]))

        }

        .len(),

        2

    );

    assert!(ChunkColumn::Compact(vec![]).is_empty());

}



#[test]

fn get_compact_typed_variants_with_null_and_oob() {

    let col = ChunkColumn::I64 {

        values: vec![10, 0, 30],

        nulls: mask(&[false, true, false]),

    };

    assert_eq!(col.get_compact(0), CompactValue::I64(10));

    assert_eq!(col.get_compact(1), CompactValue::Null);

    assert_eq!(col.get_compact(99), CompactValue::Null, "越界 → Null 不 panic");



    let col = ChunkColumn::U64 {

        values: vec![7],

        nulls: mask(&[false]),

    };

    assert_eq!(col.get_compact(0), CompactValue::U64(7));



    let col = ChunkColumn::F64 {

        values: vec![1.5],

        nulls: mask(&[false]),

    };

    assert_eq!(col.get_compact(0), CompactValue::F64(1.5));



    let col = ChunkColumn::Bool {

        values: vec![true],

        nulls: mask(&[false]),

    };

    assert_eq!(col.get_compact(0), CompactValue::Bool(true));



    let col = ChunkColumn::Decimal128 {

        values: vec![250],

        scale: 2,

        nulls: mask(&[false]),

    };

    assert_eq!(col.get_compact(0), CompactValue::Decimal128(250, 2));

    assert_eq!(col.get_compact(5), CompactValue::Null);

}



#[test]

fn get_compact_varstr_three_states() {

    let long = "a-string-deliberately-longer-than-22b";

    let col = ChunkColumn::VarStr {

        bytes: format!("short{long}").into_bytes(),

        offsets: vec![0, 5, 5 + long.len() as u32],

        nulls: mask(&[false, false]),

    };

    // SmallStr inline（≤22B）

    assert!(matches!(col.get_compact(0), CompactValue::SmallStr(_)));

    // 堆 String（>22B）

    assert!(matches!(col.get_compact(1), CompactValue::String(_)));



    // 非法 UTF-8 → Null（fail-safe）

    let col = ChunkColumn::VarStr {

        bytes: vec![0xFF, 0xFE],

        offsets: vec![0, 2],

        nulls: mask(&[false]),

    };

    assert_eq!(col.get_compact(0), CompactValue::Null);

}



#[test]

fn get_compact_shared_variants_match_owned() {

    let owned = ChunkColumn::I64 {

        values: vec![1, 0],

        nulls: mask(&[false, true]),

    };

    let shared = ChunkColumn::SharedI64 {

        values: StdArc::new(vec![1, 0]),

        nulls: StdArc::new(mask(&[false, true])),

    };

    for i in 0..2 {

        assert_eq!(owned.get_compact(i), shared.get_compact(i), "Shared 对拍 owned @ {i}");

    }



    let shared_f = ChunkColumn::SharedF64 {

        values: StdArc::new(vec![2.5]),

        nulls: StdArc::new(mask(&[false])),

    };

    assert_eq!(shared_f.get_compact(0), CompactValue::F64(2.5));



    let shared_b = ChunkColumn::SharedBool {

        values: StdArc::new(vec![false]),

        nulls: StdArc::new(mask(&[false])),

    };

    assert_eq!(shared_b.get_compact(0), CompactValue::Bool(false));



    let shared_d = ChunkColumn::SharedDecimal128 {

        values: StdArc::new(vec![300]),

        scale: 1,

        nulls: StdArc::new(mask(&[false])),

    };

    assert_eq!(shared_d.get_compact(0), CompactValue::Decimal128(300, 1));



    let shared_s = ChunkColumn::SharedVarStr {

        buf: StdArc::new(varlen(&[

            Some("tiny"),

            Some("a-very-long-string-over-22-bytes!!"),

        ])),

        nulls: StdArc::new(mask(&[false, false])),

    };

    assert!(matches!(shared_s.get_compact(0), CompactValue::SmallStr(_)));

    assert!(matches!(shared_s.get_compact(1), CompactValue::String(_)));

    assert_eq!(shared_s.get_compact(9), CompactValue::Null, "越界 → Null");



    let shared_bad = ChunkColumn::SharedVarStr {

        buf: StdArc::new(varlen(&[None])),

        nulls: StdArc::new(mask(&[false])),

    };

    // 空槽是 Some(空切片) → 空串 SmallStr（None 分支只在越界时触发，见上 i=9）

    assert_eq!(shared_bad.get_compact(0), CompactValue::from(""));

}

