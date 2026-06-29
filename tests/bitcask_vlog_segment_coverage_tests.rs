//! bitcask/vlog/segment.rs 专项覆盖测试（第二十轮）
//!
//! 通过 VLogManager public API 间接覆盖 VLogSegment 的 open/append/read/
//! ensure_mmap/advise_access_pattern 分支，以及辅助函数
//! vlog_segment_path/discover_latest_segment/extract_segment_id。
//!
//! 使用 tempfile 创建临时目录，避免依赖工作目录。

use pks_db::storage::bitcask::vlog::{ScanMode, VLogManager, VLogRef};

// ── VLogSegment::open（通过 VLogManager::open）────────────────────────────

/// 验证 VLogManager::open 创建新的 vlog（覆盖 VLogSegment::open 空文件路径）
#[test]
fn open_creates_new_vlog() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let base_path = tmp.path().join("testdb");
    let mgr = VLogManager::open(&base_path);
    assert!(mgr.is_ok(), "open 应成功创建新 vlog: {:?}", mgr.err());
}

/// 验证 VLogManager::open_memory 使用临时文件（覆盖 VLogSegment::open_memory）
#[test]
fn open_memory_works() {
    let mgr = VLogManager::open_memory();
    assert!(mgr.is_ok(), "open_memory 应成功");
}

/// 验证 VLogManager::open_disabled 创建禁用模式
#[test]
fn open_disabled_works() {
    let mgr = VLogManager::open_disabled();
    assert!(mgr.is_ok(), "open_disabled 应成功");
}

/// 验证重复 open 同一路径不会出错（覆盖 discover_latest_segment 发现已有 segment）
#[test]
fn open_reuses_existing_segments() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let base_path = tmp.path().join("reuse");

    // 第一次 open + append
    {
        let mgr = VLogManager::open(&base_path).expect("第一次 open 失败");
        let _ = mgr.append(b"first value").expect("append 失败");
    }

    // 第二次 open 应发现已有 segment
    let mgr2 = VLogManager::open(&base_path);
    assert!(mgr2.is_ok(), "第二次 open 应成功并发现已有 segment");
}

// ── VLogSegment::append（通过 VLogManager::append）─────────────────────────

/// 验证 append 返回有效的 VLogRef（覆盖 VLogSegment::append 正常路径）
#[test]
fn append_returns_valid_vlog_ref() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    let value = b"hello vlog world";
    let vlog_ref = mgr.append(value).expect("append 失败");
    assert_eq!(vlog_ref.value_len, value.len() as u32, "value_len 应匹配");
}

/// 验证 append 多个值返回不同偏移
#[test]
fn append_multiple_values_different_offsets() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    let ref1 = mgr.append(b"first").expect("append 1 失败");
    let ref2 = mgr.append(b"second").expect("append 2 失败");
    let ref3 = mgr.append(b"third").expect("append 3 失败");

    // 偏移应递增（每个值前有 4 字节 header）
    assert!(ref2.offset > ref1.offset, "ref2 偏移应大于 ref1");
    assert!(ref3.offset > ref2.offset, "ref3 偏移应大于 ref2");
}

/// 验证 append 空 value 边界
#[test]
fn append_empty_value() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    let vlog_ref = mgr.append(b"").expect("空 value append 失败");
    assert_eq!(vlog_ref.value_len, 0, "空 value 的 value_len 应为 0");
}

// ── VLogSegment::read + ensure_mmap（通过 VLogManager::read）──────────────

/// 验证 append 后 read round-trip（覆盖 VLogSegment::read + ensure_mmap 正常路径）
#[test]
fn append_then_read_roundtrip() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    let value = b"roundtrip test data 12345";
    let vlog_ref = mgr.append(value).expect("append 失败");
    let read_value = mgr.read(&vlog_ref).expect("read 失败");
    assert_eq!(read_value, value, "read 的值应与 append 的一致");
}

/// 验证多个 append + read 的 round-trip
#[test]
fn multiple_append_read_roundtrip() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    let values: Vec<&[u8]> = vec![b"val1", b"val2", b"val3", b"longer value here"];
    let mut refs = Vec::new();

    for v in &values {
        refs.push(mgr.append(v).expect("append 失败"));
    }

    for (i, r) in refs.iter().enumerate() {
        let read_val = mgr.read(r).expect("read 失败");
        assert_eq!(read_val, values[i], "第 {} 个值 round-trip 失败", i);
    }
}

/// 验证 read 空值 round-trip
#[test]
fn read_empty_value_roundtrip() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    let vlog_ref = mgr.append(b"").expect("append 空 失败");
    let read_val = mgr.read(&vlog_ref).expect("read 空 失败");
    assert!(read_val.is_empty(), "空值 round-trip 应为空");
}

/// 验证 read 越界返回错误（覆盖 VLogSegment::read 的 UnexpectedEof 路径）
#[test]
fn read_out_of_bounds_returns_error() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    // 构造一个指向不存在位置的 VLogRef
    let bad_ref = VLogRef {
        segment_id: 999,
        offset: 99999,
        value_len: 100,
    };
    let result = mgr.read(&bad_ref);
    assert!(result.is_err(), "读取不存在的位置应返回错误");
}

// ── VLogSegment::advise_access_pattern（通过 VLogManager::advise_access_pattern）──

/// 验证 PointLookup 模式（覆盖 ScanMode::PointLookup 分支）
#[test]
fn advise_access_pattern_point_lookup() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    mgr.append(b"some data").expect("append 失败");
    let result = mgr.advise_access_pattern(ScanMode::PointLookup);
    assert!(
        result.is_ok(),
        "PointLookup advise 应成功（非 Linux 平台为空操作）"
    );
}

/// 验证 FullScan 模式（覆盖 ScanMode::FullScan 分支）
#[test]
fn advise_access_pattern_full_scan() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    mgr.append(b"scan data").expect("append 失败");
    let result = mgr.advise_access_pattern(ScanMode::FullScan);
    assert!(result.is_ok(), "FullScan advise 应成功");
}

/// 验证 RangeScan 模式（覆盖 ScanMode::RangeScan 分支）
#[test]
fn advise_access_pattern_range_scan() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    mgr.append(b"range data").expect("append 失败");
    let result = mgr.advise_access_pattern(ScanMode::RangeScan);
    assert!(result.is_ok(), "RangeScan advise 应成功");
}

// ── should_separate ─────────────────────────────────────────────────────

/// 验证 should_separate 对大 value 返回 true（>= SEPARATION_THRESHOLD = 4096）
#[test]
fn should_separate_large_value() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    assert!(mgr.should_separate(4096), "4096 字节应分离");
    assert!(mgr.should_separate(8192), "8192 字节应分离");
}

/// 验证 should_separate 对小 value 返回 false
#[test]
fn should_separate_small_value() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    assert!(!mgr.should_separate(100), "100 字节不应分离");
    assert!(!mgr.should_separate(4095), "4095 字节不应分离");
}

/// 验证 should_separate 零长度边界
#[test]
fn should_separate_zero_length() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    assert!(!mgr.should_separate(0), "0 字节不应分离");
}

// ── sync ────────────────────────────────────────────────────────────────

/// 验证 sync 不出错
#[test]
fn sync_succeeds() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    mgr.append(b"data to sync").expect("append 失败");
    let result = mgr.sync();
    assert!(result.is_ok(), "sync 应成功");
}

// ── VLogRef 编码/解码 ────────────────────────────────────────────────────

/// 验证 VLogRef::encode 产生正确长度的字节
#[test]
fn vlog_ref_encode_correct_length() {
    let vlog_ref = VLogRef {
        segment_id: 42,
        offset: 1000,
        value_len: 500,
    };
    let encoded = vlog_ref.encode();
    assert_eq!(encoded.len(), 10, "VLogRef 编码应为 10 字节");
}

/// 验证 VLogRef::encode → decode round-trip
#[test]
fn vlog_ref_encode_decode_roundtrip() {
    let original = VLogRef {
        segment_id: 7,
        offset: 0xDEAD,
        value_len: 0xBEEF,
    };
    let encoded = original.encode();
    let decoded = VLogRef::decode(&encoded).expect("decode 失败");
    assert_eq!(decoded, original, "encode→decode round-trip 应保持一致");
}

// ── 综合场景 ────────────────────────────────────────────────────────────

/// 验证基于文件的完整 vlog 生命周期（open → append → reopen → read）
#[test]
fn file_based_vlog_lifecycle() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let base_path = tmp.path().join("lifecycle");

    // 写入数据
    let vlog_ref = {
        let mgr = VLogManager::open(&base_path).expect("open 失败");
        let r = mgr.append(b"persistent data").expect("append 失败");
        mgr.sync().expect("sync 失败");
        r
    };

    // 重新打开并读取（覆盖 discover_latest_segment + VLogSegment::open 已有文件路径）
    let mgr2 = VLogManager::open(&base_path).expect("reopen 失败");
    let read_val = mgr2.read(&vlog_ref).expect("read 失败");
    assert_eq!(read_val, b"persistent data", "reopen 后应能读回数据");
}

/// 验证大 value 的完整分离存储流程
#[test]
fn large_value_separation_flow() {
    let mgr = VLogManager::open_memory().expect("open_memory 失败");
    let large_value = vec![0xABu8; 8192]; // 8KB，超过 SEPARATION_THRESHOLD

    assert!(mgr.should_separate(large_value.len()), "8KB 应触发分离");

    let vlog_ref = mgr.append(&large_value).expect("大 value append 失败");
    let read_val = mgr.read(&vlog_ref).expect("大 value read 失败");
    assert_eq!(read_val.len(), large_value.len(), "大 value 长度应匹配");
    assert_eq!(read_val, large_value, "大 value 内容应匹配");
}
