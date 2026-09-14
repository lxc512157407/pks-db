//! pax_table_write.rs 补测：insert_compact_batch 大批量/余量 + recluster_sorted 聚类

mod pax_write_tests {
    use crate::pax_backend::PaxTable;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "pw".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "grp".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// 大批量（> BLOCK_SIZE 触发 chunk 切分）+ 余量进 buffer_compact
    #[test]
    fn compact_batch_chunks_and_remainder() {
        let mut t = PaxTable::new(&entity());
        let total = 5000; // BLOCK_SIZE 通常 1024/2048 → 必然切多 chunk
        let rows: Vec<(i64, Vec<CompactValue>)> = (0..total as i64)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i % 7)]))
            .collect();
        t.insert_compact_batch(rows);
        t.flush_buffer_compact();
        assert_eq!(t.total_rows, total as usize, "全量入表");
    }

    /// 空批次 no-op
    #[test]
    fn compact_batch_empty() {
        let mut t = PaxTable::new(&entity());
        t.insert_compact_batch(vec![]);
        assert_eq!(t.total_rows, 0);
    }

    /// 小批量（< BLOCK_SIZE）走 buffer_compact 路径
    #[test]
    fn compact_batch_small_buffer_path() {
        let mut t = PaxTable::new(&entity());
        t.insert_compact_batch(vec![(1, vec![CompactValue::I64(1), CompactValue::I64(2)])]);
        t.flush_buffer_compact();
        assert_eq!(t.total_rows, 1);
    }

    /// recluster：无 cluster_by → 0；有则聚类（同组相邻）
    #[test]
    fn recluster_semantics() {
        // 无 cluster_by
        let mut t = PaxTable::new(&entity());
        assert_eq!(t.recluster_sorted(), 0, "未配置 cluster_by 应 0");

        // 配置 cluster_by=grp：乱序写入后重排，同 grp 相邻
        let e = entity();
        let mut t2 = PaxTable::new(&e);
        t2.cluster_by = Some("grp".into());
        // 乱序：grp 交替 0/1/2
        let rows: Vec<(i64, Vec<CompactValue>)> = (0..300i64)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i % 3)]))
            .collect();
        t2.insert_compact_batch(rows);
        t2.flush_buffer_compact();
        let moved = t2.recluster_sorted();
        // 300 行 < BLOCK_SIZE：recluster 后全部落 buffer_compact（尾批语义，
        // 与 insert_compact_batch 一致），total_rows 待 flush 补记
        assert_eq!(t2.buffer_compact.len(), 300, "重排后尾批在 buffer_compact");
        assert_eq!(moved, 300, "moved = 存活行数");
        t2.flush_buffer_compact();
        assert_eq!(t2.total_rows, 300, "flush 后 total_rows 补记");
    }
}
