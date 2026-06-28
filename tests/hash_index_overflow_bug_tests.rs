//! hash_index for_each_entry overflow bug 验证测试
//!
//! 验证 for_each_entry 修复后正确遍历 overflow 条目。
//! Bug：修复前 for_each_entry 只遍历 OCCUPIED 槽位，遗漏 overflow map 条目，
//! 与 collect_all_offsets / iter_entries / len 不一致。
//! 唯一调用方 build_secondary_indexes 在 overflow 场景下重建不完整的二级索引。

use pks_db::storage::bitcask::index::{Index, ReplaceResult};

/// 核心验证：for_each_entry 在 overflow 场景下与 len/iter_entries 一致。
///
/// 触发 overflow：通过 key_verifier mock 让 migrate_to_overflow 执行
/// （key_verifier 返回与插入 key 不同的值 → 哈希碰撞假象 → 退化到 overflow）。
#[test]
fn for_each_entry_includes_overflow_after_fix() {
    let index = Index::new();

    // 第一次：正常插入 key1 → offset 100
    index.replace(b"key1", 100, |_| None);

    // 第二次：同 key1 但 key_verifier 声称 offset 100 处 key 是 "original"
    // → handle_occupied_match 走 Some(_) ≠ key 分支 → migrate_to_overflow
    let r = index.replace(b"key1", 200, |_| Some(b"original".to_vec()));
    assert!(
        matches!(r, ReplaceResult::Inserted),
        "migrate_to_overflow 应返回 Inserted"
    );

    // 确认 overflow 有条目
    let total = index.len();
    assert_eq!(total, 2, "overflow 应有 2 个条目");
    assert_eq!(
        index.iter_entries().len(),
        2,
        "iter_entries 应含 overflow"
    );

    // for_each_entry 应与 len/iter_entries 一致
    let mut count = 0;
    let mut offsets = Vec::new();
    index.for_each_entry(|_key, offset| {
        count += 1;
        offsets.push(offset);
    });
    assert_eq!(
        count, total,
        "for_each_entry 计数应等于 len()，修复前为 0（遗漏 overflow）"
    );
    offsets.sort();
    assert_eq!(offsets, vec![100, 200]);
}

/// 对照组：无 overflow 时 for_each_entry 行为不变。
#[test]
fn for_each_entry_normal_case_unchanged() {
    let index = Index::new();
    index.replace(b"a", 1, |_| None);
    index.replace(b"b", 2, |_| None);

    let mut count = 0;
    index.for_each_entry(|_, _| {
        count += 1;
    });
    assert_eq!(count, 2);
    assert_eq!(count, index.len());
}

/// get 在 overflow 场景下通过 get_from_overflow 精确匹配。
#[test]
fn get_overflow_precise_key_match() {
    let index = Index::new();
    index.replace(b"key1", 100, |_| None);
    index.replace(b"key1", 200, |_| Some(b"original".to_vec()));

    // overflow 中有 [("original", 100), ("key1", 200)]
    // get("key1") → OVERFLOW 分支 → 精确匹配 key1 → 200
    assert_eq!(index.get(b"key1"), Some(200));
}

/// remove 从 overflow 删除后剩 1 条 → 退化回 OCCUPIED。
///
/// 注意：overflow 条目注册在 key1 的 hash 下（migrate_to_overflow 用
/// hash_key(key1) 做 key）。remove 必须用 hash 匹配的 key 才能命中
/// OVERFLOW 槽位——真实碰撞场景中碰撞 key 的 hash 相同，自然匹配。
#[test]
fn remove_from_overflow_then_degrades() {
    let index = Index::new();
    index.replace(b"key1", 100, |_| None);
    index.replace(b"key1", 200, |_| Some(b"original".to_vec()));

    // overflow 有 [("original", 100), ("key1", 200)]，注册在 key1 的 hash 下
    // remove(b"key1") → hash 匹配 → OVERFLOW 分支 → 删除 key1 条目
    let old = index.remove(b"key1", |_| true);
    assert_eq!(old, Some(200));
    // 剩 1 条 → 退化回 OCCUPIED（remove_from_overflow L91-97）
    assert_eq!(index.len(), 1);
}
