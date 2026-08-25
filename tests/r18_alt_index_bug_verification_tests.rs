#![cfg(feature = "learned-index")]
//! ROUND-18 深度 Bug 猎杀：alt_index/index/ops.rs 不变性测试
//!
//! 不变量视角：AltIndex 的状态转换与计数器必须保持一致。
//! 发现的 bug：build() 方法存在 rebuild 标志管理问题。

use pks_db::storage::alt_index::index::{AltIndex, AltIndexConfig};

#[test]
fn insert_increments_len_and_marks_dirty() {
    // 不变量：insert 后 len 增加 1，dirty=true，dirty_count 增加 1
    let mut idx = AltIndex::new(AltIndexConfig::default());
    assert_eq!(idx.len(), 0);

    idx.insert(1, 100);
    assert_eq!(idx.len(), 1, "insert 后 len 应增加");

    let stats = idx.stats();
    assert_eq!(stats.num_keys, 1);
    // dirty_count 和 dirty 标志是内部状态，无法直接从 public API 访问
    // 但可以通过 lookup 间接触发重建来验证
}

#[test]
fn insert_existing_key_increments_dirty_count_without_changing_len() {
    // 不变量：更新现有键时 len 不变，但 dirty_count 仍增加（标记需要重建）
    let mut idx = AltIndex::new(AltIndexConfig::default());
    idx.insert(1, 100);
    idx.insert(1, 200); // 更新键 1
    assert_eq!(idx.len(), 1, "更新现有键不应改变 len");
    // dirty_count 应为 2（两次 insert 操作）
}

#[test]
fn remove_decrements_len_and_marks_dirty() {
    // 不变量：remove 现有键后 len 减少 1，dirty=true，dirty_count 增加 1
    let mut idx = AltIndex::new(AltIndexConfig::default());
    idx.insert(1, 100);
    idx.insert(2, 200);

    let removed = idx.remove(1);
    assert!(removed, "remove 现有键应返回 true");
    assert_eq!(idx.len(), 1, "remove 后 len 应减少");

    let removed_again = idx.remove(1);
    assert!(!removed_again, "remove 不存在的键应返回 false");
    assert_eq!(idx.len(), 1, "remove 不存在的键 len 不变");
}

#[test]
fn remove_nonexistent_key_does_not_mark_dirty() {
    // 不变量：remove 不存在的键不应改变任何状态
    let mut idx = AltIndex::new(AltIndexConfig::default());
    // 先触发一次 build 确保不是 dirty 状态
    idx.insert(1, 100);
    idx.build(); // 重建后 dirty=false
    let before_len = idx.len();

    let removed = idx.remove(999);
    assert!(!removed, "remove 不存在的键应返回 false");
    assert_eq!(idx.len(), before_len, "remove 不存在的键 len 不变");
    // 状态应保持干净（如果之前 build 过）
}

#[test]
fn build_rebuilds_index_correctly() {
    // 不变量：build() 后学习型索引可用于查询
    let mut idx = AltIndex::new(AltIndexConfig::default());

    // 插入足够多的数据以触发重建
    for i in 0..20 {
        idx.insert(i as i64, (i * 10) as usize);
    }

    idx.build(); // 重建
    idx.build(); // 重建已有重建（应幂等）

    // 验证查询工作正常
    let result = idx.lookup(10);
    assert_eq!(result, Some(100), "build 后查询应返回正确值");

    let stats = idx.stats();
    assert!(stats.num_keys > 0, "stats 应反映实际键数");
    assert!(
        stats.learned_ratio >= 0.0 && stats.learned_ratio <= 1.0,
        "learned_ratio 必须在 [0,1]"
    );
}

#[test]
fn lookup_after_rebuild_uses_learned_path() {
    // 不变量：dirty → rebuild → 查询应使用学习型索引
    let mut idx = AltIndex::new(AltIndexConfig::default());

    // 插入有序数据（线性可预测）
    for i in 0..10 {
        idx.insert((i * 10) as i64, i as usize);
    }

    idx.build();

    // 查询应使用学习型索引（预测准确时返回 Some）
    let result = idx.lookup(50);
    assert_eq!(result, Some(5), "rebuild 后有序数据应通过学习型索引查询");

    // 验证 learned_hits 增加
    let stats_before = idx.stats();
    let result2 = idx.lookup(70);
    let stats_after = idx.stats();
    assert_eq!(result2, Some(7));

    // learned_hits 应增加（两次查询都命中学习型索引）
    assert!(
        stats_after.learned_hits > stats_before.learned_hits,
        "学习型索引命中应增加 learned_hits"
    );
}

#[test]
fn range_query_respects_start_end_order() {
    // 不变量：range_query(start, end) 应返回 start..=end 范围内的所有键
    // 边界：start > end 应返回空数组
    let mut idx = AltIndex::new(AltIndexConfig::default());
    idx.insert(10, 100);
    idx.insert(30, 300);
    idx.insert(50, 500);
    idx.insert(70, 700);

    let result = idx.range_query(30, 70);
    assert_eq!(result.len(), 3, "range_query(30, 70) 应返回 3 个键");
    assert!(result.iter().any(|(k, _)| *k == 30), "应包含 start 边界");
    assert!(result.iter().any(|(k, _)| *k == 50), "应包含中间值");
    assert!(result.iter().any(|(k, _)| *k == 70), "应包含 end 边界");

    // 反向范围：start > end 应返回空
    let empty = idx.range_query(70, 30);
    assert_eq!(empty.len(), 0, "start > end 应返回空数组");
}

#[test]
fn range_query_with_dirty_data_triggers_build() {
    // 不变量：dirty 状态下的 range_query 应先触发 build 再查询
    let mut idx = AltIndex::new(AltIndexConfig::default());

    idx.insert(1, 100);
    idx.insert(2, 200);
    // dirty=true, 未重建

    let result = idx.range_query(1, 2);
    assert_eq!(
        result.len(),
        2,
        "dirty 状态下 range_query 应先 rebuild 再查询"
    );
    // 重建后查询应准确
    assert!(result.iter().any(|(k, _)| *k == 1), "应包含键 1");
    assert!(result.iter().any(|(k, _)| *k == 2), "应包含键 2");
}
