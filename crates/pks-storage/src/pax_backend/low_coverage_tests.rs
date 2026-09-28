//! pax_backend 低覆盖模块补测：wal_codec（0%）、core（0%）、backup（0%）

use crate::pax_backend::wal_codec::{PaxWalEntry, PaxWalOp};

mod wal_codec_tests {
    use super::*;
    use std::collections::HashMap;

    fn roundtrip(entry: PaxWalEntry) -> PaxWalEntry {
        let bytes = entry.encode();
        PaxWalEntry::decode(&bytes).expect("往返解码失败")
    }

    #[test]
    fn insert_entry_roundtrip() {
        let mut fields = HashMap::new();
        fields.insert("name".to_string(), serde_json::json!("alice"));
        fields.insert("age".to_string(), serde_json::json!(30));
        let entry = PaxWalEntry {
            table: "users".into(),
            key: 42,
            op: PaxWalOp::Insert(fields),
        };
        let decoded = roundtrip(entry);
        assert_eq!(decoded.table, "users");
        assert_eq!(decoded.key, 42);
        match decoded.op {
            PaxWalOp::Insert(f) => {
                assert_eq!(f.get("name").unwrap(), &serde_json::json!("alice"));
                assert_eq!(f.get("age").unwrap(), &serde_json::json!(30));
            }
            _ => panic!("应为 Insert"),
        }
    }

    #[test]
    fn update_entry_roundtrip() {
        let mut fields = HashMap::new();
        fields.insert("score".to_string(), serde_json::json!(99.5));
        let entry = PaxWalEntry {
            table: "scores".into(),
            key: -7,
            op: PaxWalOp::Update(fields),
        };
        let decoded = roundtrip(entry);
        match decoded.op {
            PaxWalOp::Update(f) => {
                assert_eq!(f.get("score").unwrap(), &serde_json::json!(99.5));
            }
            _ => panic!("应为 Update"),
        }
    }

    #[test]
    fn delete_entry_roundtrip() {
        let entry = PaxWalEntry {
            table: "t".into(),
            key: 1,
            op: PaxWalOp::Delete,
        };
        let decoded = roundtrip(entry);
        assert!(matches!(decoded.op, PaxWalOp::Delete));
    }

    #[test]
    fn all_value_tags_roundtrip() {
        // 覆盖 Null/Bool/I64/F64/String/Array/Object 全部值 tag
        let mut fields = HashMap::new();
        fields.insert("n".to_string(), serde_json::json!(null));
        fields.insert("b".to_string(), serde_json::json!(true));
        fields.insert("i".to_string(), serde_json::json!(i64::MAX));
        fields.insert("f".to_string(), serde_json::json!(f64::MIN));
        fields.insert("s".to_string(), serde_json::json!("中文str"));
        fields.insert("a".to_string(), serde_json::json!([1, 2, 3]));
        fields.insert("o".to_string(), serde_json::json!({"k": "v"}));
        let entry = PaxWalEntry {
            table: "all_tags".into(),
            key: 0,
            op: PaxWalOp::Insert(fields.clone()),
        };
        let decoded = roundtrip(entry);
        match decoded.op {
            PaxWalOp::Insert(f) => {
                for (k, v) in &fields {
                    assert_eq!(f.get(k).unwrap(), v, "字段 {} 往返失真", k);
                }
            }
            _ => panic!("应为 Insert"),
        }
    }

    #[test]
    fn decode_truncated_input_is_err_not_panic() {
        // 空、超短、声称超长 table_len 的输入都应返回 Err
        assert!(PaxWalEntry::decode(&[]).is_err());
        assert!(PaxWalEntry::decode(&[0x00]).is_err());
        let oversized = [0xFFu8, 0xFF, 0x01]; // table_len=65535 但无数据
        assert!(PaxWalEntry::decode(&oversized).is_err());
    }

    #[test]
    fn decode_unknown_op_tag_is_err() {
        // table="t"(len 1) + key + 未知 op_tag 0x99
        let mut b = vec![0x00, 0x01, b't'];
        b.extend_from_slice(&1i64.to_le_bytes());
        b.push(0x99);
        assert!(PaxWalEntry::decode(&b).is_err());
    }
}

mod core_tests {
    use crate::pax_backend::core::PaxCore;
    use pks_bitcask::core::StorageCore;

    #[test]
    fn put_get_delete_roundtrip() {
        let core = PaxCore::new();
        assert_eq!(core.get_raw(b"k1").unwrap(), None);
        core.put_raw(b"k1", b"v1").unwrap();
        assert_eq!(core.get_raw(b"k1").unwrap(), Some(b"v1".to_vec()));
        core.delete_raw(b"k1").unwrap();
        assert_eq!(core.get_raw(b"k1").unwrap(), None);
        // 删除不存在的 key 应无害
        core.delete_raw(b"ghost").unwrap();
    }

    #[test]
    fn overwrite_updates_value() {
        let core = PaxCore::new();
        core.put_raw(b"k", b"old").unwrap();
        core.put_raw(b"k", b"new").unwrap();
        assert_eq!(core.get_raw(b"k").unwrap(), Some(b"new".to_vec()));
    }
}

mod backup_tests {
    use crate::pax_backend::backup::BackupStats;

    #[test]
    fn backup_stats_error_flag() {
        let mut s = BackupStats::default();
        assert!(!s.has_errors());
        s.errors.push("t:0:boom".into());
        assert!(s.has_errors());
    }
}

/// backup_table/restore_table 真实往返（冷块经 LocalFile 持久化后备份到第二目录再恢复）
mod backup_roundtrip_tests {
    use crate::pax_backend::PaxBackend;
    use crate::pax_backend::PaxTable;
    use crate::pax_backend::backup::BackupManager;
    use crate::tiered_store::TieredStore;
    use crate::tiered_store::backends::local_file::LocalFileBlockPersistence;
    use crate::tiered_store::config::TieredConfig;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn one_field_entity(table: &str) -> EntityDef {
        EntityDef {
            table_name: table.to_string(),
            fields: vec![FieldDef {
                name: "v".to_string(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// 构造 PaxBackend，其内一张表已有 1 个 cold block（经 LocalFile primary 落盘）
    fn backend_with_cold_block(table: &str, primary_dir: &std::path::Path) -> Arc<PaxBackend> {
        let persistence = Arc::new(LocalFileBlockPersistence::new(primary_dir).unwrap());
        let mut table_obj = PaxTable::new(&one_field_entity(table));
        // 极小 warm_budget → demote 后必触发 evict（冷落盘）
        table_obj.tiered = TieredStore::new(TieredConfig {
            warm_budget: 1,
            ..TieredConfig::default()
        });
        table_obj.persistence = Some(persistence);

        // 写 2 行并旋转成块
        let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = vec![
            (100, [("v".to_string(), json!(1))].into_iter().collect()),
            (200, [("v".to_string(), json!(2))].into_iter().collect()),
        ];
        let mut block = crate::pax_backend::PaxBlock::rotate_from_rows(&rows, &["v".to_string()]);
        block.estimated_size = 256;
        table_obj.blocks.push(block);
        table_obj.tiered.register_hot(0, 256);

        // Hot → Warm → Cold（照搬 mod_helpers_tests 的既定流程）
        let keys = std::mem::take(&mut table_obj.blocks[0].keys);
        let deleted = std::mem::take(&mut table_obj.blocks[0].deleted);
        let row_count = table_obj.blocks[0].row_count;
        let columns = std::mem::take(&mut table_obj.blocks[0].columns);
        table_obj
            .tiered
            .demote_block(0, keys, deleted, row_count, &columns);
        table_obj.blocks[0].evicted = true;
        table_obj.blocks[0].columns = columns;
        table_obj.blocks[0].columns.clear();
        table_obj.maybe_rebalance();
        assert!(table_obj.tiered.is_cold(0), "前置：块应已入 cold");

        let backend = PaxBackend::try_new().unwrap();
        // 同 crate 测试可访问私有字段：直接注入带 persistence 的表
        backend.tables.insert(
            table.to_string(),
            Arc::new(parking_lot::Mutex::new(table_obj)),
        );
        Arc::new(backend)
    }

    #[test]
    fn backup_then_restore_roundtrip() {
        let primary_tmp = tempfile::TempDir::new().unwrap();
        let backup_tmp = tempfile::TempDir::new().unwrap();
        let table = "bk_roundtrip";

        let primary = backend_with_cold_block(table, primary_tmp.path());
        let backup_persistence =
            Arc::new(LocalFileBlockPersistence::new(backup_tmp.path()).unwrap());

        // primary 需要 as_any downcast 成功 → 必须以 dyn StorageBackend 装箱
        let primary_dyn: Arc<dyn StorageBackend> = primary;
        let manager = BackupManager::new(primary_dyn, backup_persistence);

        // 备份
        let stats = manager.backup_table(table).unwrap();
        assert!(!stats.has_errors(), "备份不应报错: {:?}", stats.errors);
        assert_eq!(stats.blocks_backed_up, 1, "应有 1 个 cold block 被备份");
        assert!(stats.bytes_backed_up > 0);

        // 恢复（写回 primary 的 persistence）
        let restore_stats = manager.restore_table(table).unwrap();
        assert!(
            !restore_stats.has_errors(),
            "恢复不应报错: {:?}",
            restore_stats.errors
        );
        assert_eq!(restore_stats.blocks_backed_up, 1, "应有 1 个块被恢复");
    }

    #[test]
    fn backup_missing_table_reports_error() {
        let primary_tmp = tempfile::TempDir::new().unwrap();
        let backup_tmp = tempfile::TempDir::new().unwrap();

        let backend = PaxBackend::try_new().unwrap();
        let primary_dyn: Arc<dyn StorageBackend> = Arc::new(backend);
        let backup_persistence =
            Arc::new(LocalFileBlockPersistence::new(backup_tmp.path()).unwrap());
        let _ = primary_tmp; // primary 目录未用（无表）
        let manager = BackupManager::new(primary_dyn, backup_persistence);

        let stats = manager.backup_table("no_such_table").unwrap();
        assert!(stats.has_errors(), "不存在的表应记错误");
        assert!(stats.errors[0].contains("not found"));
    }
}
