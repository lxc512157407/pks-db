//! PAX 持久化写入测试
//!
//! 测试 pax_io 模块的 flush_table_to_file / flush_table_to_file_with
//! 与 pax_io_table::load_table_from_file 的往返保真。

use crate::pax_backend::pax_table::PaxTable;
use crate::pax_backend::utils::pax_io::{
    CompressionAlgo, flush_table_to_file, flush_table_to_file_with,
};
use crate::pax_backend::utils::pax_io_table::load_table_from_file;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::CompactValue;
use tempfile::TempDir;

fn make_test_entity() -> EntityDef {
    EntityDef {
        table_name: "test_pax_io".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn field_names(entity: &EntityDef) -> Vec<String> {
    entity.fields.iter().map(|f| f.name.clone()).collect()
}

/// 构造含 10 行数据的 PaxTable（buffer_compact 路径）
fn make_table_with_data(entity: &EntityDef) -> PaxTable {
    let mut table = PaxTable::new(entity);
    for i in 0..10 {
        let row: Vec<CompactValue> = vec![
            CompactValue::I64(i),
            CompactValue::String(format!("user_{}", i)),
            CompactValue::F64(i as f64 * 1.5),
        ];
        table.insert_compact_row(i, &row);
    }
    table
}

/// 默认压缩（LZ4）flush → load 往返保真
#[test]
fn pax_io_roundtrip_default_compression() {
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path().join("test.pax");
    let entity = make_test_entity();
    let names = field_names(&entity);

    let mut table = make_table_with_data(&entity);
    flush_table_to_file(&mut table, &path, &names).unwrap();

    let loaded = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(loaded.total_rows, 10);
    for i in 0..10 {
        let row = loaded.get(i).expect("row must exist");
        let id = row
            .iter()
            .find(|(k, _)| *k == "id")
            .map(|(_, v)| v.clone())
            .expect("id field");
        assert!(
            format!("{:?}", id).contains(&i.to_string()),
            "id={} got {:?}",
            i,
            id
        );
    }
}

/// LZ4 显式指定压缩往返
#[test]
fn pax_io_roundtrip_lz4_compression() {
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path().join("test_lz4.pax");
    let entity = make_test_entity();
    let names = field_names(&entity);

    let mut table = make_table_with_data(&entity);
    flush_table_to_file_with(&mut table, &path, &names, CompressionAlgo::Lz4).unwrap();

    let loaded = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(loaded.total_rows, 10);
}

/// Zstd 压缩往返
#[test]
fn pax_io_roundtrip_zstd_compression() {
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path().join("test_zstd.pax");
    let entity = make_test_entity();
    let names = field_names(&entity);

    let mut table = make_table_with_data(&entity);
    flush_table_to_file_with(&mut table, &path, &names, CompressionAlgo::Zstd).unwrap();

    let loaded = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(loaded.total_rows, 10);
}

/// 无压缩往返
#[test]
fn pax_io_roundtrip_no_compression() {
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path().join("test_nocomp.pax");
    let entity = make_test_entity();
    let names = field_names(&entity);

    let mut table = make_table_with_data(&entity);
    flush_table_to_file_with(&mut table, &path, &names, CompressionAlgo::None).unwrap();

    let loaded = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(loaded.total_rows, 10);
}

/// 空表往返（0 块文件）
#[test]
fn pax_io_empty_table_roundtrip() {
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path().join("empty.pax");
    let entity = make_test_entity();
    let names = field_names(&entity);

    let mut table = PaxTable::new(&entity);
    flush_table_to_file(&mut table, &path, &names).unwrap();

    let loaded = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(loaded.total_rows, 0);
    assert!(loaded.blocks.is_empty());
}

/// 覆盖写语义：同路径二次 flush 完全覆盖（非追加）
#[test]
fn pax_io_overwrite_semantics() {
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path().join("overwrite.pax");
    let entity = make_test_entity();
    let names = field_names(&entity);

    // 第一次 flush 0..5
    {
        let mut table = PaxTable::new(&entity);
        for i in 0..5 {
            table.insert_compact_row(
                i,
                &[
                    CompactValue::I64(i),
                    CompactValue::String(format!("first_{}", i)),
                    CompactValue::F64(i as f64),
                ],
            );
        }
        flush_table_to_file(&mut table, &path, &names).unwrap();
    }

    // 第二次 flush 5..10（覆盖）
    {
        let mut table = PaxTable::new(&entity);
        for i in 5..10 {
            table.insert_compact_row(
                i,
                &[
                    CompactValue::I64(i),
                    CompactValue::String(format!("second_{}", i)),
                    CompactValue::F64(i as f64),
                ],
            );
        }
        flush_table_to_file(&mut table, &path, &names).unwrap();
    }

    // 加载：只有第二次的 5 行，且 first_* 全部消失
    let loaded = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(loaded.total_rows, 5);
    for i in 0..5 {
        assert!(loaded.get(i).is_none(), "first batch key {i} must be gone");
    }
    for i in 5..10 {
        assert!(loaded.get(i).is_some(), "second batch key {i} must exist");
    }
}

/// 大数据量往返（跨多块：BLOCK_SIZE 边界）
#[test]
fn pax_io_multi_block_roundtrip() {
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path().join("multi_block.pax");
    let entity = make_test_entity();
    let names = field_names(&entity);

    let mut table = PaxTable::new(&entity);
    // 足够触发多块（BLOCK_SIZE 量级以上）
    for i in 0..2000 {
        table.insert_compact_row(
            i,
            &[
                CompactValue::I64(i),
                CompactValue::String(format!("user_{:05}", i)),
                CompactValue::F64(i as f64 * 0.25),
            ],
        );
    }
    flush_table_to_file(&mut table, &path, &names).unwrap();

    let loaded = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(loaded.total_rows, 2000);
    assert!(
        loaded.blocks.len() > 1,
        "2000 rows should span multiple blocks"
    );
}

/// 压缩算法默认值 = Lz4
#[test]
fn pax_io_compression_algo_default_is_lz4() {
    assert_eq!(CompressionAlgo::default(), CompressionAlgo::Lz4);
}

/// 三算法枚举可判等且互不相等
#[test]
fn pax_io_compression_algo_variants_distinct() {
    let algos = [
        CompressionAlgo::None,
        CompressionAlgo::Lz4,
        CompressionAlgo::Zstd,
    ];
    for (i, a) in algos.iter().enumerate() {
        for (j, b) in algos.iter().enumerate() {
            assert_eq!(a == b, i == j);
        }
    }
}

// ═══ plan53 §2.3 地基（2026-10-09）：flush → manifest 代际链集成 ═══
// 契约：每次 flush 成功登记 (seq, 内容摘要)；sidecar 随代际增长；
// AS OF 查找命中对应代际；登记与 v5 头 seq 对拍一致。

/// 两次 flush（不同内容）→ manifest 两代链 + AS OF 命中
#[test]
fn flush_registers_snapshot_manifest_chain() {
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path().join("snap_t.pax");
    // 独立 entity（表名 = 登记名 = sidecar 查找名，三者一致是 manifest 契约）
    let mut entity = make_test_entity();
    entity.table_name = "snap_t".into();
    let names = field_names(&entity);

    // 第一代：10 行
    let mut table = make_table_with_data(&entity);
    flush_table_to_file(&mut table, &path, &names).unwrap();
    assert_eq!(table.seq, 1, "首次 flush 后代际 = 1");

    let manifest = crate::pax_backend::utils::snapshot_manifest::TableSnapshotManifest::load(
        temp_dir.path(),
        "snap_t",
    )
    .unwrap();
    assert_eq!(manifest.entries.len(), 1, "第一代已登记");
    assert_eq!(manifest.entries[0].seq, 1);
    assert!(manifest.entries[0].file_bytes > 0);

    // 第二代：加行后重 flush（文件重写，身份变化）
    for i in 10..20 {
        let row: Vec<CompactValue> = vec![
            CompactValue::I64(i),
            CompactValue::String(format!("user_{i}")),
            CompactValue::F64(i as f64 * 1.5),
        ];
        table.insert_compact_row(i, &row);
    }
    flush_table_to_file(&mut table, &path, &names).unwrap();
    assert_eq!(table.seq, 2, "第二次 flush 后代际 = 2");

    let manifest = crate::pax_backend::utils::snapshot_manifest::TableSnapshotManifest::load(
        temp_dir.path(),
        "snap_t",
    )
    .unwrap();
    assert_eq!(manifest.entries.len(), 2, "两代链完整");
    assert_eq!(manifest.entries[1].seq, 2);

    // AS OF：seq=1 命中第一代身份；seq≥2 命中第二代；seq=0 = 冷区未落盘
    assert_eq!(manifest.entry_as_of(1).unwrap().seq, 1);
    assert_eq!(manifest.entry_as_of(2).unwrap().seq, 2);
    assert_eq!(manifest.entry_as_of(u64::MAX).unwrap().seq, 2);
    assert!(manifest.entry_as_of(0).is_none());
    // 两代内容摘要不同（文件被重写，身份确实变了）
    assert_ne!(
        manifest.entries[0].content_hash,
        manifest.entries[1].content_hash,
        "重写后内容摘要必须变化（身份链可分辨代际）"
    );

    // 与 v5 头 seq 对拍：加载回来的表，其 seq 与 manifest 最新登记一致
    let loaded = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(
        loaded.seq, table.seq,
        "v5 头 seq（正确性凭据）与 manifest 最新登记（增强面）同值"
    );
}
