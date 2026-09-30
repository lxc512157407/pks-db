//! pax_table_scan 列直出共享/gather 臂矩阵（R21 洼地定点续九）：
//! 干净块 G2 共享（SharedI64/F64/Bool/VarStr/Decimal128）、脏块 gather 降级、
//! 投影列缺块全 Null、zone map 剪枝跳块、scan_keys_pruned 键空 continue。

use super::*;
use crate::columnar_store::{ColumnBlock, ColumnValue};
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};
use pks_common::value::CompactValue;
use std::collections::HashMap;

fn gather_entity() -> EntityDef {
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
                name: "ratio".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "flag".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "dec".into(),
                field_type: FieldType::Decimal {
                    precision: 10,
                    scale: 2,
                },
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
        ..Default::default()
    }
}

/// 直构 PaxTable：插入 5 行混合列（CompactValue 直通 buffer）并旋转成块。
fn table_with_mixed_block() -> PaxTable {
    let mut t = PaxTable::new(&gather_entity());
    for i in 0..5i64 {
        t.insert_compact_row(
            i,
            &[
                CompactValue::I64(i * 10),
                CompactValue::F64(i as f64 * 0.5),
                CompactValue::Bool(i % 2 == 0),
                CompactValue::String(format!("u{i}")),
                CompactValue::Decimal128((i * 1234) as i128, 2),
            ],
        );
    }
    t.flush_buffer_compact();
    t
}

fn hs(v: &[i64]) -> std::collections::HashSet<i64> {
    v.iter().copied().collect()
}

/// G2 干净块快路径：无删除/无热区覆盖 → 共享零拷贝臂
/// （SharedI64/SharedF64/SharedBool/SharedVarStr/SharedDecimal128 五臂全打）。
#[test]
fn scan_columns_clean_block_shared_arms() {
    let t = table_with_mixed_block();
    let chunks = t.scan_columns(
        &[
            "id".to_string(),
            "ratio".to_string(),
            "flag".to_string(),
            "name".to_string(),
            "dec".to_string(),
        ],
        &std::collections::HashSet::new(),
    );
    assert_eq!(chunks.len(), 1, "单块单 chunk");
    let c = &chunks[0];
    assert_eq!(c.keys, vec![0, 1, 2, 3, 4]);
    match (
        &c.columns[0],
        &c.columns[1],
        &c.columns[2],
        &c.columns[3],
        &c.columns[4],
    ) {
        (
            ChunkColumn::SharedI64 { values, .. },
            ChunkColumn::SharedF64 { values: fv, .. },
            ChunkColumn::SharedBool { values: bv, .. },
            ChunkColumn::SharedVarStr { buf, .. },
            ChunkColumn::SharedDecimal128 {
                values: dv, scale, ..
            },
        ) => {
            assert_eq!(values[4], 40);
            assert_eq!(fv[3], 1.5);
            assert!(!bv[1]);
            assert_eq!(buf.get_str(2).unwrap_or("?"), "u2");
            assert_eq!(dv[4], 4936, "Decimal unscaled 4*1234");
            assert_eq!(*scale, 2);
        }
        other => panic!("共享臂形态异常（非 Shared* 五元组）"),
    }
}

/// 脏块 gather 降级：exclude_keys 命中块 → 逐行 gather（owned 变体）。
#[test]
fn scan_columns_dirty_block_gather_arms() {
    let mut t = table_with_mixed_block();
    // 删除一行制造 deleted 标记 → block_clean=false → gather 路径
    t.delete_row(2);
    let chunks = t.scan_columns(
        &[
            "id".to_string(),
            "ratio".to_string(),
            "flag".to_string(),
            "name".to_string(),
            "dec".to_string(),
        ],
        &std::collections::HashSet::new(),
    );
    assert_eq!(chunks.len(), 1);
    let c = &chunks[0];
    assert_eq!(c.keys.len(), 4, "删除行剔除");
    assert!(!c.keys.contains(&2));
    match (&c.columns[0], &c.columns[1], &c.columns[3]) {
        (
            ChunkColumn::I64 { values, nulls },
            ChunkColumn::F64 {
                values: fv,
                nulls: fnv,
            },
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls: sn,
            },
        ) => {
            assert_eq!(values, &vec![0i64, 10, 30, 40]);
            assert!(!nulls.is_empty());
            assert_eq!(fv[2], 1.5, "key=3 → 1.5");
            assert_eq!(sn.len(), 4);
            let s0 = &bytes[offsets[0] as usize..offsets[1] as usize];
            assert_eq!(std::str::from_utf8(s0).unwrap(), "u0");
        }
        other => panic!("gather 形态异常（非 I64/F64/VarStr 三元组）"),
    }
    // Decimal gather（schema Decimal 列 → Decimal128 owned）
    match &c.columns[4] {
        ChunkColumn::Decimal128 { values, scale, .. } => {
            assert_eq!(*scale, 2);
            assert!(values.contains(&1234));
        }
        other => panic!("decimal gather 形态异常（非 Decimal128）"),
    }
}

/// 投影列不在块中（field ghost）→ 全 Null Compact 列。
#[test]
fn scan_columns_missing_column_all_null() {
    let t = table_with_mixed_block();
    let chunks = t.scan_columns(
        &["id".to_string(), "ghost".to_string()],
        &std::collections::HashSet::new(),
    );
    assert_eq!(chunks.len(), 1);
    match &chunks[0].columns[1] {
        ChunkColumn::Compact(v) => {
            assert_eq!(v.len(), 5);
            assert!(v.iter().all(|cv| *cv == CompactValue::Null));
        }
        other => panic!("缺列应为 Compact Null"),
    }
}

/// zone map 剪枝：hint [100,200] 与块 [0,40] 交空 → 跳块；hint [0,40] 命中 → 保留。
#[test]
fn scan_columns_pruned_zone_skip_and_hit() {
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    let t = table_with_mixed_block();
    let mut skip = HashMap::new();
    skip.insert(
        "id".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(100))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(200))),
        },
    );
    let chunks = t.scan_columns_pruned(
        &["id".to_string()],
        &std::collections::HashSet::new(),
        &skip,
    );
    assert!(chunks.is_empty(), "交空块应剪除");

    let mut hit = HashMap::new();
    hit.insert(
        "id".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(0))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(40))),
        },
    );
    let chunks =
        t.scan_columns_pruned(&["id".to_string()], &std::collections::HashSet::new(), &hit);
    assert_eq!(
        chunks.iter().map(|c| c.num_rows()).sum::<usize>(),
        5,
        "命中保留"
    );
}

/// scan_keys_pruned：剪枝跳块 + keys 全排除 continue 双臂 + 键集守恒。
#[test]
fn scan_keys_pruned_skip_and_continue_arms() {
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    let t = table_with_mixed_block();
    // 交空剪枝
    let mut skip = HashMap::new();
    skip.insert(
        "id".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(100))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(200))),
        },
    );
    assert!(
        t.scan_keys_pruned(&std::collections::HashSet::new(), &skip)
            .is_empty()
    );

    // 全键排除 → keys.is_empty() continue
    let all: std::collections::HashSet<i64> = (0..5).collect();
    assert!(t.scan_keys_pruned(&all, &HashMap::new()).is_empty());

    // 正常键集守恒
    let chunks = t.scan_keys_pruned(&std::collections::HashSet::new(), &HashMap::new());
    let mut keys: Vec<i64> = chunks.iter().flat_map(|c| c.keys.iter().copied()).collect();
    keys.sort();
    assert_eq!(keys, vec![0, 1, 2, 3, 4]);
}

/// buffer 尾行：未旋转行经 tail_keys/投影缓冲路径（buffer_compact 直通）。
#[test]
fn scan_projected_covers_buffer_tail_rows() {
    let mut t = PaxTable::new(&gather_entity());
    // 5 行旋转成块
    for i in 0..5i64 {
        t.insert_compact_row(
            i,
            &[
                CompactValue::I64(i),
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
            ],
        );
    }
    t.flush_buffer_compact();
    // 2 行留 buffer（不 flush）
    t.insert_compact_row(
        100,
        &[
            CompactValue::I64(100),
            CompactValue::Null,
            CompactValue::Null,
            CompactValue::Null,
            CompactValue::Null,
        ],
    );
    t.insert_compact_row(
        101,
        &[
            CompactValue::I64(101),
            CompactValue::Null,
            CompactValue::Null,
            CompactValue::Null,
            CompactValue::Null,
        ],
    );

    let rows = t.scan_projected(&["id".to_string()]);
    let mut keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    keys.sort();
    assert_eq!(keys, vec![0, 1, 2, 3, 4, 100, 101], "块行 + 缓冲尾行合并");
}
