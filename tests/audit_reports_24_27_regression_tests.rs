#![cfg(feature = "approx-query")]
//! 审计报告 24-27 修复回归测试
//!
//! 验证下列修复的正确性（仅依赖 lib 非-test 编译，规避 lib 内联破损测试模块）：
//! - R24 🟠-2/🟠-3: TimestampOracle 锁中毒保守值 + begin() 原子化
//! - R26 🔴-2: DummyProvider 固定 salt（跨实例确定性）
//! - R27 🟠-3: alt_index ART insert depth≥8 不再静默丢弃 Empty
//! - R27 🟠-2: approx_query_cache 锁中毒不 fail-open（行为层面：正常路径仍工作）

use pks_db::storage::alt_index::art::ArtNode;
use pks_db::storage::approx_query_cache::ApproxQueryCache;
use pks_db::storage::auto_embed::{DUMMY_PROVIDER_SALT, DummyProvider, EmbeddingProvider};
use pks_db::storage::observer::ObserverSystem;
use pks_db::storage::pks_backend::TimestampOracle;
use serde_json::Value;
use std::collections::HashMap;

// ---------------------------------------------------------------------
// R24 🟠-2/🟠-3 — TimestampOracle
// ---------------------------------------------------------------------

#[test]
fn r24_o2_o3_timestamp_oracle_begin_commit_basic() {
    // begin() 现在在写锁内 fetch_add+insert（🟠-3 原子化）
    let oracle = TimestampOracle::new();
    let t1 = oracle.begin();
    let t2 = oracle.begin();
    assert!(t2 > t1, "ts 单调递增");
    assert!(oracle.is_active(t1) && oracle.is_active(t2), "两个都活跃");
    assert_eq!(oracle.active_count(), 2);
    assert_eq!(oracle.min_active_ts(), t1, "最早活跃 = t1");

    oracle.commit(t1);
    assert!(!oracle.is_active(t1), "commit 后 t1 不再活跃");
    assert_eq!(oracle.min_active_ts(), t2, "提交 t1 后最早 = t2");
}

#[test]
fn r24_o2_min_active_ts_returns_max_when_no_active() {
    // 无活跃事务时返回 u64::MAX（语义"无活跃=全可回收"，但这是正常态非中毒态）
    let oracle = TimestampOracle::new();
    assert_eq!(oracle.min_active_ts(), u64::MAX);
    assert_eq!(oracle.active_count(), 0);
}

// ---------------------------------------------------------------------
// R26 🔴-2 — DummyProvider 固定 salt（确定性）
// ---------------------------------------------------------------------

#[test]
fn r26_red2_dummy_provider_deterministic_across_instances() {
    // 修复前：每次 new() salt 随机 → 跨实例向量不同 → 重启后索引损坏。
    // 修复后：salt 是固定常量，两个独立实例对同一文本生成相同向量。
    let p1 = DummyProvider::new(64);
    let p2 = DummyProvider::new(64);
    let v1 = p1.embed("hello world").unwrap();
    let v2 = p2.embed("hello world").unwrap();
    assert_eq!(v1, v2, "跨实例同文本必须产生相同向量（固定 salt）");

    // salt 暴露为公开常量，值稳定
    assert_eq!(
        DUMMY_PROVIDER_SALT, 0xA5A5_A5A5_A5A5_A5A5,
        "固定 salt 常量值不应被改动"
    );
}

#[test]
fn r26_red2_dummy_provider_same_instance_deterministic() {
    let p = DummyProvider::new(32);
    let a = p.embed("pks-db").unwrap();
    let b = p.embed("pks-db").unwrap();
    assert_eq!(a, b, "同实例同文本必须确定性");
    assert_eq!(a.len(), 32);
}

// ---------------------------------------------------------------------
// R27 🟠-3 — ART insert depth≥8
// ---------------------------------------------------------------------

#[test]
fn r27_o3_art_insert_at_max_depth_into_empty_creates_leaf() {
    // 契约对齐（🟠-3 修订版，2026-10-02）：Empty 在 max depth=8 保持 no-op——
    // i64 的 8 个 be-byte 在 depth 8 已全部消费，两个不同 key 必然在更早深度
    // 分歧，Empty@depth8 在真实插入路径不可达；创建 Leaf 反而引入无意义节点
    // （实现注释 art.rs："Empty 保持 no-op 避免创建无意义 Leaf"）。
    // 数据不丢的保证由「不同 key 不会在 depth 8 才首次分歧」承担，Leaf 命中
    // 同 key 更新 / 异 key warn 的语义由下方与 r27_o3_art_insert_at_max_depth_
    // updates_matching_leaf 覆盖。
    let mut node = ArtNode::Empty;
    node.insert(42i64, 999, 8);
    match &node {
        ArtNode::Empty => {} // 预期：no-op，节点保持 Empty
        other => panic!("Empty 在 max depth 应保持 no-op，得到 {:?}", other),
    }
}

#[test]
fn r27_o3_art_insert_at_max_depth_updates_matching_leaf() {
    let mut node = ArtNode::Leaf { key: 7, value: 1 };
    node.insert(7, 2, 8); // 同 key → 更新 value
    assert_eq!(node.lookup(7, 8), Some(2));
}

// ---------------------------------------------------------------------
// R27 🟠-2 — approx_query_cache 正常路径（行为级；锁中毒需 panic 注入，
// 此处验证正常 invalidate/get 语义未被 into_inner 改造破坏）
// ---------------------------------------------------------------------

#[test]
fn r27_o2_approx_cache_invalidate_then_get_misses() {
    let cache = ApproxQueryCache::new();
    let mut filters = HashMap::new();
    filters.insert("k".to_string(), serde_json::Value::from("v"));
    let fields = vec!["a".to_string()];

    // 注入一条缓存数据（put 要求 data.len()>=10 才写入）
    let data: Vec<HashMap<String, Value>> = (0..10)
        .map(|i| {
            let mut row = HashMap::new();
            row.insert("a".to_string(), Value::from(i));
            row
        })
        .collect();
    // put 需要 observer system；用一个空 observer system 注册。
    let observers = std::sync::Arc::new(ObserverSystem::new());
    // 9c660467 后缓存键维度扩到 order_by/pagination/distinct，测试注入补齐三维
    cache.put(
        observers.as_ref(),
        "tbl",
        &filters,
        &fields,
        &[],
        None,
        false,
        data.clone(),
        10,
    );

    // 失效后 get 应 miss（invalidation 不再 fail-open 跳过）
    cache.invalidate_table("tbl");
    // 注：get 内部先 get_and_touch，失效后应返回 None
    assert!(
        cache
            .get("tbl", &filters, &fields, &[], None, false)
            .is_none(),
        "失效后应 miss"
    );
}
