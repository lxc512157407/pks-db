//! wal/reader.rs 覆盖率测试
//!
//! 覆盖 crc32 函数 + WalReader 全部公开 API

use pks_db::storage::wal::reader::crc32;
use pks_db::storage::wal::{WalEntry, WalOpType, WalReader};
use std::io;

// ═══════════════════════════════════════════════════════════════════
// CRC32
// ═══════════════════════════════════════════════════════════════════

/// 空数据 CRC32 = 0
#[test]
fn crc32_empty_returns_zero() {
    assert_eq!(crc32(&[]), 0);
}

/// 已知向量 "123456789" → 0xCBF43926（IEEE 802.3 / CRC-32/ISO-HDLC）
#[test]
fn crc32_known_vector_matches_standard() {
    assert_eq!(crc32(b"123456789"), 0xCBF43926);
}

/// 相同输入 → 相同输出
#[test]
fn crc32_deterministic() {
    let data = b"hello world";
    assert_eq!(crc32(data), crc32(data));
}

/// 不同输入 → 不同输出（大概率）
#[test]
fn crc32_different_inputs_different_outputs() {
    assert_ne!(crc32(b"abc"), crc32(b"abd"));
}

/// 单字节非零输出
#[test]
fn crc32_single_byte_nonzero() {
    assert_ne!(crc32(&[0x42]), 0);
}

/// 长数据不 panic
#[test]
fn crc32_long_data_does_not_panic() {
    let data = vec![0xAA; 10000];
    let _ = crc32(&data);
}

// ═══════════════════════════════════════════════════════════════════
// WAL 二进制格式构造辅助
// ═══════════════════════════════════════════════════════════════════

/// 构造单条 WAL 条目的二进制表示
///
/// 格式（ARIES，record_len 之后）：
///   lsn: u64 LE (8) | txn_id: u64 LE (8) | prev_lsn: u64 LE (8) | op: u8 (1)
///   | table_len: u16 LE (2) | table: UTF-8 | key: i64 LE (8)
///   | data_len: u32 LE (4) | entry_data | checksum: u32 LE (4)
///
/// checksum 覆盖除 record_len 与 checksum 自身外的所有字段（与 writer/reader 一致）。
/// CRC-32/ISO-HDLC 单次拼接与 crc32fast 流式结果等价，故可复用本地 crc32。
fn encode_wal_entry(lsn: u64, op: u8, table: &str, key: i64, entry_data: &[u8]) -> Vec<u8> {
    let table_bytes = table.as_bytes();
    let record_len: u32 =
        (8 + 8 + 8 + 1 + 2 + table_bytes.len() + 8 + 4 + entry_data.len() + 4) as u32;

    // 全字段 checksum（txn_id=0, prev_lsn=0，与本测试构造的条目一致）
    let mut cksum_input = Vec::new();
    cksum_input.extend_from_slice(&lsn.to_le_bytes());
    cksum_input.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    cksum_input.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    cksum_input.push(op);
    cksum_input.extend_from_slice(table_bytes);
    cksum_input.extend_from_slice(&key.to_le_bytes());
    cksum_input.extend_from_slice(entry_data);
    let checksum = crc32(&cksum_input);
/// ARIES 格式（record_len 之后）：
///   lsn: u64 LE (8) | txn_id: u64 LE (8) | prev_lsn: u64 LE (8)
///   | op: u8 (1) | table_len: u16 LE (2) | table: UTF-8
///   | key: i64 LE (8) | data_len: u32 LE (4) | entry_data | checksum: u32 LE (4)
fn encode_wal_entry(lsn: u64, op: u8, table: &str, key: i64, entry_data: &[u8]) -> Vec<u8> {
    let table_bytes = table.as_bytes();
    let record_len: u32 = (8 + 8 + 8 + 1 + 2 + table_bytes.len() + 8 + 4 + entry_data.len() + 4) as u32;
    // crc32fast checksum 覆盖所有字段（与 writer/reader 一致）
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&lsn.to_le_bytes());
    hasher.update(&0u64.to_le_bytes()); // txn_id
    hasher.update(&0u64.to_le_bytes()); // prev_lsn
    hasher.update(&[op]);
    hasher.update(table_bytes);
    hasher.update(&key.to_le_bytes());
    hasher.update(entry_data);
    let checksum = hasher.finalize();

    let mut buf = Vec::with_capacity(4 + record_len as usize);

    // record length header (4 bytes LE)
    buf.extend_from_slice(&record_len.to_le_bytes());

    // lsn (8 bytes LE)
    buf.extend_from_slice(&lsn.to_le_bytes());

    // txn_id (8 bytes LE) — ARIES
    buf.extend_from_slice(&0u64.to_le_bytes());

    // prev_lsn (8 bytes LE) — ARIES
    // txn_id (8 bytes LE)
    buf.extend_from_slice(&0u64.to_le_bytes());

    // prev_lsn (8 bytes LE)
    buf.extend_from_slice(&0u64.to_le_bytes());

    // op type (1 byte)
    buf.push(op);

    // table len (2 bytes LE)
    buf.extend_from_slice(&(table_bytes.len() as u16).to_le_bytes());
    // table bytes
    buf.extend_from_slice(table_bytes);

    // key (8 bytes LE)
    buf.extend_from_slice(&key.to_le_bytes());

    // data len (4 bytes LE)
    buf.extend_from_slice(&(entry_data.len() as u32).to_le_bytes());
    // data
    buf.extend_from_slice(entry_data);

    // checksum (4 bytes LE)
    buf.extend_from_slice(&checksum.to_le_bytes());

    buf
}

/// 构造合法 WAL 条目（带 entry 数据）
fn entry_bytes(lsn: u64, op: WalOpType, table: &str, key: i64, data: &[u8]) -> Vec<u8> {
    encode_wal_entry(lsn, op as u8, table, key, data)
}

/// 构造合法 WAL 条目（空 data）
fn simple_entry(lsn: u64, op: WalOpType, table: &str, key: i64) -> Vec<u8> {
    entry_bytes(lsn, op, table, key, &[])
}

// ═══════════════════════════════════════════════════════════════════
// WalReader::from_bytes — 空数据 / 正常路径
// ═══════════════════════════════════════════════════════════════════

/// 空数据 → 0 条目
#[test]
fn wal_reader_empty_data_yields_no_entries() {
    let reader = WalReader::from_bytes(vec![]);
    let entries: Vec<_> = reader.collect();
    assert!(entries.is_empty());
}

/// 单条合法 Insert 条目 → 正确解析
#[test]
fn wal_reader_single_insert_entry() {
    let data = simple_entry(42, WalOpType::Insert, "users", 100);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries.len(), 1);
    let e = entries[0].as_ref().expect("应成功解析");
    assert_eq!(e.lsn, 42);
    assert_eq!(e.op_type, WalOpType::Insert);
    assert_eq!(e.table, "users");
    assert_eq!(e.key, 100);
    assert!(e.data.is_empty());
}

/// 单条 Update 条目
#[test]
fn wal_reader_single_update_entry() {
    let data = simple_entry(1, WalOpType::Update, "orders", -5);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries.len(), 1);
    let e = entries[0].as_ref().expect("应成功解析");
    assert_eq!(e.op_type, WalOpType::Update);
    assert_eq!(e.table, "orders");
    assert_eq!(e.key, -5);
}

/// 单条 Delete 条目
#[test]
fn wal_reader_single_delete_entry() {
    let data = simple_entry(99, WalOpType::Delete, "items", 0);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    let e = entries[0].as_ref().expect("应成功解析");
    assert_eq!(e.op_type, WalOpType::Delete);
}

/// Commit 操作类型
#[test]
fn wal_reader_commit_op_type() {
    let data = simple_entry(1, WalOpType::Commit, "tx", 0);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    let e = entries[0].as_ref().expect("应成功解析");
    assert_eq!(e.op_type, WalOpType::Commit);
}

/// Checkpoint 操作类型
#[test]
fn wal_reader_checkpoint_op_type() {
    let data = simple_entry(1, WalOpType::Checkpoint, "cp", 0);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    let e = entries[0].as_ref().expect("应成功解析");
    assert_eq!(e.op_type, WalOpType::Checkpoint);
}

/// 多条条目连续读取
#[test]
fn wal_reader_multiple_entries() {
    let mut data = Vec::new();
    data.extend(simple_entry(1, WalOpType::Insert, "a", 10));
    data.extend(simple_entry(2, WalOpType::Update, "b", 20));
    data.extend(simple_entry(3, WalOpType::Delete, "c", 30));

    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].as_ref().unwrap().lsn, 1);
    assert_eq!(entries[1].as_ref().unwrap().lsn, 2);
    assert_eq!(entries[2].as_ref().unwrap().lsn, 3);
}

/// 带二进制 payload 的条目往返
#[test]
fn wal_reader_entry_with_binary_data() {
    let payload = vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0xFF];
    let data = entry_bytes(7, WalOpType::Insert, "bin", 0, &payload);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    let e = entries[0].as_ref().expect("应成功解析");
    assert_eq!(e.data, payload);
    // checksum 覆盖全字段（与 reader/writer 一致；txn_id=prev_lsn=0）
    let mut cksum_input = Vec::new();
    cksum_input.extend_from_slice(&7u64.to_le_bytes()); // lsn
    cksum_input.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    cksum_input.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    cksum_input.push(WalOpType::Insert as u8);
    cksum_input.extend_from_slice(b"bin"); // table
    cksum_input.extend_from_slice(&0i64.to_le_bytes()); // key
    cksum_input.extend_from_slice(&payload);
    assert_eq!(e.checksum, crc32(&cksum_input));
    // checksum 应正确（crc32fast 覆盖所有字段）
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&7u64.to_le_bytes()); // lsn
    hasher.update(&0u64.to_le_bytes()); // txn_id
    hasher.update(&0u64.to_le_bytes()); // prev_lsn
    hasher.update(&[WalOpType::Insert as u8]);
    hasher.update(b"bin");
    hasher.update(&0i64.to_le_bytes()); // key
    hasher.update(&payload);
    assert_eq!(e.checksum, hasher.finalize());
}

/// 空表名
#[test]
fn wal_reader_empty_table_name() {
    let data = simple_entry(1, WalOpType::Insert, "", 0);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    let e = entries[0].as_ref().expect("应成功解析");
    assert_eq!(e.table, "");
}

/// 最大 LSN 值
#[test]
fn wal_reader_max_lsn() {
    let data = simple_entry(u64::MAX, WalOpType::Insert, "max", 0);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries[0].as_ref().unwrap().lsn, u64::MAX);
}

/// 零 LSN
#[test]
fn wal_reader_zero_lsn() {
    let data = simple_entry(0, WalOpType::Insert, "zero", 0);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries[0].as_ref().unwrap().lsn, 0);
}

/// 最大/最小 i64 key
#[test]
fn wal_reader_extreme_key_values() {
    for key in [i64::MAX, i64::MIN, 0i64, -1i64] {
        let data = simple_entry(1, WalOpType::Insert, "k", key);
        let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
        assert_eq!(entries[0].as_ref().unwrap().key, key);
    }
}

// ═══════════════════════════════════════════════════════════════════
// WalReader — 错误路径
// ═══════════════════════════════════════════════════════════════════

/// record_len header 被截断（<4 字节）
#[test]
fn wal_reader_truncated_record_len_header() {
    let reader = WalReader::from_bytes(vec![0x01, 0x02]); // 仅 2 字节
    let entries: Vec<io::Result<WalEntry>> = reader.collect();
    assert!(entries.is_empty(), "不足 4 字节 header 应返回空");
}

/// record_len 声明长度超出实际数据
#[test]
fn wal_reader_record_len_exceeds_data() {
    // 声明 record_len=100，但实际只有 4+1 字节
    let mut data = 100u32.to_le_bytes().to_vec();
    data.push(0x00);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].is_err(), "声明长度超实际应报错");
}

/// 无效 op type（>7，有效范围 0-7）
#[test]
fn wal_reader_invalid_op_type() {
    let data = encode_wal_entry(1, 99, "t", 0, &[]); // op=99 非法（有效范围 0-7）
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].is_err(), "非法 op type 应报错");
}

/// op type = 8（超出 ARIES 合法范围 0..=7，非法；op=0 现为 Begin 已合法）
#[test]
fn wal_reader_op_type_above_max_is_invalid() {
    let data = encode_wal_entry(1, 8, "t", 0, &[]);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert!(entries[0].is_err(), "op=8 应报错");
/// op type = 0（Begin，现在是合法的 ARIES 操作）
#[test]
fn wal_reader_op_type_zero_is_begin() {
    let data = encode_wal_entry(1, 0, "t", 0, &[]);
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert!(entries[0].is_ok(), "op=0 (Begin) 现在是合法操作，应解析成功");
    assert_eq!(entries[0].as_ref().unwrap().op_type, WalOpType::Begin);
}

/// checksum 不匹配
#[test]
fn wal_reader_checksum_mismatch() {
    let mut data = simple_entry(1, WalOpType::Insert, "t", 0);
    // 篡改最后一个字节（checksum）
    if let Some(last) = data.last_mut() {
        *last ^= 0xFF;
    }
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].is_err(), "checksum 不匹配应报错");
}

/// 篡改 data 字段导致 checksum 不匹配
#[test]
fn wal_reader_tampered_data_causes_checksum_failure() {
    let payload = b"original";
    let mut data = entry_bytes(1, WalOpType::Insert, "t", 0, payload);
    // 篡改 data 内容（不更新 checksum）
    // ARIES 新格式固定偏移：4(header) + 8(lsn) + 8(txn_id) + 8(prev_lsn)
    //   + 1(op) + 2(table_len) + 1(table "t") + 8(key) + 4(data_len) = 44
    // payload 在偏移 44
    data[44] ^= 0xFF;
    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert!(entries[0].is_err(), "篡改 data 应导致 checksum 失败");
}

/// table 字符串在 record_len 内被截断
#[test]
fn wal_reader_truncated_table_string() {
    // 构造：record_len 声明的长度把 table 字符串截断（ARIES 新格式）
    let mut buf = Vec::new();
    // record_len=27 = lsn(8)+txn_id(8)+prev_lsn(8)+op(1)+table_len(2)，不含 table 内容
    buf.extend_from_slice(&27u32.to_le_bytes());
    buf.extend_from_slice(&1u64.to_le_bytes()); // lsn
    buf.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    buf.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    buf.push(1); // op=Insert
    buf.extend_from_slice(&5u16.to_le_bytes()); // table_len=5 但 record_len 内无 5 字节空间
    // 到此截断
    let reader = WalReader::from_bytes(buf);
    let entries: Vec<io::Result<WalEntry>> = reader.collect();
    assert!(entries[0].is_err(), "截断 table 应报错");
}

/// lsn 字段在 record_len 内被截断
#[test]
fn wal_reader_truncated_lsn() {
    let mut buf = Vec::new();
    buf.extend_from_slice(&8u32.to_le_bytes()); // record_len=8（只有 lsn 的空间）
    buf.extend_from_slice(&[0x42; 3]); // 仅 3 字节 lsn（需 8 字节）
    let reader = WalReader::from_bytes(buf);
    let entries: Vec<io::Result<WalEntry>> = reader.collect();
    assert!(entries[0].is_err(), "截断 lsn 应报错");
}

/// 多条条目中第二条出错，第一条仍正确
#[test]
fn wal_reader_first_ok_second_err() {
    let mut data = Vec::new();
    data.extend(simple_entry(1, WalOpType::Insert, "ok", 1));
    // 第二条：record_len 声明超长
    data.extend_from_slice(&1000u32.to_le_bytes());
    data.push(0);

    let entries: Vec<io::Result<WalEntry>> = WalReader::from_bytes(data).collect();
    assert_eq!(entries.len(), 2);
    assert!(entries[0].is_ok(), "第一条应成功");
    assert_eq!(entries[0].as_ref().unwrap().lsn, 1);
    assert!(entries[1].is_err(), "第二条应失败");
}

// ═══════════════════════════════════════════════════════════════════
// WalReader::open — 文件路径
// ═══════════════════════════════════════════════════════════════════

/// open 不存在的文件 → Err
#[test]
fn wal_reader_open_nonexistent_file() {
    let result = WalReader::open(std::path::Path::new("D:/pks-tmp/__nonexistent__.wal"));
    assert!(result.is_err(), "打开不存在的文件应报错");
}

/// open → from_bytes → 内容一致
#[test]
fn wal_reader_open_valid_file() {
    let tmp_dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp_dir.path().join("test.wal");
    let expected = simple_entry(42, WalOpType::Insert, "test_table", 123);
    std::fs::write(&path, &expected).expect("写入 WAL 文件失败");

    let reader = WalReader::open(&path).expect("打开 WAL 文件应成功");
    let entries: Vec<io::Result<WalEntry>> = reader.collect();
    assert_eq!(entries.len(), 1);
    let e = entries[0].as_ref().expect("应成功解析");
    assert_eq!(e.lsn, 42);
    assert_eq!(e.table, "test_table");
    assert_eq!(e.key, 123);
}
