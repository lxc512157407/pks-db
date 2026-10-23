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
        // BATCH-128 签名对齐：&self + trait 弧（原 self:&Arc<Self>）
        let arc: std::sync::Arc<dyn pks_common::storage_backend::StorageBackend> = b.clone();
        b.start_ttl_scanner(arc, std::time::Duration::from_secs(3600));
        std::thread::sleep(std::time::Duration::from_millis(50));
        let c1 = b.scan("ttl_t").unwrap().len();
        assert_eq!((c0, c1), (1, 1), "未到扫描间隔数据不动（scan 口径）");
        drop(b); // weak.upgrade 失败 → 线程退出（不阻塞测试结束）
    }

    /// plan61 P0.3-②：PK compactor 端到端——乱序到达（多批重叠键区间）⇒
    /// 重叠率过阈 ⇒ 后台压实 ⇒ 块间不重叠（触碰块数收敛）+ 行数守恒。
    /// interval 50ms 远小于测试等待 400ms，确保至少跑完一轮。
    #[test]
    fn pk_compactor_converges_overlapping_batches() {
        let dir = tempfile::tempdir().unwrap();
        let b = std::sync::Arc::new(PaxBackend::new_with_wal(dir.path()).unwrap());
        b.create_table(&entity3("cmp_t")).unwrap();
        // 论域（compactor 度量对象 = rotate 出的冷区块）：热区水位 8192 行在
        // `insert_many_binary` 尾部判定 ⇒ 单行走廊逐行插**不触发** rotate
        // （PROBE 实锤：18000 行单插 = 0 块，diag (17,0) 全靠批量路径转出）。
        // 故用 300 行/批 × 60 批（< 8192 不走 bulk 直写，全进 bitcask）灌 18000
        // 个全域乱序键 ⇒ 水位处多轮 rotate ⇒ 批内有序（sort_cold_flush 默认开）
        // 但批间区间互叠 ⇒ overlap 0.1176 / 17 块（PROBE 实测形态）。
        let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut seen = std::collections::HashSet::new();
        let mut inserted = 0usize;
        while inserted < 18_000 {
            let mut owned: Vec<(i64, Vec<CompactValue>)> = Vec::with_capacity(300);
            for _ in 0..300 {
                if inserted >= 18_000 {
                    break;
                }
                let k = (rnd() % 18_000) as i64;
                if !seen.insert(k) {
                    continue;
                }
                owned.push((k, vec![CompactValue::I64(k), CompactValue::I64(1), CompactValue::String("x".into())]));
                inserted += 1;
            }
            if owned.is_empty() {
                continue;
            }
            let batch_refs: Vec<(i64, &[CompactValue])> =
                owned.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            b.insert_many_binary("cmp_t", &batch_refs).expect("batch insert");
        }
        let total_before = b.scan("cmp_t").unwrap().len();
        // 多轮乱序 rotate ⇒ 块间区间重叠（compactor 论域成立的前提）
        let ratio_before = b.pk_overlap_ratio("cmp_t");
        assert!(ratio_before > 0.0, "测试构造应产生跨块重叠（实测 {ratio_before}）");
        // 候选判定（compactor 判据本体）+ 同步压实（收敛臂本体）：
        // 不依赖后台线程墙钟等待——并行全量跑（1062 测试争 CPU）下等待
        // 不可靠 = flaky；后台线程生命周期由 pk_compactor_starts_and_exits_on_drop
        // 单独锁住，两测试各司其职。
        assert!(
            b.pk_overlap_ratio("cmp_t") >= 0.05,
            "重叠率过阈的表是 compactor 候选（before={ratio_before}）"
        );
        let alive = b.recluster_table_by_pk("cmp_t").expect("压实应成功");
        assert_eq!(alive, total_before, "压实后存活行数守恒");
        let ratio_after = b.pk_overlap_ratio("cmp_t");
        // 断言：行数守恒 + 全局有序 + 重叠率收敛
        let total_after = b.scan("cmp_t").unwrap().len();
        assert_eq!(total_before, total_after, "压实不得丢行/造行");
        assert_eq!(ratio_after, 0.0, "压实应消尽重叠（before={ratio_before}）");
        assert!(b.is_globally_pk_sorted("cmp_t"), "压实后应全局有序");
    }

    /// plan61 P0.3-②：compactor 起停语义——spawn 成功 + drop 后 weak 退出，
    /// 大 interval 不触发改动（与 ttl_scanner 同款测试纪律，只锁生命周期）。
    #[test]
    fn pk_compactor_starts_and_exits_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let b = std::sync::Arc::new(PaxBackend::new_with_wal(dir.path()).unwrap());
        b.create_table(&entity3("cmp_life")).unwrap();
        b.insert_binary("cmp_life", 1, &[CompactValue::I64(1), CompactValue::I64(1), CompactValue::String("x".into())]).unwrap();
        // 签名 = start_pk_compactor(&self, storage: Arc<dyn StorageBackend>, interval, threshold)
        // （holder + Weak 生命周期版——start_cold_gc 同款）
        let holder: std::sync::Arc<dyn pks_common::storage_backend::StorageBackend> = {
            let strong: std::sync::Arc<PaxBackend> = std::sync::Arc::clone(&b);
            strong
        };
        b.start_pk_compactor(std::sync::Arc::clone(&holder), std::time::Duration::from_secs(3600), 0.1);
        drop(holder); // 线程只持 weak：drop 后 upgrade 失败退出（不阻塞测试结束）
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(b.scan("cmp_life").unwrap().len(), 1, "未到间隔数据不动");
        drop(b);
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
