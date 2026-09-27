use super::*;
use crate::columnar_store::ColumnValue;

fn schema2() -> ColumnarSchema {
    ColumnarSchema {
        table_name: "t".into(),
        columns: vec![
            ColumnDef {
                name: "id".into(),
                col_type: ColumnType::I64,
                nullable: false,
                dim: None,
            },
            ColumnDef {
                name: "name".into(),
                col_type: ColumnType::I64,
                nullable: true,
                dim: None,
            },
        ],
    }
}

fn row(a: i64, b: i64) -> Vec<ColumnValue> {
    vec![ColumnValue::I64(a), ColumnValue::I64(b)]
}

/// 空批早退（220-222）+ 单 chunk 批写 + 越界值忽略（247-249）。
#[test]
fn r25_batch_basic_and_guards() {
    let mut t = ColumnarTable::new(schema2());
    t.insert_batch_compact(vec![]);
    assert_eq!(t.row_count(), 0, "空批零影响");

    let mut rows = vec![row(1, 10), row(2, 20)];
    // 第三个值越界（n_cols=2）→ 忽略臂
    rows.push(vec![ColumnValue::I64(3), ColumnValue::I64(30), ColumnValue::I64(99)]);
    t.insert_batch_compact(rows);
    assert_eq!(t.row_count(), 3, "三行入账");
    let id = t.get_column("id").expect("id 列存在");
    let total: usize = id.iter().map(|b| b.row_count).sum();
    assert_eq!(total, 3, "id 列块行数守恒");
    assert!(t.get_column("ghost").is_none(), "未知列 None");
}

/// 多 chunk（>BLOCK_SIZE 行）转置 + 按列重归类合并（262-273）。
#[test]
fn r25_multi_chunk_merge() {
    let mut t = ColumnarTable::new(schema2());
    let n = BLOCK_SIZE + 5; // 强制两个 chunk
    let rows: Vec<Vec<ColumnValue>> = (0..n).map(|i| row(i as i64, i as i64 + 1)).collect();
    t.insert_batch_compact(rows);
    assert_eq!(t.row_count(), n, "跨 chunk 行数守恒");
    for name in ["id", "name"] {
        let col = t.get_column(name).expect(name);
        let total: usize = col.iter().map(|b| b.row_count).sum();
        assert_eq!(total, n, "{name} 列跨 chunk 守恒");
        // chunk 内块各自 zone map 编码完备
        assert!(
            col.iter().all(|b| b.zone_map.is_some()),
            "{name} 每 chunk 块应有 zone map"
        );
    }
}
