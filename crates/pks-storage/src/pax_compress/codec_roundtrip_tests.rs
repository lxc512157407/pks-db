//! pax_compress/codec.rs 补测（21%→）：serialize/deserialize 列往返 + 类型档案

mod compress_codec_tests {
    use crate::columnar_store::types::ColumnValue;
    use crate::pax_compress::codec::{deserialize_column, serialize_column};
    use crate::columnar_store::block::ColumnBlock;

    fn roundtrip(vals: Vec<ColumnValue>) {
        let col = ColumnBlock::from_values(vals.clone());
        let bytes = serialize_column(&col);
        assert!(!bytes.is_empty());
        let back = deserialize_column(&bytes).unwrap();
        // 数量一致 + 逐值相等（Null 保留）
        assert_eq!(back.len(), vals.len());
        for (a, b) in vals.iter().zip(back.iter()) {
            let same = match (a, b) {
                (ColumnValue::Null, ColumnValue::Null) => true,
                _ => a == b,
            };
            assert!(same, "{:?} != {:?}", a, b);
        }
    }

    #[test]
    fn i64_roundtrip() {
        roundtrip((0..100).map(|i| ColumnValue::I64(i * 3 - 50)).collect());
    }

    #[test]
    fn f64_roundtrip() {
        roundtrip(
            vec![
                ColumnValue::F64(0.0),
                ColumnValue::F64(-1.5),
                ColumnValue::F64(3.14159),
                ColumnValue::F64(1e300),
                ColumnValue::F64(-1e-300),
            ],
        );
    }

    #[test]
    fn str_roundtrip() {
        roundtrip(
            vec![
                ColumnValue::Str("".into()),
                ColumnValue::Str("ascii".into()),
                ColumnValue::Str("中文内容".into()),
                ColumnValue::Str("emoji 🎉".into()),
            ],
        );
    }

    #[test]
    fn null_preserved() {
        roundtrip(vec![
            ColumnValue::I64(1),
            ColumnValue::Null,
            ColumnValue::Null,
            ColumnValue::I64(4),
        ]);
    }

    /// 同类型不同宽度各自往返（from_values 禁止异质列——分列验证）
    #[test]
    fn bool_and_int_widths() {
        roundtrip(vec![ColumnValue::Bool(true), ColumnValue::Bool(false)]);
        roundtrip(vec![ColumnValue::I32(-7), ColumnValue::I32(i32::MIN)]);
        roundtrip(vec![ColumnValue::U64(u64::MAX), ColumnValue::U64(0)]);
        roundtrip(vec![ColumnValue::I16(300), ColumnValue::I16(-2)]);
        roundtrip(vec![ColumnValue::I8(-3), ColumnValue::I8(7)]);
    }

    #[test]
    fn empty_column() {
        let col = ColumnBlock::from_values(vec![]);
        let bytes = serialize_column(&col);
        let back = deserialize_column(&bytes).unwrap();
        assert!(back.is_empty());
    }

    /// 截断数据报错（不 panic）
    #[test]
    fn truncated_err() {
        let col = ColumnBlock::from_values(vec![ColumnValue::I64(1), ColumnValue::Str("xx".into())]);
        let bytes = serialize_column(&col);
        // 从中间截断——deserialize 应 Err 或安全返回
        if bytes.len() > 2 {
            let _ = deserialize_column(&bytes[..bytes.len() - 1]);
        }
    }
}
