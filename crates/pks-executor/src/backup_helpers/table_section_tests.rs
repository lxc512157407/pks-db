use super::super::state::DsqpExecutor;
use crate::storage::vector::VectorStore;

fn sample_snapshot(dim: usize) -> Vec<(u64, Vec<f32>)> {
    vec![
        (1, (0..dim).map(|i| i as f32 * 0.5).collect()),
        (2, (0..dim).map(|i| 1.0 + i as f32).collect()),
    ]
}

/// 往返：write_table_section → read_table_section 保真
#[test]
fn table_section_roundtrip_preserves_data() {
    let store = VectorStore::new(4);
    let snapshot = sample_snapshot(4);
    let mut buf = Vec::new();
    DsqpExecutor::write_table_section(&mut buf, "vectors", 4, &snapshot, &store)
        .expect("write should succeed");

    let mut cursor = std::io::Cursor::new(buf);
    let (name, dim, vectors, metas) =
        DsqpExecutor::read_table_section(&mut cursor).expect("read should succeed");
    assert_eq!(name, "vectors");
    assert_eq!(dim, 4);
    assert_eq!(vectors, snapshot);
    assert!(metas.iter().all(Option::is_none), "无元数据时全 None");
}

/// 空表段（0 向量）往返
#[test]
fn table_section_empty_table_roundtrip() {
    let store = VectorStore::new(2);
    let mut buf = Vec::new();
    DsqpExecutor::write_table_section(&mut buf, "empty", 2, &[], &store).unwrap();
    let mut cursor = std::io::Cursor::new(buf);
    let (name, dim, vectors, _) = DsqpExecutor::read_table_section(&mut cursor).unwrap();
    assert_eq!(name, "empty");
    assert_eq!(dim, 2);
    assert!(vectors.is_empty());
}

/// EXEC-003：表名超 256B 拒绝（防 OOM）
#[test]
fn table_section_rejects_oversized_name() {
    let mut buf = Vec::new();
    buf.extend_from_slice(&257u32.to_le_bytes());
    buf.extend_from_slice(&[b'x'; 257]);
    let mut cursor = std::io::Cursor::new(buf);
    let err = DsqpExecutor::read_table_section(&mut cursor).unwrap_err();
    assert!(
        err.to_string().contains("EXEC-003") || err.to_string().contains("limit"),
        "应命中 EXEC-003 防线: {err}"
    );
}

/// EXEC-003：dim=0 拒绝
#[test]
fn table_section_rejects_zero_dim() {
    let mut buf = Vec::new();
    buf.extend_from_slice(&1u32.to_le_bytes()); // name_len
    buf.push(b'a');
    buf.extend_from_slice(&0u32.to_le_bytes()); // dim=0
    let mut cursor = std::io::Cursor::new(buf);
    assert!(DsqpExecutor::read_table_section(&mut cursor).is_err());
}

/// EXEC-003：向量数超上限拒绝
#[test]
fn table_section_rejects_oversized_vector_count() {
    let mut buf = Vec::new();
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.push(b'a');
    buf.extend_from_slice(&4u32.to_le_bytes()); // dim=4
    buf.extend_from_slice(&(10_000_001u32).to_le_bytes());
    let mut cursor = std::io::Cursor::new(buf);
    let err = DsqpExecutor::read_table_section(&mut cursor).unwrap_err();
    assert!(err.to_string().contains("EXEC-003") || err.to_string().contains("limit"));
}

/// 截断流：首 4 字节不足即报错
#[test]
fn table_section_truncated_stream_errors() {
    let buf = vec![1u8, 2];
    let mut cursor = std::io::Cursor::new(buf);
    assert!(DsqpExecutor::read_table_section(&mut cursor).is_err());
}

/// 非法 UTF-8 表名拒绝
#[test]
fn table_section_rejects_invalid_utf8_name() {
    let mut buf = Vec::new();
    buf.extend_from_slice(&2u32.to_le_bytes());
    buf.extend_from_slice(&[0xFF, 0xFE]); // 非 UTF-8
    let mut cursor = std::io::Cursor::new(buf);
    assert!(DsqpExecutor::read_table_section(&mut cursor).is_err());
}
