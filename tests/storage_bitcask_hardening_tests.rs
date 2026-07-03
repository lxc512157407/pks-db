//! Bitcask 存储模块铁律 29 阶段 2 深度加固测试
//!
//! 聚焦五大领域，通过 proptest 属性测试 + 边界测试 + 错误路径测试
//! 验证数据完整性和崩溃恢复健壮性：
//! 1. format 编解码 roundtrip 不变量（proptest ≥3）
//! 2. journal 崩溃恢复语义（截断/空/多条排序）
//! 3. index 原子性与一致性（hash/direct/slot 冲突）
//! 4. region 边界（zone_map 包含/排除、sorted_index 重复值）
//! 5. vlog segment 边界（append/read roundtrip、分离阈值）

use pks_db::storage::bitcask::format::{
    FRAME_OVERHEAD, decode_record, encode_frame, encode_insert_payload, encode_remove_payload,
    read_frame, Record,
};
use pks_db::storage::bitcask::index::{DirectIndex, Index, ReplaceResult, hash_key};
use pks_db::storage::bitcask::journal::{Journal, SyncPolicy};
use pks_db::storage::bitcask::region::{
    FieldRange, FieldZoneMap, RegionManager, RegionState, SortedFieldIndex,
};
use pks_db::storage::bitcask::vlog::{SEPARATION_THRESHOLD, VLogManager, VLogRef};

use proptest::prelude::*;
use std::collections::HashMap;
use std::io::Cursor;

// ════════════════════════════════════════════════════════════════════════
// 第一部分：format 编解码 roundtrip 不变量
// ════════════════════════════════════════════════════════════════════════

proptest! {
    /// Insert payload 编码后解码，所有字段（ns_id/key/value/expires_at/encrypted）必须往返一致。
    /// 覆盖随机字节 value、各种 key 长度、加密/非加密两种模式。
    #[test]
    fn insert_payload_roundtrip_preserves_all_fields(
        ns_id in 0u16..=5000,
        key in prop::collection::vec(0u8..=255, 0..200),
        value in prop::collection::vec(0u8..=255, 0..512),
        expires_at in any::<u64>(),
        encrypted in any::<bool>(),
    ) {
        // Act
        let payload = encode_insert_payload(ns_id, &key, &value, expires_at, encrypted)
            .expect("合法参数编码不应失败");
        let record = decode_record(&payload).expect("合法 payload 解码不应失败");

        // Assert — 逐字段精确比对
        match record {
            Record::Insert {
                ns_id: dec_ns,
                key: dec_key,
                value: dec_value,
                expires_at: dec_exp,
                encrypted: dec_enc,
            } => {
                prop_assert_eq!(dec_ns, ns_id, "ns_id 往返不一致");
                prop_assert_eq!(dec_key, key.as_slice(), "key 往返不一致");
                prop_assert_eq!(dec_value, value.as_slice(), "value 往返不一致");
                prop_assert_eq!(dec_exp, expires_at, "expires_at 往返不一致");
                prop_assert_eq!(dec_enc, encrypted, "encrypted 标志往返不一致");
            }
            other => prop_assert!(false, "期望 Insert，实际 {:?}", other),
        }
    }

    /// Remove payload 编码后解码，ns_id 和 key 必须往返一致。
    /// Remove 不携带 value/expires_at，布局更紧凑。
    #[test]
    fn remove_payload_roundtrip_preserves_ns_and_key(
        ns_id in 0u16..=5000,
        key in prop::collection::vec(0u8..=255, 0..200),
    ) {
        let payload =
            encode_remove_payload(ns_id, &key).expect("合法参数编码不应失败");
        let record = decode_record(&payload).expect("合法 payload 解码不应失败");

        match record {
            Record::Remove {
                ns_id: dec_ns,
                key: dec_key,
            } => {
                prop_assert_eq!(dec_ns, ns_id, "Remove ns_id 往返不一致");
                prop_assert_eq!(dec_key, key.as_slice(), "Remove key 往返不一致");
            }
            other => prop_assert!(false, "期望 Remove，实际 {:?}", other),
        }
    }

    /// 帧级 roundtrip：encode_frame → read_frame，payload 字节必须完全一致。
    /// 验证帧头 MAGIC/payload_len 和 CRC 校验链路的完整性。
    #[test]
    fn frame_encode_read_roundtrip_preserves_payload(
        payload in prop::collection::vec(0u8..=255, 0..1024),
    ) {
        // 编码为完整帧
        let mut buf = Vec::new();
        encode_frame(&mut buf, &payload).expect("帧编码失败");

        // 通过 read_frame 解码
        let mut cursor = Cursor::new(&buf);
        let mut offset = 0u64;
        let result = read_frame(&mut cursor, &mut offset).expect("帧读取不应失败");

        let (decoded_payload, payload_offset) =
            result.expect("非空输入应返回 Some");
        prop_assert_eq!(
            decoded_payload, payload,
            "帧 roundtrip payload 不一致"
        );
        // payload_offset 应等于 FRAME_HEADER_SIZE（紧接帧头之后）
        prop_assert_eq!(
            payload_offset,
            8,
            "payload_offset 应为帧头大小 8"
        );
    }
}

/// 空 value 的 Insert 编码后解码，value 字段应为空切片（边界：零长度 value）
#[test]
fn insert_payload_empty_value_decodes_to_empty_slice() {
    // Arrange
    let payload =
        encode_insert_payload(42, b"empty_val_key", b"", 0, false).expect("编码失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert
    match record {
        Record::Insert { value, .. } => {
            assert!(value.is_empty(), "空 value 编解码后必须仍为空切片");
        }
        other => panic!("期望 Insert，实际 {:?}", other),
    }
}

/// 全 0xFF value 的 Insert 编解码 roundtrip（边界：全 1 字节模式，排除符号位干扰）
#[test]
fn insert_payload_all_0xff_value_roundtrip() {
    // Arrange — 256 字节全 0xFF，测试是否有符号扩展或截断问题
    let value = vec![0xFFu8; 256];
    let payload =
        encode_insert_payload(1, b"xff_key", &value, u64::MAX, false).expect("编码失败");

    // Act
    let record = decode_record(&payload).expect("解码失败");

    // Assert
    match record {
        Record::Insert {
            value: dec_value,
            expires_at,
            ..
        } => {
            assert_eq!(dec_value, value.as_slice(), "全 0xFF value 往返不一致");
            assert_eq!(expires_at, u64::MAX, "expires_at=u64::MAX 往返不一致");
        }
        other => panic!("期望 Insert，实际 {:?}", other),
    }
}

/// decode_record 对空 payload 必须返回 InvalidData 错误（错误路径）
#[test]
fn decode_record_empty_payload_returns_invalid_data() {
    // Act
    let result = decode_record(&[]);

    // Assert
    let err = result.expect_err("空 payload 应返回错误");
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::InvalidData,
        "错误类型应为 InvalidData"
    );
}

/// read_frame 遇到错误 MAGIC 时返回 InvalidData（错误路径：帧头损坏）
#[test]
fn read_frame_bad_magic_returns_invalid_data() {
    // Arrange — 构造 8 字节 header，magic 不等于 MAGIC
    let bad_header: Vec<u8> = vec![0xFF; 8];
    let mut cursor = Cursor::new(&bad_header);
    let mut offset = 0u64;

    // Act
    let result = read_frame(&mut cursor, &mut offset);

    // Assert
    let err = result.expect_err("错误 magic 应返回错误");
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::InvalidData,
        "错误 magic 错误类型应为 InvalidData"
    );
    assert!(
        err.to_string().contains("bad magic"),
        "错误消息应包含 'bad magic'，实际：{err}"
    );
}

/// read_frame 遇到 CRC 不匹配时返回 InvalidData（错误路径：数据损坏）
#[test]
fn read_frame_corrupted_crc_returns_invalid_data() {
    // Arrange — 编码合法帧，然后翻转 CRC 最后一字节
    let mut buf = Vec::new();
    encode_frame(&mut buf, b"payload_data").expect("帧编码失败");
    let crc_pos = buf.len() - 1;
    buf[crc_pos] ^= 0xFF; // 破坏 CRC

    let mut cursor = Cursor::new(&buf);
    let mut offset = 0u64;

    // Act
    let result = read_frame(&mut cursor, &mut offset);

    // Assert
    let err = result.expect_err("CRC 不匹配应返回错误");
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::InvalidData,
        "CRC 错误类型应为 InvalidData"
    );
    assert!(
        err.to_string().contains("crc mismatch"),
        "错误消息应包含 'crc mismatch'，实际：{err}"
    );
}

// ════════════════════════════════════════════════════════════════════════
// 第二部分：journal 崩溃恢复语义
// ════════════════════════════════════════════════════════════════════════

/// recovery_scan 对空 journal 返回空列表（边界：零数据）
#[test]
fn journal_recovery_scan_empty_returns_empty() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty.journal");

    // Act
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("打开 journal 失败");
    let records = journal.recovery_scan().expect("扫描不应失败");

    // Assert
    assert!(records.is_empty(), "空 journal 应返回空记录列表");
}

/// recovery_scan 对单条完整记录返回正确 payload（正常路径）
#[test]
fn journal_recovery_scan_single_frame() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("single.journal");
    let journal = Journal::open(&path, SyncPolicy::WriteThrough).expect("打开 journal 失败");

    let payload =
        encode_insert_payload(7, b"recovery_key", b"recovery_val", 12345, false)
            .expect("编码失败");
    let expected_offset = journal
        .append(&payload)
        .expect("写入失败");
    journal.sync().expect("sync 失败");
    drop(journal);

    // Act — 重新打开并扫描
    let journal2 = Journal::open(&path, SyncPolicy::OnFlush).expect("重新打开失败");
    let records = journal2.recovery_scan().expect("扫描失败");

    // Assert
    assert_eq!(records.len(), 1, "应恢复 1 条记录");
    assert_eq!(records[0].0, payload, "恢复的 payload 必须与写入一致");
    assert_eq!(records[0].1, expected_offset, "payload_offset 必须与写入时一致");
}

/// recovery_scan 对多条记录按文件顺序返回（正常路径 + 排序语义）
#[test]
fn journal_recovery_scan_multiple_frames_ordered() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("multi.journal");
    let journal = Journal::open(&path, SyncPolicy::WriteThrough).expect("打开 journal 失败");

    let payloads: Vec<Vec<u8>> = (0..5)
        .map(|i| {
            encode_insert_payload(
                1,
                format!("key_{i}").as_bytes(),
                format!("val_{i}").as_bytes(),
                i as u64,
                false,
            )
            .expect("编码失败")
        })
        .collect();

    let mut expected_offsets = Vec::new();
    for p in &payloads {
        expected_offsets.push(journal.append(p).expect("写入失败"));
    }
    journal.sync().expect("sync 失败");
    drop(journal);

    // Act
    let journal2 = Journal::open(&path, SyncPolicy::OnFlush).expect("重新打开失败");
    let records = journal2.recovery_scan().expect("扫描失败");

    // Assert — 数量、内容、顺序全部一致
    assert_eq!(records.len(), 5, "应恢复 5 条记录");
    for (i, (payload, offset)) in records.iter().enumerate() {
        assert_eq!(payload, &payloads[i], "第 {i} 条 payload 内容不一致");
        assert_eq!(*offset, expected_offsets[i], "第 {i} 条 offset 不一致");
    }
    // 验证 offset 单调递增
    for i in 1..records.len() {
        assert!(
            records[i].1 > records[i - 1].1,
            "offset 应单调递增，第 {i} 条违反"
        );
    }
}

/// recovery_scan 遇到截断的尾部帧时，跳过不完整记录只返回有效部分（崩溃恢复核心语义）
#[test]
fn journal_recovery_scan_skips_truncated_tail() {
    // Arrange — 写入 3 条完整记录
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("truncated.journal");
    let journal = Journal::open(&path, SyncPolicy::WriteThrough).expect("打开 journal 失败");

    let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false).expect("编码失败");
    let p2 = encode_insert_payload(1, b"k2", b"v2", 0, false).expect("编码失败");
    let p3 = encode_insert_payload(1, b"k3", b"v3", 0, false).expect("编码失败");

    journal.append(&p1).expect("写入失败");
    journal.append(&p2).expect("写入失败");
    journal.append(&p3).expect("写入失败");
    journal.sync().expect("sync 失败");
    drop(journal);

    // 模拟崩溃：将文件截断到第 3 条记录的中间位置
    let frame1_end = FRAME_OVERHEAD + p1.len();
    let frame2_end = frame1_end + FRAME_OVERHEAD + p2.len();
    let frame3_partial = (FRAME_OVERHEAD + p3.len()) / 2; // 第 3 帧的一半
    let truncate_at = (frame2_end + frame3_partial) as u64;

    let f = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("打开文件失败");
    f.set_len(truncate_at).expect("截断失败");
    drop(f);

    // Act — 重新打开并恢复
    let journal2 = Journal::open(&path, SyncPolicy::OnFlush).expect("重新打开失败");
    let records = journal2.recovery_scan().expect("扫描失败");

    // Assert — 只应恢复前 2 条完整记录，第 3 条被跳过
    assert_eq!(
        records.len(),
        2,
        "截断后应只恢复 2 条完整记录，实际恢复 {} 条",
        records.len()
    );
    assert_eq!(records[0].0, p1, "第 1 条 payload 不一致");
    assert_eq!(records[1].0, p2, "第 2 条 payload 不一致");
}

// ════════════════════════════════════════════════════════════════════════
// 第三部分：index 原子性与一致性
// ════════════════════════════════════════════════════════════════════════

proptest! {
    /// 哈希索引插入后 get 必须返回正确 offset（roundtrip 不变量）。
    /// 使用 offset→key 映射表作为 key_verifier，确保哈希碰撞正确迁移到 overflow。
    #[test]
    fn index_insert_get_roundtrip_all_keys_found(
        keys in prop::collection::vec(
            prop::collection::vec(0u8..=255, 1..64),
            1..40
        ),
    ) {
        let index = Index::new();
        // offset → key 反向映射，供 key_verifier 使用
        let mut offset_to_key: HashMap<u64, Vec<u8>> = HashMap::new();
        // key → expected offset（重复 key 后写覆盖前写）
        let mut expected: HashMap<Vec<u8>, u64> = HashMap::new();

        for (i, key) in keys.iter().enumerate() {
            // offset 从 1 开始，避免 0 与默认值混淆
            let offset = (i as u64) * 100 + 1;
            index.replace(key, offset, |off| offset_to_key.get(&off).cloned());
            offset_to_key.insert(offset, key.clone());
            expected.insert(key.clone(), offset);
        }

        // 验证所有 key 都能查到正确 offset
        for (key, exp_offset) in &expected {
            let actual = index.get(key);
            prop_assert_eq!(
                actual,
                Some(*exp_offset),
                "key {:?} 应返回 offset {}，实际 {:?}",
                key,
                exp_offset,
                actual
            );
        }

        // 索引总条目数应等于去重后的 key 数量
        prop_assert_eq!(
            index.len(),
            expected.len(),
            "索引条目数应等于去重 key 数"
        );
    }

    /// hash_key 对相同输入必须返回相同哈希值（确定性不变量）。
    /// 覆盖空 key、短 key、长 key、全 0、全 0xFF 等边界模式。
    #[test]
    fn hash_key_deterministic_same_input_same_output(
        key in prop::collection::vec(0u8..=255, 0..512),
    ) {
        let h1 = hash_key(&key);
        let h2 = hash_key(&key);
        prop_assert_eq!(h1, h2, "相同 key 必须返回相同哈希值");
    }
}

/// 哈希索引覆盖更新后 get 返回最新 offset（一致性不变量）
#[test]
fn index_overwrite_then_get_returns_latest_offset() {
    // Arrange
    let index = Index::new();
    let key = b"overwrite_key";
    let mut offset_to_key = HashMap::new();

    // 第一次插入 offset=100
    offset_to_key.insert(100u64, key.to_vec());
    let r1 = index.replace(key, 100, |off| offset_to_key.get(&off).cloned());
    assert!(matches!(r1, ReplaceResult::Inserted), "首次插入应为 Inserted");

    // Act — 覆盖更新 offset=200
    offset_to_key.insert(200u64, key.to_vec());
    let r2 = index.replace(key, 200, |off| offset_to_key.get(&off).cloned());

    // Assert
    match r2 {
        ReplaceResult::Replaced(old) => {
            assert_eq!(old, 100, "覆盖应返回旧 offset 100");
        }
        other => panic!("期望 Replaced(100)，实际 {:?}", other),
    }
    assert_eq!(index.get(key), Some(200), "覆盖后 get 应返回最新 offset 200");
}

/// 哈希索引删除后 get 返回 None（一致性不变量）
#[test]
fn index_remove_then_get_returns_none() {
    // Arrange
    let index = Index::new();
    let key = b"remove_key";
    let mut offset_to_key = HashMap::new();
    offset_to_key.insert(50u64, key.to_vec());
    index.replace(key, 50, |off| offset_to_key.get(&off).cloned());

    // Act
    let old = index.remove(key, |off| {
        offset_to_key.get(&off).is_some_and(|k| k == key)
    });

    // Assert
    assert_eq!(old, Some(50), "删除应返回旧 offset 50");
    assert!(index.get(key).is_none(), "删除后 get 应返回 None");
}

/// DirectIndex append 后 get 返回正确 offset（正常路径 + O(1) 点查验证）
#[test]
fn direct_index_append_get_roundtrip() {
    // Arrange
    let di = DirectIndex::with_capacity(100);

    // Act
    let k0 = di.append(1000);
    let k1 = di.append(2000);
    let k2 = di.append(3000);

    // Assert
    assert_eq!(k0, 0, "第一个 key 应为 0");
    assert_eq!(k1, 1, "第二个 key 应为 1");
    assert_eq!(k2, 2, "第三个 key 应为 2");
    assert_eq!(di.get(0), Some(1000), "key=0 应返回 offset 1000");
    assert_eq!(di.get(1), Some(2000), "key=1 应返回 offset 2000");
    assert_eq!(di.get(2), Some(3000), "key=2 应返回 offset 3000");

    // collect_offsets 按 key 顺序返回
    let offsets = di.collect_offsets();
    assert_eq!(offsets, vec![1000, 2000, 3000], "collect_offsets 应按 key 排序");
}

/// DirectIndex 容量耗尽时 append 返回哨兵 -1（边界：容量上限）
#[test]
fn direct_index_capacity_exhaustion_returns_sentinel() {
    // Arrange
    let di = DirectIndex::with_capacity(3);

    // Act
    let k0 = di.append(10);
    let k1 = di.append(20);
    let k2 = di.append(30);
    let k3 = di.append(40); // 容量已满

    // Assert
    assert_eq!(k0, 0);
    assert_eq!(k1, 1);
    assert_eq!(k2, 2);
    assert_eq!(k3, -1, "容量耗尽应返回哨兵 -1");
    // 已插入的数据不受影响
    assert_eq!(di.get(0), Some(10), "容量耗尽不影响已插入数据");
    assert_eq!(di.get(2), Some(30));
    // 越界 key 返回 None
    assert_eq!(di.get(3), None, "超界 key 应返回 None");
    assert_eq!(di.get(99), None, "远超界 key 应返回 None");
}

/// DirectIndex set 覆盖已存在的 offset（一致性不变量）
#[test]
fn direct_index_set_overwrites_existing() {
    // Arrange
    let di = DirectIndex::with_capacity(10);
    di.set(5, 999);

    // 前置断言
    assert_eq!(di.get(5), Some(999), "set 后应返回 999");

    // Act — 覆盖
    di.set(5, 888);

    // Assert
    assert_eq!(di.get(5), Some(888), "覆盖后应返回最新值 888");
    // set 推进 next_key
    assert_eq!(di.max_key(), 6, "set(5,...) 后 max_key 应为 6");
}

/// DirectIndex mark_removed 后 get 返回 None（软删除语义）
#[test]
fn direct_index_mark_removed_returns_empty_on_get() {
    // Arrange
    let di = DirectIndex::with_capacity(10);
    di.append(100);
    di.append(200);
    assert_eq!(di.get(0), Some(100), "删除前应能查到");

    // Act
    di.mark_removed(0);

    // Assert
    assert_eq!(di.get(0), None, "软删除后 get 应返回 None");
    // 其他 key 不受影响
    assert_eq!(di.get(1), Some(200), "删除不影响其他 key");
    // collect_offsets 跳过已删除
    let offsets = di.collect_offsets();
    assert_eq!(offsets, vec![200], "collect_offsets 应跳过已删除的 key=0");
}

/// DirectIndex 超界 key（负数/极大值）安全返回 None（never-panic 验证）
#[test]
fn direct_index_out_of_bounds_key_returns_none_safely() {
    let di = DirectIndex::with_capacity(10);
    di.append(42);

    // 负 key（i64 转 usize 后超界）
    assert_eq!(di.get(-1), None, "负 key 应返回 None");
    // 极大 key
    assert_eq!(di.get(i64::MAX), None, "极大 key 应返回 None");
}

// ════════════════════════════════════════════════════════════════════════
// 第四部分：region 边界（zone_map / sorted_index）
// ════════════════════════════════════════════════════════════════════════

/// FieldRange may_match 边界：包含/排除/相切场景全覆盖
#[test]
fn field_range_may_match_boundary_inclusion_exclusion() {
    // Arrange — 构建 [min=10, max=20] 的范围
    let mut range = FieldRange::default();
    range.update(10.0);
    range.update(20.0);

    // Assert — 有交集
    assert!(range.may_match(5.0, 15.0), "[5,15] 与 [10,20] 有交集");
    assert!(range.may_match(15.0, 25.0), "[15,25] 与 [10,20] 有交集");
    assert!(range.may_match(10.0, 20.0), "[10,20] 完全包含");
    assert!(range.may_match(20.0, 25.0), "[20,25] 与 [10,20] 在边界 20 相切");
    assert!(range.may_match(5.0, 10.0), "[5,10] 与 [10,20] 在边界 10 相切");

    // Assert — 无交集
    assert!(!range.may_match(0.0, 5.0), "[0,5] 与 [10,20] 无交集");
    assert!(!range.may_match(25.0, 30.0), "[25,30] 与 [10,20] 无交集");
}

/// FieldRange 单值 update 后 min==max（边界：单点范围）
#[test]
fn field_range_single_update_min_equals_max() {
    let mut range = FieldRange::default();
    range.update(42.0);

    assert_eq!(range.min, Some(42.0), "单值 update 后 min 应为 42");
    assert_eq!(range.max, Some(42.0), "单值 update 后 max 应为 42");
    assert!(range.may_match(42.0, 42.0), "单点范围与自身有交集");
    assert!(!range.may_match(41.0, 41.9), "[41,41.9] 与 [42,42] 无交集");
}

/// FieldZoneMap may_match_field 对未记录字段返回 true（保守策略：不裁剪未知字段）
#[test]
fn field_zone_map_may_match_field_with_no_data_returns_true() {
    let zone = FieldZoneMap::default();

    // 未记录任何数据的字段，查询不应被裁剪
    assert!(
        zone.may_match_field("unknown_field", 0.0, 100.0),
        "未记录字段应保守返回 true（不裁剪）"
    );
}

/// FieldZoneMap update 后 may_match_field 正确判定包含/排除
#[test]
fn field_zone_map_update_then_may_match_field() {
    let mut zone = FieldZoneMap::default();
    zone.update_from_value("price", &serde_json::json!(100.0));
    zone.update_from_value("price", &serde_json::json!(200.0));

    // [min=100, max=200]
    assert!(
        zone.may_match_field("price", 150.0, 180.0),
        "[150,180] 与 [100,200] 有交集"
    );
    assert!(
        !zone.may_match_field("price", 300.0, 400.0),
        "[300,400] 与 [100,200] 无交集"
    );
}

/// SortedFieldIndex find_range 对重复值返回所有匹配条目（半开区间 [low, high)）
#[test]
fn sorted_index_find_range_with_duplicates_returns_all() {
    // Arrange — 包含重复值 2.0 的条目
    let entries = vec![
        (1.0, 100u64),
        (2.0, 200u64),
        (2.0, 201u64),
        (3.0, 300u64),
    ];
    let idx = SortedFieldIndex::from_entries(entries);

    // Act — 范围 [2.0, 3.0) 应包含两个 value=2.0 的条目
    let result = idx.find_range(2.0, 3.0);

    // Assert
    assert_eq!(result.len(), 2, "[2.0, 3.0) 应包含 2 个 value=2.0 的条目");
    assert!(result.contains(&200), "应包含 ptr=200");
    assert!(result.contains(&201), "应包含 ptr=201");
}

/// SortedFieldIndex find_range 空范围/反转范围返回空（边界保护）
#[test]
fn sorted_index_find_range_empty_or_inverted_returns_empty() {
    let entries = vec![(1.0, 100u64), (2.0, 200u64), (3.0, 300u64)];
    let idx = SortedFieldIndex::from_entries(entries);

    // 空范围 [2.0, 2.0)
    assert!(
        idx.find_range(2.0, 2.0).is_empty(),
        "[2.0, 2.0) 是空集应返回空"
    );
    // 反转范围 [3.0, 1.0)
    assert!(
        idx.find_range(3.0, 1.0).is_empty(),
        "[3.0, 1.0) 反转范围应返回空"
    );
}

/// SortedFieldIndex find_exact 对重复值返回所有匹配条目
#[test]
fn sorted_index_find_exact_returns_all_matching() {
    // Arrange
    let entries = vec![
        (5.0, 500u64),
        (5.0, 501u64),
        (5.0, 502u64),
        (6.0, 600u64),
    ];
    let mut idx = SortedFieldIndex::from_entries(entries);

    // Act
    let result = idx.find_exact(5.0);

    // Assert — 三个 value=5.0 的条目都应返回
    assert_eq!(result.len(), 3, "精确查找 5.0 应返回 3 个条目");
    assert!(result.contains(&500));
    assert!(result.contains(&501));
    assert!(result.contains(&502));
}

/// SortedFieldIndex find_exact 对不存在值返回空
#[test]
fn sorted_index_find_exact_nonexistent_returns_empty() {
    let entries = vec![(1.0, 100u64), (3.0, 300u64)];
    let mut idx = SortedFieldIndex::from_entries(entries);

    let result = idx.find_exact(2.0);
    assert!(result.is_empty(), "不存在的值应返回空");
}

/// RegionManager open_memory 后 active_region=0 且可追加读取（内存模式 roundtrip）
#[test]
fn region_manager_memory_mode_append_read_roundtrip() {
    // Arrange
    let rm = RegionManager::open_memory().expect("打开内存模式失败");
    let payload =
        encode_insert_payload(1, b"region_key", b"region_val", 0, false).expect("编码失败");

    // Act
    let _ptr = rm.append(&payload).expect("追加失败");
    let metas = rm.metas();

    // Assert
    assert_eq!(metas.len(), 1, "内存模式应有 1 个 region");
    assert_eq!(metas[0].id, 0, "内存模式 active_region 应为 0");
    assert_eq!(metas[0].state, RegionState::Open, "region 状态应为 Open");
    assert_eq!(metas[0].record_count, 1, "record_count 应为 1");
}

// ════════════════════════════════════════════════════════════════════════
// 第五部分：vlog segment 边界
// ════════════════════════════════════════════════════════════════════════

proptest! {
    /// VLogRef encode/decode roundtrip：所有字段必须往返一致。
    /// 覆盖 segment_id/offset/value_len 的各种取值范围。
    #[test]
    fn vlogref_encode_decode_roundtrip(
        segment_id in 0u16..=500,
        offset in 0u32..=1_000_000,
        value_len in 0u32..=100_000,
    ) {
        let vref = VLogRef {
            segment_id,
            offset,
            value_len,
        };
        let encoded = vref.encode();
        let decoded = VLogRef::decode(&encoded).expect("10 字节解码应成功");

        prop_assert_eq!(decoded, vref, "VLogRef 编解码往返不一致");
        prop_assert_eq!(encoded.len(), 10, "VLogRef 编码必须为 10 字节");
    }
}

/// VLogRef decode 对不足 10 字节的输入返回 None（边界：截断输入）
#[test]
fn vlogref_decode_short_buffer_returns_none() {
    let short_buf = [0u8; 5]; // 不足 10 字节

    let result = VLogRef::decode(&short_buf);

    assert!(result.is_none(), "不足 10 字节的输入应返回 None");
}

/// VLogManager append/read roundtrip：写入大 value 后读取必须完全一致
#[test]
fn vlog_manager_append_read_roundtrip() {
    // Arrange
    let vlog = VLogManager::open_memory().expect("打开 vlog 失败");
    let value = b"this is a large value that goes to vlog segment".to_vec();

    // Act
    let vref = vlog.append(&value).expect("写入 vlog 失败");
    let read_value = vlog.read(&vref).expect("读取 vlog 失败");

    // Assert
    assert_eq!(read_value, value, "vlog roundtrip value 不一致");
    assert_eq!(
        vref.value_len as usize,
        value.len(),
        "VLogRef value_len 应匹配实际长度"
    );
}

/// VLogManager 连续写入多条 value，每条都能正确读取（多记录一致性）
#[test]
fn vlog_manager_multiple_appends_all_readable() {
    // Arrange
    let vlog = VLogManager::open_memory().expect("打开 vlog 失败");
    let values: Vec<Vec<u8>> = (0..10)
        .map(|i| format!("value_{i}_with_some_padding_data").into_bytes())
        .collect();

    // Act — 写入所有 value
    let vrefs: Vec<VLogRef> = values
        .iter()
        .map(|v| vlog.append(v).expect("写入失败"))
        .collect();

    // Assert — 每条都能正确读回
    for (i, (vref, expected)) in vrefs.iter().zip(values.iter()).enumerate() {
        let actual = vlog.read(vref).expect("读取失败");
        assert_eq!(actual, *expected, "第 {i} 条 value 读取不一致");
    }
}

/// should_separate 在阈值边界正确切换（边界：SEPARATION_THRESHOLD）
#[test]
fn vlog_manager_should_separate_threshold_boundary() {
    let vlog = VLogManager::open_memory().expect("打开 vlog 失败");

    // 阈值以下不分离
    assert!(
        !vlog.should_separate(0),
        "空 value 不应分离"
    );
    assert!(
        !vlog.should_separate(SEPARATION_THRESHOLD - 1),
        "阈值-1 不应分离"
    );
    // 阈值及以上分离
    assert!(
        vlog.should_separate(SEPARATION_THRESHOLD),
        "达到阈值应分离"
    );
    assert!(
        vlog.should_separate(SEPARATION_THRESHOLD + 1),
        "超过阈值应分离"
    );
}

/// VLogManager 空值写入读取 roundtrip（边界：零长度 value）
#[test]
fn vlog_manager_empty_value_roundtrip() {
    let vlog = VLogManager::open_memory().expect("打开 vlog 失败");
    let empty: Vec<u8> = Vec::new();

    let vref = vlog.append(&empty).expect("写入空 value 失败");
    let read = vlog.read(&vref).expect("读取空 value 失败");

    assert!(read.is_empty(), "空 value roundtrip 后应仍为空");
    assert_eq!(vref.value_len, 0, "空 value 的 value_len 应为 0");
}
