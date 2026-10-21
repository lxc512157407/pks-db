use super::*;

use crate::columnar_store::types::TypedColumn;

use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};

use crate::pax_backend::pax_blocks::PaxBlock;

use pks_common::entity::{EntityDef, FieldDef, FieldType};

use std::sync::Arc;

fn entity2() -> EntityDef {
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
                name: "name".into(),

                field_type: FieldType::String,

                ..Default::default()
            },
        ],

        ..Default::default()
    }
}

fn block_with_cols(cols: Vec<ColumnBlock>, n: usize) -> PaxBlock {
    PaxBlock {
        keys: (1..=n as i64).collect(),

        columns: cols,

        deleted: vec![false; n],

        row_count: n,

        bloom: None,

        evicted: false,

        estimated_size: 0,
            sorted_by_pk: false,
    }
}

/// I4 nibble 列：半字节解包 + 负数符号扩展（-8~7 全域）。

#[test]

fn r23_i4_nibble_gather() {
    let vals: Vec<ColumnValue> = vec![
        ColumnValue::I4(-8),
        ColumnValue::I4(7),
        ColumnValue::I4(-1),
        ColumnValue::I4(0),
    ];

    let col = ColumnBlock::from_values(vals);

    let block = block_with_cols(vec![col], 4);

    let chunk = lazy_block_chunk(&block, &entity2(), &[], &std::collections::HashSet::new(), None);

    assert_eq!(chunk.keys, vec![1, 2, 3, 4]);

    match &chunk.columns[0] {
        pks_common::storage_backend::ChunkColumn::I64 { values, .. } => {
            assert_eq!(values.as_slice(), &[-8, 7, -1, 0], "nibble 符号扩展");
        }

        other => panic!("I4 应落 I64 列（收到其他 ChunkColumn 形态）"),
    }
}

/// 缺投影列 → 全 Null 列；delta 排除非空 → 走 live 路径（键剔除）。

#[test]

fn r23_missing_proj_col_and_exclude_keys() {
    let col = ColumnBlock::from_values(vec![
        ColumnValue::I64(10),
        ColumnValue::I64(20),
        ColumnValue::I64(30),
    ]);

    let block = block_with_cols(vec![col], 3);

    // 投影列 name 不在本块（col_idx=MAX）→ 全 Null（941-947）

    let chunk = lazy_block_chunk(
        &block,
        &entity2(),
        &["name".to_string()],
        &std::collections::HashSet::new(), None,
    );

    match &chunk.columns[0] {
        pks_common::storage_backend::ChunkColumn::Compact(vals) => {
            assert!(vals.iter().all(|v| matches!(v, CompactValue::Null)));
        }

        other => panic!("缺列应全 Null Compact（收到其他 ChunkColumn 形态）"),
    }

    // exclude_keys 非空 → 第二条路径（939-961）：key 2 被 delta 覆盖剔除

    let mut exclude = std::collections::HashSet::new();

    exclude.insert(2i64);

    let chunk = lazy_block_chunk(&block, &entity2(), &[], &exclude, None);

    assert_eq!(chunk.keys, vec![1, 3], "被覆盖键应剔除");
}

/// Str 列带 Null 走 gather（exclude 非空绕开 shared 快路径）：

/// gather_varstr 的 null 行不贡献字节、offsets 推进（1022-1029）。

#[test]

fn r23_varstr_null_rows_gather() {
    let col = ColumnBlock::from_values(vec![
        ColumnValue::Str("alpha".into()),
        ColumnValue::Null,
        ColumnValue::Str("β".into()),
    ]);

    let block = block_with_cols(vec![col], 3);

    // exclude 一个不存在的键 → 走 gather 路径（live = 全行恒等）

    let mut exclude = std::collections::HashSet::new();

    exclude.insert(999i64);

    let chunk = lazy_block_chunk(&block, &entity2(), &[], &exclude, None);

    match &chunk.columns[0] {
        pks_common::storage_backend::ChunkColumn::VarStr { bytes, offsets, .. } => {
            // "alpha"(5B) + "β"(2B) = 7B；null 行不贡献字节

            assert_eq!(bytes.len(), 7);

            assert_eq!(offsets.len(), 4, "3 行 + 1 哨兵 offsets");
        }

        other => panic!("Str 应落 VarStr（收到其他 ChunkColumn 形态）"),
    }
}

/// shared 不支持的 backing（Uuid）→ gather 回退 Compact 逐值臂（858-864）。

#[test]

fn r23_uuid_fallback_gather() {
    let col = ColumnBlock::from_values(vec![
        ColumnValue::Uuid(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10),
        ColumnValue::Null,
    ]);

    let block = block_with_cols(vec![col], 2);

    let chunk = lazy_block_chunk(&block, &entity2(), &[], &std::collections::HashSet::new(), None);

    match &chunk.columns[0] {
        pks_common::storage_backend::ChunkColumn::Compact(vals) => {
            assert!(
                matches!(vals[0], CompactValue::U64(_)) || !matches!(vals[0], CompactValue::Null)
            );

            assert!(matches!(vals[1], CompactValue::Null));
        }

        other => panic!("Uuid 应回退 Compact（收到其他 ChunkColumn 形态）"),
    }
}

/// TypedColumn::I64 直装块经 shared 快路径（shared_chunk_column Some 臂）。

#[test]

fn r23_shared_arc_fast_path() {
    let col = ColumnBlock {
        data: TypedColumn::I64(Arc::new(vec![1, 2, 3])),

        pending: Vec::new(),

        null_bitmap: vec![false; 3],

        zone_map: None,
            gin: None,

        encoding: Encoding::Plain,

        row_count: 3,
    };

    let block = block_with_cols(vec![col], 3);

    let chunk = lazy_block_chunk(
        &block,
        &entity2(),
        &["id".to_string()],
        &std::collections::HashSet::new(), None,
    );

    assert_eq!(chunk.columns.len(), 1);

    assert_eq!(chunk.keys, vec![1, 2, 3]);
}
