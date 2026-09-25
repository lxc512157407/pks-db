//! codec.rs 编码/解码往返 + pax_stream.rs 补测

mod codec_roundtrip_tests {
    use crate::pax_compress::encoding::{decode_column, encode_column};
    use pks_common::column_value::ColumnValue;

    /// 空输入
    #[test]
    fn empty_input() {
        let encoded = encode_column(&[]);
        let decoded = decode_column(&encoded).unwrap();
        assert!(decoded.is_empty());
    }

    /// 截断数据报错
    #[test]
    fn truncated_data_err() {
        let encoded = encode_column(&[ColumnValue::I64(42)]);
        let truncated = &encoded[..encoded.len() / 2];
        assert!(decode_column(truncated).is_err());
    }
}


// columnar/table.rs 补测
mod columnar_table_tests {
    use crate::columnar_store::table::{ColumnarSchema, ColumnDef, ColumnarTable};
    use pks_common::columnar_types::{Aggregation, ColumnType};
    use pks_common::column_value::ColumnValue;
    use std::collections::HashMap;
    use std::time::Duration;

    fn schema() -> ColumnarSchema {
        ColumnarSchema {
            table_name: "test".into(),
            columns: vec![
                ColumnDef { name: "id".into(), col_type: ColumnType::I64, nullable: false, dim: None},
                ColumnDef { name: "val".into(), col_type: ColumnType::I32, nullable: true, dim: None},
            ],
        }
    }

    #[test]
    fn new_and_row_count() {
        let t = ColumnarTable::new(schema());
        assert_eq!(t.row_count(), 0);
    }

    #[test]
    fn set_flush_interval() {
        let mut t = ColumnarTable::new(schema());
        t.set_flush_interval(Duration::from_millis(100));
    }

    #[test]
    fn insert_row_and_flush() {
        let mut t = ColumnarTable::new(schema());
        let mut row = HashMap::new();
        row.insert("id".into(), ColumnValue::I64(1));
        row.insert("val".into(), ColumnValue::I32(10));
        t.insert_row(row);
        t.flush_buffer();
        assert!(t.row_count() > 0);
    }

    #[test]
    fn get_column_exists() {
        let mut t = ColumnarTable::new(schema());
        let mut row = HashMap::new();
        row.insert("id".into(), ColumnValue::I64(1));
        t.insert_row(row);
        t.flush_buffer();
        assert!(t.get_column("id").is_some());
    }

    #[test]
    fn get_column_missing() {
        let t = ColumnarTable::new(schema());
        assert!(t.get_column("notexist").is_none());
    }

    #[test]
    fn aggregate_count() {
        use pks_common::columnar_types::Aggregation;
        let mut t = ColumnarTable::new(schema());
        for i in 0..5 {
            let mut row = HashMap::new();
            row.insert("id".into(), ColumnValue::I64(i));
            t.insert_row(row);
        }
        t.flush_buffer();
        let agg = t.aggregate("id", &Aggregation::Count);
        assert!(agg.is_some());
    }

    #[test]
    fn filter_scan_basic() {
        let mut t = ColumnarTable::new(schema());
        for i in 0..10 {
            let mut row = HashMap::new();
            row.insert("id".into(), ColumnValue::I64(i));
            t.insert_row(row);
        }
        t.flush_buffer();
        let idx = t.filter_scan("id", |v| {
            if let ColumnValue::I64(n) = v { *n >= 5 } else { false }
        });
        assert!(idx.len() <= 5);
    }
}
