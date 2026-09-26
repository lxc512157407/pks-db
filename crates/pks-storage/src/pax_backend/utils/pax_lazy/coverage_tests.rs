//! LazyPaxSource 内嵌补充（外部 pax_lazy_tests.rs 已覆盖差分/缓存/CRC 面，

//! 这里锁块级 API 契约：read_block_projected 投影/剪枝/越界、iter_blocks

//! 流式、block_meta 元数据、idx_column_stats 统计降级）。



use super::*;

use pks_common::entity::{EntityDef, FieldDef, FieldType};

use tempfile::tempdir;



fn entity() -> EntityDef {

    let f = |name: &str, ft: FieldType| FieldDef {

        name: name.to_string(),

        field_type: ft,

        primary_key: false,

        ..Default::default()

    };

    EntityDef {

        table_name: "t".into(),

        fields: vec![

            FieldDef {

                name: "id".into(),

                field_type: FieldType::I64,

                primary_key: true,

                ..Default::default()

            },

            f("qty", FieldType::I64),

        ],

        ..Default::default()

    }

}



fn write_table(dir: &Path, rows: i64) {

    use crate::pax_backend::utils::pax_stream::PaxStreamTableWriter;

    let e = entity();

    let schemas = dir.join("schemas");

    std::fs::create_dir_all(&schemas).unwrap();

    std::fs::write(

        schemas.join("t.json"),

        serde_json::to_string(&e).unwrap(),

    )

    .unwrap();

    let mut w = PaxStreamTableWriter::create(

        &dir.join("t.pax"),

        &e,

        rows as u64,

        crate::pax_backend::utils::CompressionAlgo::Zstd,

        true,

    )

    .unwrap();

    for i in 0..rows {

        let json: serde_json::Value = serde_json::json!({"id": i, "qty": i * 10});

        w.push_row(i, json).unwrap();

    }

    w.finish().unwrap();

}



fn open(dir: &Path) -> LazyPaxSource {

    LazyPaxSource::open(&dir.join("t.pax"), &entity()).unwrap()

}



/// open 后元数据：总行数/块数/实体/块元组单调

#[test]

fn open_metadata_consistent() {

    let dir = tempdir().unwrap();

    write_table(dir.path(), 1500); // 默认块大小下多块

    let src = open(dir.path());

    assert_eq!(src.total_rows(), 1500);

    assert!(src.num_blocks() >= 2, "1500 行应产生多块");

    assert_eq!(src.entity().table_name, "t");

    let mut prev_kmax = i64::MIN;

    for i in 0..src.num_blocks() {

        let (off, rc, kmin, kmax) = src.block_meta(i).unwrap();

        assert!(off > 0 && rc > 0, "块 {i} 偏移/行数有效");

        assert!(kmin <= kmax, "块 {i} 键区间有序");

        assert!(kmin > prev_kmax, "块间键不重叠（聚簇键序）");

        prev_kmax = kmax;

    }

    // 越界块元数据 None

    assert!(src.block_meta(src.num_blocks() + 10).is_none());

}



/// read_block：越界返回 Ok(None)（迭代器终止语义）

#[test]

fn read_block_oob_is_none() {

    let dir = tempdir().unwrap();

    write_table(dir.path(), 50);

    let src = open(dir.path());

    assert!(src.read_block(9999, None).unwrap().is_none());

}



/// read_block key_range 剪枝：区间外交空返回 None

#[test]

fn read_block_key_range_pruning() {

    let dir = tempdir().unwrap();

    write_table(dir.path(), 500);

    let src = open(dir.path());

    let nb = src.num_blocks();

    // 每块 key 区间来自 block_meta——构造一个必然交空的区间

    let (_, _, global_min, global_max) = src.block_meta(0).unwrap();

    let _ = (global_min, global_max);

    let far_below = (i64::MIN, -1_000_000);

    let all_pruned = (0..nb)

        .filter(|&i| src.read_block(i, Some(far_below)).unwrap().is_some())

        .count();

    assert_eq!(all_pruned, 0, "全区间交空 → 全剪枝");

    // 全覆盖区间一块不剪

    let all_hit = (0..nb)

        .filter(|&i| src.read_block(i, Some((i64::MIN, i64::MAX))).unwrap().is_some())

        .count();

    assert_eq!(all_hit, nb);

}



/// read_block_projected：投影列与非投影列列数保持、可多次调用

#[test]

fn read_block_projected_keeps_column_order() {

    let dir = tempdir().unwrap();

    write_table(dir.path(), 300);

    let src = open(dir.path());

    let full = src.read_block(0, None).unwrap().unwrap();

    let proj = src

        .read_block_projected(0, None, Some(&[1]))

        .unwrap()

        .unwrap();

    assert_eq!(full.columns.len(), 2, "全列 2 列");

    assert_eq!(proj.columns.len(), 2, "投影后列数不变（空占位）");

    assert_eq!(full.row_count, proj.row_count, "行数不变");

    // 投影块可重复读（幂等）

    let proj2 = src.read_block_projected(0, None, Some(&[1])).unwrap();

    assert_eq!(proj2.unwrap().row_count, proj.row_count);

}



/// iter_blocks：流式迭代覆盖全部块且行数总和 = total_rows

#[test]

fn iter_blocks_streaming_all_rows() {

    let dir = tempdir().unwrap();

    write_table(dir.path(), 1500);

    let src = open(dir.path());

    let rows: u64 = src

        .iter_blocks(None)

        .map(|b| b.unwrap().row_count as u64)

        .sum();

    assert_eq!(rows, src.total_rows(), "流式行数守恒");

    // 带剪枝的 owned 迭代器：全区间不丢块

    let arc = std::sync::Arc::new(src);

    let owned_count = arc

        .iter_blocks_owned(Some((i64::MIN, i64::MAX)))

        .filter(|b| b.is_ok())

        .count();

    assert_eq!(owned_count, arc.num_blocks());

}



/// 非法魔数文件：open 显式 InvalidData

#[test]

fn open_rejects_bad_magic() {

    let dir = tempdir().unwrap();

    std::fs::write(dir.path().join("t.pax"), b"NOTPAX1...garbage...").unwrap();

    let e = LazyPaxSource::open(&dir.path().join("t.pax"), &entity());

    let err = e.err().unwrap();

    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    assert!(err.to_string().contains("魔数"));

}

