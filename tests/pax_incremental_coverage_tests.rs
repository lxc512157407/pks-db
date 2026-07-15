//! pax_incremental 模块覆盖率加固测试
//!
//! 覆盖 5 个源文件（src/storage/pax_incremental/）：
//! - stats.rs            : IncrementalStats 计数 + io_saved_percent（含 total=0 除零保护）
//! - block_dirty_map.rs  : BlockDirtyMap 位图/扩展区，含 ROUND-27 扩展区漏标修复
//! - double_buffer.rs    : DoubleBuffer<T> 双缓冲读写/快照
//! - delta.rs            : 增量载荷 RLE 编解码，含 MAGIC 前缀静默损坏修复 + 尾部字节完整性校验
//! - incremental_checkpoint.rs : write/read_delta 文件往返 + should_merge 阈值
//!
//! 全部经 pub 路径 `pks_db::storage::pax_incremental::*` 驱动。

use pks_db::storage::pax_incremental::{
    block_dirty_map::BlockDirtyMap,
    delta::{decode_delta_payload, encode_delta_payload, BitFlip, BitPatch},
    double_buffer::{DoubleBuffer, DoubleBufferState},
    incremental_checkpoint::IncrementalCheckpoint,
    stats::IncrementalStats,
};

use std::path::Path;

// ===========================================================================
// stats.rs
// ===========================================================================

#[test]
fn stats_incremental_records_io_saved() {
    let mut s = IncrementalStats::default();
    s.record_incremental(25, 100);
    // 75 块节省 → 75.0%
    assert!((s.io_saved_percent - 75.0).abs() < 1e-9);
    assert_eq!(s.incremental_checkpoints, 1);
    assert_eq!(s.total_checkpoints, 1);
    assert_eq!(s.total_dirty_blocks, 25);
    assert_eq!(s.total_blocks, 100);
}

#[test]
fn stats_incremental_total_zero_no_panic() {
    // total=0 时 record_incremental 不得除零；io_saved_percent 保持不变。
    let mut s = IncrementalStats::default();
    s.record_incremental(0, 0);
    assert_eq!(s.io_saved_percent, 0.0);
    assert_eq!(s.total_checkpoints, 1);
    assert_eq!(s.total_dirty_blocks, 0);
}

#[test]
fn stats_incremental_dirty_exceeds_total_clamped() {
    // dirty > total 时 (1 - dirty/total) 为负，.max(0.0) 钳到 0。
    let mut s = IncrementalStats::default();
    s.record_incremental(120, 100);
    assert_eq!(s.io_saved_percent, 0.0);
}

#[test]
fn stats_full_and_merge_accumulate() {
    let mut s = IncrementalStats::default();
    s.record_incremental(10, 50);
    s.record_full(50);
    s.record_full(200);
    s.record_merge();
    s.record_merge();
    s.record_merge();

    assert_eq!(s.incremental_checkpoints, 1);
    assert_eq!(s.full_checkpoints, 2);
    assert_eq!(s.total_checkpoints, 3);
    assert_eq!(s.total_blocks, 50 + 50 + 200);
    assert_eq!(s.merges, 3);
}

#[test]
fn stats_clone_roundtrip() {
    let mut s = IncrementalStats::default();
    s.record_incremental(1, 10);
    let cloned = s.clone();
    assert_eq!(cloned.total_checkpoints, s.total_checkpoints);
    assert_eq!(cloned.io_saved_percent, s.io_saved_percent);
}

// ===========================================================================
// block_dirty_map.rs
// ===========================================================================

#[test]
fn dirty_map_base_region_mark_and_check() {
    let m = BlockDirtyMap::new();
    assert_eq!(m.dirty_count(), 0);
    assert!(!m.has_dirty());
    assert!(m.dirty_blocks().is_empty());

    m.mark_block_dirty(0);
    m.mark_block_dirty(63);
    assert!(m.is_dirty(0));
    assert!(!m.is_dirty(1));
    assert!(m.is_dirty(63));
    assert_eq!(m.dirty_count(), 2);
    assert!(m.has_dirty());
    assert_eq!(m.dirty_blocks(), vec![0, 63]);
}

#[test]
fn dirty_map_extended_region_beyond_64() {
    let m = BlockDirtyMap::new();
    m.mark_block_dirty(64); // ext[0]
    m.mark_block_dirty(70); // ext[6]
    assert!(m.is_dirty(64));
    assert!(!m.is_dirty(65));
    assert!(m.is_dirty(70));
    assert!(m.dirty_blocks().contains(&64));
    assert!(m.dirty_blocks().contains(&70));
    // base 区为空，仅扩展区贡献
    assert_eq!(m.dirty_count(), 2);
}

#[test]
fn dirty_map_clear_and_reset() {
    let m = BlockDirtyMap::new();
    m.mark_block_dirty(3);
    m.mark_block_dirty(64);
    assert_eq!(m.dirty_count(), 2);

    m.clear_block(3);
    assert!(!m.is_dirty(3));
    assert!(m.is_dirty(64)); // 扩展区不受 base clear 影响
    assert_eq!(m.dirty_count(), 1);

    m.clear_block(64);
    assert!(!m.is_dirty(64));
    assert_eq!(m.dirty_count(), 0);

    // 再次标记后 reset
    m.mark_block_dirty(5);
    m.mark_block_dirty(66);
    m.reset();
    assert_eq!(m.dirty_count(), 0);
    assert!(!m.has_dirty());
}

#[test]
fn dirty_map_clear_extended_out_of_range_is_noop() {
    let m = BlockDirtyMap::new();
    m.mark_block_dirty(64); // ext.len() = 1
    // clear 一个尚未扩展到的扩展槽（ei 超出 len）应安全无操作
    m.clear_block(100);
    assert!(m.is_dirty(64));
    assert_eq!(m.dirty_count(), 1);
}

#[test]
fn dirty_map_mark_all_le_threshold() {
    let m = BlockDirtyMap::new();
    m.mark_all_dirty(10);
    assert_eq!(m.dirty_count(), 10);
    for i in 0..10 {
        assert!(m.is_dirty(i));
    }
    assert!(!m.is_dirty(10));
}

#[test]
fn dirty_map_mark_all_exactly_64() {
    let m = BlockDirtyMap::new();
    m.mark_all_dirty(64);
    assert_eq!(m.dirty_count(), 64);
    for i in 0..64 {
        assert!(m.is_dirty(i));
    }
}

#[test]
fn dirty_map_mark_all_round27_fix_ext_clean_slot() {
    // ROUND-27 回归：先标 64 和 66（留 65/ext[1] 为 clean），
    // 再 mark_all_dirty(70)：旧实现 resize 不改既有 clean 槽 → 65 漏标。
    let m = BlockDirtyMap::new();
    m.mark_block_dirty(64);
    m.mark_block_dirty(66);
    assert!(!m.is_dirty(65)); // 此时 65 确实 clean

    m.mark_all_dirty(70);
    // 修复后 65 必须被标脏
    assert!(m.is_dirty(65), "ROUND-27: block 65 应被 mark_all_dirty 标脏");
    assert_eq!(m.dirty_count(), 70);
}

#[test]
fn dirty_map_mark_all_large_extended() {
    let m = BlockDirtyMap::new();
    m.mark_all_dirty(130);
    assert_eq!(m.dirty_count(), 130);
    assert!(m.is_dirty(0));
    assert!(m.is_dirty(63));
    assert!(m.is_dirty(64));
    assert!(m.is_dirty(129));
}

// ===========================================================================
// double_buffer.rs
// ===========================================================================

#[test]
fn double_buffer_read_write_active() {
    let db: DoubleBuffer<i32> = DoubleBuffer::new(10);
    assert_eq!(db.state(), DoubleBufferState::Normal);
    assert_eq!(db.checkpoint_count(), 0);

    let val = db.read(|v| *v);
    assert_eq!(val, 10);

    db.write(|v| {
        *v = 42;
    });
    assert_eq!(db.read(|v| *v), 42);
}

#[test]
fn double_buffer_checkpoint_reads_stable_snapshot() {
    // begin_checkpoint 后，读应返回 stable 快照（checkpoint 时刻的克隆），
    // 而不是 active 上后续的写入。
    let db: DoubleBuffer<i32> = DoubleBuffer::new(100);
    let snapshot = db.begin_checkpoint();
    assert_eq!(snapshot, 100);
    assert_eq!(db.state(), DoubleBufferState::Checkpointing);
    assert_eq!(db.checkpoint_count(), 1);

    // active 上继续写入
    db.write(|v| {
        *v = 999;
    });
    // checkpointing 中 → 读 stable（100），不是 active（999）
    assert_eq!(db.read(|v| *v), 100);

    db.end_checkpoint();
    assert_eq!(db.state(), DoubleBufferState::Normal);
    // 结束后读 active
    assert_eq!(db.read(|v| *v), 999);
}

#[test]
fn double_buffer_empty_stable_fallback_to_active() {
    // 覆盖 read() 中 state=true 但 stable=None 的回退路径
    // （正常流程不可达，经 _test_force_checkpointing_empty_stable 显式构造）。
    let db: DoubleBuffer<String> = DoubleBuffer::new("active-data".to_string());
    db.write(|v| {
        v.push_str("-more");
    });
    db._test_force_checkpointing_empty_stable();
    assert_eq!(db.state(), DoubleBufferState::Checkpointing);
    // stable 为空 → 回退读 active
    assert_eq!(db.read(|v| v.clone()), "active-data-more");
}

#[test]
fn double_buffer_multiple_checkpoints_count() {
    let db: DoubleBuffer<u8> = DoubleBuffer::new(0);
    for _ in 0..5 {
        db.begin_checkpoint();
        db.end_checkpoint();
    }
    assert_eq!(db.checkpoint_count(), 5);
    assert_eq!(db.state(), DoubleBufferState::Normal);
}

// ===========================================================================
// delta.rs — 编解码往返 + 安全修复路径
// ===========================================================================

#[test]
fn delta_roundtrip_literal_passthrough() {
    // 无 ≥4 连续重复 → RLE 不更小且非 MAGIC 前缀 → 直通存储，解码原样返回。
    let raw = b"hello world unique bytes";
    let encoded = encode_delta_payload(raw);
    assert_eq!(decode_delta_payload(&encoded).unwrap(), raw);
}

#[test]
fn delta_roundtrip_rle_repeat() {
    // 大段连续相同字节 → RLE 压缩
    let mut raw = vec![0u8; 4];
    raw.extend_from_slice(&[0xFF; 50]);
    raw.extend_from_slice(b"tail");
    let encoded = encode_delta_payload(&raw);
    // 应走了 delta 格式（更小）
    assert!(encoded.len() < raw.len());
    assert_eq!(decode_delta_payload(&encoded).unwrap(), raw);
}

#[test]
fn delta_roundtrip_mixed_runs_and_literals() {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"abc"); // literal
    raw.extend_from_slice(&[7u8; 10]); // repeat
    raw.extend_from_slice(b"xyz"); // literal
    raw.extend_from_slice(&[9u8; 6]); // repeat
    let encoded = encode_delta_payload(&raw);
    assert_eq!(decode_delta_payload(&encoded).unwrap(), raw);
}

#[test]
fn delta_roundtrip_empty() {
    let encoded = encode_delta_payload(&[]);
    // 空输入：非 MAGIC 前缀且 RLE 不更小 → 直通返回空
    assert_eq!(decode_delta_payload(&encoded).unwrap(), Vec::<u8>::new());
}

#[test]
fn delta_magic_prefix_corruption_fix() {
    // 安全修复（BUG）：raw 若恰好以 MAGIC "PDR2" 开头，旧实现 encode 会直通返回 raw，
    // 随后 decode 误把它当 delta 载荷解析 → 静默数据损坏。
    // 修复后：MAGIC 前缀的 raw 即使 RLE 更大也必须走 delta 编码，保证 decode 正确还原。
    let mut raw = b"PDR2".to_vec();
    raw.extend_from_slice(b"corrupting-suffix-data");
    let encoded = encode_delta_payload(&raw);
    // 必须正确往返
    assert_eq!(decode_delta_payload(&encoded).unwrap(), raw);
    // 且编码结果不应与原始 raw 字节相同（证明走了 delta 格式而非直通）
    assert_ne!(
        encoded, raw,
        "MAGIC 前缀 raw 不应直通存储（会触发静默损坏）"
    );
    // 编码后仍以 MAGIC 开头（delta 格式头）
    assert!(encoded.starts_with(b"PDR2"));
}

#[test]
fn delta_magic_prefix_with_long_repeat_still_correct() {
    // MAGIC 前缀 + 大段重复：RLE 更小，正常走 delta；仍须正确往返。
    let mut raw = b"PDR2".to_vec();
    raw.extend_from_slice(&[0xAB; 200]);
    let encoded = encode_delta_payload(&raw);
    assert_eq!(decode_delta_payload(&encoded).unwrap(), raw);
}

#[test]
fn delta_decode_non_magic_passthrough() {
    // 非 MAGIC 前缀的存储字节 → 原样返回（直通语义）
    let stored = b"raw-not-delta- payload";
    assert_eq!(decode_delta_payload(stored).unwrap(), stored);
}

#[test]
fn delta_decode_errors() {
    // 1. 头截断：< 13 字节
    let trunc = {
        let mut v = b"PDR2".to_vec();
        v.extend_from_slice(&[1u8, 0, 0]);
        v
    };
    assert!(decode_delta_payload(&trunc).is_err());

    // 2. 非 RUN_LENGTH tag（stored[4] != 1）
    let bad_tag = {
        let mut v = b"PDR2".to_vec();
        v.push(2); // 非 1
        v.extend_from_slice(&[0u8; 8]); // 凑到 13 字节
        v
    };
    let err = decode_delta_payload(&bad_tag).unwrap_err();
    assert!(err.to_string().contains("unsupported delta payload tag"));

    // 3. run 头截断：头合法但 runs 数据不足
    let run_trunc = {
        let mut v = b"PDR2".to_vec();
        v.push(1); // tag = RUN_LENGTH
        v.extend_from_slice(&10u32.to_le_bytes()); // original_len = 10
        v.extend_from_slice(&1u32.to_le_bytes()); // run_count = 1
        v // 无 run 数据
    };
    let err = decode_delta_payload(&run_trunc).unwrap_err();
    assert!(err.to_string().contains("truncated"));
}

#[test]
fn delta_decode_trailing_bytes_rejected() {
    // 完整性校验：合法 runs 之后多出尾部字节必须报错（旧实现静默接受 → 完整性漏洞）。
    let raw = &[7u8; 30];
    let mut encoded = encode_delta_payload(raw);
    encoded.push(0xAA); // 注入尾部垃圾
    let err = decode_delta_payload(&encoded).unwrap_err();
    assert!(
        err.to_string().contains("trailing bytes"),
        "应拒绝尾部多余字节，got: {err}"
    );
}

#[test]
fn delta_decode_invalid_run_tag() {
    // 手工构造一个 tag=3 的 run → "invalid delta run tag"
    let mut v = b"PDR2".to_vec();
    v.push(1); // payload tag = RUN_LENGTH
    v.extend_from_slice(&5u32.to_le_bytes()); // original_len
    v.extend_from_slice(&1u32.to_le_bytes()); // run_count = 1
    // run: tag=3（非法）, len=1
    v.push(3);
    v.extend_from_slice(&1u32.to_le_bytes());
    v.push(0);
    let err = decode_delta_payload(&v).unwrap_err();
    assert!(err.to_string().contains("invalid delta run tag"));
}

#[test]
fn delta_bitpatch_diff_apply_roundtrip() {
    let base = [0x00u8, 0xFF, 0x0F, 0xF0];
    let target = [0x01u8, 0xFF, 0x00, 0xF0]; // 仅 byte0 和 byte2 变化
    let patch = BitPatch::diff(&base, &target).unwrap();
    assert_eq!(patch.len, 4);
    assert_eq!(patch.flips.len(), 2);
    let restored = patch.apply(&base).unwrap();
    assert_eq!(restored, target);
}

#[test]
fn delta_bitpatch_diff_identical_no_flips() {
    let base = [1u8, 2, 3, 4];
    let patch = BitPatch::diff(&base, &base).unwrap();
    assert!(patch.flips.is_empty());
    assert_eq!(patch.apply(&base).unwrap(), base);
}

#[test]
fn delta_bitpatch_length_mismatch_returns_none() {
    let a = [1u8, 2, 3];
    let b = [1u8, 2];
    assert!(BitPatch::diff(&a, &b).is_none());
}

#[test]
fn delta_bitpatch_apply_wrong_len_returns_none() {
    let patch = BitPatch {
        len: 4,
        flips: vec![],
    };
    // apply 到长度不符的 base
    assert!(patch.apply(&[0u8; 3]).is_none());
}

#[test]
fn delta_bitpatch_apply_out_of_range_returns_none() {
    // byte_offset 超出 base 长度 → apply 返回 None
    let patch = BitPatch {
        len: 4,
        flips: vec![BitFlip {
            byte_offset: 999,
            bit_mask: 0x01,
        }],
    };
    assert!(patch.apply(&[0u8; 4]).is_none());
}

// ===========================================================================
// incremental_checkpoint.rs — 文件往返 + 阈值
// ===========================================================================

#[test]
fn incremental_should_merge_threshold() {
    let inc = IncrementalCheckpoint::new();
    assert!(!inc.should_merge()); // 默认阈值 64，当前 0 脏

    let inc = IncrementalCheckpoint::new().with_merge_threshold(3);
    inc.mark_block_dirty(0);
    inc.mark_block_dirty(1);
    assert!(!inc.should_merge()); // 2 < 3
    inc.mark_block_dirty(2);
    assert!(inc.should_merge()); // 3 >= 3
}

#[test]
fn incremental_dirty_tracking_and_reset() {
    let inc = IncrementalCheckpoint::new();
    inc.mark_all_dirty(5);
    assert_eq!(inc.dirty_count(), 5);
    assert_eq!(inc.dirty_blocks(), vec![0, 1, 2, 3, 4]);
    inc.reset();
    assert_eq!(inc.dirty_count(), 0);
}

#[test]
fn incremental_delta_path_extension() {
    let inc = IncrementalCheckpoint::new();
    let p = inc.delta_path(Path::new("/tmp/data.pax"));
    assert!(p.to_string_lossy().ends_with("data.pax_delta"));
}

#[test]
fn incremental_write_delta_empty_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let pax = dir.path().join("t.pax");
    let inc = IncrementalCheckpoint::new();
    // 无脏块 → 直接 Ok 且不创建文件
    inc.write_delta(&pax, 10, |_buf, _idx| Ok(())).unwrap();
    assert!(!inc.has_delta_file(&pax));
}

#[test]
fn incremental_write_read_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let pax = dir.path().join("table.pax");
    let inc = IncrementalCheckpoint::new();

    inc.mark_block_dirty(0);
    inc.mark_block_dirty(5);

    // 写：每个块载荷 = "block{idx}" 的字节
    inc.write_delta(&pax, 10, |buf, idx| {
        buf.extend_from_slice(format!("block{idx}").as_bytes());
        Ok(())
    })
    .unwrap();

    assert!(inc.has_delta_file(&pax));

    // 读：校验载荷正确还原，并返回脏块索引
    let mut seen = Vec::new();
    let dirty = inc
        .read_delta(&pax, |idx, payload| {
            seen.push((idx, payload.to_vec()));
            Ok(payload.len())
        })
        .unwrap();

    assert_eq!(dirty, vec![0, 5]);
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].0, 0);
    assert_eq!(seen[0].1, b"block0".to_vec());
    assert_eq!(seen[1].0, 5);
    assert_eq!(seen[1].1, b"block5".to_vec());

    // 清理
    inc.remove_delta(&pax).unwrap();
    assert!(!inc.has_delta_file(&pax));
}

#[test]
fn incremental_read_missing_returns_empty() {
    let dir = tempfile::tempdir().unwrap();
    let pax = dir.path().join("absent.pax");
    let inc = IncrementalCheckpoint::new();
    let dirty = inc.read_delta(&pax, |_idx, _payload| Ok(0)).unwrap();
    assert!(dirty.is_empty());
}

#[test]
fn incremental_read_truncated_file_errors() {
    let dir = tempfile::tempdir().unwrap();
    let pax = dir.path().join("bad.pax");
    let inc = IncrementalCheckpoint::new();

    // 手写一个比 DeltaFileHeader 还小的文件
    let delta_path = inc.delta_path(&pax);
    std::fs::write(&delta_path, b"short").unwrap();

    let err = inc
        .read_delta(&pax, |_idx, _payload| Ok(0))
        .unwrap_err();
    assert!(err.to_string().contains("too small") || err.to_string().contains("InvalidData"));
}

#[test]
fn incremental_read_bad_magic_errors() {
    let dir = tempfile::tempdir().unwrap();
    let pax = dir.path().join("badmagic.pax");
    let inc = IncrementalCheckpoint::new();

    // 写一个 header 大小但 magic 错误的文件（全 0）
    let delta_path = inc.delta_path(&pax);
    let header_size = std::mem::size_of::<u32>() * 3 + 6 + 10; // 见 DeltaFileHeader 布局
    std::fs::write(&delta_path, vec![0u8; header_size + 8]).unwrap();

    let err = inc
        .read_delta(&pax, |_idx, _payload| Ok(0))
        .unwrap_err();
    assert!(err.to_string().contains("magic") || err.to_string().contains("InvalidData"));
}

#[test]
fn incremental_remove_nonexistent_is_ok() {
    let dir = tempfile::tempdir().unwrap();
    let pax = dir.path().join("none.pax");
    let inc = IncrementalCheckpoint::new();
    // remove_delta 对不存在的文件应返回 Ok（内部判 exists）
    assert!(inc.remove_delta(&pax).is_ok());
}
