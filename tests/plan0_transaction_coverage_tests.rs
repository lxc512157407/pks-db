//! Plan 0 S0.12 补测：事务 / WAL 模块审核者补充场景覆盖（P0/P1）。
//!
//! 本文件针对 `docs/test-scenarios/transaction.md` 中"审核者补充场景（待补测）"
//! 的 P0 优先级项补测，聚焦 WAL replay 一致性、损坏检测错误路径与空事务边界。
//! 与已有 `plan0_txn_coverage_tests.rs` 互补（后者覆盖 TXN-06/WAL-19/WAL-20/WAL-22
//! op=99/WAL-24）；本文件覆盖：
//! - 补充场景 #4 (P0)：WAL replay 后逐字段一致（含 Update/Delete/Commit/Checkpoint）
//! - 补充场景 #7 (P0)：invalid op type（0/6/255）→ InvalidData 而非 panic
//! - 补充场景 #9 (P0)：checksum 篡改检测 + 合法记录不误报
//! - 补充场景 #10 (P0)：WAL 截断三级错误（record/field/partial-length）不死循环
//! - 补充场景 #16 (P0)：空事务边界（begin 后立即 commit/rollback 零修改）
//!
//! 参考：铁律 17（AAA 三段式 + 行为描述命名 + 精确断言）、铁律 23（功能保全）。

use pks_db::entity::EntityDef;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::storage::wal::{GroupCommitWal, WalConfig, WalEntry, WalOpType, WalReader};
use std::io::ErrorKind;
use std::time::Duration;

// ============================================================================
// 辅助函数 / 类型
// ============================================================================

/// 测试用 WAL 记录规格，供 encode_record 构造原始字节流。
struct RecordSpec {
    op_byte: u8,
    table: &'static str,
    key: i64,
    data: Vec<u8>,
}

/// 按 WAL 物理格式编码一条完整记录（含正确 CRC32 checksum）。
/// ARIES 布局：record_len(4) + lsn(8) + txn_id(8) + prev_lsn(8) + op(1)
///   + table_len(2) + table(N) + key(8) + data_len(4) + data(N) + checksum(4)
fn encode_record(spec: &RecordSpec) -> Vec<u8> {
    let table_bytes = spec.table.as_bytes();
    let record_len: u32 =
        8 + 8 + 8 + 1 + 2 + table_bytes.len() as u32 + 8 + 4 + spec.data.len() as u32 + 4;
    // 全字段 checksum（lsn=1, txn_id=prev_lsn=0；CRC-32/ISO-HDLC 单次拼接 == crc32fast 流式）
    let mut cksum_input = Vec::new();
    cksum_input.extend_from_slice(&1u64.to_le_bytes()); // lsn=1
    cksum_input.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    cksum_input.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    cksum_input.push(spec.op_byte);
    cksum_input.extend_from_slice(table_bytes);
    cksum_input.extend_from_slice(&spec.key.to_le_bytes());
    cksum_input.extend_from_slice(&spec.data);
    let checksum = crc32(&cksum_input);

///            + table_len(2) + table(N) + key(8) + data_len(4) + data(N) + checksum(4)
fn encode_record(spec: &RecordSpec) -> Vec<u8> {
    let table_bytes = spec.table.as_bytes();
    let record_len: u32 = 8 + 8 + 8 + 1 + 2 + table_bytes.len() as u32 + 8 + 4 + spec.data.len() as u32 + 4;
    // crc32fast checksum 覆盖所有字段（与 writer/reader 一致）
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&1u64.to_le_bytes()); // lsn
    hasher.update(&0u64.to_le_bytes()); // txn_id
    hasher.update(&0u64.to_le_bytes()); // prev_lsn
    hasher.update(&[spec.op_byte]);
    hasher.update(table_bytes);
    hasher.update(&spec.key.to_le_bytes());
    hasher.update(&spec.data);
    let checksum = hasher.finalize();
    let mut buf = Vec::with_capacity(4 + record_len as usize);
    buf.extend_from_slice(&record_len.to_le_bytes());
    buf.extend_from_slice(&1u64.to_le_bytes()); // 固定 lsn=1（解码测试不依赖具体值）
    buf.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    buf.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    buf.push(spec.op_byte);
    buf.extend_from_slice(&(table_bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(table_bytes);
    buf.extend_from_slice(&spec.key.to_le_bytes());
    buf.extend_from_slice(&(spec.data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&spec.data);
    buf.extend_from_slice(&checksum.to_le_bytes());
    buf
}

/// 创建内存 BitcaskBackend 并注册指定表名（事务边界测试用）。
fn make_backend(table: &str) -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    backend
        .create_table(&EntityDef {
            table_name: table.into(),
            ..Default::default()
        })
        .expect("create_table 失败");
    backend
}

// ============================================================================
// 补充场景 #4 (P0)：WAL replay 后数据与内存逐字段一致
// 关联功能点: WAL-01、WAL-02、WAL-18
// ============================================================================

/// 写入覆盖全部 5 种 op_type 的 WAL 记录，drop 刷盘后用 WalReader 重开，
/// 逐条断言 lsn/op_type/table/key/data 与写入时完全一致。
#[test]
fn wal_replay_round_trip_preserves_all_op_types() {
    // Arrange — 构造覆盖 Insert/Update/Delete/Commit/Checkpoint 的 5 条记录
    let temp = tempfile::tempdir().expect("tempdir 创建失败");
    let path = temp.path().join("replay_wal");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).expect("WAL 创建失败");

    let cases: [(WalOpType, i64, Vec<u8>); 5] = [
        (WalOpType::Insert, 1, b"insert_data".to_vec()),
        (WalOpType::Update, 2, b"update_data".to_vec()),
        (WalOpType::Delete, 3, b"delete_data".to_vec()),
        (WalOpType::Commit, 4, Vec::new()),
        (WalOpType::Checkpoint, 5, Vec::new()),
    ];
    let mut expected: Vec<(WalOpType, u64, i64, Vec<u8>)> = Vec::new();
    for (op, key, data) in &cases {
        let entry = WalEntry::new(0, 0, 0, *op, "replay_tbl".to_string(), *key, data.clone());
        let entry = WalEntry::new(
            0, 0, 0,
            *op,
            "replay_tbl".to_string(),
            *key,
            data.clone(),
        );
        // write 内部会覆盖 lsn/checksum，返回真实分配的 lsn
        let lsn = wal.write(entry).expect("WAL 写入失败");
        expected.push((*op, lsn, *key, data.clone()));
    }
    drop(wal);
    std::thread::sleep(Duration::from_millis(100));

    // Act — 重新打开 WAL 文件并迭代
    let reader = WalReader::open(&path).expect("WAL 文件应存在且可读");
    let read_back: Vec<_> = reader.filter_map(|r| r.ok()).collect();

    // Assert — 条数一致 + 逐字段精确比对
    assert_eq!(read_back.len(), expected.len(), "应读回全部 5 条记录");
    for (i, entry) in read_back.iter().enumerate() {
        let (op, lsn, key, data) = &expected[i];
        assert_eq!(entry.op_type, *op, "第 {} 条 op_type 不一致", i);
        assert_eq!(entry.lsn, *lsn, "第 {} 条 lsn 不一致", i);
        assert_eq!(entry.table, "replay_tbl", "第 {} 条 table 不一致", i);
        assert_eq!(entry.key, *key, "第 {} 条 key 不一致", i);
        assert_eq!(entry.data, *data, "第 {} 条 data 不一致", i);
    }
}

// ============================================================================
// 补充场景 #7 (P0)：invalid op type 路径 → InvalidData 而非 panic
// 关联功能点: WAL-02、WAL-22
// 注：plan0_txn_coverage_tests.rs 已覆盖 op=99；此处补测边界值 0/6/255。
// ============================================================================

/// 用非法 op type（8=刚超 ARIES 上界 7、255=u8 上界）构造记录，
/// WalReader 应返回 InvalidData 错误而非 panic 或静默跳过。
/// 注：W13 后合法范围为 0..=7（Begin/Insert/Update/Delete/Commit/Checkpoint/CLR/Abort）。
/// 用非法 op type（8=刚超上界、255=u8 上界）构造记录，
/// WalReader 应返回 InvalidData 错误而非 panic 或静默跳过。
/// 注：op=0 (Begin) 和 op=6 (CLR) 现在是合法的（ARIES 扩展），所以用 8 和 255 测试。
#[test]
fn wal_invalid_op_type_boundaries_return_invalid_data() {
    for &bad_op in &[8u8, 255u8] {
        // Arrange — 构造 op_byte 非法的完整记录（checksum 仍正确）
        let buf = encode_record(&RecordSpec {
            op_byte: bad_op,
            table: "t1",
            key: 42,
            data: b"v".to_vec(),
        });

        // Act — 用 WalReader 迭代
        let results: Vec<_> = WalReader::from_bytes(buf).collect();

        // Assert — 恰好 1 条结果且为 InvalidData
        assert_eq!(results.len(), 1, "op={} 应恰好产生 1 条结果", bad_op);
        match &results[0] {
            Err(e) => assert_eq!(
                e.kind(),
                ErrorKind::InvalidData,
                "op={} 应返回 InvalidData，实际: {:?}",
                bad_op,
                e
            ),
            Ok(_) => panic!("op={} 为非法值，应返回错误而非解析成功", bad_op),
        }
    }
}

// ============================================================================
// 补充场景 #9 (P0)：checksum 篡改检测 + 合法记录不误报
// 关联功能点: WAL-14、WAL-23
// ============================================================================

/// 篡改 data 字段某字节（length 不变），WalReader 应通过 CRC32 校验检测到不匹配，
/// 返回 InvalidData（"checksum mismatch"）。
#[test]
fn wal_checksum_tamper_detected_on_read() {
    // Arrange — 编码合法记录后翻转首个 data 字节
    let mut buf = encode_record(&RecordSpec {
        op_byte: 1,
        table: "t1",
        key: 7,
        data: b"hello".to_vec(),
    });
    // ARIES: data 起始偏移 = record_len(4) + lsn(8) + txn_id(8) + prev_lsn(8)
    //   + op(1) + table_len(2) + "t1"(2) + key(8) + data_len(4)
    // data 起始偏移 = record_len(4) + lsn(8) + txn_id(8) + prev_lsn(8) + op(1) + table_len(2) + "t1"(2) + key(8) + data_len(4)
    let data_start = 4 + 8 + 8 + 8 + 1 + 2 + "t1".len() + 8 + 4;
    buf[data_start] ^= 0xFF; // 篡改首个 data 字节，record_len 与字段长度均不变

    // Act
    let results: Vec<_> = WalReader::from_bytes(buf).collect();

    // Assert — 应检测到 checksum 不匹配
    assert_eq!(results.len(), 1, "应恰好产生 1 条结果");
    match &results[0] {
        Err(e) => {
            assert_eq!(e.kind(), ErrorKind::InvalidData, "应为 InvalidData");
            assert!(
                e.to_string().contains("checksum"),
                "错误信息应提及 checksum，实际: {}",
                e
            );
        }
        Ok(_) => panic!("data 被篡改应被 checksum 检测到，不应解析成功"),
    }
}

/// 验证合法记录（checksum 正确）能被正常解析，防止校验逻辑误报。
#[test]
fn wal_valid_record_checksum_passes_without_false_positive() {
    // Arrange — 构造 checksum 正确的合法记录
    let buf = encode_record(&RecordSpec {
        op_byte: 2, // Update
        table: "t1",
        key: 7,
        data: b"hello".to_vec(),
    });

    // Act
    let results: Vec<_> = WalReader::from_bytes(buf).collect();

    // Assert — 应成功解析且字段正确
    assert_eq!(results.len(), 1, "合法记录应恰好产生 1 条结果");
    let entry = results[0]
        .as_ref()
        .expect("合法记录应解析成功，不应误报 checksum 错误");
    assert_eq!(entry.op_type, WalOpType::Update);
    assert_eq!(entry.key, 7);
    assert_eq!(entry.data, b"hello");
}

// ============================================================================
// 补充场景 #10 (P0)：WAL 截断记录三级错误，pos 推进不死循环
// 关联功能点: WAL-21、WAL-18
// ============================================================================

/// record_len 声明的长度超过剩余数据 → UnexpectedEof（"record truncated"），
/// 且迭代器在错误后终止，不死循环。
#[test]
fn wal_record_truncated_returns_unexpected_eof_and_terminates() {
    // Arrange — record_len=1000 但缓冲区只有 4 字节长度字段本身
    let buf = {
        let mut b = Vec::new();
        b.extend_from_slice(&1000u32.to_le_bytes());
        b
    };

    // Act — 反复迭代直到返回 None（验证不死循环）
    let mut reader = WalReader::from_bytes(buf);
    let first = reader.next();
    let second = reader.next();

    // Assert — 第一条为 UnexpectedEof，第二条为 None（终止）
    match first {
        Some(Err(e)) => {
            assert_eq!(
                e.kind(),
                ErrorKind::UnexpectedEof,
                "record 截断应为 UnexpectedEof"
            );
            assert!(
                e.to_string().contains("record truncated"),
                "错误信息应含 'record truncated'，实际: {}",
                e
            );
        }
        other => panic!("record 截断应返回错误，实际: {:?}", other),
    }
    assert!(second.is_none(), "错误后迭代器应终止，不死循环");
}

/// record_len 与剩余长度匹配，但内部 table_len 字段越界 → UnexpectedEof
/// （"table string truncated"），且 pos 推进至 end 后终止。
#[test]
fn wal_field_truncated_returns_unexpected_eof_and_advances() {
    // Arrange — 构造 record_len=27 的 body：lsn(8)+txn_id(8)+prev_lsn(8)+op(1)+table_len_field(2)=27，
    // 但 table_len 值=50（实际无 table 字符串跟在后面）
    let mut buf = Vec::new();
    buf.extend_from_slice(&27u32.to_le_bytes()); // record_len = 27（与 body 等长）
    buf.extend_from_slice(&1u64.to_le_bytes()); // lsn
    buf.extend_from_slice(&0u64.to_le_bytes()); // txn_id
    buf.extend_from_slice(&0u64.to_le_bytes()); // prev_lsn
    buf.push(1u8); // op = Insert（合法）
    buf.extend_from_slice(&50u16.to_le_bytes()); // table_len=50（撒谎，无后续字节）

    // Act
    let mut reader = WalReader::from_bytes(buf);
    let first = reader.next();
    let second = reader.next();

    // Assert — 字段越界为 UnexpectedEof 且含 "truncated"，随后终止
    match first {
        Some(Err(e)) => {
            assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
            assert!(
                e.to_string().contains("truncated"),
                "字段截断错误应含 'truncated'，实际: {}",
                e
            );
        }
        other => panic!("字段越界应返回错误，实际: {:?}", other),
    }
    assert!(second.is_none(), "pos 推进至 end 后应终止，不死循环");
}

/// 尾部残留不足 4 字节的 record_len → 迭代器静默终止（返回 None），
/// 既不 panic 也不进入死循环，符合优雅关闭语义。
#[test]
fn wal_partial_trailing_length_terminates_cleanly() {
    // Arrange — 仅 2 字节，不足以构成 record_len 字段
    let buf = vec![0xABu8, 0xCD];

    // Act
    let mut reader = WalReader::from_bytes(buf);
    let first = reader.next();
    let second = reader.next();

    // Assert — 直接返回 None（clean end），无错误、无 panic
    // WalEntry/io::Error 未实现 PartialEq，无法 assert_eq!(..., None)，改用 .is_none()
    assert!(first.is_none(), "不足 4 字节的尾部应被当作正常结束");
    assert!(second.is_none(), "迭代器应保持终止，不死循环");
}

// ============================================================================
// 补充场景 #16 (P0)：空事务边界（begin 后立即 commit/rollback 零修改）
// 关联功能点: TXN-01、TXN-02、TXN-03、TXN-08
// ============================================================================

/// begin 后立即 commit（snapshot 为空、零修改）应成功，且状态正确迁移到 Committed
/// （间接验证：再次 commit 因状态非 Active 返回错误）。
#[test]
fn empty_transaction_commit_succeeds_with_zero_modifications() {
    // Arrange — 开启事务但不做任何 insert/update/delete
    let backend = make_backend("empty_commit_tbl");
    backend.begin("tx_empty").expect("begin 失败");

    // Act — 立即 commit（空快照）
    let result = backend.commit("tx_empty");

    // Assert — 空 commit 应成功
    assert!(
        result.is_ok(),
        "空事务 commit 应成功，实际: {:?}",
        result.err()
    );
    // 状态应已迁移为 Committed：再次 commit 必须失败
    let second = backend.commit("tx_empty");
    assert!(
        second.is_err(),
        "已提交事务再次 commit 应失败（证明状态已迁移），实际: {:?}",
        second
    );
}

/// begin 后立即 rollback（snapshot 为空、零修改）应成功，无副作用。
#[test]
fn empty_transaction_rollback_succeeds_with_empty_snapshot() {
    // Arrange
    let backend = make_backend("empty_rb_tbl");
    backend.begin("tx_rb").expect("begin 失败");

    // Act — 立即 rollback（空快照，恢复循环不执行）
    let result = backend.rollback("tx_rb");

    // Assert — 空 rollback 应成功，且状态迁移（再次操作失败）
    assert!(
        result.is_ok(),
        "空事务 rollback 应成功，实际: {:?}",
        result.err()
    );
    assert!(
        backend.rollback("tx_rb").is_err(),
        "已回滚事务再次 rollback 应失败（证明状态已迁移）"
    );
}
