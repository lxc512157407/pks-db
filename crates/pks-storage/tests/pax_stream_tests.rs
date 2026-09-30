//! plan36 S1a 前置门：.pax 流式物化 writer 的正确性测试。
//!
//! 验收链：流式写（PaxStreamTableWriter + Zstd）→ 读回必须与
//! `load_table_from_file`（eager 读路径）完全兼容——行数、键序、列值、
//! 尾部聚类键 TLV、旁车 idx 偏移全部对上。这是 S2 惰性扫描的地基：
//! eager-vs-lazy 差分测试依赖"流式产物 == 官方读路径可读"先成立。

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_storage::pax_backend::utils::pax_stream::{PaxStreamTableWriter, read_pax_idx};
use pks_storage::pax_backend::utils::{load_table_from_file, CompressionAlgo};
use serde_json::json;

fn stream_entity() -> EntityDef {
    EntityDef {
        table_name: "stream_t".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "note".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn row_json(i: i64) -> serde_json::Value {
    json!({
        "id": i,
        "name": format!("name_{:05}", i * 7 % 1000),
        "score": (i as f64) * 1.5,
        "note": if i % 3 == 0 { serde_json::Value::Null } else { json!(format!("note {i}")) },
    })
}

#[test]
fn pax_stream_zstd_roundtrip_rows_keys_values() {
    let dir = tempfile::tempdir().unwrap();
    let entity = stream_entity();
    let path = dir.path().join("stream_t.pax");

    // 3000 行 = 2 个满块 + 976 残余块，覆盖满块/尾块两条路径
    let total = 3000u64;
    let mut w =
        PaxStreamTableWriter::create(&path, &entity, total, CompressionAlgo::Zstd, true).unwrap();
    for i in 0..total as i64 {
        w.push_row(i, row_json(i)).unwrap();
    }
    let blocks = w.finish().unwrap();
    assert_eq!(blocks, 3, "3000 行 / 1024 = 2 满 + 1 尾");

    // 官方 eager 读路径读回
    let t = load_table_from_file(&path, &entity).unwrap();
    assert_eq!(t.total_rows, 3000);
    assert_eq!(t.cluster_by, None, "流式写无聚类键，尾 TLV 应为显式无键");

    // 逐键逐列校验（点查路径 = key_index + 单行旋转）
    for i in [0i64, 1, 1023, 1024, 2047, 2048, 2999] {
        let row = t.get(i).expect("key 必须可点查");
        let name = row.values[row
            .field_names
            .iter()
            .position(|n| n == "name")
            .unwrap()]
        .clone();
        let name_str: Option<String> = match &name {
            pks_common::value::CompactValue::SmallStr(s) => Some(s.to_string()),
            pks_common::value::CompactValue::String(s) => Some(s.clone()),
            other => panic!("name 列应为字符串，got {other:?}"),
        };
        assert_eq!(
            name_str.as_deref(),
            Some(format!("name_{:05}", i * 7 % 1000).as_str())
        );
    }

    // 全表抽查 null 语义与字符串值：i%3==0 的 note 为 Null
    for i in [0i64, 1, 2, 3, 6, 1026] {
        let row = t.get(i).unwrap();
        let note_idx = row.field_names.iter().position(|n| n == "note").unwrap();
        let note = row.values[note_idx].clone();
        let note_str: Option<String> = match &note {
            pks_common::value::CompactValue::SmallStr(s) => Some(s.to_string()),
            pks_common::value::CompactValue::String(s) => Some(s.clone()),
            pks_common::value::CompactValue::Null => None,
            other => panic!("note 应为字符串/Null，got {other:?}"),
        };
        if i % 3 == 0 {
            assert_eq!(note_str, None, "i={i} 的 note 应为 Null");
        } else {
            assert_eq!(note_str.as_deref(), Some(format!("note {i}").as_str()));
        }
    }
}

#[test]
fn pax_stream_idx_offsets_point_at_block_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let entity = stream_entity();
    let path = dir.path().join("stream_t.pax");

    let total = 2048u64;
    let mut w =
        PaxStreamTableWriter::create(&path, &entity, total, CompressionAlgo::Zstd, true).unwrap();
    for i in 0..total as i64 {
        w.push_row(i, row_json(i)).unwrap();
    }
    w.finish().unwrap();

    let idx = read_pax_idx(&path.with_extension("pax.idx"))
        .unwrap()
        .expect("idx 应存在");
    assert_eq!(idx.len(), 2);
    // 块 0 起始 = header(32) + 字段名表（4+len × 4 字段）
    let names_bytes: usize = ["id", "name", "score", "note"]
        .iter()
        .map(|n| 4 + n.len())
        .sum();
    assert_eq!(idx[0].0, (32 + names_bytes) as u64);
    // 块 1 紧随块 0 之后（偏移链无空洞）
    assert_eq!(idx[1].0 > idx[0].0, true);
    // 每块行数与 key 区间
    assert_eq!(idx[0].1, 1024);
    assert_eq!((idx[0].2, idx[0].3), (0, 1023));
    assert_eq!(idx[1].1, 1024);
    assert_eq!((idx[1].2, idx[1].3), (1024, 2047));

    // 用 idx 偏移直接读块（S2 惰性扫描的姿势）验证可达。
    // v3 帧：偏移指向块帧首 = CRC32 前缀，须走 v3 读器（校验和必验）。
    let bytes = std::fs::read(&path).unwrap();
    let (block, consumed) =
        pks_storage::pax_backend::utils::read_pax_block_v3_from_slice(
            &bytes[idx[1].0 as usize..],
            4,
            None,
        )
        .unwrap();
    assert_eq!(block.row_count, 1024);
    assert_eq!(block.keys.first(), Some(&1024));
    assert!(consumed > 0 && consumed <= bytes.len() - idx[1].0 as usize);
}

#[test]
fn pax_stream_rejects_wrong_total_rows() {
    let dir = tempfile::tempdir().unwrap();
    let entity = stream_entity();
    let path = dir.path().join("stream_t.pax");

    // 声称 2048 行但只推 1000 行 → finish 必须报块数不符
    let mut w =
        PaxStreamTableWriter::create(&path, &entity, 2048, CompressionAlgo::Zstd, true).unwrap();
    for i in 0..1000i64 {
        w.push_row(i, row_json(i)).unwrap();
    }
    let err = w.finish().unwrap_err();
    assert!(err.to_string().contains("block count mismatch") || err.to_string().contains("块数不符"), "got: {err}");
}

#[test]
fn pax_stream_lz4_and_none_roundtrip() {
    // 算法全覆盖：LZ4（默认）与 None（不压缩）路径同样可读回
    for algo in [CompressionAlgo::Lz4, CompressionAlgo::None] {
        let dir = tempfile::tempdir().unwrap();
        let entity = stream_entity();
        let path = dir.path().join("stream_t.pax");
        let mut w = PaxStreamTableWriter::create(&path, &entity, 1024, algo, false).unwrap();
        for i in 0..1024i64 {
            w.push_row(i, row_json(i)).unwrap();
        }
        assert_eq!(w.finish().unwrap(), 1);
        let t = load_table_from_file(&path, &entity).unwrap();
        assert_eq!(t.total_rows, 1024, "{algo:?}");
    }
}

// ── plan44 W1：idx v2 统计节 ─────────────────────────────────────────────

use pks_storage::pax_backend::utils::pax_stream::read_pax_idx_stats;

/// v2 回环：写 3000 行（3 块）→ idx 头 version=2 → 统计节聚合与真值对拍。
///
/// 真值口径：note 列 i%3==0 为 null（3000 行中 1000 个）；name 列无 null；
/// distinct 精确值跨块求和是上界（每块独立去重）——只断言 ≥ 全局精确值。
#[test]
fn pax_stream_idx_v2_stats_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let entity = stream_entity();
    let path = dir.path().join("stream_t.pax");

    let total = 3000u64;
    let mut w =
        PaxStreamTableWriter::create(&path, &entity, total, CompressionAlgo::Zstd, true).unwrap();
    for i in 0..total as i64 {
        w.push_row(i, row_json(i)).unwrap();
    }
    w.finish().unwrap();

    let idx_path = path.with_extension("pax.idx");
    let idx_bytes = std::fs::read(&idx_path).unwrap();
    // v2 头
    assert_eq!(&idx_bytes[0..4], b"PXI1");
    assert_eq!(u32::from_le_bytes(idx_bytes[4..8].try_into().unwrap()), 2);
    // 基表仍是 12B 头 + 3×28B（fuzz 兼容锚点：首条目 offset 仍在 [12..20]）
    let count = u32::from_le_bytes(idx_bytes[8..12].try_into().unwrap()) as usize;
    assert_eq!(count, 3);

    let blocks = read_pax_idx(&idx_path).unwrap().expect("idx 应存在");
    assert_eq!(blocks.len(), 3);

    let stats = read_pax_idx_stats(&idx_path, 3, 4)
        .unwrap()
        .expect("v2 统计节应存在");
    assert_eq!(stats.len(), 4);
    // id（主键）：0 null
    assert_eq!(stats[0].null_count, 0, "id 列无 null");
    // name：0 null
    assert_eq!(stats[1].null_count, 0, "name 列无 null");
    // note：i%3==0 → 1000 null
    assert_eq!(stats[3].null_count, 1000, "note 列 null 计数");
    // name 真值：i*7%1000 在 0..3000 上取 1000 个不同值，跨块求和 ≥ 1000
    assert!(
        stats[1].distinct_sum >= 1000,
        "name distinct 上界 {} 应 ≥ 全局精确 1000",
        stats[1].distinct_sum
    );
    // 临时文件必须已清理
    assert!(!path.with_extension("pax.idx.stats.tmp").exists());
}

/// v1 兼容：手工构造 v1 idx（12B 头 + 28B 条目，无统计节）→ 统计读取返回
/// None（降级），基表照常可读。
#[test]
fn pax_stream_idx_v1_stats_absent() {
    let dir = tempfile::tempdir().unwrap();
    let idx_path = dir.path().join("stream_t.pax.idx");
    // v1：1 块
    let mut b: Vec<u8> = Vec::new();
    b.extend_from_slice(b"PXI1");
    b.extend_from_slice(&1u32.to_le_bytes()); // version=1
    b.extend_from_slice(&1u32.to_le_bytes()); // count=1
    b.extend_from_slice(&0u64.to_le_bytes()); // offset
    b.extend_from_slice(&1024u32.to_le_bytes()); // row_count
    b.extend_from_slice(&0i64.to_le_bytes()); // key_min
    b.extend_from_slice(&1023i64.to_le_bytes()); // key_max
    std::fs::write(&idx_path, &b).unwrap();

    let blocks = read_pax_idx(&idx_path).unwrap().expect("v1 可读");
    assert_eq!(blocks.len(), 1);
    let stats = read_pax_idx_stats(&idx_path, 1, 4).unwrap();
    assert_eq!(stats, None, "v1 无统计节 → None 降级");
}

/// 统计节损坏（截断）→ None 降级，不报错——扫描照常，统计 Absent。
#[test]
fn pax_stream_idx_v2_stats_truncated_degrades() {
    let dir = tempfile::tempdir().unwrap();
    let entity = stream_entity();
    let path = dir.path().join("stream_t.pax");

    let mut w =
        PaxStreamTableWriter::create(&path, &entity, 3000, CompressionAlgo::Zstd, true).unwrap();
    for i in 0..3000i64 {
        w.push_row(i, row_json(i)).unwrap();
    }
    w.finish().unwrap();

    let idx_path = path.with_extension("pax.idx");
    let full = std::fs::read(&idx_path).unwrap();
    // 基表完整（12 + 3*28 = 96B），统计节拦腰截断
    let truncated = &full[..96 + 6];
    std::fs::write(&idx_path, truncated).unwrap();

    // 基表仍可读（read_pax_idx 不看统计节）
    let blocks = read_pax_idx(&idx_path).unwrap().expect("基表不受统计节影响");
    assert_eq!(blocks.len(), 3);
    // 统计 → None 降级
    let stats = read_pax_idx_stats(&idx_path, 3, 4).unwrap();
    assert_eq!(stats, None, "统计节截断 → None");
}
