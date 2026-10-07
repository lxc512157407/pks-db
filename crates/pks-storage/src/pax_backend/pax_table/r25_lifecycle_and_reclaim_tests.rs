use super::*;

use crate::columnar_store::{ColumnBlock, ColumnValue};

use crate::tiered_store::{BlockHandle, BlockPersistence};

use pks_common::entity::{EntityDef, FieldDef, FieldType};

use std::collections::HashMap;

use std::sync::Arc;

fn entity_f64() -> EntityDef {
    EntityDef {
        table_name: "t".into(),

        fields: vec![
            FieldDef {
                name: "id".into(),

                field_type: FieldType::I64,

                primary_key: true,

                ..Default::default()
            },
            FieldDef {
                name: "f".into(),

                field_type: FieldType::F64,

                ..Default::default()
            },
        ],

        ..Default::default()
    }
}

struct NoopPersistence;

impl BlockPersistence for NoopPersistence {
    fn write_block(
        &self,

        _: &str,

        _: usize,

        _: &crate::tiered_store::WarmBlock,
    ) -> Result<BlockHandle, String> {
        Ok(Vec::new())
    }

    fn read_block(
        &self,

        _: &str,

        _: usize,

        _: &BlockHandle,
    ) -> Result<Option<crate::tiered_store::WarmBlock>, String> {
        Ok(None)
    }

    fn delete_block(&self, _: &str, _: usize, _: &BlockHandle) -> Result<(), String> {
        Ok(())
    }
}

fn row_map(id: i64, f: serde_json::Value) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();

    m.insert("id".to_string(), serde_json::json!(id));

    m.insert("f".to_string(), f);

    m
}

/// builder 注入冷分层后端（93-99）。

#[test]

fn r25_with_persistence_builder() {
    let t = PaxTable::new(&entity_f64()).with_persistence(Arc::new(NoopPersistence));

    assert!(t.persistence.is_some(), "builder 应注入 persistence");
}

/// F64 列串值矫正双臂（104-122）：有限数字串转 Number，非有限（INF）保留串。

#[test]

fn r25_insert_row_f64_string_coercion() {
    let mut t = PaxTable::new(&entity_f64());

    t.insert_row(1, row_map(1, serde_json::json!("1.5")));

    t.insert_row(2, row_map(2, serde_json::json!("INF")));

    t.flush_buffer();

    let rows = t.scan_all();

    assert_eq!(rows.len(), 2);

    let f1 = rows
        .iter()
        .find(|r| r.key == 1)
        .expect("key 1")
        .get("f")
        .unwrap();

    assert!(
        matches!(f1, CompactValue::F64(v) if (v - 1.5).abs() < 1e-9),
        "有限串 \"1.5\" 读侧应为 F64(1.5): {f1:?}"
    );

    let f2 = rows
        .iter()
        .find(|r| r.key == 2)
        .expect("key 2")
        .get("f")
        .unwrap();

    assert!(
        matches!(f2, CompactValue::F64(v) if v.is_infinite()),
        "非有限 \"INF\" 经串通道读侧应为 F64(inf)（端到端非有限保真）: {f2:?}"
    );
}

fn int_block(keys: Vec<i64>) -> super::super::pax_blocks::PaxBlock {
    let n = keys.len();

    super::super::pax_blocks::PaxBlock {
        keys: keys.clone(),

        columns: vec![ColumnBlock::from_values(
            (0..n).map(|i| ColumnValue::I64(i as i64)).collect(),
        )],

        deleted: vec![false; n],

        row_count: n,

        bloom: None,

        evicted: false,

        estimated_size: 0,
            sorted_by_pk: false,
    }
}

/// 回收三臂：稀疏早退 / 全死清壳 / 部分存活原地重建（384-469）。

#[test]

fn r25_reclaim_if_sparse_arms() {
    let mut t = PaxTable::new(&entity_f64());

    // 稀疏早退：100 行只删 1（live*2 >= row_count）→ 原样不动

    t.register_block(int_block((1..=100).collect()));

    assert!(t.delete_row(1));

    t.reclaim_if_sparse(0);

    assert_eq!(t.blocks[0].row_count, 100, "稀疏块应早退不回收");

    assert_eq!(t.blocks[0].keys.len(), 100);

    // 部分存活：100 行删 60。**delete_row 内部自带稀疏回收**（threshold:

    // live*2 < rc 且 dead ≥ rc/2 即触发）——删到第 51 个时已原地重建为

    // 49 行快照（keys 1051..=1099），后续 9 个删除只打标不再回收

    // （40*2 >= 49 早退）。手动 reclaim 同样早退。最终快照 = 49 行含

    // 9 个删除标记，块数不增殖（2026-08-20 块增殖事故的不变式）。

    t.register_block(int_block((1000..=1099).collect()));

    for k in 1000..1060 {
        assert!(t.delete_row(k));
    }

    let blocks_before = t.blocks.len();

    t.reclaim_if_sparse(1);

    assert_eq!(t.blocks.len(), blocks_before, "原地重建不增块");

    assert_eq!(t.blocks[1].row_count, 49, "内部回收快照 = 49 行");

    assert_eq!(t.blocks[1].keys.len(), 49);

    assert_eq!(
        t.blocks[1].deleted.iter().filter(|&&d| d).count(),
        9,
        "后删 9 个只打标"
    );

    // 全死：清壳归还

    t.register_block(int_block(vec![7, 8, 9]));

    for k in [7i64, 8, 9] {
        assert!(t.delete_row(k));
    }

    t.reclaim_if_sparse(2);

    assert_eq!(t.blocks[2].row_count, 0, "全死清壳");

    assert!(t.blocks[2].keys.is_empty());
}
