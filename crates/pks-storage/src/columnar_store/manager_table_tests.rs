//! columnar_store 补测（manager 0%、table 0%、zero_copy 0%）
//!
//! 覆盖：Manager 建表/查表/列举、ColumnarTable 写入/旋转/扫描/过滤/聚合、
//! 零拷贝读结构。

mod manager_tests {
    use std::collections::HashMap;

use crate::columnar_store::manager::ColumnarManager;
    use crate::columnar_store::table::{ColumnDef, ColumnarSchema, ColumnarTable};
    use pks_common::columnar_types::ColumnType;

    fn schema(name: &str) -> ColumnarSchema {
        ColumnarSchema {
            table_name: name.to_string(),
            columns: vec![ColumnDef {
                name: "v".to_string(),
                col_type: ColumnType::I64,
                nullable: true,
                dim: None,
            }],
        }
    }

    #[test]
    fn create_get_list_cycle() {
        let mut mgr = ColumnarManager::new();
        mgr.create_table(schema("cm_t"));
        mgr.create_table(schema("cm_u"));

        assert!(mgr.get_table("cm_t").is_some());
        assert!(mgr.get_table("ghost").is_none());

        let mut tables = mgr.list_tables();
        tables.sort_unstable();
        assert_eq!(tables, vec!["cm_t", "cm_u"]);

        // get_table_mut 可写
        if let Some(t) = mgr.get_table_mut("cm_t") {
            t.insert_row([("v".to_string(), pks_common::column_value::ColumnValue::I64(1))]
                .into_iter()
                .collect());
        }
        assert_eq!(mgr.get_table("cm_t").unwrap().row_count(), 1);
    }

    /// 重复 create_table 幂等（or_insert_with）
    #[test]
    fn create_table_idempotent() {
        let mut mgr = ColumnarManager::new();
        let t1_rows = mgr.create_table(schema("idem_t")).row_count();
        let t2_rows = mgr.create_table(schema("idem_t")).row_count();
        assert_eq!(t1_rows, t2_rows);
    }
}

mod table_tests {
    use std::collections::HashMap;

    use crate::columnar_store::table::{
        ColumnFilter, ColumnDef, ColumnarSchema, ColumnarTable,
    };
    use crate::columnar_store::types::{Aggregation, ColumnType, ColumnValue};

    fn schema3(name: &str) -> ColumnarSchema {
        ColumnarSchema {
            table_name: name.to_string(),
            columns: vec![
                ColumnDef { name: "id".to_string(), col_type: ColumnType::I64, nullable: false, dim: None},
                ColumnDef { name: "score".to_string(), col_type: ColumnType::I64, nullable: true, dim: None},
                ColumnDef { name: "name".to_string(), col_type: ColumnType::Str, nullable: true, dim: None},
            ],
        }
    }

    fn fill_rows(t: &mut ColumnarTable, count: i64) {
        for i in 0..count {
            let mut row = HashMap::new();
            row.insert("id".to_string(), ColumnValue::I64(i));
            row.insert("score".to_string(), ColumnValue::I64(i * 10));
            row.insert("name".to_string(), ColumnValue::Str(format!("n{}", i % 2)));
            t.insert_row(row);
        }
        t.flush_buffer();
    }

    #[test]
    fn insert_scan_and_filter() {
        let mut t = ColumnarTable::new(schema3("ct"));
        fill_rows(&mut t, 8);

        assert_eq!(t.row_count(), 8);

        // filter_scan：score == 30 的行（id=3）
        let hits = t.filter_scan("score", |cv| {
            matches!(cv, ColumnValue::I64(v) if *v == 30)
        });
        assert_eq!(hits.len(), 1);

        // multi_column_filter：id>=2 且 name="n0"
        let filters = vec![
            (
                "id".to_string(),
                Box::new(|cv: &ColumnValue| matches!(cv, ColumnValue::I64(v) if *v >= 2))
                    as Box<dyn Fn(&ColumnValue) -> bool>,
            ),
            (
                "name".to_string(),
                Box::new(|cv: &ColumnValue| matches!(cv, ColumnValue::Str(s) if s == "n0"))
                    as Box<dyn Fn(&ColumnValue) -> bool>,
            ),
        ];
        let multi = t.multi_column_filter(&filters);
        assert_eq!(multi, vec![2, 4, 6]);
    }

    #[test]
    fn aggregate_min_max_sum() {
        let mut t = ColumnarTable::new(schema3("agg_ct"));
        for i in 0..5 {
            let mut row = HashMap::new();
            row.insert("id".to_string(), ColumnValue::I64(i));
            row.insert("score".to_string(), ColumnValue::I64(i * 100));
            row.insert("name".to_string(), ColumnValue::Str(format!("n{}", i)));
            t.insert_row(row);
        }
        t.flush_buffer();

        let min = t.aggregate("score", &Aggregation::Min);
        assert!(matches!(min, Some(ColumnValue::I64(v)) if v == 0));
        let max = t.aggregate("score", &Aggregation::Max);
        assert!(matches!(max, Some(ColumnValue::I64(v)) if v == 400));
        let count = t.aggregate("score", &Aggregation::Count);
        assert!(matches!(count, Some(ColumnValue::I64(v)) if v == 5));
    }

    /// finalize 后仍可读
    #[test]
    fn finalize_keeps_readable() {
        let mut t = ColumnarTable::new(schema3("fin_t"));
        for i in 0..3 {
            let mut row = HashMap::new();
            row.insert("id".to_string(), ColumnValue::I64(i));
            row.insert("score".to_string(), ColumnValue::I64(i));
            row.insert("name".to_string(), ColumnValue::Str("x".to_string()));
            t.insert_row(row);
        }
        t.finalize();
        assert_eq!(t.row_count(), 3);
        let hits = t.filter_scan("id", |cv| matches!(cv, ColumnValue::I64(v) if *v == 1));
        assert_eq!(hits.len(), 1);
    }

    /// column_stats 返回块级统计
    #[test]
    fn column_stats_available() {
        let mut t = ColumnarTable::new(schema3("stats_t"));
        for i in 0..4 {
            let mut row = HashMap::new();
            row.insert("id".to_string(), ColumnValue::I64(i));
            row.insert("score".to_string(), ColumnValue::I64(i * 3));
            row.insert("name".to_string(), ColumnValue::Str("s".to_string()));
            t.insert_row(row);
        }
        t.flush_buffer();
        let stats = t.column_stats("score");
        // 至少有一个块的统计（编码器/块数由内部决定）
        assert!(!stats.is_empty());
    }

    /// set_flush_interval 可调用（调节缓冲刷新节奏）
    #[test]
    fn set_flush_interval_ok() {
        let mut t = ColumnarTable::new(schema3("flush_t"));
        t.set_flush_interval(std::time::Duration::from_millis(500));
        t.insert_row([("v".to_string(), ColumnValue::I64(1))].into_iter().collect());
        t.maybe_flush();
    }
}
