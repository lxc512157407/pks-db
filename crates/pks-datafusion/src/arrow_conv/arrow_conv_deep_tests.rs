use super::*;

fn pred(col: &str, op: PredicateOp, v: PredValue) -> ScanPredicate {
    ScanPredicate {
        column: col.to_string(),
        op,
        value: v,
    }
}

fn i64_chunk(values: Vec<i64>, nulls: Vec<bool>) -> ColumnarChunk {
    ColumnarChunk {
        keys: (1..=values.len() as i64).collect(),
        columns: vec![ChunkColumn::I64 {
            values,
            nulls: NullMask::new(nulls),
        }],
        field_names: vec!["v".to_string()],
    }
}

#[test]
fn live_rows_empty_preds_returns_none() {
    // 无谓词：None（调用方直通——契约锚点）
    let c = i64_chunk(vec![1, 2, 3], vec![false, false, false]);
    assert!(chunk_live_rows(&c, &[]).is_none());
}

#[test]
fn live_rows_i64_eq_gt_null_semantics() {
    // 值 [10, 20, null, 40]：$eq 20 → [1]；$gt 15 → [1,3]（null 行剔除）
    let c = i64_chunk(vec![10, 20, 0, 40], vec![false, false, true, false]);
    // null 行在下推层保留（不参与本层剔除），交 FilterExec 兜底剔除——
    // 本层只剔确定不满足的行（保守多扫不算错契约）
    let eq = chunk_live_rows(&c, &[pred("v", PredicateOp::Eq, PredValue::I64(20))]);
    assert_eq!(eq, Some(vec![1, 2]), "eq 命中行 + null 行保留");
    let gt = chunk_live_rows(&c, &[pred("v", PredicateOp::Gt, PredValue::I64(15))]);
    assert_eq!(gt, Some(vec![1, 2, 3]), "null 行保留交上层兜底");

    // 对照：无 null 位图时精确剔除
    let c2 = i64_chunk(vec![10, 20, 30, 40], vec![false; 4]);
    let gt2 = chunk_live_rows(&c2, &[pred("v", PredicateOp::Gt, PredValue::I64(15))]);
    assert_eq!(gt2, Some(vec![1, 2, 3]));
    let lt = chunk_live_rows(&c, &[pred("v", PredicateOp::Lt, PredValue::I64(50))]);
    assert_eq!(lt, Some(vec![0, 1, 2, 3]), "null 行保留" );
}

#[test]
fn live_rows_i64_all_six_ops() {
    let c = i64_chunk(vec![5], vec![false]);
    for (op, hit) in [
        (PredicateOp::Eq, true),
        (PredicateOp::NotEq, false),
        (PredicateOp::Lt, false),
        (PredicateOp::LtEq, true),
        (PredicateOp::Gt, false),
        (PredicateOp::GtEq, true),
    ] {
        let r = chunk_live_rows(&c, &[pred("v", op, PredValue::I64(5))]);
        let expect: Vec<usize> = if hit { vec![0] } else { vec![] };
        assert_eq!(r, Some(expect), "{op:?} 对 5==5");
    }
}

#[test]
fn live_rows_type_mismatch_returns_none() {
    // 字符串谓词对数值列：不可比 → None（整 chunk 放行，保守多扫不算错）
    let c = i64_chunk(vec![1, 2], vec![false, false]);
    assert!(chunk_live_rows(&c, &[pred("v", PredicateOp::Eq, PredValue::Str("x".into()))]).is_none());
    // bool 谓词同理
    assert!(chunk_live_rows(&c, &[pred("v", PredicateOp::Gt, PredValue::Bool(true))]).is_none());
}

#[test]
fn live_rows_missing_column_returns_none() {
    let c = i64_chunk(vec![1], vec![false]);
    assert!(chunk_live_rows(&c, &[pred("ghost", PredicateOp::Eq, PredValue::I64(1))]).is_none());
}

#[test]
fn live_rows_f64_and_shared_variants() {
    // F64 列 + F64 谓词
    let c = ColumnarChunk {
        keys: vec![1, 2, 3],
        columns: vec![ChunkColumn::F64 {
            values: vec![1.5, 2.5, 3.5],
            nulls: NullMask::new(vec![false, false, false]),
        }],
        field_names: vec!["f".to_string()],
    };
    let r = chunk_live_rows(&c, &[pred("f", PredicateOp::GtEq, PredValue::F64(2.5))]);
    assert_eq!(r, Some(vec![1, 2]));

    // plan32 G0 共享变体（SharedI64/SharedF64）语义与 owned 一致
    let shared = ColumnarChunk {
        keys: vec![1, 2],
        columns: vec![ChunkColumn::SharedI64 {
            values: std::sync::Arc::new(vec![7, 8]),
            nulls: std::sync::Arc::new(NullMask::new(vec![false, false])),
        }],
        field_names: vec!["v".to_string()],
    };
    let r = chunk_live_rows(&shared, &[pred("v", PredicateOp::Eq, PredValue::I64(8))]);
    assert_eq!(r, Some(vec![1]), "SharedI64 与 owned 同语义");
}

#[test]
fn live_rows_varstr_eq_noteq_and_range_rejected() {
    // VarStr：bytes+offsets（"aa","bb","aa"），$eq aa → [0,2]，$ne aa → [1]
    let mut bytes = Vec::new();
    let mut offsets = vec![0u32];
    for s in ["aa", "bb", "aa"] {
        bytes.extend_from_slice(s.as_bytes());
        offsets.push(bytes.len() as u32);
    }
    let c = ColumnarChunk {
        keys: vec![1, 2, 3],
        columns: vec![ChunkColumn::VarStr {
            bytes,
            offsets,
            nulls: NullMask::new(vec![false, false, false]),
        }],
        field_names: vec!["s".to_string()],
    };
    let eq = chunk_live_rows(&c, &[pred("s", PredicateOp::Eq, PredValue::Str("aa".into()))]);
    assert_eq!(eq, Some(vec![0, 2]));
    let ne = chunk_live_rows(&c, &[pred("s", PredicateOp::NotEq, PredValue::Str("aa".into()))]);
    assert_eq!(ne, Some(vec![1]));
    // 字符串范围谓词：不支持 → None（交 FilterExec）
    assert!(chunk_live_rows(&c, &[pred("s", PredicateOp::Lt, PredValue::Str("m".into()))]).is_none());
}

#[test]
fn live_rows_multi_preds_and_semantics() {
    // 双谓词 AND：v>10 AND v<40 → [1]（值 [10,20,50]）
    let c = i64_chunk(vec![10, 20, 50], vec![false; 3]);
    let r = chunk_live_rows(
        &c,
        &[
            pred("v", PredicateOp::Gt, PredValue::I64(10)),
            pred("v", PredicateOp::Lt, PredValue::I64(40)),
        ],
    );
    assert_eq!(r, Some(vec![1]));
}

#[test]
fn iso_to_days_known_anchors_and_rejects() {
    assert_eq!(iso_to_days("1970-01-01"), Some(0), "epoch");
    assert_eq!(iso_to_days("1970-01-02"), Some(1));
    assert_eq!(iso_to_days("2013-06-15"), Some(15871));
    assert_eq!(iso_to_days("2000-02-29"), Some(11016), "闰日");
    assert_eq!(iso_to_days("1900-03-01"), Some(-25508), "1900 非闰（世纪规则）");
    // 拒绝面
    assert_eq!(iso_to_days("2013-6-15"), None, "非零填充");
    assert_eq!(iso_to_days("2013-13-01"), None, "月越界");
    assert_eq!(iso_to_days("2013-00-10"), None, "月 0");
    assert_eq!(iso_to_days("2013-06-32"), None, "日越界");
    assert_eq!(iso_to_days("2013/06/15"), None, "斜杠分隔");
    assert_eq!(iso_to_days(""), None);
    assert_eq!(iso_to_days("20130615"), None);
}

#[test]
fn arrow_to_pks_roundtrip_core_types() {
    // field_type_to_arrow → arrow_to_pks 往返：核心类型闭合
    for ft in [
        FieldType::I64,
        FieldType::F64,
        FieldType::String,
        FieldType::Bool,
        FieldType::Date,
        FieldType::Timestamp,
    ] {
        let dt = field_type_to_arrow(&ft);
        let back = arrow_to_pks(&dt);
        assert_eq!(back, ft, "{ft:?} 往返闭合（{dt:?}）");
    }
    // Time 不闭合：Time64(Microsecond) 逆映射 String（arrow_to_pks 无 Time
    // 臂——现状锁定；若未来补臂此断言会红，提示更新往返闭合集）
    assert_eq!(arrow_to_pks(&field_type_to_arrow(&FieldType::Time)), FieldType::String);
}
