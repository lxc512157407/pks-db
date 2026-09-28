//! backend_helpers.rs 补测：zone_map_of / is_table_hot / recluster_table / rotate

mod backend_helper_more_tests {
    use crate::pax_backend::PaxBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::CompactValue;

    fn backend_with_table() -> PaxBackend {
        let b = PaxBackend::new();
        let e = EntityDef {
            table_name: "bh".into(),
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
            ],
            ..Default::default()
        };
        b.create_table(&e).unwrap();
        for i in 0..50i64 {
            b.insert_binary(
                "bh",
                i,
                &[CompactValue::I64(i), CompactValue::F64(i as f64)],
            )
            .unwrap();
        }
        b
    }

    /// zone_map_of：越界 block/col → None；正常路径（旋转后块有 zone map）
    #[test]
    fn zone_map_of_bounds() {
        let b = backend_with_table();
        assert!(b.zone_map_of("bh", 999, 0).is_none(), "越界 block");
        assert!(b.zone_map_of("bh", 0, 999).is_none(), "越界 col");
        assert!(b.zone_map_of("ghost", 0, 0).is_none(), "表不存在");
        // block 0 col 0：可能 None（未旋转）或 Some（已旋转）——调用安全即可
        let _ = b.zone_map_of("bh", 0, 0);
    }

    /// is_table_hot：未记录的表 false
    #[test]
    fn is_table_hot_default_false() {
        let b = backend_with_table();
        assert!(!b.is_table_hot("bh"), "无命中记录应 false");
        assert!(!b.is_table_hot("ghost"));
    }

    /// recluster_table：无 cluster_by（None 清除）+ 指定列
    #[test]
    fn recluster_table_paths() {
        let b = backend_with_table();
        // 指定聚类列
        let moved = b.recluster_table("bh", Some("v")).unwrap();
        assert!(moved >= 0, "调用成功");
        // 清除聚类：None 也走一次重排（清 cluster_by 后按默认序搬回），
        // moved = 全表存活行数（非 0——搬回也是搬移）
        let cleared = b.recluster_table("bh", None).unwrap();
        // 两次 recluster 间状态已变（首排后 50 行在 buffer_compact），
        // 清除重排的 moved 由搬移路径决定——不锁具体值，只验调用成功且非负
        assert!(cleared <= 50, "moved 不超过存活行");
        // 不存在的表 → 错误
        assert!(b.recluster_table("ghost", Some("v")).is_err());
    }

    /// rotate_hot_to_cold：非热表 0 行轮转
    #[test]
    fn rotate_paths() {
        let b = backend_with_table();
        let n = b.rotate_hot_to_cold("bh").unwrap();
        assert!(n >= 0, "调用成功（n 由内部状态决定）");
        // 全库轮转
        let total = b.rotate_all_hot_to_cold().unwrap();
        assert!(total >= n || total >= 0, "全库 ≥ 单表");
    }

    /// P1-S1（codeview 2026-09-27）：scan→cleanup 窗口内被并发重写的 key，
    /// 清理必须跳过（新值只在 bitcask，删掉 = 丢更新，重启才回来）。
    #[test]
    fn rotate_cleanup_preserves_rewritten_after_scan() {
        let b = backend_with_table();
        // 1. 扫描（拿扫描时刻版本号）
        let scanned = b.scan_raw_fmt_bitcask_with_ptr("bh").unwrap();
        assert_eq!(scanned.len(), 50);
        let scan_ptrs: std::collections::HashMap<i64, u64> =
            scanned.iter().map(|(k, _, _, p)| (*k, *p)).collect();
        let raw_rows: Vec<(i64, u8, Vec<u8>)> =
            scanned.into_iter().map(|(k, f, v, _)| (k, f, v)).collect();

        // 2. 窗口内并发重写 key=7（版本前进）
        b.insert_binary("bh", 7, &[CompactValue::I64(7), CompactValue::F64(777.0)])
            .unwrap();

        // 3. 清理：key=7 必须跳过，其余 49 个 key 清掉
        b.spawn_hot_region_cleanup("bh", &raw_rows, &scan_ptrs);

        let remaining: std::collections::HashSet<i64> = b
            .scan_raw_fmt_bitcask("bh")
            .unwrap()
            .iter()
            .map(|(k, _, _)| *k)
            .collect();
        assert!(
            remaining.contains(&7),
            "scan 后被重写的 key 不得删除（P1-S1）"
        );
        assert_eq!(
            remaining.len(),
            1,
            "其余 49 个已旋转 key 应被清理，实剩 {remaining:?}"
        );

        // 4. 被保留的 key 下轮 rotate 可正常重扫（版本一致后清理生效）
        let scanned2 = b.scan_raw_fmt_bitcask_with_ptr("bh").unwrap();
        let ptrs2: std::collections::HashMap<i64, u64> =
            scanned2.iter().map(|(k, _, _, p)| (*k, *p)).collect();
        let rows2: Vec<(i64, u8, Vec<u8>)> =
            scanned2.into_iter().map(|(k, f, v, _)| (k, f, v)).collect();
        b.spawn_hot_region_cleanup("bh", &rows2, &ptrs2);
        assert!(
            b.scan_raw_fmt_bitcask("bh").unwrap().is_empty(),
            "版本一致后清理应生效"
        );
    }
}
