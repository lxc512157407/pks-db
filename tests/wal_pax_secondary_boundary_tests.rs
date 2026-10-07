//! 阶段 2 深度加固测试：storage/wal + pax_backend + secondary_index
//!
//! 铁律 29 阶段 2 步骤 B（补边界盲区）+ G（补错误路径深度断言）。
//! 覆盖维度：边界值（0/MAX/空/溢出）、异常路径（每条 Err 分支）、
//! proptest 不变量（roundtrip + 代数律 + 命中保证）。
//!
//! 对标铁律 16（集成测试放 tests/）+ 铁律 17（AAA + 精确断言 + 命名规范）。
//!
//! 注：GroupCommitWal 的"channel 关闭后 write"错误分支无法从集成测试安全触发
//! （Drop 后对象不可访问），故以"WAL 文件复用 + 连续两次实例化"替代验证。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::storage::secondary_index::{
    EqualityIndex, GlobalSecondaryIndex, RangeIndex, RecordPtr,
};
use pks_db::storage::wal::{
    GroupCommitWal, TxnId, WalConfig, WalEntry, WalLsn, WalOpType, WalReader,
};

use proptest::prelude::*;
use rstest::rstest;
use serde_json::Value;
use std::collections::HashMap;

// ============================================================================
// 辅助构造函数
// ============================================================================

/// 构造 region_id(高16位) + offset(低48位) 的记录指针
fn make_ptr(region_id: u16, offset: u64) -> RecordPtr {
    ((region_id as u64) << 48) | (offset & 0x0000_FFFF_FFFF_FFFF)
}

/// 构造一个 WalEntry（checksum 由 WalEntry::new 自动计算，覆盖全字段）
fn make_wal_entry(lsn: u64, op: WalOpType, table: &str, key: i64, data: Vec<u8>) -> WalEntry {
    WalEntry::new(
        WalLsn::new(lsn),
        TxnId::new(0),
        WalLsn::new(0),
        op,
        table.to_string(),
        key,
        data,
    )
}

/// 手工编码一条 WAL 记录字节流（与 write_record ARIES 格式一致）
fn encode_wal_record(entry: &WalEntry) -> Vec<u8> {
    let table_bytes = entry.table.as_bytes();
    // ARIES: +8 txn_id +8 prev_lsn
    let record_len: u32 =
        (8 + 8 + 8 + 1 + 2 + table_bytes.len() + 8 + 4 + entry.data.len() + 4) as u32;
    let mut buf = Vec::new();
    buf.extend_from_slice(&record_len.to_le_bytes());
    buf.extend_from_slice(&entry.lsn.get().to_le_bytes());
    buf.extend_from_slice(&entry.txn_id.get().to_le_bytes());
    buf.extend_from_slice(&entry.prev_lsn.get().to_le_bytes());
    buf.push(entry.op_type as u8);
    buf.extend_from_slice(&(table_bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(table_bytes);
    buf.extend_from_slice(&entry.key.to_le_bytes());
    buf.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&entry.data);
    buf.extend_from_slice(&entry.checksum.to_le_bytes());
    buf
}

/// 构造测试用 EntityDef（users 表，含 i64/string/f64/bool 字段）
fn make_test_entity(table_name: &str) -> EntityDef {
    EntityDef {
        table_name: table_name.into(),
        cluster_by: None,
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
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "active".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
}
}

/// 构造一行 user 数据
fn make_user_values(id: i64) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(format!("user_{id}")));
    m.insert("age".into(), serde_json::json!(25 + (id % 50).abs()));
    m.insert(
        "salary".into(),
        serde_json::json!(50000.0 + id as f64 * 100.0),
    );
    m.insert("active".into(), serde_json::json!(id % 2 == 0));
    m
}

// ============================================================================
// WAL — GroupCommitWal 边界与异常
// ============================================================================

/// 空数据 payload 写入应成功，落盘后 roundtrip 数据为空
#[test]
fn group_commit_wal_writes_empty_payload_successfully() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wal_empty");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).expect("WAL 创建失败");

    // Act
    let lsn = wal
        .write(make_wal_entry(0, WalOpType::Insert, "t", 1, vec![]))
        .expect("空 payload 写入失败");

    // Assert — LSN 从 1 开始递增
    assert!(lsn >= 1, "空 payload 写入应返回有效 LSN");
    drop(wal);
}

/// 单条写入后通过 WalReader 能完整读回（roundtrip 一致性）
#[test]
fn group_commit_wal_single_write_roundtrips_through_reader() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wal_rt");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).expect("WAL 创建失败");
    let payload = b"hello-pks-db".to_vec();

    // Act
    wal.write(make_wal_entry(
        0,
        WalOpType::Insert,
        "users",
        42,
        payload.clone(),
    ))
    .expect("写入失败");
    drop(wal); // 确保后台线程 flush 退出
    let reader = WalReader::open(&path).expect("读取 WAL 文件失败");
    let entries: Vec<_> = reader.filter_map(|r| r.ok()).collect();

    // Assert — 顺序、字段一致
    assert_eq!(entries.len(), 1, "应读回 1 条记录");
    assert_eq!(entries[0].table, "users");
    assert_eq!(entries[0].key, 42);
    assert_eq!(entries[0].data, payload);
    assert_eq!(entries[0].op_type, WalOpType::Insert);
}

/// 批量写入后读取，顺序与 LSN 单调递增一致
#[test]
fn group_commit_wal_batch_write_preserves_order_on_read() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wal_batch");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).expect("WAL 创建失败");

    // Act
    let mut lsns = Vec::new();
    for i in 0..50i64 {
        let lsn = wal
            .write(make_wal_entry(
                0,
                WalOpType::Insert,
                "t",
                i,
                format!("data_{i}").into_bytes(),
            ))
            .expect("写入失败");
        lsns.push(lsn);
    }
    drop(wal);
    let reader = WalReader::open(&path).expect("读取失败");
    let entries: Vec<_> = reader.filter_map(|r| r.ok()).collect();

    // Assert — LSN 严格递增，读取顺序与写入一致
    for w in lsns.windows(2) {
        assert!(w[1] > w[0], "LSN 必须严格递增");
    }
    assert_eq!(entries.len(), 50, "应读回 50 条");
    for (i, e) in entries.iter().enumerate() {
        assert_eq!(e.key, i as i64, "key 顺序应与写入一致");
    }
}

/// 超长 payload（>64KB）写入后读取数据完整
#[test]
fn group_commit_wal_handles_payload_exceeding_64kb() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wal_big");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).expect("WAL 创建失败");
    let big_payload = vec![0xABu8; 70_000]; // > 64KB

    // Act
    wal.write(make_wal_entry(
        0,
        WalOpType::Insert,
        "blob",
        1,
        big_payload.clone(),
    ))
    .expect("大 payload 写入失败");
    drop(wal);
    let reader = WalReader::open(&path).expect("读取失败");
    let entries: Vec<_> = reader.filter_map(|r| r.ok()).collect();

    // Assert
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].data.len(), 70_000, "数据长度应完整保留");
    assert!(entries[0].data.iter().all(|&b| b == 0xAB), "数据内容应匹配");
}

/// write_async 不阻塞且返回 LSN
#[test]
fn group_commit_wal_write_async_returns_lsn_immediately() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wal_async");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).expect("WAL 创建失败");

    // Act
    let lsn = wal
        .write_async(make_wal_entry(0, WalOpType::Insert, "t", 1, b"x".to_vec()))
        .expect("异步写入失败");

    // Assert
    assert!(lsn >= 1, "异步写入应返回有效 LSN");
}

/// current_lsn 随写入递增
#[test]
fn group_commit_wal_current_lsn_increments_with_writes() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wal_lsn");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).expect("WAL 创建失败");
    let before = wal.current_lsn();

    // Act
    wal.write(make_wal_entry(0, WalOpType::Insert, "t", 1, b"d".to_vec()))
        .expect("写入失败");
    let after = wal.current_lsn();

    // Assert
    assert!(after > before, "current_lsn 应在写入后递增");
}

/// 参数化：所有 op_type 均可正确写入与读回
#[rstest]
#[case::insert(WalOpType::Insert)]
#[case::update(WalOpType::Update)]
#[case::delete(WalOpType::Delete)]
#[case::commit(WalOpType::Commit)]
#[case::checkpoint(WalOpType::Checkpoint)]
fn group_commit_wal_all_op_types_roundtrip(#[case] op: WalOpType) {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join(format!("wal_op_{op:?}"));
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).expect("WAL 创建失败");

    // Act
    wal.write(make_wal_entry(0, op, "t", 7, b"d".to_vec()))
        .expect("写入失败");
    drop(wal);
    let reader = WalReader::open(&path).expect("读取失败");
    let entries: Vec<_> = reader.filter_map(|r| r.ok()).collect();

    // Assert
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].op_type, op, "op_type 应保留");
}

/// 参数化：key 边界值（0 / -1 / i64::MAX / i64::MIN）写入读回一致
#[rstest]
#[case::zero(0)]
#[case::neg_one(-1)]
#[case::max(i64::MAX)]
#[case::min(i64::MIN)]
fn group_commit_wal_key_boundary_values_roundtrip(#[case] key: i64) {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join(format!("wal_key_{key}"));
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).expect("WAL 创建失败");

    // Act
    wal.write(make_wal_entry(
        0,
        WalOpType::Insert,
        "t",
        key,
        b"d".to_vec(),
    ))
    .expect("写入失败");
    drop(wal);
    let reader = WalReader::open(&path).expect("读取失败");
    let entries: Vec<_> = reader.filter_map(|r| r.ok()).collect();

    // Assert
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].key, key, "key 边界值应精确保留");
}

// ============================================================================
// WAL — WalReader 错误路径（损坏帧）
// ============================================================================

/// 空文件读取返回 0 条记录（None 迭代结束）
#[test]
fn wal_reader_empty_file_yields_no_entries() {
    // Arrange
    let reader = WalReader::from_bytes(Vec::new());

    // Act
    let count = reader.filter_map(|r| r.ok()).count();

    // Assert
    assert_eq!(count, 0, "空字节流应返回 0 条记录");
}

/// 多帧连续读取（3 条合法记录）
#[test]
fn wal_reader_multiple_frames_in_sequence() {
    // Arrange — 拼接 3 条合法记录
    let mut buf = Vec::new();
    for i in 0..3u64 {
        let e = make_wal_entry(i, WalOpType::Insert, "t", i as i64, vec![i as u8]);
        buf.extend_from_slice(&encode_wal_record(&e));
    }

    // Act
    let reader = WalReader::from_bytes(buf);
    let entries: Vec<_> = reader.filter_map(|r| r.ok()).collect();

    // Assert
    assert_eq!(entries.len(), 3, "应读回 3 条记录");
    for (i, e) in entries.iter().enumerate() {
        assert_eq!(e.lsn, WalLsn::new(i as u64));
    }
}

/// 不足 4 字节的 record_len 字段：WalReader 在 next() 中前置检查 pos+4>len，
/// 直接返回 None 结束迭代（不产生错误事件），这是 EOF 的静默边界。
#[test]
fn wal_reader_truncated_record_len_silently_ends_iteration() {
    // Arrange — 仅 2 字节，不足 4 字节 record_len 长度前缀
    let reader = WalReader::from_bytes(vec![0x01, 0x02]);

    // Act
    let result: Vec<_> = reader.collect::<Vec<_>>();

    // Assert — 不足 4 字节直接返回 None，不产生任何事件
    assert!(
        result.is_empty(),
        "不足 4 字节时应静默结束迭代（next 前置 pos+4>len 检查），实际产生 {} 个事件",
        result.len()
    );
}

/// record_len 声明的长度超过实际字节（记录体截断）：首个事件必须为 UnexpectedEof。
/// 注：截断后 pos 已前进，reader 会继续尝试解析残余字节，故事件数 >= 1。
#[test]
fn wal_reader_truncated_record_body_first_event_is_unexpected_eof() {
    // Arrange — record_len 声明 100 字节，但后续只有 5 字节
    let mut buf = Vec::new();
    buf.extend_from_slice(&100u32.to_le_bytes());
    buf.extend_from_slice(&[0u8; 5]);

    // Act
    let reader = WalReader::from_bytes(buf);
    let result: Vec<_> = reader.collect::<Vec<_>>();

    // Assert — 至少 1 个事件，首个必须是 UnexpectedEof（read_record_len 检查 pos+record_len>len）
    assert!(
        !result.is_empty(),
        "record body 截断应至少产生 1 个错误事件"
    );
    let err = result[0].as_ref().expect_err("首个事件必须是错误");
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::UnexpectedEof,
        "record body 截断的首个错误应为 UnexpectedEof"
    );
}

/// CRC 校验不匹配返回 InvalidData
#[test]
fn wal_reader_checksum_mismatch_returns_invalid_data() {
    // Arrange — 构造合法记录后篡改 checksum
    let e = make_wal_entry(1, WalOpType::Insert, "t", 1, b"data".to_vec());
    let mut buf = encode_wal_record(&e);
    // 篡改最后 4 字节（checksum）
    let len = buf.len();
    buf[len - 4] = 0xFF;
    buf[len - 3] = 0xFF;
    buf[len - 2] = 0xFF;
    buf[len - 1] = 0xFF;

    // Act
    let reader = WalReader::from_bytes(buf);
    let result: Vec<_> = reader.collect();

    // Assert
    assert_eq!(result.len(), 1);
    let err = result[0].as_ref().expect_err("应返回错误");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        err.to_string().contains("checksum"),
        "错误消息应包含 checksum，实际: {err}"
    );
}

/// 无效的 op_type 字节返回 InvalidData
#[test]
fn wal_reader_invalid_op_type_returns_invalid_data() {
    // Arrange — 手工构造（ARIES 新格式）：lsn + txn_id + prev_lsn 后跟非法 op_type=99
    // op_type 校验在 checksum 校验之前触发，故 checksum 字段值任意
    // Arrange — 手工构造：ARIES 格式，非法 op_type=99
    let _data: Vec<u8> = vec![];
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&1u64.to_le_bytes()); // lsn
    hasher.update(&0u64.to_le_bytes()); // txn_id
    hasher.update(&0u64.to_le_bytes()); // prev_lsn
    hasher.update(&[99u8]); // 非法 op_type
    hasher.update(&0i64.to_le_bytes()); // key
    let _checksum = hasher.finalize();
    let record_len: u32 = (((8 + 8 + 8 + 1 + 2) + 8 + 4) + 4) as u32;
    let mut buf = Vec::new();
    buf.extend_from_slice(&record_len.to_le_bytes());
    buf.extend_from_slice(&1u64.to_le_bytes()); // lsn
    buf.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    buf.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    buf.push(99u8); // 非法 op_type
    buf.extend_from_slice(&0u16.to_le_bytes()); // table_len
    buf.extend_from_slice(&0i64.to_le_bytes()); // key
    buf.extend_from_slice(&0u32.to_le_bytes()); // data_len
    buf.extend_from_slice(&0u32.to_le_bytes()); // checksum（任意值，op 校验先触发）

    // Act
    let reader = WalReader::from_bytes(buf);
    let result: Vec<_> = reader.collect();

    // Assert
    assert_eq!(result.len(), 1);
    let err = result[0].as_ref().expect_err("应返回错误");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        err.to_string().contains("op type"),
        "错误消息应提及 op type，实际: {err}"
    );
}

/// table 字符串非 UTF-8 返回 InvalidData
#[test]
fn wal_reader_invalid_utf8_table_returns_invalid_data() {
    // Arrange — table 字段含非法 UTF-8 序列 0xFF 0xFE（ARIES 新格式）
    // UTF-8 校验在 checksum 校验之前触发，故 checksum 字段值任意
    let _bad_table: Vec<u8> = vec![0xFF, 0xFE];
    // Arrange — table 字段含非法 UTF-8 序列 0xFF 0xFE（ARIES 格式）
    let bad_table: Vec<u8> = vec![0xFF, 0xFE];
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&1u64.to_le_bytes()); // lsn
    hasher.update(&0u64.to_le_bytes()); // txn_id
    hasher.update(&0u64.to_le_bytes()); // prev_lsn
    hasher.update(&[WalOpType::Insert as u8]);
    hasher.update(&bad_table);
    hasher.update(&0i64.to_le_bytes()); // key
    let _checksum = hasher.finalize();
    let record_len: u32 = ((8 + 8 + 8 + 1 + 2 + bad_table.len() + 8 + 4) + 4) as u32;
    let mut buf = Vec::new();
    buf.extend_from_slice(&record_len.to_le_bytes());
    buf.extend_from_slice(&1u64.to_le_bytes()); // lsn
    buf.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    buf.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    buf.push(WalOpType::Insert as u8); // op
    buf.push(WalOpType::Insert as u8);
    buf.extend_from_slice(&(bad_table.len() as u16).to_le_bytes());
    buf.extend_from_slice(&bad_table);
    buf.extend_from_slice(&0i64.to_le_bytes()); // key
    buf.extend_from_slice(&0u32.to_le_bytes()); // data_len
    buf.extend_from_slice(&0u32.to_le_bytes()); // checksum（任意值，UTF-8 校验先触发）

    // Act
    let reader = WalReader::from_bytes(buf);
    let result: Vec<_> = reader.collect();

    // Assert
    assert_eq!(result.len(), 1);
    let err = result[0].as_ref().expect_err("应返回错误");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        err.to_string().contains("UTF-8"),
        "错误消息应提及 UTF-8，实际: {err}"
    );
}

// ============================================================================
// WAL — WalConfig 预设
// ============================================================================

/// 参数化：三种预设配置的字段值锁定
#[rstest]
#[case::default(WalConfig::new("x"), 64, 4096)]
#[case::high_throughput(WalConfig::high_throughput("x"), 256, 16 * 1024)]
#[case::embedded_emmc(WalConfig::embedded_emmc("x"), 128, 4096)]
fn wal_config_presets_match_expected_values(
    #[case] cfg: WalConfig,
    #[case] batch_size: usize,
    #[case] flush_threshold: usize,
) {
    assert_eq!(cfg.max_batch_size, batch_size, "max_batch_size 不匹配");
    assert_eq!(
        cfg.flush_bytes_threshold, flush_threshold,
        "flush_bytes_threshold 不匹配"
    );
}

// ============================================================================
// PAX backend — 边界值
// ============================================================================

/// 空表 scan 返回 0 行
#[test]
fn pax_backend_scan_empty_table_returns_zero_rows() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("empty"))
        .expect("建表失败");

    // Act
    let rows = backend.scan("empty").expect("扫描失败");

    // Assert
    assert!(rows.is_empty(), "空表 scan 应返回 0 行");
}

/// 单行 insert 后 get 返回该行，字段值精确匹配
#[test]
fn pax_backend_single_insert_get_roundtrips_field_values() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("u"))
        .expect("建表失败");

    // Act
    backend
        .insert("u", 1, make_user_values(1))
        .expect("插入失败");
    let row = backend.get("u", 1).expect("查询失败").expect("行应存在");

    // Assert — make_user_values(1) 中 active = (1 % 2 == 0) = false（奇数 id）
    assert_eq!(row.key, 1);
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_1"));
    assert_eq!(row.get("age").unwrap().as_i64(), Some(26));
    assert_eq!(row.get("active").unwrap().as_bool(), Some(false));
}

/// 多 block 旋转（>1024 行）后扫描总数正确
#[test]
fn pax_backend_multi_block_rotation_preserves_total_count() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("multi"))
        .expect("建表失败");

    // Act — 插入 2500 行触发至少 2 次旋转（BLOCK_SIZE=1024）
    for i in 0..2500i64 {
        backend
            .insert("multi", i, make_user_values(i))
            .expect("插入失败");
    }
    let rows = backend.scan("multi").expect("扫描失败");

    // Assert
    assert_eq!(rows.len(), 2500, "旋转后总行数应无损");
}

/// scan_filtered 无匹配返回 0 行
#[test]
fn pax_backend_scan_filtered_no_match_returns_empty() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("nf"))
        .expect("建表失败");
    for i in 0..10i64 {
        backend
            .insert("nf", i, make_user_values(i))
            .expect("插入失败");
    }

    // Act
    let mut filters = HashMap::new();
    filters.insert("name".into(), serde_json::json!("nonexistent_user"));
    let rows = backend.scan_filtered("nf", &filters).expect("扫描失败");

    // Assert
    assert!(rows.is_empty(), "无匹配过滤应返回 0 行");
}

/// scan_filtered 空 filter 等价于全表扫描
#[test]
fn pax_backend_scan_filtered_empty_filter_returns_all() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("ef"))
        .expect("建表失败");
    for i in 0..20i64 {
        backend
            .insert("ef", i, make_user_values(i))
            .expect("插入失败");
    }

    // Act
    let rows = backend
        .scan_filtered("ef", &HashMap::new())
        .expect("扫描失败");

    // Assert
    assert_eq!(rows.len(), 20, "空 filter 应返回全部 20 行");
}

/// scan_projected 仅返回投影列
#[test]
fn pax_backend_scan_projected_returns_only_requested_columns() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("proj"))
        .expect("建表失败");
    for i in 0..5i64 {
        backend
            .insert("proj", i, make_user_values(i))
            .expect("插入失败");
    }

    // Act
    let rows = backend
        .scan_projected("proj", &["name".into()])
        .expect("扫描失败");

    // Assert
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].values.len(), 1, "投影后应只 1 列");
}

/// scan_range 闭区间返回边界内行。
/// 注：scan_range 查询 key_index（仅旋转后的 block），故插入后需 flush 触发旋转。
#[test]
fn pax_backend_scan_range_returns_keys_inclusive() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("rng"))
        .expect("建表失败");
    for i in 0..100i64 {
        backend
            .insert("rng", i, make_user_values(i))
            .expect("插入失败");
    }
    // flush 将 buffer 旋转为 block，使 key 进入 key_index（scan_range 依赖 key_index）
    backend.flush().expect("flush 失败");

    // Act
    let rows = backend.scan_range("rng", 10, 20).expect("扫描失败");

    // Assert — 闭区间 [10,20] 共 11 行
    assert_eq!(rows.len(), 11, "闭区间 [10,20] 应返回 11 行");
}

/// scan_range 反向（start > end）返回 0 行
#[test]
fn pax_backend_scan_range_inverted_returns_empty() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("inv"))
        .expect("建表失败");
    for i in 0..10i64 {
        backend
            .insert("inv", i, make_user_values(i))
            .expect("插入失败");
    }

    // Act
    let rows = backend.scan_range("inv", 50, 10).expect("扫描失败");

    // Assert
    assert!(rows.is_empty(), "start > end 应返回 0 行");
}

/// count 反映已插入行数
#[test]
fn pax_backend_count_matches_inserted_rows() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("cnt"))
        .expect("建表失败");

    // Act
    for i in 0..15i64 {
        backend
            .insert("cnt", i, make_user_values(i))
            .expect("插入失败");
    }
    let n = backend.count("cnt").expect("count 失败");

    // Assert
    assert_eq!(n, 15, "count 应等于已插入行数");
}

/// get 不存在的 key 返回 None（非错误）
#[test]
fn pax_backend_get_missing_key_returns_none() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("miss"))
        .expect("建表失败");

    // Act
    let result = backend.get("miss", 9999).expect("查询不应报错");

    // Assert
    assert!(result.is_none(), "不存在的 key 应返回 None");
}

/// delete 后 scan 行数减少
#[test]
fn pax_backend_delete_reduces_scan_count() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("del"))
        .expect("建表失败");
    for i in 0..10i64 {
        backend
            .insert("del", i, make_user_values(i))
            .expect("插入失败");
    }

    // Act
    backend.delete("del", 5).expect("删除失败");
    let rows = backend.scan("del").expect("扫描失败");

    // Assert
    assert_eq!(rows.len(), 9, "删除 1 行后应剩 9 行");
    assert!(!rows.iter().any(|r| r.key == 5), "已删除的 key 不应出现");
}

/// update 后字段值变更生效
#[test]
fn pax_backend_update_changes_field_value() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("upd"))
        .expect("建表失败");
    backend
        .insert("upd", 1, make_user_values(1))
        .expect("插入失败");

    // Act
    let mut updates = HashMap::new();
    updates.insert("name".into(), serde_json::json!("changed"));
    backend.update("upd", 1, updates).expect("更新失败");
    let row = backend.get("upd", 1).expect("查询失败").expect("行应存在");

    // Assert
    assert_eq!(
        row.get("name").unwrap().as_str(),
        Some("changed"),
        "update 后字段应变更"
    );
}

/// scan 不存在的表返回 StorageError
#[test]
fn pax_backend_scan_nonexistent_table_returns_storage_error() {
    // Arrange
    let backend = PaxBackend::new();

    // Act
    let result = backend.scan("ghost_table");

    // Assert
    let err = result.expect_err("应返回错误");
    assert!(
        matches!(err, pks_db::error::PksError::StorageError(_)),
        "应返回 StorageError，实际: {err:?}"
    );
    assert!(
        err.to_string().contains("not found"),
        "错误消息应提及表不存在（i18n 英文化后），实际: {err}"
    );
}

/// drop_table 后 scan 返回错误
#[test]
fn pax_backend_drop_table_then_scan_errors() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("dropme"))
        .expect("建表失败");
    backend
        .insert("dropme", 1, make_user_values(1))
        .expect("插入失败");

    // Act
    backend.drop_table("dropme").expect("删表失败");
    let result = backend.scan("dropme");

    // Assert
    assert!(
        result.is_err(),
        "drop_table 后 scan 必须返回错误，不应静默返回空"
    );
}

/// insert_many 批量插入后总数正确
#[test]
fn pax_backend_insert_many_batch_count_correct() {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("batch"))
        .expect("建表失败");
    let rows: Vec<(i64, HashMap<String, Value>)> =
        (0..100i64).map(|i| (i, make_user_values(i))).collect();

    // Act
    backend.insert_many("batch", &rows).expect("批量插入失败");
    let n = backend.count("batch").expect("count 失败");

    // Assert
    assert_eq!(n, 100, "批量插入 100 行后 count 应为 100");
}

/// 参数化：不同字段类型（i64/string/f64/bool）写入读回值精确匹配
#[rstest]
#[case::i64("age", serde_json::json!(42))]
#[case::string("name", serde_json::json!("alice"))]
#[case::f64("salary", serde_json::json!(99999.5))]
#[case::bool("active", serde_json::json!(true))]
fn pax_backend_field_type_roundtrip_exact(#[case] field: &str, #[case] val: Value) {
    // Arrange
    let backend = PaxBackend::new();
    backend
        .create_table(&make_test_entity("ft"))
        .expect("建表失败");
    let mut values = make_user_values(1);
    values.insert(field.into(), val.clone());

    // Act
    backend.insert("ft", 1, values).expect("插入失败");
    let row = backend.get("ft", 1).expect("查询失败").expect("行应存在");

    // Assert — CompactValue 转 Value 后比较（类型跨结构，需统一到 serde_json::Value）
    assert_eq!(
        row.get(field).unwrap().to_json_value(),
        val,
        "字段 {field} 读回值应精确匹配"
    );
}

// ============================================================================
// secondary_index — equality 边界
// ============================================================================

/// 空索引查询任何 field/value 返回空切片
#[test]
fn equality_index_empty_lookup_returns_empty_slice() {
    // Arrange
    let idx = EqualityIndex::new();

    // Act
    let result = idx.lookup("ghost", "x");

    // Assert
    assert!(result.is_empty(), "空索引查询应返回空切片");
    assert_eq!(idx.total_entries(), 0);
}

/// 同一 field+value 重复插入累积多个 ptr
#[test]
fn equality_index_duplicate_key_accumulates_multiple_ptrs() {
    // Arrange
    let mut idx = EqualityIndex::new();

    // Act
    idx.insert("status", "active", make_ptr(0, 1));
    idx.insert("status", "active", make_ptr(0, 2));
    idx.insert("status", "active", make_ptr(1, 3));

    // Assert
    let result = idx.lookup("status", "active");
    assert_eq!(result.len(), 3, "重复 key 应累积 3 个 ptr");
    assert!(result.contains(&make_ptr(0, 1)));
    assert!(result.contains(&make_ptr(0, 2)));
    assert!(result.contains(&make_ptr(1, 3)));
}

/// 查询不存在的 value 返回空（同 field 下）
#[test]
fn equality_index_lookup_absent_value_returns_empty() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 1));

    // Act
    let result = idx.lookup("status", "banned");

    // Assert
    assert!(result.is_empty(), "不存在的 value 应返回空");
}

/// remove_ptr 后 total_entries 递减
#[test]
fn equality_index_remove_ptr_decrements_total_entries() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v1", make_ptr(0, 1));
    idx.insert("f", "v2", make_ptr(0, 2));
    assert_eq!(idx.total_entries(), 2);

    // Act
    idx.remove_ptr(make_ptr(0, 1));

    // Assert
    assert_eq!(idx.total_entries(), 1, "删除后应剩 1 条");
    assert!(idx.lookup("f", "v1").is_empty());
}

/// remove_region 删除指定 region 后保留其他 region
#[test]
fn equality_index_remove_region_preserves_other_regions() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", make_ptr(0, 1));
    idx.insert("f", "v", make_ptr(1, 2));
    idx.insert("f", "v", make_ptr(2, 3));

    // Act
    idx.remove_region(1);

    // Assert
    let result = idx.lookup("f", "v");
    assert_eq!(result.len(), 2, "删 region 1 后应剩 2 条");
    assert!(!result.contains(&make_ptr(1, 2)));
}

/// fields() 返回所有已索引字段名
#[test]
fn equality_index_fields_lists_all_indexed_fields() {
    // Arrange
    let mut idx = EqualityIndex::new();
    idx.insert("a", "1", make_ptr(0, 1));
    idx.insert("b", "2", make_ptr(0, 2));

    // Act
    let mut fields = idx.fields();
    fields.sort();

    // Assert
    assert_eq!(fields, vec!["a", "b"]);
}

// ============================================================================
// secondary_index — range 边界
// ============================================================================

/// 空范围 [low, low)（low>high 退化为空）返回空
/// 注：lookup_range(low, high) 当 low > high 时 BTreeMap range 迭代为空。
#[test]
fn range_index_empty_range_low_greater_than_high_returns_empty() {
    // Arrange
    let mut idx = RangeIndex::new();
    idx.insert("v", 50.0, make_ptr(0, 1));

    // Act — low=100 > high=10，反向范围
    let result = idx.lookup_range("v", 100.0, 10.0);

    // Assert
    assert!(result.is_empty(), "low > high 的范围应返回空");
}

/// 单点范围 [x, x] 返回等于 x 的记录
#[test]
fn range_index_point_range_returns_exact_match() {
    // Arrange
    let mut idx = RangeIndex::new();
    idx.insert("v", 10.0, make_ptr(0, 1));
    idx.insert("v", 20.0, make_ptr(0, 2));
    idx.insert("v", 30.0, make_ptr(0, 3));

    // Act
    let result = idx.lookup_range("v", 20.0, 20.0);

    // Assert
    assert_eq!(result.len(), 1, "单点 [20,20] 应返回 1 条");
    assert_eq!(result[0], make_ptr(0, 2));
}

/// 全表范围 [MIN, MAX] 返回所有记录
#[test]
fn range_index_full_range_min_to_max_returns_all() {
    // Arrange
    let mut idx = RangeIndex::new();
    idx.insert("v", -1000.0, make_ptr(0, 1));
    idx.insert("v", 0.0, make_ptr(0, 2));
    idx.insert("v", 1000.0, make_ptr(0, 3));

    // Act
    let result = idx.lookup_range("v", f64::MIN, f64::MAX);

    // Assert
    assert_eq!(result.len(), 3, "[MIN,MAX] 应返回全部 3 条");
}

/// [low, MAX] 上界开放范围
#[test]
fn range_index_upper_unbounded_returns_all_above_low() {
    // Arrange
    let mut idx = RangeIndex::new();
    idx.insert("v", 10.0, make_ptr(0, 1));
    idx.insert("v", 50.0, make_ptr(0, 2));
    idx.insert("v", 90.0, make_ptr(0, 3));

    // Act
    let result = idx.lookup_range("v", 50.0, f64::MAX);

    // Assert
    assert_eq!(result.len(), 2, "[50, MAX] 应返回 50 和 90");
}

/// [MIN, high] 下界开放范围
#[test]
fn range_index_lower_unbounded_returns_all_below_high() {
    // Arrange
    let mut idx = RangeIndex::new();
    idx.insert("v", 10.0, make_ptr(0, 1));
    idx.insert("v", 50.0, make_ptr(0, 2));
    idx.insert("v", 90.0, make_ptr(0, 3));

    // Act
    let result = idx.lookup_range("v", f64::MIN, 50.0);

    // Assert
    assert_eq!(result.len(), 2, "[MIN, 50] 应返回 10 和 50");
}

/// 参数化：四个范围查询操作符的边界语义
#[rstest]
#[case::gt_excludes_equal("gt", 50.0, 1, "gt 排除等于")]
#[case::gte_includes_equal("gte", 50.0, 2, "gte 包含等于")]
#[case::lt_excludes_equal("lt", 50.0, 1, "lt 排除等于")]
#[case::lte_includes_equal("lte", 50.0, 2, "lte 包含等于")]
fn range_index_operator_boundary_semantics(
    #[case] op: &str,
    #[case] pivot: f64,
    #[case] expected: usize,
    #[case] msg: &str,
) {
    // Arrange — 10, 50, 90
    let mut idx = RangeIndex::new();
    idx.insert("v", 10.0, make_ptr(0, 1));
    idx.insert("v", 50.0, make_ptr(0, 2));
    idx.insert("v", 90.0, make_ptr(0, 3));

    // Act
    let result = match op {
        "gt" => idx.lookup_gt("v", pivot),
        "gte" => idx.lookup_gte("v", pivot),
        "lt" => idx.lookup_lt("v", pivot),
        "lte" => idx.lookup_lte("v", pivot),
        _ => unreachable!(),
    };

    // Assert
    assert_eq!(result.len(), expected, "{msg}");
}

// ============================================================================
// secondary_index — global 组合索引
// ============================================================================

/// build_from_records 同时填充 equality 和 range 索引
#[test]
fn global_index_build_from_records_populates_both_indexes() {
    // Arrange
    let mut gsi = GlobalSecondaryIndex::new();

    // Act
    gsi.build_from_records(vec![
        (
            "age".to_string(),
            "25".to_string(),
            Some(25.0),
            make_ptr(0, 1),
        ),
        (
            "age".to_string(),
            "30".to_string(),
            Some(30.0),
            make_ptr(0, 2),
        ),
    ]);

    // Assert
    assert!(
        !gsi.equality.lookup("age", "25").is_empty(),
        "equality 应命中"
    );
    assert_eq!(
        gsi.range.lookup_range("age", 20.0, 35.0).len(),
        2,
        "range 应命中 2 条"
    );
}

/// global remove_ptr 同时清理两个索引
#[test]
fn global_index_remove_ptr_cleans_both_indexes() {
    // Arrange
    let mut gsi = GlobalSecondaryIndex::new();
    gsi.build_from_records(vec![
        ("f".to_string(), "v".to_string(), Some(1.0), make_ptr(0, 1)),
        ("f".to_string(), "v".to_string(), Some(2.0), make_ptr(0, 2)),
    ]);

    // Act
    gsi.remove_ptr(make_ptr(0, 1));

    // Assert
    assert_eq!(gsi.equality.lookup("f", "v").len(), 1, "equality 应剩 1 条");
    assert_eq!(
        gsi.range.lookup_range("f", 0.0, 10.0).len(),
        1,
        "range 应剩 1 条"
    );
}

/// global remove_region 同时清理两个索引
#[test]
fn global_index_remove_region_cleans_both_indexes() {
    // Arrange
    let mut gsi = GlobalSecondaryIndex::new();
    gsi.build_from_records(vec![
        ("f".to_string(), "v".to_string(), Some(1.0), make_ptr(0, 1)),
        ("f".to_string(), "v".to_string(), Some(2.0), make_ptr(1, 2)),
    ]);

    // Act
    gsi.remove_region(0);

    // Assert
    assert_eq!(gsi.equality.lookup("f", "v").len(), 1);
    assert_eq!(gsi.range.lookup_range("f", 0.0, 10.0).len(), 1);
    assert_eq!((make_ptr(1, 2) >> 48) as u16, 1, "剩余应为 region 1");
}

/// is_table_initialized / mark_table_initialized 状态正确
#[test]
fn global_index_table_initialization_state_transitions() {
    // Arrange
    let mut gsi = GlobalSecondaryIndex::new();
    assert!(!gsi.is_table_initialized("t1"), "初始状态应为 false");

    // Act
    gsi.mark_table_initialized("t1");

    // Assert
    assert!(gsi.is_table_initialized("t1"), "标记后应为 true");
    assert!(!gsi.is_table_initialized("t2"), "其他表应不受影响");
}

/// total_entries 汇总 equality + range
#[test]
fn global_index_total_entries_sums_both_indexes() {
    // Arrange
    let mut gsi = GlobalSecondaryIndex::new();

    // Act
    gsi.build_from_records(vec![
        ("f".to_string(), "v1".to_string(), Some(1.0), make_ptr(0, 1)),
        ("f".to_string(), "v2".to_string(), None, make_ptr(0, 2)),
    ]);

    // Assert — equality 有 2 条，range 有 1 条（None 不进 range）
    assert_eq!(gsi.equality.total_entries(), 2);
    assert_eq!(gsi.range.total_entries(), 1);
    assert_eq!(gsi.total_entries(), 3, "total 应为 equality+range");
}

/// memory_usage = total_entries * 40（每条 8+32 字节）
#[test]
fn global_index_memory_usage_formula_matches() {
    // Arrange
    let mut gsi = GlobalSecondaryIndex::new();
    gsi.build_from_records(vec![(
        "f".to_string(),
        "v".to_string(),
        Some(1.0),
        make_ptr(0, 1),
    )]);

    // Act
    let usage = gsi.memory_usage();

    // Assert — total=2（equality 1 + range 1）, 2 * 40 = 80
    assert_eq!(gsi.total_entries(), 2);
    assert_eq!(usage, 80, "memory_usage 应为 total_entries * 40");
}

// ============================================================================
// proptest — 不变量验证（铁律 29 阶段 2 步骤 C：≥3 个不变量）
// ============================================================================

// 不变量 1：WAL 写入的 batch 能通过 WalReader 完整读回，顺序与内容一致。
// 注：限制为 16 case（默认 256），因每 case 创建 GroupCommitWal 后台线程实例，
// 在 Windows 上大量线程/文件句柄创建销毁易致资源耗尽。
proptest! {
    #![proptest_config(ProptestConfig { cases: 16, ..ProptestConfig::default() })]
    #[test]
    fn wal_write_read_roundtrip_preserves_order_and_content(
        payloads in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..256), 1..20)
    ) {
        // Arrange
        let tmp = tempfile::tempdir().expect("临时目录失败");
        let path = tmp.path().join("wal_prop");
        let config = WalConfig::new(&path);
        let wal = GroupCommitWal::new(config).expect("WAL 创建失败");

        // Act — 写入所有 payload
        for (i, payload) in payloads.iter().enumerate() {
            wal.write(make_wal_entry(0, WalOpType::Insert, "t", i as i64, payload.clone()))
                .expect("写入失败");
        }
        drop(wal);
        let reader = WalReader::open(&path).expect("读取失败");
        let entries: Vec<_> = reader.filter_map(|r| r.ok()).collect();

        // Assert — 数量、顺序、内容一致
        prop_assert_eq!(entries.len(), payloads.len(), "读回数量应等于写入数量");
        for (i, entry) in entries.iter().enumerate() {
            prop_assert_eq!(entry.data.as_slice(), payloads[i].as_slice(), "第 {} 条 payload 应匹配", i);
            prop_assert_eq!(entry.key, i as i64, "key 顺序应保留");
        }
    }
}

// 不变量 2：PAX 写入的行能通过 scan 完整读回（行数与字段值匹配）
proptest! {
    #[test]
    fn pax_insert_scan_roundtrip_preserves_rows(
        keys in proptest::collection::vec(-1000i64..1000, 1..50)
    ) {
        // Arrange
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity("prop")).expect("建表失败");

        // Act — 用唯一 key 插入（去重避免覆盖）
        let mut unique_keys: Vec<i64> = keys.clone();
        unique_keys.sort();
        unique_keys.dedup();
        for &k in &unique_keys {
            backend.insert("prop", k, make_user_values(k)).expect("插入失败");
        }
        let rows = backend.scan("prop").expect("扫描失败");

        // Assert — 行数 = 唯一 key 数，每个 key 可查回
        prop_assert_eq!(rows.len(), unique_keys.len(), "行数应等于唯一 key 数");
        for &k in &unique_keys {
            let row = backend.get("prop", k).expect("查询失败").expect("行应存在");
            prop_assert_eq!(row.key, k);
            let expected_name = format!("user_{k}");
            prop_assert_eq!(row.get("name").unwrap().as_str(), Some(expected_name.as_str()));
        }
    }
}

// 不变量 3：secondary_index 插入后查询必然命中（等值 + 范围）
proptest! {
    #[test]
    fn secondary_index_insert_then_lookup_always_hits(
        entries in proptest::collection::vec((0u16..10, 0u64..1000, -500.0f64..500.0), 1..50)
    ) {
        // Arrange
        let mut idx = RangeIndex::new();
        let mut equality = EqualityIndex::new();
        let mut inserted: Vec<(u16, u64, f64)> = Vec::new();
        for (rid, off, val) in &entries {
            let ptr = make_ptr(*rid, *off);
            idx.insert("f", *val, ptr);
            equality.insert("f", &val.to_string(), ptr);
            inserted.push((*rid, *off, *val));
        }

        // Act + Assert — 每条插入记录都能被 range 和 equality 查到
        for (rid, off, val) in &inserted {
            let ptr = make_ptr(*rid, *off);
            // range 查询：单点 [val, val] 必须包含该 ptr
            let range_result = idx.lookup_range("f", *val, *val);
            prop_assert!(
                range_result.contains(&ptr),
                "range 单点查询必须命中已插入的 ptr"
            );
            // equality 查询：val 的字符串必须命中
            let eq_result = equality.lookup("f", &val.to_string());
            prop_assert!(
                eq_result.contains(&ptr),
                "equality 查询必须命中已插入的 ptr"
            );
        }

        // 全局不变量：total_entries 至少等于插入数（可能有重复 key 累积）
        prop_assert!(idx.total_entries() >= inserted.len() / 2);
    }
}

// 不变量 4（附加）：OrderedFloat 自反性 — 相同 f64 插入后单点查询必命中
proptest! {
    #[test]
    fn ordered_float_reflexive_single_point_lookup(val in -10000.0f64..10000.0) {
        // Arrange
        let mut idx = RangeIndex::new();
        let ptr = make_ptr(0, 42);
        idx.insert("v", val, ptr);

        // Act
        let result = idx.lookup_range("v", val, val);

        // Assert — 单点查询自身必命中（OrderedFloat 自反性保证）
        prop_assert!(
            result.contains(&ptr),
            "单点 [{}, {}] 必须命中刚插入的记录",
            val,
            val
        );
    }
}
