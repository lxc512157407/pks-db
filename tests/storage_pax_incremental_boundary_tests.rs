//! pax_incremental 阶段 2 深度加固边界 + 异常测试
//!
//! 补充 `pax_incremental_tests.rs` + `storage_pax_incremental_*_coverage_tests.rs` 未覆盖的
//! IncrementalCheckpoint 边界盲区：
//! - write_delta 无脏块早返回 / read_delta 文件不存在 / read_delta 损坏魔数 / 文件过小
//! - delta_path 生成 / has_delta_file 缺失 / remove_delta 不存在
//! - should_merge 默认阈值(64) / with_merge_threshold(0) / mark_all_dirty 委托
//! - read_delta consumed 超读检测（read_block_fn 返回 > payload.len()）
//! - BlockDirtyMap mark_all_dirty(0) 与 is_dirty 超大索引
//! - DoubleBuffer swap 循环幂等性 proptest
//!
//! 注：delta.rs 编解码 + BitPatch + DoubleBuffer + BlockDirtyMap 常规操作
//! 已被 `delta_coverage_tests.rs` / `storage_pax_incremental_double_buffer_coverage_tests.rs` /
//! `storage_pax_incremental_block_dirty_stats_coverage_tests.rs` 充分覆盖，本文件不重复。

use proptest::prelude::*;
use tempfile::tempdir;

use pks_db::storage::pax_incremental::{
    BlockDirtyMap, DoubleBuffer, DoubleBufferState, IncrementalCheckpoint,
};

// ===========================================================================
// IncrementalCheckpoint — write_delta 边界
// ===========================================================================

/// 无脏块时 write_delta 直接返回 Ok 且不创建文件。
#[test]
fn incremental_write_delta_no_dirty_blocks_returns_ok_no_file() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("empty.pax");
    let ckpt = IncrementalCheckpoint::new();

    let result = ckpt.write_delta(&pax_path, 10, |_w, _idx| Ok(()));

    assert!(result.is_ok(), "无脏块应直接返回 Ok");
    assert!(
        !ckpt.has_delta_file(&pax_path),
        "无脏块不应创建增量文件"
    );
}

/// write_delta 后 has_delta_file 返回 true。
#[test]
fn incremental_write_delta_creates_file_detected_by_has_delta_file() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("has.pax");
    let ckpt = IncrementalCheckpoint::new();
    ckpt.mark_block_dirty(0);

    ckpt
        .write_delta(&pax_path, 5, |w, idx| {
            w.extend_from_slice(&(idx as u32).to_le_bytes());
            Ok(())
        })
        .expect("write_delta 应成功");

    assert!(ckpt.has_delta_file(&pax_path));
}

// ===========================================================================
// IncrementalCheckpoint — read_delta 边界与错误路径
// ===========================================================================

/// read_delta 文件不存在时返回空 Vec。
#[test]
fn incremental_read_delta_nonexistent_returns_empty_vec() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("nope.pax");
    let ckpt = IncrementalCheckpoint::new();

    let result = ckpt.read_delta(&pax_path, |_idx, _data| Ok(0));

    let blocks = result.expect("不存在的文件应 Ok 返回空 Vec");
    assert!(blocks.is_empty());
}

/// read_delta 文件魔数错误 → InvalidData。
#[test]
fn incremental_read_delta_corrupt_magic_returns_error() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("badmagic.pax");
    let ckpt = IncrementalCheckpoint::new();
    // 写入 28 字节（DeltaFileHeader 大小），但魔数错误
    let corrupt = b"XXXXXX" // 错误魔数
        .iter()
        .chain(&1u32.to_le_bytes()) // version
        .chain(&0u32.to_le_bytes()) // num_dirty_blocks
        .chain(&0u32.to_le_bytes()) // total_blocks
        .chain(&[0u8; 10]) // reserved
        .copied()
        .collect::<Vec<u8>>();
    std::fs::write(ckpt.delta_path(&pax_path), &corrupt).expect("写入测试文件失败");

    let result = ckpt.read_delta(&pax_path, |_idx, _data| Ok(0));

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("magic"), "应提及 magic: {err}");
}

/// read_delta 文件小于 DeltaFileHeader 大小 → InvalidData。
#[test]
fn incremental_read_delta_file_too_small_returns_error() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("tiny.pax");
    let ckpt = IncrementalCheckpoint::new();
    std::fs::write(ckpt.delta_path(&pax_path), b"short").expect("写入过小文件失败");

    let result = ckpt.read_delta(&pax_path, |_idx, _data| Ok(0));

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("small"), "应提及 too small: {err}");
}

/// read_delta payload 截断（声明的 payload_len 超过文件尾部）→ InvalidData。
#[test]
fn incremental_read_delta_payload_truncated_returns_error() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("trunc_payload.pax");
    let ckpt = IncrementalCheckpoint::new();
    ckpt.mark_block_dirty(0);
    // 写入合法增量文件
    ckpt
        .write_delta(&pax_path, 5, |w, _idx| {
            w.extend_from_slice(&[0xAA; 32]);
            Ok(())
        })
        .expect("write_delta 应成功");
    // 截断文件尾部
    let delta_path = ckpt.delta_path(&pax_path);
    let data = std::fs::read(&delta_path).expect("读取文件失败");
    std::fs::write(&delta_path, &data[..data.len() - 10]).expect("截断写入失败");

    let result = ckpt.read_delta(&pax_path, |_idx, _data| Ok(0));

    assert!(result.is_err(), "截断的 payload 应返回错误");
}

/// read_delta 中 read_block_fn 返回 consumed > payload.len() → InvalidData (over-read)。
#[test]
fn incremental_read_delta_block_fn_overread_returns_error() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("overread.pax");
    let ckpt = IncrementalCheckpoint::new();
    ckpt.mark_block_dirty(0);

    ckpt
        .write_delta(&pax_path, 1, |w, _idx| {
            w.extend_from_slice(&[0xBB; 16]);
            Ok(())
        })
        .expect("write_delta 应成功");

    let result = ckpt.read_delta(&pax_path, |_idx, _data| Ok(999)); // consumed=999 > payload.len()

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("over-read"), "应提及 over-read: {err}");
}

// ===========================================================================
// IncrementalCheckpoint — 路径 / 清理 / 阈值
// ===========================================================================

/// delta_path 将 .pax 替换为 .pax_delta。
#[test]
fn incremental_delta_path_replaces_extension() {
    let ckpt = IncrementalCheckpoint::new();
    let pax_path = std::path::Path::new("data/table.pax");

    let delta = ckpt.delta_path(pax_path);

    assert_eq!(
        delta.file_name().unwrap(),
        "table.pax_delta",
        "应将扩展名替换为 pax_delta"
    );
}

/// has_delta_file 在文件不存在时返回 false。
#[test]
fn incremental_has_delta_file_returns_false_when_absent() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("never.pax");
    let ckpt = IncrementalCheckpoint::new();

    assert!(!ckpt.has_delta_file(&pax_path));
}

/// remove_delta 在文件不存在时返回 Ok（幂等）。
#[test]
fn incremental_remove_delta_nonexistent_returns_ok() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("ghost.pax");
    let ckpt = IncrementalCheckpoint::new();

    let result = ckpt.remove_delta(&pax_path);

    assert!(result.is_ok(), "删除不存在的增量文件应 Ok");
}

/// remove_delta 删除已存在的增量文件后 has_delta_file 返回 false。
#[test]
fn incremental_remove_delta_deletes_existing_file() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("removable.pax");
    let ckpt = IncrementalCheckpoint::new();
    ckpt.mark_block_dirty(0);
    ckpt
        .write_delta(&pax_path, 1, |w, _idx| {
            w.push(0x01);
            Ok(())
        })
        .expect("write_delta 应成功");
    assert!(ckpt.has_delta_file(&pax_path));

    ckpt.remove_delta(&pax_path).expect("remove 应成功");

    assert!(!ckpt.has_delta_file(&pax_path));
}

/// 默认 merge 阈值 = 64：脏块 < 64 时 should_merge 返回 false。
#[test]
fn incremental_should_merge_default_threshold_is_64() {
    let ckpt = IncrementalCheckpoint::new();

    for i in 0..63 {
        ckpt.mark_block_dirty(i);
    }
    assert!(!ckpt.should_merge(), "63 < 64 不应合并");

    ckpt.mark_block_dirty(63);
    assert!(ckpt.should_merge(), "64 >= 64 应合并");
}

/// with_merge_threshold(0) 使 should_merge 立即为 true（0 脏块也满足）。
#[test]
fn incremental_merge_threshold_zero_triggers_immediately() {
    let ckpt = IncrementalCheckpoint::new().with_merge_threshold(0);

    assert!(ckpt.should_merge(), "阈值 0 时即使无脏块也应返回 true");
}

/// mark_all_dirty 委托到 BlockDirtyMap，标记后 dirty_blocks 返回全部。
#[test]
fn incremental_mark_all_dirty_delegates_to_block_dirty_map() {
    let ckpt = IncrementalCheckpoint::new();
    ckpt.mark_all_dirty(10);

    let dirty = ckpt.dirty_blocks();
    assert_eq!(dirty.len(), 10);
    assert_eq!(ckpt.dirty_count(), 10);
}

/// reset 清除所有脏标记。
#[test]
fn incremental_reset_clears_all_dirty() {
    let ckpt = IncrementalCheckpoint::new();
    ckpt.mark_block_dirty(1);
    ckpt.mark_block_dirty(5);
    assert_eq!(ckpt.dirty_count(), 2);

    ckpt.reset();

    assert_eq!(ckpt.dirty_count(), 0);
    assert!(ckpt.dirty_blocks().is_empty());
}

/// write_delta → read_delta 端到端往返：多个脏块按序还原。
#[test]
fn incremental_write_then_read_delta_roundtrip_multiple_blocks() {
    let dir = tempdir().expect("创建临时目录失败");
    let pax_path = dir.path().join("multi.pax");
    let ckpt = IncrementalCheckpoint::new();
    ckpt.mark_block_dirty(2);
    ckpt.mark_block_dirty(5);
    ckpt.mark_block_dirty(8);

    ckpt
        .write_delta(&pax_path, 10, |w, block_idx| {
            // 每块写入：4 字节 block_idx + 4 字节固定标记
            w.extend_from_slice(&(block_idx as u32).to_le_bytes());
            w.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
            Ok(())
        })
        .expect("write_delta 应成功");

    let mut read_back = Vec::new();
    let dirty = ckpt
        .read_delta(&pax_path, |block_idx, data| {
            assert_eq!(data.len(), 8, "每块应为 8 字节");
            let idx = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
            assert_eq!(idx, block_idx, "块索引应一致");
            let marker = u32::from_le_bytes(data[4..8].try_into().unwrap());
            assert_eq!(marker, 0xDEAD_BEEF);
            read_back.push(block_idx);
            Ok(8)
        })
        .expect("read_delta 应成功");

    assert_eq!(dirty, vec![2, 5, 8]);
    assert_eq!(read_back, vec![2, 5, 8]);
}

// ===========================================================================
// BlockDirtyMap — 少量补充盲区
// ===========================================================================

/// mark_all_dirty(0) 不标记任何块，dirty_count 仍为 0。
#[test]
fn block_dirty_map_mark_all_dirty_zero_blocks_is_noop() {
    let map = BlockDirtyMap::new();

    map.mark_all_dirty(0);

    assert_eq!(map.dirty_count(), 0);
    assert!(map.dirty_blocks().is_empty());
    assert!(!map.has_dirty());
}

/// is_dirty 对超大索引（远超 extended 长度）返回 false，不 panic。
#[test]
fn block_dirty_map_is_dirty_huge_index_returns_false_no_panic() {
    let map = BlockDirtyMap::new();
    map.mark_block_dirty(100);

    // 查询远超 extended 长度的索引
    assert!(!map.is_dirty(usize::MAX / 2));
    assert!(!map.is_dirty(999_999));
    assert!(map.is_dirty(100), "已标记的块应仍为脏");
}

/// dirty_blocks 在 base 和 extended 同时有脏块时，base 排在前。
#[test]
fn block_dirty_map_dirty_blocks_base_before_extended() {
    let map = BlockDirtyMap::new();
    map.mark_block_dirty(70); // extended
    map.mark_block_dirty(3); // base
    map.mark_block_dirty(64); // extended 首位

    let dirty = map.dirty_blocks();

    // base 块（3）应在 extended 块（64, 70）之前
    assert_eq!(dirty, vec![3, 64, 70]);
}

// ===========================================================================
// proptest 不变量 3：DoubleBuffer swap 循环幂等性
// ===========================================================================

/// 不变量：任意次数的 begin_checkpoint → end_checkpoint 循环后，
/// 状态始终回到 Normal，且 checkpoint_count 等于循环次数。
#[test]
fn proptest_double_buffer_swap_cycle_idempotent() {
    proptest!(
        |(cycles in 0u32..20,
          initial in any::<i64>())| {
            let buf = DoubleBuffer::new(initial);

            for i in 0..cycles {
                buf.begin_checkpoint();
                prop_assert_eq!(
                    buf.state(),
                    DoubleBufferState::Checkpointing,
                    "第 {} 轮 begin 后应为 Checkpointing",
                    i
                );
                buf.end_checkpoint();
                prop_assert_eq!(
                    buf.state(),
                    DoubleBufferState::Normal,
                    "第 {} 轮 end 后应回到 Normal",
                    i
                );
            }

            prop_assert_eq!(buf.checkpoint_count(), cycles as u64);
            // active 未被 checkpoint 修改
            prop_assert_eq!(buf.read(|v| *v), initial);
        }
    )
}

/// 不变量：checkpoint 期间写入 active，end 后 read 反映 active 最新值（隔离性）。
#[test]
fn proptest_double_buffer_write_during_checkpoint_visible_after_end() {
    proptest!(
        |(initial in prop::collection::vec(any::<i32>(), 0..20),
          writes in prop::collection::vec(any::<i32>(), 0..10))| {
            let buf = DoubleBuffer::new(initial.clone());

            buf.begin_checkpoint();
            // checkpoint 期间写入
            for &w in &writes {
                buf.write(|v| v.push(w));
            }
            // 快照应独立于后续写入（begin_checkpoint 返回的 snapshot 是初始值）
            buf.end_checkpoint();

            // end 后读 active 应包含全部写入
            let final_val = buf.read(|v| v.clone());
            let mut expected = initial.clone();
            expected.extend_from_slice(&writes);
            prop_assert_eq!(final_val, expected);
        }
    )
}
