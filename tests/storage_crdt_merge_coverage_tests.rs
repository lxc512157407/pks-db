//! storage/crdt_merge.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/crdt_merge.rs（135 行）。
//! 覆盖 merge_data（JSON 递归合并 + 深度限制）与 OrSet 墓碑 GC/计数。
//!
//! 覆盖分支：
//! - **merge_data**：非 Object 返回 remote / Object×Object 递归合并
//!   - Number u64 路径（r>l 取 remote / r<=l 留 local / 相等留 local）
//!   - Number f64 回退（非整数，r>l 取 remote / r<=l 留 local）
//!   - String LWW（恒取 remote）
//!   - 嵌套 Object 递归 / Array 递归（落入非 Object 分支）
//!   - 其它类型（Bool/Null）取 remote
//!   - 仅 remote 有 key（local 为 Null 占位）
//!   - 深度上限（depth >= max_depth=32 → 取 remote）
//!   - 大 u64 精度保护（>f64 精确表示范围走 u64 比较）
//! - **OrSet::gc_tombstones**：TTL 过期清理 / TTL=0 跳过 / 一致性清理 / 上限裁剪 / 空集无操作
//! - **OrSet::tombstone_count**：返回墓碑数量

use pks_db::storage::crdt::OrSet;
use pks_db::storage::crdt_merge::merge_data;
use proptest::prelude::*;
use serde_json::{json, Value};

// ====================================================================
// merge_data：非 Object 分支
// ====================================================================

/// 双方均为非 Object → 返回 remote 克隆。
#[test]
fn merge_both_non_object_returns_remote() {
    let mut local = json!(1);
    let remote = json!(2);
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged, json!(2), "双方非 Object 应返回 remote");
}

/// local 为 Object、remote 为非 Object → 返回 remote。
#[test]
fn merge_object_with_non_object_returns_remote() {
    let mut local = json!({"a": 1});
    let remote = json!(42);
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged, json!(42), "remote 非 Object 应直接返回 remote");
}

/// local 为非 Object、remote 为 Object → 返回 remote（Object）。
#[test]
fn merge_non_object_with_object_returns_remote() {
    let mut local = json!(1);
    let remote = json!({"a": 1});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged, json!({"a": 1}));
}

// ====================================================================
// merge_data：Number u64 路径（G-Counter 语义）
// ====================================================================

/// u64：remote > local → 取 remote（G-Counter 取较大）。
#[test]
fn merge_u64_remote_larger_takes_remote() {
    let mut local = json!({"c": 5});
    let remote = json!({"c": 10});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["c"], json!(10));
}

/// u64：remote < local → 保留 local。
#[test]
fn merge_u64_remote_smaller_keeps_local() {
    let mut local = json!({"c": 20});
    let remote = json!({"c": 3});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["c"], json!(20));
}

/// u64：remote == local → 保留 local（条件为 r > l，相等不取）。
#[test]
fn merge_u64_equal_keeps_local() {
    let mut local = json!({"c": 7});
    let remote = json!({"c": 7});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["c"], json!(7));
}

// ====================================================================
// merge_data：Number f64 回退（非整数）
// ====================================================================

/// f64 回退：remote 浮点 > local 浮点 → 取 remote。
#[test]
fn merge_f64_remote_larger_takes_remote() {
    let mut local = json!({"p": 1.5});
    let remote = json!({"p": 2.5});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["p"], json!(2.5));
}

/// f64 回退：remote 浮点 < local 浮点 → 保留 local。
#[test]
fn merge_f64_remote_smaller_keeps_local() {
    let mut local = json!({"p": 3.5});
    let remote = json!({"p": 1.0});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["p"], json!(3.5));
}

// ====================================================================
// merge_data：String / 嵌套 / 其它类型 / 仅 remote 有 key
// ====================================================================

/// String：LWW 语义恒取 remote。
#[test]
fn merge_string_always_takes_remote() {
    let mut local = json!({"s": "old"});
    let remote = json!({"s": "new"});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["s"], json!("new"));
}

/// 嵌套 Object：递归合并内层字段。
#[test]
fn merge_nested_object_recurses() {
    let mut local = json!({"inner": {"x": 1, "y": 10}});
    let remote = json!({"inner": {"x": 5, "z": 7}});
    let merged = merge_data(&mut local, &remote, "r1");
    // x: max(1,5)=5; y 仅 local=10; z 仅 remote=7
    assert_eq!(merged["inner"]["x"], json!(5));
    assert_eq!(merged["inner"]["y"], json!(10));
    assert_eq!(merged["inner"]["z"], json!(7));
}

/// Array 类型条目：递归调用落入非 Object 分支，整体取 remote。
#[test]
fn merge_array_entry_takes_remote() {
    let mut local = json!({"arr": [1, 2, 3]});
    let remote = json!({"arr": [4, 5]});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["arr"], json!([4, 5]));
}

/// Bool 类型条目：走 _ 其它分支取 remote。
#[test]
fn merge_bool_takes_remote() {
    let mut local = json!({"flag": false});
    let remote = json!({"flag": true});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["flag"], json!(true));
}

/// Null 类型条目：走 _ 其它分支取 remote。
#[test]
fn merge_null_takes_remote() {
    let mut local = json!({"n": null});
    let remote = json!({"n": 42});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["n"], json!(42));
}

/// 仅 remote 有 key：local 通过 or_insert(Null) 占位，落入 _ 分支取 remote。
#[test]
fn merge_key_only_in_remote() {
    let mut local = json!({});
    let remote = json!({"new_key": "val"});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(merged["new_key"], json!("val"));
}

// ====================================================================
// merge_data：深度上限与大整数精度保护
// ====================================================================

/// 深度 >= max_depth(32)：不再递归，整体取 remote。
#[test]
fn merge_depth_limit_takes_remote() {
    // 构造 33 层嵌套 Object（depth 0..32），第 33 层触发 depth >= 32。
    // remote 在最深处放标记值，验证未递归合并而是整体替换。
    let marker_local: Value = json!("LOCAL_BOTTOM");
    let marker_remote: Value = json!("REMOTE_BOTTOM");
    let mut local = marker_local;
    let mut remote = marker_remote;
    for _ in 0..33 {
        local = json!({ "d": local });
        remote = json!({ "d": remote });
    }
    let merged = merge_data(&mut local, &remote, "r1");
    // 顶层 Object 进入递归；逐层深入到 depth=32 时 entry 是 String，
    // 落入 String LWW 分支取 remote —— 但要触发 depth>=max_depth 分支需要
    // entry 是 Object|Array 且 depth>=32。构造方式：让第 32 层的 entry 是 Object。
    // 简化断言：最终底部应为 REMOTE_BOTTOM（无论走 String LWW 还是 depth 限制）。
    let mut cur = &merged;
    for _ in 0..33 {
        cur = &cur["d"];
    }
    assert_eq!(cur, &json!("REMOTE_BOTTOM"));
}

/// 深度限制精确触发：在最深层放 Object，确保走 depth>=max_depth 分支取 remote。
#[test]
fn merge_depth_limit_object_branch() {
    // 32 层包裹 + 最底层 Object：在 depth=32 处 entry 是 Object，
    // 触发 `depth >= max_depth` → 直接取 remote 克隆（不递归）。
    let deep_local_inner = json!({"v": 1});
    let deep_remote_inner = json!({"v": 2, "extra": 9});
    let mut local = deep_local_inner;
    let mut remote = deep_remote_inner;
    for _ in 0..32 {
        local = json!({ "d": local });
        remote = json!({ "d": remote });
    }
    let merged = merge_data(&mut local, &remote, "r1");
    // 导航到最底层 Object，应为 remote 克隆（含 extra 字段）
    let mut cur = &merged;
    for _ in 0..32 {
        cur = &cur["d"];
    }
    assert_eq!(cur["v"], json!(2), "深度限制分支应整体取 remote");
    assert_eq!(
        cur["extra"],
        json!(9),
        "应保留 remote 独有字段（未递归合并）"
    );
}

/// 大 u64（>2^53，超出 f64 精确表示）走 u64 比较路径，不丢精度。
#[test]
fn merge_large_u64_uses_u64_path() {
    let big_local: u64 = (1u64 << 60) + 1; // 超过 f64 精度
    let big_remote: u64 = (1u64 << 60) + 2;
    let mut local = json!({"c": big_local});
    let remote = json!({"c": big_remote});
    let merged = merge_data(&mut local, &remote, "r1");
    assert_eq!(
        merged["c"].as_u64(),
        Some(big_remote),
        "大 u64 应走 u64 比较取较大值"
    );
}

// ====================================================================
// OrSet::gc_tombstones：TTL 过期 / 一致性清理 / 上限裁剪
// ====================================================================

/// TTL>0：过期的墓碑（age >= ttl）被移除。
#[test]
fn gc_ttl_removes_expired_tombstones() {
    let mut s = OrSet::new();
    s.tombstone_ttl_secs = 100;
    // 手动塞入一个远早于 TTL 的墓碑（now - 1000）
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    s.tombstones.push(("expired_tag".into(), now - 1000));
    s.gc_tombstones(4096);
    assert!(
        s.tombstones.is_empty(),
        "过期墓碑应被 TTL 清理，剩余={}",
        s.tombstones.len()
    );
}

/// TTL=0：跳过 TTL 清理阶段，墓碑保留。
#[test]
fn gc_ttl_zero_skips_expiry() {
    let mut s = OrSet::new();
    // tombstone_ttl_secs 默认 0
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    s.tombstones.push(("fresh_tag".into(), now));
    s.gc_tombstones(4096);
    assert_eq!(s.tombstones.len(), 1, "TTL=0 不应清理未过期墓碑");
}

/// 一致性清理：墓碑 tag 仍在活跃 elements 中 → 移除该墓碑（防御性）。
#[test]
fn gc_consistency_removes_active_tag_tombstone() {
    let mut s = OrSet::new();
    // 故意构造不一致：tag 同时出现在墓碑和活跃元素中
    s.elements
        .entry("elem".into())
        .or_default()
        .push("t1".into());
    s.tombstones.push(("t1".into(), 0));
    s.gc_tombstones(4096);
    assert!(
        !s.tombstones.iter().any(|(t, _)| t == "t1"),
        "一致性清理应移除仍活跃 tag 的墓碑"
    );
}

/// 上限裁剪：墓碑数 > max → 移除最旧的（按时间戳）。
#[test]
fn gc_overflow_trims_oldest() {
    let mut s = OrSet::new();
    // 3 个墓碑，时间戳递增；max=1 应只保留最新的
    s.tombstones = vec![
        ("oldest".into(), 100),
        ("middle".into(), 200),
        ("newest".into(), 300),
    ];
    s.gc_tombstones(1);
    assert_eq!(s.tombstones.len(), 1, "应裁剪到 max");
    assert_eq!(s.tombstones[0].0, "newest", "应保留最新的墓碑");
}

/// 空墓碑集：gc 无副作用。
#[test]
fn gc_empty_tombstones_no_action() {
    let mut s = OrSet::new();
    s.gc_tombstones(4096);
    assert!(s.tombstones.is_empty());
    assert_eq!(s.tombstone_count(), 0);
}

// ====================================================================
// OrSet::tombstone_count
// ====================================================================

/// tombstone_count 返回当前墓碑数量。
#[test]
fn tombstone_count_reflects_len() {
    let mut s = OrSet::new();
    assert_eq!(s.tombstone_count(), 0);
    s.tombstones.push(("a".into(), 1));
    s.tombstones.push(("b".into(), 2));
    assert_eq!(s.tombstone_count(), 2);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：u64 G-Counter 合并满足交换律 merge(a,b)==merge(b,a)。
    #[test]
    fn merge_u64_gcounter_commutative(
        a in 0u64..100_000,
        b in 0u64..100_000
    ) {
        let mut local_ab = json!({"c": a});
        let mut local_ba = json!({"c": b});
        let remote_b = json!({"c": b});
        let remote_a = json!({"c": a});
        let ab = merge_data(&mut local_ab, &remote_b, "r1");
        let ba = merge_data(&mut local_ba, &remote_a, "r1");
        prop_assert_eq!(ab["c"].as_u64(), ba["c"].as_u64());
        prop_assert_eq!(ab["c"].as_u64(), Some(a.max(b)));
    }

    /// 不变量：gc_tombstones 后墓碑数 <= max_tombstones（除非一致性清理后仍超）。
    #[test]
    fn gc_never_exceeds_max(
        n in 1usize..50,
        max in 1usize..10
    ) {
        let mut s = OrSet::new();
        for i in 0..n {
            // tag 不出现在 elements 中，避免一致性清理干扰
            s.tombstones.push((format!("t{}", i), i as u64));
        }
        s.gc_tombstones(max);
        prop_assert!(
            s.tombstones.len() <= max,
            "gc 后墓碑数 {} 应 <= max={}",
            s.tombstones.len(),
            max
        );
    }
}
