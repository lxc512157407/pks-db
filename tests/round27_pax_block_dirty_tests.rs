//! ROUND-27 — BlockDirtyMap（src/storage/pax_incremental/block_dirty_map.rs）边界/不变量猎杀
//!
//! 既有测试只对**全新空 map** 调 mark_all_dirty（ext 为空 → resize 全填 true），漏掉了
//! 「ext 已有 clean 缺口再 mark_all_dirty」的真实场景。本探针揭示该 bug。

use pks_db::storage::pax_incremental::BlockDirtyMap;

/// mark_all_dirty(N>64) 必须把扩展区 [64, N) **全部**置脏——即便其中某些块先前是 clean。
///
/// 复现：先标 64、66 脏（block 65 = ext[1] 留为 clean 缺口），再 mark_all_dirty(70)。
/// 原实现 `ext.resize(total_blocks-64, true)` 只给 resize 新增的槽填 true，
/// 已存在的 ext[1]=false 残留 → block 65 漏标，dirty_count 也偏小（69 而非 70）。
#[test]
fn block_dirty_mark_all_after_partial_dirty_fills_clean_gap() {
    let map = BlockDirtyMap::new();
    map.mark_block_dirty(64);
    map.mark_block_dirty(66);
    // 前置：block 65 确实 clean（缺口）
    assert!(map.is_dirty(64));
    assert!(!map.is_dirty(65), "前置：block 65 应为 clean");
    assert!(map.is_dirty(66));

    // mark_all_dirty(70)：块 0..70 必须全部为脏
    map.mark_all_dirty(70);

    // 揭示性断言：block 65 必须被标脏（当前实现漏标 → 失败 = bug）
    assert!(
        map.is_dirty(65),
        "mark_all_dirty(70) 必须把先前 clean 的 block 65 也标脏"
    );
    // dirty_count 必须恰好 70（当前实现返回 69）
    assert_eq!(
        map.dirty_count(),
        70,
        "mark_all_dirty(70) 后 dirty_count 必须为 70（base64 + ext6），实际偏小"
    );
    // 全量校验：0..70 全脏，70+ 不脏
    for i in 0..70 {
        assert!(map.is_dirty(i), "mark_all_dirty(70) 后块 {i} 应为脏");
    }
    assert!(
        !map.is_dirty(70),
        "块 70 超出 mark_all_dirty(70) 范围，不应脏"
    );
}

/// 对照：全新空 map 上 mark_all_dirty(100) 仍正确（既有测试已覆盖，回归保护）。
#[test]
fn block_dirty_mark_all_100_on_fresh_map_still_correct() {
    let map = BlockDirtyMap::new();
    map.mark_all_dirty(100);
    assert_eq!(map.dirty_count(), 100);
    for i in 0..100 {
        assert!(map.is_dirty(i));
    }
}

/// mark_all_dirty(65)：恰好跨入 extended 1 个块。
#[test]
fn block_dirty_mark_all_65_boundary() {
    let map = BlockDirtyMap::new();
    // 预先标 block 64 为 clean 状态（先脏后清，制造 ext 里的 false 槽）
    map.mark_block_dirty(64);
    map.clear_block(64);
    assert!(!map.is_dirty(64));

    map.mark_all_dirty(65);
    assert_eq!(
        map.dirty_count(),
        65,
        "mark_all_dirty(65) 应得 65（base64+ext1）"
    );
    for i in 0..65 {
        assert!(map.is_dirty(i), "块 {i} 应脏");
    }
}

/// clear_block 清除后 is_dirty=false、dirty_count 递减；越界 clear_block 不 panic。
#[test]
fn block_dirty_clear_block_and_out_of_range_no_panic() {
    let map = BlockDirtyMap::new();
    map.mark_block_dirty(5);
    map.mark_block_dirty(70);
    assert_eq!(map.dirty_count(), 2);
    map.clear_block(5);
    assert!(!map.is_dirty(5));
    assert_eq!(map.dirty_count(), 1);
    // 越界 clear_block 不 panic（base/extended 都有边界判断）
    map.clear_block(9999);
    map.clear_block(usize::MAX);
    assert_eq!(map.dirty_count(), 1, "越界 clear_block 不应改变计数");
}

/// reset 清空全部；has_dirty 反映状态。
#[test]
fn block_dirty_reset_and_has_dirty() {
    let map = BlockDirtyMap::new();
    assert!(!map.has_dirty());
    map.mark_block_dirty(3);
    map.mark_block_dirty(80);
    assert!(map.has_dirty());
    assert_eq!(map.dirty_count(), 2);
    map.reset();
    assert!(!map.has_dirty());
    assert_eq!(map.dirty_count(), 0);
    assert!(map.dirty_blocks().is_empty());
}

/// 重复 mark 同一块 → dirty_count 仍为 1（幂等）。
#[test]
fn block_dirty_mark_idempotent() {
    let map = BlockDirtyMap::new();
    for _ in 0..5 {
        map.mark_block_dirty(10);
    }
    assert_eq!(map.dirty_count(), 1, "重复 mark 同块应幂等，count=1");
    map.mark_block_dirty(75);
    for _ in 0..5 {
        map.mark_block_dirty(75);
    }
    assert_eq!(map.dirty_count(), 2, "extended 区重复 mark 同块应幂等");
}
