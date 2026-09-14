//! StorageBackend trait 全接口面测试（backend_impl.rs 基线 20.18%）
//!
//! backend_impl 是薄委托层，多数方法从未被 trait 层调用过。
//! 本文件通过 `StorageBackend` trait 显式调用全部公开方法，
//! 一次点亮委托转发 + drop_table 物理清理 + camal 配置等旁路接口。

use crate::bitcask_backend::open::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::{CompactValue, Row};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn entity_of(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 通过 trait 对象驱动（保证走的是 backend_impl 委托层）
fn as_backend(b: &BitcaskBackend) -> &dyn StorageBackend {
    b
}

mod ddl_tests {
    use super::*;

    /// create_table → table_has_field → drop_table → 幂等再 drop
    #[test]
    fn create_has_field_drop_cycle() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);

        be.create_table(&entity_of("ddl_t")).unwrap();
        assert!(be.table_has_field("ddl_t", "id"));
        assert!(be.table_has_field("ddl_t", "v"));
        assert!(!be.table_has_field("ddl_t", "ghost"));
        assert!(!be.table_has_field("no_such", "id"));

        be.drop_table("ddl_t").unwrap();
        // drop 后 schema 清除
        assert!(!be.table_has_field("ddl_t", "id"));
        // 再 drop 不 panic（namespace 未注册 warn 后跳过）
        be.drop_table("ddl_t").unwrap();
        be.drop_table("never_created").unwrap();
    }

    /// drop_table 物理清理：drop 后 insert 同 key 走全新写入
    #[test]
    fn drop_table_physically_clears_rows() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);

        be.create_table(&entity_of("phys_t")).unwrap();
        be.insert("phys_t", 1, [("v".to_string(), json!(1))].into_iter().collect())
            .unwrap();
        assert_eq!(be.count("phys_t").unwrap(), 1);

        be.drop_table("phys_t").unwrap();
        assert_eq!(be.count("phys_t").unwrap(), 0);
    }

    /// list_tables 反映建表/删表
    #[test]
    fn list_tables_reflects_ddl() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);

        be.create_table(&entity_of("lt_a")).unwrap();
        be.create_table(&entity_of("lt_b")).unwrap();
        let tables = be.list_tables().unwrap();
        assert!(tables.contains(&"lt_a".to_string()));
        assert!(tables.contains(&"lt_b".to_string()));

        be.drop_table("lt_a").unwrap();
        // F2 语义：drop 物理删 key + 清 schema/cache，但 engine namespace 名
        // 到 compact 才注销 —— list_tables 可能仍含名字，改为断言行已清空
        assert_eq!(be.count("lt_a").unwrap(), 0);
    }

    /// inject_entity_graph：注入后 schema 查询同步
    #[test]
    fn inject_entity_graph_syncs_schema() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);

        assert!(!be.table_has_field("inj_t", "id"));
        let graph = Arc::new(dashmap::DashMap::new());
        pks_common::entity::registry::register_entity(
            &graph,
            &pks_common::entity::RelationGraph::new(),
            entity_of("inj_t"),
        );
        be.inject_entity_graph(graph);
        assert!(be.table_has_field("inj_t", "id"));
    }

    /// set_camal_cache / apply_camal_config 不 panic（调参旁路）
    #[test]
    fn camal_config_paths() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);

        let cache = Arc::new(crate::camal_tuner::CamalParamsCache::new());
        be.set_camal_cache(cache);
        be.apply_camal_config(1024, 2, 10).unwrap();
    }

    /// open() 拒绝（指引用 open_path/open_memory）
    #[test]
    fn trait_open_is_rejected() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);
        assert!(be.open(std::path::Path::new("any")).is_err());
    }
}

mod dml_trait_tests {
    use super::*;

    /// insert 族 4 接口（insert/insert_with_txn/insert_many/insert_many_with_txn）
    #[test]
    fn insert_family_all_variants() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);
        be.create_table(&entity_of("ins_t")).unwrap();

        be.insert("ins_t", 1, [("v".to_string(), json!(1))].into_iter().collect())
            .unwrap();
        be.insert_with_txn(
            "ins_t",
            2,
            [("v".to_string(), json!(2))].into_iter().collect(),
            Some("tx_i2"),
        )
        .unwrap();
        be.insert_many(
            "ins_t",
            &[
                (3, [("v".to_string(), json!(3))].into_iter().collect()),
                (4, [("v".to_string(), json!(4))].into_iter().collect()),
            ],
        )
        .unwrap();
        be.insert_many_with_txn(
            "ins_t",
            &[(5, [("v".to_string(), json!(5))].into_iter().collect())],
            Some("tx_i5"),
        )
        .unwrap();

        assert_eq!(be.count("ins_t").unwrap(), 5);
    }

    /// update 族 4 接口 + atomic 2 接口
    #[test]
    fn update_family_all_variants() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);
        be.create_table(&entity_of("upd_t")).unwrap();
        for i in 0..4 {
            be.insert("upd_t", i, [("v".to_string(), json!(i))].into_iter().collect())
                .unwrap();
        }

        be.update("upd_t", 0, [("v".to_string(), json!(100))].into_iter().collect())
            .unwrap();
        be.update_with_txn(
            "upd_t",
            1,
            [("v".to_string(), json!(101))].into_iter().collect(),
            Some("tx_u1"),
        )
        .unwrap();
        be.update_many_with_txn(
            "upd_t",
            &[2, 3],
            &[("v".to_string(), json!(200))].into_iter().collect(),
            Some("tx_u23"),
        )
        .unwrap();

        let mut atomic = HashMap::new();
        atomic.insert("v".to_string(), json!({"$inc": 7}));
        be.update_atomic("upd_t", 0, &atomic).unwrap();
        let mut atomic2 = HashMap::new();
        atomic2.insert("v".to_string(), json!({"$mul": 2}));
        be.update_atomic_with_txn("upd_t", 1, &atomic2, Some("tx_a1"))
            .unwrap();

        assert_eq!(be.count("upd_t").unwrap(), 4);
    }

    /// replace 族 4 接口（PUT 语义）
    #[test]
    fn replace_family_all_variants() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);
        be.create_table(&entity_of("rep_t")).unwrap();

        be.replace("rep_t", 1, [("v".to_string(), json!(1))].into_iter().collect())
            .unwrap();
        be.replace_with_txn(
            "rep_t",
            2,
            [("v".to_string(), json!(2))].into_iter().collect(),
            Some("tx_r2"),
        )
        .unwrap();
        be.replace_many(
            "rep_t",
            &[(3, [("v".to_string(), json!(3))].into_iter().collect())],
        )
        .unwrap();
        be.replace_many_with_txn(
            "rep_t",
            &[(4, [("v".to_string(), json!(4))].into_iter().collect())],
            Some("tx_r4"),
        )
        .unwrap();

        // binary 版
        be.replace_binary("rep_t", 5, &[CompactValue::I64(5), CompactValue::I64(55)])
            .unwrap();
        be.replace_many_binary(
            "rep_t",
            &[(6, &[CompactValue::I64(6), CompactValue::I64(66)])],
        )
        .unwrap();

        assert_eq!(be.count("rep_t").unwrap(), 6);
    }

    /// delete 族 3 接口
    #[test]
    fn delete_family_all_variants() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);
        be.create_table(&entity_of("del_t")).unwrap();
        for i in 0..3 {
            be.insert("del_t", i, [("v".to_string(), json!(i))].into_iter().collect())
                .unwrap();
        }

        be.delete_binary("del_t", 0).unwrap();
        be.delete("del_t", 1).unwrap();
        be.delete_with_txn("del_t", 2, Some("tx_d")).unwrap();

        assert_eq!(be.count("del_t").unwrap(), 0);
    }

    /// scan 族：scan/scan_raw/scan_projected/scan_filtered/scan_range/sealed_metas/regions/find_range_sorted
    #[test]
    fn scan_family_all_variants() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);
        be.create_table(&entity_of("scan_t")).unwrap();
        for i in 0..10 {
            be.insert(
                "scan_t",
                i,
                [("v".to_string(), json!(i))].into_iter().collect(),
            )
            .unwrap();
        }

        assert_eq!(be.scan("scan_t").unwrap().len(), 10);
        assert_eq!(be.scan_raw("scan_t").unwrap().len(), 10);
        let proj = be.scan_projected("scan_t", &["v".to_string()]).unwrap();
        assert_eq!(proj.len(), 10);

        let mut filtered = HashMap::new();
        filtered.insert("v".to_string(), json!(3));
        assert_eq!(be.scan_filtered("scan_t", &filtered).unwrap().len(), 1);

        let ranged = be.scan_range("scan_t", 2, 5).unwrap();
        assert_eq!(ranged.len(), 3);

        // 区域裁剪版过滤扫描：候选集为空 → 直接返回空（region_prune.rs 语义）
        let mut f2 = HashMap::new();
        f2.insert("v".to_string(), json!(4));
        let in_regions = be.scan_filtered_in_regions("scan_t", &f2, &[]).unwrap();
        assert!(in_regions.is_empty(), "空候选区域集应直接返回空");

        // sealed region 元数据（内存模式可能为空，仅验证不报错）
        let _metas = be.sealed_region_metas("scan_t").unwrap();

        // 二级索引范围查询（v 列有 index 时返回命中 key；无索引返回空）
        let _hits = be.find_range_sorted("v", 0.0, 100.0);
    }

    /// 事务三段 + flush + 两阶段接口
    #[test]
    fn txn_and_flush_paths() {
        let b = BitcaskBackend::open_memory().unwrap();
        let be = as_backend(&b);
        be.create_table(&entity_of("tx_t")).unwrap();

        be.begin("tx_x").unwrap();
        be.insert_with_txn(
            "tx_t",
            1,
            [("v".to_string(), json!(1))].into_iter().collect(),
            Some("tx_x"),
        )
        .unwrap();
        be.commit("tx_x").unwrap();

        be.begin("tx_y").unwrap();
        be.insert_with_txn(
            "tx_t",
            2,
            [("v".to_string(), json!(2))].into_iter().collect(),
            Some("tx_y"),
        )
        .unwrap();
        be.rollback("tx_y").unwrap();

        be.flush().unwrap();

        // 两阶段：bitcask 未覆写，走 trait 默认实现（单机无 2PC：needs=false、三段全 Ok）
        let ops = vec![("tx_t".to_string(), 1)];
        assert!(!be.needs_two_phase(&ops).unwrap());
        be.prepare_two_phase("tx_2pc", &ops).unwrap();
        be.commit_two_phase("tx_2pc").unwrap();
        be.rollback_two_phase("tx_2pc_r").unwrap();
    }
}
