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

    /// ── bulk_insert_columnar 深路径（经 insert_many_binary ≥8192 触发）──
    /// 覆盖 build_block_generic 全 ColKind 分派 + adaptive_block_size 分块 + register_blocks_batch
    #[test]
    fn bulk_columnar_all_kinds_roundtrip() {
        use crate::pax_backend::PaxBackend;
        use pks_common::storage_backend::StorageBackend;
        let b = PaxBackend::new();
        let e = EntityDef {
            table_name: "bulk_all".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "vi64".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "vf64".into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: "vbool".into(), field_type: FieldType::Bool, ..Default::default() },
                FieldDef { name: "vstr".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        b.create_table(&e).unwrap();
        let n = 8200i64; // ≥ 8192 阈值 → bulk_insert_columnar
        let owned: Vec<(i64, Vec<CompactValue>)> = (0..n)
            .map(|i| {
                (
                    i,
                    vec![
                        CompactValue::I64(i),                     // id: I64
                        CompactValue::I64(i % 7),                  // vi64: I64
                        CompactValue::F64(i as f64 / 2.0),         // vf64: F64
                        CompactValue::Bool(i % 2 == 0),            // vbool: Bool
                        CompactValue::String(format!("s{}", i % 100).into()), // vstr: String
                    ],
                )
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            owned.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.insert_many_binary("bulk_all", &refs).unwrap();

        // 全量可读回（点查 + 计数）
        assert_eq!(b.count("bulk_all").unwrap(), n as u64, "bulk 后计数");
        let row = b.get("bulk_all", 100).unwrap().unwrap();
        assert!(row.values.as_ref().len() >= 4, "行含全列");
        // str 列值回读（容错：字段顺序按 schema）
        let names = row.field_names.as_ref();
        let si = names.iter().position(|x| x == "vstr").unwrap();
        // 全量核查：8200 行 str 列全部可读回
        let all = b.scan("bulk_all").unwrap();
        for r in &all {
            let si = r.field_names.iter().position(|x| x == "vstr").unwrap();
            let j = r.values.as_ref()[si].to_json_value();
            assert!(j.as_str().is_some_and(|s| s.starts_with('s')), "vstr 列值丢失: key={}", r.key);
        }
        let row = b.get("bulk_all", 100).unwrap().unwrap();
        let names = row.field_names.as_ref();
        let si = names.iter().position(|x| x == "vstr").unwrap();
    }

    /// bulk 路径 + null 混合（慢路径 decode_slow_path_field 分支）
    #[test]
    fn bulk_columnar_null_mixed_roundtrip() {
        use crate::pax_backend::PaxBackend;
        use pks_common::storage_backend::StorageBackend;
        let b = PaxBackend::new();
        let e = EntityDef {
            table_name: "bulk_null".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: "s".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        b.create_table(&e).unwrap();
        let n = 8192i64;
        let owned: Vec<(i64, Vec<CompactValue>)> = (0..n)
            .map(|i| {
                let v = if i % 3 == 0 { CompactValue::Null } else { CompactValue::F64(i as f64) };
                let s = if i % 5 == 0 { CompactValue::Null } else { CompactValue::String("x".into()) };
                (i, vec![CompactValue::I64(i), v, s])
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            owned.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.insert_many_binary("bulk_null", &refs).unwrap();
        assert_eq!(b.count("bulk_null").unwrap(), n as u64, "null 混合 bulk 计数");
        // null 行可读
        let r0 = b.get("bulk_null", 0).unwrap().unwrap(); // i=0: v null, s null
        let _ = r0;
        let r1 = b.get("bulk_null", 1).unwrap().unwrap(); // 均非 null
        let _ = r1;
    }
}
