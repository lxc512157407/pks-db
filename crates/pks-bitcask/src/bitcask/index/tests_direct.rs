//! DirectIndex 单元测试

use super::direct_index::DirectIndex;

#[test]
fn test_direct_index_append() {
    let di = DirectIndex::with_capacity(200);
    for i in 0..100 {
        let key = di.append(i as u64 * 1000);
        assert_eq!(key, i as i64);
    }
    for i in 0..100 {
        assert_eq!(di.get(i), Some(i as u64 * 1000));
    }
}

#[test]
fn test_direct_index_set() {
    let di = DirectIndex::with_capacity(100);
    di.set(5, 555);
    di.set(10, 1010);
    di.set(0, 42);
    assert_eq!(di.get(0), Some(42));
    assert_eq!(di.get(5), Some(555));
    assert_eq!(di.get(10), Some(1010));
    assert_eq!(di.get(1), None);
    assert_eq!(di.get(99), None);
}

#[test]
fn test_direct_index_mark_removed() {
    let di = DirectIndex::with_capacity(100);
    di.set(7, 777);
    assert_eq!(di.get(7), Some(777));
    di.mark_removed(7);
    assert_eq!(di.get(7), None);
    di.set(7, 888);
    assert_eq!(di.get(7), Some(888));
}

#[test]
fn test_direct_index_collect_offsets() {
    let di = DirectIndex::with_capacity(100);
    for i in 0..10 {
        di.append(i as u64 * 10);
    }
    di.mark_removed(2);
    di.mark_removed(5);
    di.mark_removed(8);
    let offsets = di.collect_offsets();
    assert_eq!(offsets.len(), 7);
    let expected: Vec<u64> = [0, 10, 30, 40, 60, 70, 90].to_vec();
    assert_eq!(offsets, expected);
}

#[test]
fn test_direct_index_max_key() {
    let di = DirectIndex::with_capacity(200);
    assert_eq!(di.max_key(), 0);
    di.append(100);
    assert_eq!(di.max_key(), 1);
    di.append(200);
    assert_eq!(di.max_key(), 2);
    di.set(10, 1010);
    assert_eq!(di.max_key(), 11);
    di.set(5, 555);
    assert_eq!(di.max_key(), 11);
}

#[test]
fn test_direct_index_capacity_overflow() {
    let di = DirectIndex::with_capacity(5);
    let mut keys = Vec::new();
    for i in 0..10 {
        keys.push(di.append(i as u64 * 100));
    }
    // 动态扩容：所有 append 都成功，不再返回 -1 哨兵
    for i in 0..10 {
        assert_eq!(
            keys[i], i as i64,
            "append {} should succeed via auto-grow",
            i
        );
    }
    for i in 0..10 {
        assert_eq!(di.get(i), Some(i as u64 * 100));
    }
    assert_eq!(di.max_key(), 10);
    assert_eq!(di.collect_offsets().len(), 10);
}

#[test]
fn test_direct_index_set_overwrite() {
    let di = DirectIndex::with_capacity(50);
    di.set(5, 100);
    assert_eq!(di.get(5), Some(100));
    di.set(5, 200);
    assert_eq!(di.get(5), Some(200));
    di.set(5, 300);
    assert_eq!(di.get(5), Some(300));
    assert_eq!(di.max_key(), 6);
}

#[test]
fn test_direct_index_get_out_of_bounds() {
    let di = DirectIndex::with_capacity(10);
    assert_eq!(di.get(0), None);
    assert_eq!(di.get(9), None);
    assert_eq!(di.get(10), None);
    assert_eq!(di.get(100), None);
    assert_eq!(di.get(i64::MAX), None);
}

#[test]
fn test_direct_index_set_beyond_capacity() {
    let di = DirectIndex::with_capacity(5);
    // 动态扩容：set 超出初始容量时自动 grow，不再静默丢失
    di.set(100, 999);
    assert_eq!(di.get(100), Some(999));
    assert_eq!(di.max_key(), 101);
}

#[test]
fn test_direct_index_mark_removed_nonexistent() {
    let di = DirectIndex::with_capacity(10);
    di.mark_removed(0);
    di.mark_removed(99);
    di.mark_removed(i64::MAX);
}

#[test]
fn test_direct_index_collect_offsets_empty() {
    let di = DirectIndex::with_capacity(100);
    assert!(di.collect_offsets().is_empty());
}

#[test]
fn test_direct_index_collect_offsets_all_marked_removed() {
    let di = DirectIndex::with_capacity(100);
    for i in 0..10 {
        di.append(i as u64 * 10);
    }
    for i in 0..10 {
        di.mark_removed(i);
    }
    assert!(di.collect_offsets().is_empty());
}

#[test]
fn test_direct_index_many_keys() {
    let n = 5000;
    let di = DirectIndex::with_capacity(n);
    for i in 0..n {
        assert_eq!(di.append(i as u64), i as i64);
    }
    assert_eq!(di.max_key() as usize, n);
    for i in 0..n {
        assert_eq!(di.get(i as i64), Some(i as u64));
    }
    for i in (0..n).step_by(2) {
        di.mark_removed(i as i64);
    }
    assert_eq!(di.collect_offsets().len(), n / 2);
    for i in (1..n).step_by(2) {
        assert_eq!(di.get(i as i64), Some(i as u64));
    }
    for i in (0..n).step_by(2) {
        assert_eq!(di.get(i as i64), None);
    }
}

/// SLT index/delete/10000 漏删复现（probe3）：无 WHERE 全表扫 5121 行只回 51 行。
/// DirectIndex 单键 set 5121 次后 collect_offsets 必须收齐。
#[test]
fn test_direct_index_5121_keys_no_loss() {
    let di = DirectIndex::with_capacity(64);
    for pk in 0..5121i64 {
        di.set(pk, pk as u64 + 1);
    }
    let offsets = di.collect_offsets();
    assert_eq!(offsets.len(), 5121,
        "5121 键 collect_offsets 实收 {}（漏 {}）", offsets.len(), 5121 - offsets.len());
}
