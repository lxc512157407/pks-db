//! zero_copy.rs 补测（0%，61 行）：ZeroCopyColumn 各 typed 分支

mod zero_copy_tests {
    use crate::columnar_store::block::ColumnBlock;
    use crate::columnar_store::zero_copy::ZeroCopyColumn;
        use pks_common::column_value::ColumnValue;

    /// I64 列：as_i64_slice 返回底层切片，其余类型探针返回 None
    #[test]
    fn i64_column_zero_copy() {
        let values: Vec<ColumnValue> = (0..4).map(ColumnValue::I64).collect();
        let block = ColumnBlock::from_values(values);

        let slice = block.as_i64_slice().expect("I64 列应可零拷贝");
        assert_eq!(slice, &[0, 1, 2, 3]);
        assert!(block.is_homogeneous_i64());
        assert!(!block.is_homogeneous_f64());
        assert!(block.as_bool_slice().is_none());
    }

    /// F64 列
    #[test]
    fn f64_column_zero_copy() {
        let values: Vec<ColumnValue> = vec![ColumnValue::F64(1.5), ColumnValue::F64(-2.5)];
        let block = ColumnBlock::from_values(values);
        assert!(block.is_homogeneous_f64());
        assert_eq!(block.as_f64_slice(), Some(&[1.5, -2.5][..]));
        assert!(block.as_i64_slice().is_none());
    }

    /// Bool 列
    #[test]
    fn bool_column_zero_copy() {
        let values: Vec<ColumnValue> = vec![ColumnValue::Bool(true), ColumnValue::Bool(false)];
        let block = ColumnBlock::from_values(values);
        assert_eq!(block.as_bool_slice(), Some(&[true, false][..]));
    }

    /// Str 列：VarLenBuffer + extract_str_refs（含 null → None）
    #[test]
    fn str_column_extract_refs() {
        let values: Vec<ColumnValue> = vec![
            ColumnValue::Str("a".to_string()),
            ColumnValue::Null,
            ColumnValue::Str("ccc".to_string()),
        ];
        let block = ColumnBlock::from_values(values);
        let buf = block.as_str_buffer().expect("Str 列应有 buffer");
        assert_eq!(buf.len(), 3);
        let refs = block.extract_str_refs();
        assert_eq!(refs[0], Some("a"));
        assert_eq!(refs[1], None);
        assert_eq!(refs[2], Some("ccc"));
    }
}
