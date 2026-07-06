//! storage::wal::reader 覆盖率驱动集成测试
//!
//! 覆盖 WalReader 的 public API：crc32 / open / from_bytes / Iterator::next。
//! 通过手工构造二进制帧测试所有解析分支：
//! - 正常 roundtrip（多记录迭代）
//! - 截断错误（record_len/table/key/data/各字段 truncated）
//! - 无效 op type / 非法 UTF-8 table
//! - 校验和不匹配
//! - 空数据 / 不足 4 字节提前终止
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::io;

use pks_db::storage::wal::{WalOpType, WalReader};

/// 手工编码一条完整 WAL 记录（不含外层 record_len 帧），返回 record_len 之后的 payload。
///
/// 当前 WAL 帧格式（ARIES）：
///   lsn(8) + txn_id(8) + prev_lsn(8) + op(1) + table_len(2) + table(N)
///   + key(8) + data_len(4) + data(M) + checksum(4)
/// checksum 用 `crc32fast` 流式哈希覆盖除 checksum 字段外的所有字段，与 src 中
/// `WalEntry::compute_checksum` 完全一致（reader/ writer 共用同一算法）。
fn encode_record_payload(
    lsn: u64,
    txn_id: u64,
    prev_lsn: u64,
    op: WalOpType,
    table: &str,
    key: i64,
    data: &[u8],
) -> Vec<u8> {
    let table_bytes = table.as_bytes();
    let checksum = wal_crc32(lsn, txn_id, prev_lsn, op, table_bytes, key, data);
    let mut buf = Vec::new();
    buf.extend_from_slice(&lsn.to_le_bytes());
    buf.extend_from_slice(&txn_id.to_le_bytes()); // ARIES
    buf.extend_from_slice(&prev_lsn.to_le_bytes()); // ARIES
/// ARIES 格式: lsn(8) + txn_id(8) + prev_lsn(8) + op(1) + table_len(2) + table + key(8) + data_len(4) + data + checksum(4)
fn encode_record_payload(lsn: u64, op: WalOpType, table: &str, key: i64, data: &[u8]) -> Vec<u8> {
    let table_bytes = table.as_bytes();
    // checksum 用 crc32fast 覆盖所有字段（与 writer/reader 一致）
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&lsn.to_le_bytes());
    hasher.update(&0u64.to_le_bytes()); // txn_id
    hasher.update(&0u64.to_le_bytes()); // prev_lsn
    hasher.update(&[op as u8]);
    hasher.update(table_bytes);
    hasher.update(&key.to_le_bytes());
    hasher.update(data);
    let checksum = hasher.finalize();
    let mut buf = Vec::new();
    buf.extend_from_slice(&lsn.to_le_bytes());
    buf.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    buf.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    buf.push(op as u8);
    buf.extend_from_slice(&(table_bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(table_bytes);
    buf.extend_from_slice(&key.to_le_bytes());
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(data);
    buf.extend_from_slice(&checksum.to_le_bytes());
    buf
}

/// 用 4 字节 LE record_len 帧包装 payload，返回完整 WAL 帧。
fn frame_record(payload: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    buf
}

/// 独立计算 checksum（与 src `WalEntry::compute_checksum` / reader `validate_checksum_full`
/// 同算法：crc32fast 流式，覆盖 lsn+txn_id+prev_lsn+op+table+key+data）。
fn wal_crc32(
    lsn: u64,
    txn_id: u64,
    prev_lsn: u64,
    op: WalOpType,
    table: &[u8],
    key: i64,
    data: &[u8],
) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&lsn.to_le_bytes());
    hasher.update(&txn_id.to_le_bytes());
    hasher.update(&prev_lsn.to_le_bytes());
    hasher.update(&[op as u8]);
    hasher.update(table);
    hasher.update(&key.to_le_bytes());
    hasher.update(data);
    hasher.finalize()
}

/// 构造一条完整 WAL 记录帧（record_len + payload）。
/// 默认 txn_id=0 / prev_lsn=0（系统操作），与既有测试的语义一致。
fn make_frame(lsn: u64, op: WalOpType, table: &str, key: i64, data: &[u8]) -> Vec<u8> {
    frame_record(&encode_record_payload(lsn, 0, 0, op, table, key, data))
}

/// WalReader 迭代单条记录 roundtrip：lsn/op/table/key/data 全字段精确。
#[test]
fn reader_single_record_roundtrip_exact_fields() {
    // Arrange
    let frame = make_frame(42, WalOpType::Insert, "users", 100, &[1, 2, 3]);
    let mut reader = WalReader::from_bytes(frame);

    // Act
    let entry = reader.next().unwrap().expect("解析失败");

    // Assert
    assert_eq!(entry.lsn, 42);
    assert_eq!(entry.op_type, WalOpType::Insert);
    assert_eq!(entry.table, "users");
    assert_eq!(entry.key, 100);
    assert_eq!(entry.data, vec![1, 2, 3]);
    // 迭代结束
    assert!(reader.next().is_none());
}

/// 多条记录顺序迭代，LSN 单调递增。
#[test]
fn reader_multiple_records_iterate_in_order() {
    // Arrange — 3 条记录
    let mut data = Vec::new();
    data.extend_from_slice(&make_frame(1, WalOpType::Insert, "t", 10, &[1]));
    data.extend_from_slice(&make_frame(2, WalOpType::Update, "t", 20, &[2]));
    data.extend_from_slice(&make_frame(3, WalOpType::Delete, "t", 30, &[]));
    let mut reader = WalReader::from_bytes(data);

    // Act + Assert
    let e1 = reader.next().unwrap().expect("记录1失败");
    assert_eq!((e1.lsn, e1.op_type, e1.key), (1, WalOpType::Insert, 10));

    let e2 = reader.next().unwrap().expect("记录2失败");
    assert_eq!((e2.lsn, e2.op_type, e2.key), (2, WalOpType::Update, 20));

    let e3 = reader.next().unwrap().expect("记录3失败");
    assert_eq!((e3.lsn, e3.op_type, e3.key), (3, WalOpType::Delete, 30));

    assert!(reader.next().is_none());
}

/// 空数据：迭代立即返回 None。
#[test]
fn reader_empty_data_returns_none_immediately() {
    // Arrange
    let mut reader = WalReader::from_bytes(Vec::new());

    // Act + Assert
    assert!(reader.next().is_none());
}

/// 不足 4 字节（record_len 帧截断）：返回 None（pos+4 > len 提前终止）。
#[test]
fn reader_partial_record_len_returns_none() {
    // Arrange — 仅 3 字节，不足 record_len 的 4 字节
    let mut reader = WalReader::from_bytes(vec![0, 0, 0]);

    // Act + Assert
    assert!(reader.next().is_none());
}

/// record_len 声称的长度超过数据：UnexpectedEof 错误。
#[test]
fn reader_record_len_exceeds_data_returns_unexpected_eof() {
    // Arrange — record_len=100 但无后续数据
    let mut reader = WalReader::from_bytes(vec![100, 0, 0, 0]);

    // Act
    let result = reader.next().unwrap();

    // Assert
    assert!(result.is_err());
    let e = result.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
}

/// 无效 op type（0 不在合法范围）：InvalidData 错误。
#[test]
fn reader_invalid_op_type_returns_invalid_data() {
    // Arrange — op=0 非法（checksum 不参与 op 解析，写 0 即可）
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u64.to_le_bytes()); // lsn
    payload.extend_from_slice(&0u64.to_le_bytes()); // txn_id (ARIES)
    payload.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn (ARIES)
    payload.push(0); // 非法 op
    payload.extend_from_slice(&0u16.to_le_bytes()); // table_len=0
    payload.extend_from_slice(&0i64.to_le_bytes()); // key
    payload.extend_from_slice(&0u32.to_le_bytes()); // data_len=0
    payload.extend_from_slice(&0u32.to_le_bytes()); // checksum（任意）
/// 无效 op type（0x55 不在有效范围 0-7）：InvalidData 错误。
/// 注：op=0 (Begin) 现在是合法的，所以用 0x55 测试非法 op。
#[test]
fn reader_invalid_op_type_returns_invalid_data() {
    // Arrange — op=0x55 非法（有效范围 0-7）
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u64.to_le_bytes()); // lsn
    payload.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    payload.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    payload.push(0x55); // 非法 op（有效范围 0-7）
    payload.extend_from_slice(&0u16.to_le_bytes()); // table_len=0
    payload.extend_from_slice(&0i64.to_le_bytes()); // key
    payload.extend_from_slice(&0u32.to_le_bytes()); // data_len=0
    // crc32fast checksum（op 字节是 0x55）
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&1u64.to_le_bytes());
    hasher.update(&0u64.to_le_bytes());
    hasher.update(&0u64.to_le_bytes());
    hasher.update(&[0x55u8]);
    hasher.update(&0i64.to_le_bytes());
    let checksum = hasher.finalize();
    payload.extend_from_slice(&checksum.to_le_bytes());
    let data = frame_record(&payload);
    let mut reader = WalReader::from_bytes(data);

    // Act
    let result = reader.next().unwrap();

    // Assert
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

/// table 字符串非法 UTF-8：InvalidData 错误。
#[test]
fn reader_invalid_utf8_table_returns_invalid_data() {
    // Arrange — table 含非法 UTF-8 序列 0xFF 0xFE（ARIES 格式）
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u64.to_le_bytes()); // lsn
    payload.extend_from_slice(&0u64.to_le_bytes()); // txn_id (ARIES)
    payload.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn (ARIES)
    payload.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    payload.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    payload.push(WalOpType::Insert as u8);
    payload.extend_from_slice(&2u16.to_le_bytes()); // table_len=2
    payload.push(0xFF); // 非法 UTF-8
    payload.push(0xFE);
    payload.extend_from_slice(&0i64.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes()); // checksum（任意，UTF-8 检查在 checksum 之前）
    // crc32fast checksum
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&1u64.to_le_bytes());
    hasher.update(&0u64.to_le_bytes());
    hasher.update(&0u64.to_le_bytes());
    hasher.update(&[WalOpType::Insert as u8]);
    hasher.update(&[0xFF, 0xFE]);
    hasher.update(&0i64.to_le_bytes());
    let checksum = hasher.finalize();
    payload.extend_from_slice(&checksum.to_le_bytes());
    let data = frame_record(&payload);
    let mut reader = WalReader::from_bytes(data);

    // Act
    let result = reader.next().unwrap();

    // Assert
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

/// 校验和不匹配：InvalidData 错误。
#[test]
fn reader_checksum_mismatch_returns_invalid_data() {
    // Arrange — 构造正确 payload 但篡改 checksum
    let mut payload = encode_record_payload(1, 0, 0, WalOpType::Insert, "t", 1, &[10, 20]);
    // 最后 4 字节是 checksum，篡改为 0
    let len = payload.len();
    payload[len - 4..len].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    let data = frame_record(&payload);
    let mut reader = WalReader::from_bytes(data);

    // Act
    let result = reader.next().unwrap();

    // Assert
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

/// 各字段截断：lsn truncated（UnexpectedEof）。
#[test]
fn reader_truncated_lsn_returns_unexpected_eof() {
    // Arrange — record_len 声称 8 字节但只给 4 字节 lsn（缺其余）
    let payload = vec![0u8; 4]; // 仅 4 字节，不足 lsn 的 8 字节
    let data = frame_record(&payload);
    let mut reader = WalReader::from_bytes(data);

    // Act
    let result = reader.next().unwrap();

    // Assert
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
}

/// table_len 声称的长度超过 record 边界：UnexpectedEof。
#[test]
fn reader_table_len_exceeds_boundary_returns_unexpected_eof() {
    // Arrange — table_len=100 但 record 中无足够数据
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u64.to_le_bytes()); // lsn
    payload.push(WalOpType::Insert as u8);
    payload.extend_from_slice(&100u16.to_le_bytes()); // table_len=100 超界
    let data = frame_record(&payload);
    let mut reader = WalReader::from_bytes(data);

    // Act
    let result = reader.next().unwrap();

    // Assert
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
}

/// data_len 声称的长度超过 record 边界：UnexpectedEof。
#[test]
fn reader_data_len_exceeds_boundary_returns_unexpected_eof() {
    // Arrange — data_len=9999 但无后续数据
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u64.to_le_bytes()); // lsn
    payload.push(WalOpType::Insert as u8);
    payload.extend_from_slice(&0u16.to_le_bytes()); // table_len=0
    payload.extend_from_slice(&0i64.to_le_bytes()); // key
    payload.extend_from_slice(&9999u32.to_le_bytes()); // data_len=9999 超界
    let data = frame_record(&payload);
    let mut reader = WalReader::from_bytes(data);

    // Act
    let result = reader.next().unwrap();

    // Assert
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
}

/// 空 table 字符串合法（table_len=0）。
#[test]
fn reader_empty_table_string_succeeds() {
    // Arrange
    let frame = make_frame(1, WalOpType::Commit, "", 0, &[]);
    let mut reader = WalReader::from_bytes(frame);

    // Act
    let entry = reader.next().unwrap().expect("解析失败");

    // Assert
    assert_eq!(entry.table, "");
    assert_eq!(entry.op_type, WalOpType::Commit);
}

/// 全部 5 种 WalOpType 均可正确解析。
#[test]
fn reader_all_op_types_parse_correctly() {
    // Arrange + Act + Assert
    for (i, op) in [
        WalOpType::Insert,
        WalOpType::Update,
        WalOpType::Delete,
        WalOpType::Commit,
        WalOpType::Checkpoint,
    ]
    .iter()
    .enumerate()
    {
        let frame = make_frame(i as u64, *op, "t", i as i64, &[i as u8]);
        let mut reader = WalReader::from_bytes(frame);
        let entry = reader.next().unwrap().expect("解析失败");
        assert_eq!(entry.op_type, *op);
        assert_eq!(entry.lsn, i as u64);
    }
}

/// open 从文件读取 WAL 数据。
#[test]
fn reader_open_reads_file_successfully() {
    // Arrange — 构造一个有效 WAL 文件
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal_path = tmp.path().join("read.wal");
    let frame = make_frame(7, WalOpType::Insert, "tbl", 42, &[9, 9, 9]);
    std::fs::write(&wal_path, &frame).expect("写入文件失败");

    // Act
    let mut reader = WalReader::open(&wal_path).expect("打开失败");
    let entry = reader.next().unwrap().expect("解析失败");

    // Assert
    assert_eq!(entry.lsn, 7);
    assert_eq!(entry.table, "tbl");
    assert_eq!(entry.data, vec![9, 9, 9]);
}

/// open 文件不存在返回错误。
#[test]
fn reader_open_nonexistent_file_returns_error() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("nonexistent.wal");

    // Act
    let result = WalReader::open(&path);

    // Assert
    assert!(result.is_err());
}

/// 大数据（4KB）roundtrip 精确。
#[test]
fn reader_large_data_roundtrip_exact() {
    // Arrange
    let large_data: Vec<u8> = (0..4096).map(|i| (i % 256) as u8).collect();
    let frame = make_frame(100, WalOpType::Insert, "big", 1, &large_data);
    let mut reader = WalReader::from_bytes(frame);

    // Act
    let entry = reader.next().unwrap().expect("解析失败");

    // Assert
    assert_eq!(entry.data.len(), 4096);
    assert_eq!(entry.data, large_data);
}

/// 错误后 pos 推进到 end（跳过损坏记录，可继续迭代下一条）。
#[test]
fn reader_error_advances_pos_to_end() {
    // Arrange — 第一条损坏（checksum 错），第二条正常
    let mut bad_payload = encode_record_payload(1, 0, 0, WalOpType::Insert, "t", 1, &[1]);
    let plen = bad_payload.len();
    bad_payload[plen - 4..plen].copy_from_slice(&0u32.to_le_bytes()); // 篡改 checksum
    let mut data = frame_record(&bad_payload);
    data.extend_from_slice(&make_frame(2, WalOpType::Insert, "t2", 2, &[2]));
    let mut reader = WalReader::from_bytes(data);

    // Act — 第一条返回错误
    let r1 = reader.next().unwrap();
    assert!(r1.is_err());

    // Assert — 第二条正常解析（pos 已推进到 end）
    let e2 = reader.next().unwrap().expect("第二条应正常");
    assert_eq!(e2.lsn, 2);
    assert_eq!(e2.table, "t2");
}

/// GroupCommitWal write → WalReader roundtrip（端到端集成）。
#[test]
fn reader_roundtrip_with_group_commit_wal() {
    // Arrange — 用 GroupCommitWal 写入
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wal_path = tmp.path().join("e2e.wal");
    let wal =
        pks_db::storage::wal::GroupCommitWal::new(pks_db::storage::wal::WalConfig::new(&wal_path))
            .expect("创建 WAL 失败");
    wal.write(pks_db::storage::wal::WalEntry {
        lsn: 0,
        txn_id: 0,
        prev_lsn: 0,
        op_type: WalOpType::Insert,
        table: "e2e".to_string(),
        key: 55,
        data: vec![0xAA; 10],
        checksum: 0,
    })
    wal.write(pks_db::storage::wal::WalEntry::new(
        0, 0, 0,
        WalOpType::Insert,
        "e2e".to_string(),
        55,
        vec![0xAA; 10],
    ))
    .expect("写入失败");
    drop(wal); // 确保后台线程 flush + 退出

    // Act — 用 WalReader 读取
    let mut reader = WalReader::open(&wal_path).expect("打开失败");
    let entry = reader.next().unwrap().expect("解析失败");

    // Assert
    assert_eq!(entry.lsn, 1, "LSN 应由 write 分配为 1");
    assert_eq!(entry.op_type, WalOpType::Insert);
    assert_eq!(entry.table, "e2e");
    assert_eq!(entry.key, 55);
    assert_eq!(entry.data, vec![0xAA; 10]);
    assert!(reader.next().is_none(), "仅写入 1 条，应无更多记录");
}
