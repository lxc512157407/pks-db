use super::*;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    DsqpExecutor::new(storage)
}

#[test]
fn auto_id_monotonic_per_table() {
    let e = executor();
    let a1 = e.next_auto_id("t1");
    let a2 = e.next_auto_id("t1");
    let a3 = e.next_auto_id("t1");
    assert!(a2 > a1 && a3 > a2, "同表单调递增");
    // 表间隔离（各自独立计数，不比较绝对值——只保证同表单调）
    let _ = e.next_auto_id("t2");
    let _ = e.next_auto_id("t2");
}

#[test]
fn auto_id_recover_pushes_past_max() {
    // 🟡-2：重启恢复——计数器推过 max+1 防覆盖
    let e = executor();
    let _ = e.next_auto_id("r"); // 已用 1
    e.recover_auto_id_for_table("r", 100);
    let next = e.next_auto_id("r");
    assert!(next > 100, "恢复后 next={next} 应 > 100");
}

#[test]
fn auto_id_recover_lower_max_no_regression() {
    // fetch_max 语义：max_existing < 当前计数器时不回退
    let e = executor();
    for _ in 0..10 {
        e.next_auto_id("r2"); // 计数器到 10
    }
    e.recover_auto_id_for_table("r2", 3); // 低 max 不回退
    let next = e.next_auto_id("r2");
    assert!(next > 10, "fetch_max 不回退: next={next}");
}

#[test]
fn cache_table_key_contains_instance() {
    let e = executor();
    let k = e.cache_table_key("orders");
    assert!(k.contains("orders"), "{k}");
    assert!(k.contains("::"), "instance::table 格式: {k}");
}

#[test]
fn bump_generation_monotonic() {
    let e = executor();
    let g1 = e.bump_generation("g");
    let g2 = e.bump_generation("g");
    let g3 = e.bump_generation("g");
    assert!(g2 > g1 && g3 > g2, "代数单调递增（缓存 fencing）");
    // 表间独立
    let other = e.bump_generation("other_t");
    assert!(other >= 1, "新表从 1 起");
}

#[test]
fn next_txn_id_monotonic() {
    let e = executor();
    let t1 = e.next_txn_id();
    let t2 = e.next_txn_id();
    assert!(t2 > t1, "事务 ID 单调（saga_id 撞键防护 EXEC-010）");
}

#[test]
fn builder_chain_smoke() {
    // 构造器链全链 smoke：各 with_* 返回 Self 可链式
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage)
        .with_admin_enabled(true)
        .with_rls_config(crate::auth::RlsConfig::default())
        .with_saga_journal_dir(std::env::temp_dir())
        .with_persist_dir(None);
    assert!(e.admin_enabled);
}
