//! pax_backend/mod.rs 补测：WAL 生命周期 / save-open_path 往返 / lazy 变体 /
//! insert_many_typed / TTL 扫描线程 / 诊断接口（基线 6.79%，1179 行主体路径）

mod mod_tests {
    use crate::pax_backend::PaxBackend;
    use crate::pax_backend::TypedColumnSlice;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::CompactValue;

    fn entity3(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "score".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// new_with_wal → 写入 → wal_current_lsn 前进；重复 new 同目录可重放
    #[test]
    fn wal_lsn_advances_and_replay_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        {
            let b = PaxBackend::new_with_wal(dir.path()).unwrap();
            b.create_table(&entity3("wal_t")).unwrap();
            let lsn0 = b.wal_current_lsn();
            for i in 0..10i64 {
                b.insert_binary(
                    "wal_t",
                    i,
                    &[
                        CompactValue::I64(i),
                        CompactValue::I64(i * 10),
                        CompactValue::String("x".into()),
                    ],
                )
                .unwrap();
            }
            let lsn1 = b.wal_current_lsn();
            assert!(lsn1 > lsn0, "WAL 写入后 LSN 应前进（{} → {}）", lsn0, lsn1);
            b.flush().unwrap();
        }
        // 重开：WAL replay 恢复未 checkpoint 数据
        let b2 = PaxBackend::open_path(dir.path()).unwrap();
        // save 未调用 → 无 .pax 文件，但 bitcask 热区 + WAL replay 应恢复数据
        let n = b2.count("wal_t").unwrap_or(0);
        assert_eq!(n, 10, "重开后数据完整（bitcask + WAL replay），实际 {}", n);
    }

    /// save → open_path 往返：schema + 列存块全量恢复
    #[test]
    fn save_open_path_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        {
            let b = PaxBackend::new_with_wal(dir.path()).unwrap();
            b.create_table(&entity3("rt")).unwrap();
            // 混合批量写入（触发 rotate 需 flush/save 强制旋转）
            let owned: Vec<(i64, Vec<CompactValue>)> = (0..50)
                .map(|i| {
                    (
                        i,
                        vec![
                            CompactValue::I64(i),
                            CompactValue::I64(i * 2),
                            CompactValue::String("n".into()),
                        ],
                    )
                })
                .collect();
            let refs: Vec<(i64, &[CompactValue])> =
                owned.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            b.insert_many_binary("rt", &refs).unwrap();
            b.save(dir.path()).unwrap();
        }
        let b2 = PaxBackend::open_path(dir.path()).unwrap();
        assert_eq!(b2.count("rt").unwrap(), 50, "save/open 往返计数");
        let row = b2.get("rt", 7).unwrap().unwrap();
        // id 列回读（schema 列序）
        let idx = row.field_names.iter().position(|n| n == "score").unwrap();
        assert_eq!(row.values.as_ref()[idx], CompactValue::I64(14));
    }

    /// open_path_lazy：与 eager 同语义（schema + 计数），磁盘块不驻留
    #[test]
    fn open_path_lazy_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        {
            let b = PaxBackend::new_with_wal(dir.path()).unwrap();
            b.create_table(&entity3("lz")).unwrap();
            for i in 0..20i64 {
                b.insert_binary(
                    "lz",
                    i,
                    &[
                        CompactValue::I64(i),
                        CompactValue::I64(i),
                        CompactValue::String("z".into()),
                    ],
                )
                .unwrap();
            }
            b.save(dir.path()).unwrap();
        }
        let b2 = PaxBackend::open_path_lazy(dir.path()).unwrap();
        assert_eq!(b2.count("lz").unwrap(), 20, "lazy 打开计数一致");
        let row = b2.get("lz", 3).unwrap().unwrap();
        assert!(row.values.as_ref().len() >= 2);
    }

    /// open_path 空目录 → 空引擎（首次启动非错误）
    #[test]
    fn open_path_empty_dir_is_empty_engine() {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::open_path(dir.path()).unwrap();
        assert!(b.list_tables().unwrap().is_empty(), "空目录应空引擎");
    }

    /// insert_many_typed：typed 切片直写（I64+F64+Bool+Str 全类型）
    #[test]
    fn insert_many_typed_all_kinds() {
        let b = PaxBackend::new();
        let e = EntityDef {
            table_name: "typed_t".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "v".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "ok".into(),
                    field_type: FieldType::Bool,
                    ..Default::default()
                },
                FieldDef {
                    name: "s".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        b.create_table(&e).unwrap();
        let n = 100i64;
        let ids: Vec<i64> = (0..n).collect();
        let f64s: Vec<f64> = (0..n).map(|i| i as f64 * 0.5).collect();
        let bools: Vec<bool> = (0..n).map(|i| i % 2 == 0).collect();
        let strs: Vec<&str> = (0..n).map(|i| if i % 3 == 0 { "a" } else { "b" }).collect();
        b.insert_many_typed(
            "typed_t",
            &ids,
            &[
                TypedColumnSlice::I64(&ids),
                TypedColumnSlice::F64(&f64s),
                TypedColumnSlice::Bool(&bools),
                TypedColumnSlice::Str(&strs),
            ],
        )
        .unwrap();
        assert_eq!(b.count("typed_t").unwrap(), n as u64);
        // 空批次 no-op
        b.insert_many_typed("typed_t", &[], &[TypedColumnSlice::I64(&[])])
            .unwrap();
        assert_eq!(b.count("typed_t").unwrap(), n as u64, "空批次不影响");
        // 不存在的表 → TableNotFound
        let err = b.insert_many_typed("ghost", &[1i64], &[TypedColumnSlice::I64(&[1i64])]);
        assert!(err.is_err(), "ghost 表应报错");
    }

    /// start_ttl_scanner：起停不 panic，drop backend 后线程退出（weak 语义）
    #[test]
    fn ttl_scanner_starts_and_exits_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let b = std::sync::Arc::new(PaxBackend::new_with_wal(dir.path()).unwrap());
        b.create_table(&entity3("ttl_t")).unwrap();
        b.insert_binary(
            "ttl_t",
            1,
            &[
                CompactValue::I64(1),
                CompactValue::I64(1),
                CompactValue::String("t".into()),
            ],
        )
        .unwrap();
        // interval 远大于测试等待时间：只验证起停语义（线程 spawn 成功 +
        // weak 退出），不触发改动性扫描（TTL 淘汰时序属集成域，不在此断言）
        // count 为列存口径（不含未旋转热区行——见缺陷登记 #7），数据可见性用 scan 验证
        let c0 = b.scan("ttl_t").unwrap().len();
        b.start_ttl_scanner(std::time::Duration::from_secs(3600));
        std::thread::sleep(std::time::Duration::from_millis(50));
        let c1 = b.scan("ttl_t").unwrap().len();
        assert_eq!((c0, c1), (1, 1), "未到扫描间隔数据不动（scan 口径）");
        drop(b); // weak.upgrade 失败 → 线程退出（不阻塞测试结束）
    }

    /// 诊断接口：diag_block_counts / diag_bitcask_counts / wal_is_enabled
    #[test]
    fn diag_and_flag_interfaces() {
        let b = PaxBackend::new();
        assert!(!b.wal_is_enabled(), "new() 无 WAL");
        b.create_table(&entity3("diag")).unwrap();
        b.insert_binary(
            "diag",
            1,
            &[
                CompactValue::I64(1),
                CompactValue::I64(1),
                CompactValue::String("d".into()),
            ],
        )
        .unwrap();
        let diags = b.diag_block_counts();
        assert!(
            diags.iter().any(|(t, _, _)| t == "diag"),
            "diag_block_counts 含表"
        );
        let bc = b.diag_bitcask_counts();
        assert!(!bc.is_empty(), "bitcask 诊断非空");
        // 无持久化注入 → false
        assert!(!b.has_block_persistence());
        // shared_hot_region 句柄可用
        let _hr = b.shared_hot_region();
        // tiered_config 默认值可取
        let _tc = b.tiered_config();
    }
}
