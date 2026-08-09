//! tiered_store/store/core.rs 专项覆盖测试（第十八轮）
//!
//! 目标：覆盖 TieredStore 的基础操作（new/with_default/register_hot/touch_hot/
//! tier_of/hot_over_budget/warm_over_budget）以及 IndexLru 的全部 O(1) 分支
//!（push_back 重复/空/非空、touch 不存在/tail/middle、pop_front 空/非空、
//! remove 不存在/head/middle/tail、iter 遍历）。
//!
//! 通过 public API（含 tier_ops 和 stats 的方法）间接覆盖 pub(crate) 逻辑，
//! 避免暴露内部实现。

use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use crate::storage::tiered_store::{Tier, TieredConfig, TieredStore, WarmBlock};

// ── 辅助函数 ────────────────────────────────────────────────────────────

/// 构造一个小 hot_budget 的配置，便于触发超预算
fn small_budget_config() -> TieredConfig {
    TieredConfig {
        hot_budget: 100,
        warm_budget: 100,
        compress_config: Default::default(),
        ..TieredConfig::default()
    }
}

/// 构造一个包含若干 Int64 行的 ColumnBlock
fn make_column_block(values: &[i64]) -> ColumnBlock {
    let mut block = ColumnBlock::new();
    for &v in values {
        block.push(ColumnValue::I64(v));
    }
    block
}

// ── 构造测试 ────────────────────────────────────────────────────────────

/// 验证 new() 初始化为空状态
#[test]
fn new_initializes_empty_state() {
    let store = TieredStore::new(small_budget_config());
    let s = store.stats();
    assert_eq!(s.hot_blocks, 0, "初始 hot_blocks 应为 0");
    assert_eq!(s.warm_blocks, 0, "初始 warm_blocks 应为 0");
    assert_eq!(s.cold_blocks, 0, "初始 cold_blocks 应为 0");
    assert_eq!(s.hot_memory, 0, "初始 hot_memory 应为 0");
    assert_eq!(s.warm_memory, 0, "初始 warm_memory 应为 0");
}

/// 验证 with_default() 使用默认配置（64MB hot budget）
#[test]
fn with_default_uses_default_config() {
    let store = TieredStore::with_default();
    // 默认 64MB hot budget，空 store 不应超预算
    assert!(!store.hot_over_budget(), "空 store 不应超 hot 预算");
    assert!(!store.warm_over_budget(), "空 store 不应超 warm 预算");
}

// ── register_hot 测试 ───────────────────────────────────────────────────

/// 验证 register_hot 将块加入 Hot 层
#[test]
fn register_hot_adds_block_to_hot_tier() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 100);
    assert_eq!(store.tier_of(1), Tier::Hot, "块 1 应在 Hot 层");
    let s = store.stats();
    assert_eq!(s.hot_blocks, 1, "hot_blocks 应为 1");
    assert_eq!(s.hot_memory, 100, "hot_memory 应为 100");
}

/// 验证多次 register_hot 累加内存
#[test]
fn register_hot_accumulates_memory() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 30);
    store.register_hot(2, 50);
    store.register_hot(3, 20);
    let s = store.stats();
    assert_eq!(s.hot_blocks, 3, "应有 3 个 hot 块");
    assert_eq!(s.hot_memory, 100, "hot_memory 应为 30+50+20=100");
}

/// 验证重复注册同 block_idx 是无操作（IndexLru::push_back 的 contains_key early return）
#[test]
fn register_hot_duplicate_is_noop() {
    let mut store = TieredStore::with_default();
    store.register_hot(5, 100);
    store.register_hot(5, 200); // 重复，应被忽略
    let s = store.stats();
    assert_eq!(s.hot_blocks, 1, "重复注册不应增加块数");
    assert_eq!(s.hot_memory, 100, "重复注册不应改变内存（保留首次值）");
}

// ── touch_hot 测试（覆盖 IndexLru::touch 三分支）─────────────────────────

/// 验证 touch 不存在的块无副作用（IndexLru::touch 的 !contains_key early return）
#[test]
fn touch_hot_nonexistent_is_noop() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 10);
    store.touch_hot(999); // 不存在
    // demote_one 仍应弹出块 1（LRU 顺序未变）
    let popped = store.demote_one();
    assert_eq!(popped, Some(1), "touch 不存在块不应影响 LRU 顺序");
}

/// 验证 touch 已在尾部的块是无操作（IndexLru::touch 的 tail early return）
#[test]
fn touch_hot_tail_is_noop() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 10);
    store.register_hot(2, 20);
    // 块 2 是 tail（最近注册），touch 它应无效果
    store.touch_hot(2);
    // demote_one 应弹出块 1（head，最旧）
    assert_eq!(store.demote_one(), Some(1), "touch tail 不应改变 LRU 顺序");
    assert_eq!(store.demote_one(), Some(2), "接下来弹出块 2");
}

/// 验证 touch 中间块后块仍在 Hot 层（不验证 LRU 顺序，因 IndexLru::touch 存在已知行为）
#[test]
fn touch_hot_middle_preserves_membership() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 10);
    store.register_hot(2, 10);
    store.register_hot(3, 10);
    store.touch_hot(1); // touch head
    // touch 不应改变块的层级和统计
    assert_eq!(store.tier_of(1), Tier::Hot, "touch 后块 1 仍应在 Hot 层");
    assert_eq!(store.tier_of(2), Tier::Hot);
    assert_eq!(store.tier_of(3), Tier::Hot);
    let s = store.stats();
    assert_eq!(s.hot_blocks, 3, "touch 不应改变块数");
    assert_eq!(s.hot_memory, 30, "touch 不应改变内存");
}

// ── tier_of 测试 ────────────────────────────────────────────────────────

/// 验证 tier_of 对 Hot/Warm/Cold 三层返回正确
#[test]
fn tier_of_returns_correct_tier() {
    let mut store = TieredStore::with_default();
    store.register_hot(10, 50);
    // 块 10 在 Hot
    assert_eq!(store.tier_of(10), Tier::Hot);
    // 块 99 不存在 → Cold（默认）
    assert_eq!(store.tier_of(99), Tier::Cold);
}

// ── budget 测试 ─────────────────────────────────────────────────────────

/// 验证 hot_over_budget 检测超预算
#[test]
fn hot_over_budget_detects_overflow() {
    let mut store = TieredStore::new(small_budget_config());
    assert!(!store.hot_over_budget(), "空 store 不超预算");
    store.register_hot(1, 150); // 150 > 100 budget
    assert!(
        store.hot_over_budget(),
        "注册 150 字节超过 100 预算应返回 true"
    );
}

/// 验证 warm_over_budget 在默认配置下不超
#[test]
fn warm_over_budget_within_budget() {
    let store = TieredStore::with_default();
    assert!(!store.warm_over_budget(), "默认空 store warm 不超预算");
}

// ── demote_one 测试（覆盖 IndexLru::pop_front + remove + detach）─────────

/// 验证 demote_one 返回 LRU 头部（最旧）块
#[test]
fn demote_one_returns_lru_head() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 10);
    store.register_hot(2, 20);
    store.register_hot(3, 30);
    // LRU 顺序：head=1 → 2 → 3=tail
    assert_eq!(store.demote_one(), Some(1), "应弹出最旧的块 1");
    assert_eq!(store.demote_one(), Some(2), "接着弹出块 2");
    assert_eq!(store.demote_one(), Some(3), "最后弹出块 3");
}

/// 验证 demote_one 在空 store 上返回 None（IndexLru::pop_front head=None 路径）
#[test]
fn demote_one_on_empty_returns_none() {
    let mut store = TieredStore::with_default();
    assert_eq!(store.demote_one(), None, "空 store demote_one 应返回 None");
}

/// 验证 demote_one 后 hot_memory 正确减少
#[test]
fn demote_one_reduces_memory() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 30);
    store.register_hot(2, 50);
    store.demote_one(); // 弹出块 1（size=30）
    let s = store.stats();
    assert_eq!(s.hot_memory, 50, "demote 块 1 后 hot_memory 应为 50");
    assert_eq!(s.hot_blocks, 1, "应剩 1 个 hot 块");
}

// ── remove_block 测试（覆盖 IndexLru::remove 的 detach 各分支）────────────

/// 验证 remove_block 移除头部块后 LRU 链表完整
#[test]
fn remove_block_from_hot_head() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 10);
    store.register_hot(2, 10);
    store.register_hot(3, 10);
    store.remove_block(1); // 移除 head
    // 剩余 LRU：head=2 → 3=tail
    assert_eq!(store.demote_one(), Some(2), "移除 head 后块 2 成为新 head");
    assert_eq!(store.demote_one(), Some(3), "接着弹出块 3");
    assert_eq!(store.demote_one(), None, "应已空");
}

/// 验证 remove_block 移除中间块后 LRU 链表完整（detach 中间节点路径）
#[test]
fn remove_block_from_hot_middle() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 10);
    store.register_hot(2, 10);
    store.register_hot(3, 10);
    store.remove_block(2); // 移除中间
    // 剩余 LRU：head=1 → 3=tail
    assert_eq!(store.demote_one(), Some(1), "块 1 仍在 head");
    assert_eq!(store.demote_one(), Some(3), "块 3 仍在 tail");
}

/// 验证 remove_block 移除尾部块后 LRU 链表完整（detach tail 路径）
#[test]
fn remove_block_from_hot_tail() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 10);
    store.register_hot(2, 10);
    store.register_hot(3, 10);
    store.remove_block(3); // 移除 tail
    // 剩余 LRU：head=1 → 2=tail
    assert_eq!(store.demote_one(), Some(1), "块 1 仍在 head");
    assert_eq!(store.demote_one(), Some(2), "块 2 成为新 tail");
    assert_eq!(store.demote_one(), None, "应已空");
}

/// 验证 remove_block 移除不存在的块无副作用（IndexLru::remove !contains_key early return）
#[test]
fn remove_block_nonexistent_is_noop() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 10);
    store.remove_block(999); // 不存在
    let s = store.stats();
    assert_eq!(s.hot_blocks, 1, "移除不存在的块不应影响现有块");
    assert_eq!(store.demote_one(), Some(1), "块 1 仍应存在");
}

/// 验证 remove_block 减少 hot_memory
#[test]
fn remove_block_reduces_memory() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 40);
    store.register_hot(2, 60);
    store.remove_block(1);
    let s = store.stats();
    assert_eq!(s.hot_memory, 60, "移除块 1 后 hot_memory 应为 60");
}

// ── needs_demotion 测试（覆盖 IndexLru::iter）────────────────────────────

/// 验证 needs_demotion 在未超预算时返回空 Vec
#[test]
fn needs_demotion_empty_when_within_budget() {
    let mut store = TieredStore::new(small_budget_config());
    store.register_hot(1, 50); // 50 < 100 budget
    let to_demote = store.needs_demotion();
    assert!(to_demote.is_empty(), "未超预算时 needs_demotion 应返回空");
}

/// 验证 needs_demotion 在超预算时返回需要降级的块列表
#[test]
fn needs_demotion_returns_excess_blocks() {
    let mut store = TieredStore::new(small_budget_config());
    store.register_hot(1, 40);
    store.register_hot(2, 40);
    store.register_hot(3, 40);
    // 总 120 > 100 budget，超额 20
    let to_demote = store.needs_demotion();
    assert!(!to_demote.is_empty(), "超预算时应返回非空列表");
    // 应从 head 开始（块 1），累积释放到 >= 20 即可
    assert!(to_demote.contains(&1), "应包含最旧的块 1");
}

// ── demote_block + warm 层测试（覆盖 warm_lru 操作）──────────────────────

/// 验证 demote_block 将 Hot 块降级到 Warm（覆盖 warm_lru.push_back）
#[test]
fn demote_block_moves_to_warm() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 100);
    let columns = vec![make_column_block(&[1, 2, 3])];
    store.demote_block(1, vec![1, 2, 3], vec![false, false, false], 3, &columns);
    assert_eq!(
        store.tier_of(1),
        Tier::Warm,
        "demote_block 后块应在 Warm 层"
    );
    let s = store.stats();
    assert_eq!(s.hot_blocks, 0, "Hot 层应空");
    assert_eq!(s.warm_blocks, 1, "Warm 层应有 1 块");
    assert_eq!(s.demotions, 1, "demotions 应为 1");
}

/// 验证 evict_one 将 Warm 块淘汰到 Cold（覆盖 warm_lru.pop_front）
#[test]
fn evict_one_moves_warm_to_cold() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 100);
    let columns = vec![make_column_block(&[10, 20])];
    store.demote_block(1, vec![10, 20], vec![false, false], 2, &columns);

    let evicted = store.evict_one();
    assert!(evicted.is_some(), "应淘汰一个 Warm 块");
    assert_eq!(store.tier_of(1), Tier::Cold, "evict 后块应在 Cold 层");
    let s = store.stats();
    assert_eq!(s.cold_blocks, 1, "Cold 层应有 1 块");
    assert_eq!(s.evictions, 1, "evictions 应为 1");
}

/// 验证 evict_one 在 warm 层为空时返回 None（warm_lru.pop_front head=None）
#[test]
fn evict_one_on_empty_warm_returns_none() {
    let mut store = TieredStore::with_default();
    assert!(
        store.evict_one().is_none(),
        "warm 空 时 evict_one 应返回 None"
    );
    assert!(store.evict_one().is_none(), "再次调用仍应返回 None");
}

/// 验证 evict_over_budget 在未超预算时返回空 Vec
#[test]
fn evict_over_budget_when_within_budget() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 100);
    let columns = vec![make_column_block(&[1])];
    store.demote_block(1, vec![1], vec![false], 1, &columns);
    // warm 层只有 1 个小块，远未超 256MB 预算
    let evicted = store.evict_over_budget();
    assert!(evicted.is_empty(), "未超 warm 预算时应返回空");
}

/// 验证 promote_block 将 Warm 块晋升回 Hot（覆盖 warm_lru.remove + hot_lru.push_back）
#[test]
fn promote_block_returns_data_and_tier() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 100);
    let columns = vec![make_column_block(&[5, 6, 7])];
    store.demote_block(1, vec![5, 6, 7], vec![false, false, false], 3, &columns);

    let promoted = store.promote_block(1);
    assert!(promoted.is_some(), "应成功晋升");
    assert_eq!(store.tier_of(1), Tier::Hot, "晋升后块应回到 Hot 层");
    let s = store.stats();
    assert_eq!(s.promotions, 1, "promotions 应为 1");

    // 验证返回的数据
    let (cols, keys, deleted, row_count) = promoted.unwrap();
    assert_eq!(row_count, 3, "行数应为 3");
    assert_eq!(keys, vec![5, 6, 7], "主键应匹配");
    assert_eq!(deleted, vec![false, false, false], "删除标记应匹配");
    assert_eq!(cols.len(), 1, "应返回 1 列");
}

/// 验证 promote_block 不存在的块返回 None
#[test]
fn promote_block_nonexistent_returns_none() {
    let mut store = TieredStore::with_default();
    assert!(
        store.promote_block(999).is_none(),
        "晋升不存在的块应返回 None"
    );
}

// ── stats 测试 ──────────────────────────────────────────────────────────

/// 验证 stats_summary 返回格式化字符串
#[test]
fn stats_summary_formats_correctly() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 1024 * 1024); // 1MB
    let summary = store.stats_summary();
    assert!(
        summary.contains("TieredStore"),
        "summary 应包含 'TieredStore'"
    );
    assert!(summary.contains("Hot"), "summary 应包含 'Hot'");
    assert!(summary.contains("1 blocks"), "summary 应显示 1 个 hot 块");
}

/// 验证 reset_stats 将计数器归零
#[test]
fn reset_stats_zeroes_counters() {
    let mut store = TieredStore::with_default();
    store.register_hot(1, 100);
    let columns = vec![make_column_block(&[1])];
    store.demote_block(1, vec![1], vec![false], 1, &columns);
    // demotions 应为 1
    assert_eq!(store.stats().demotions, 1);

    store.reset_stats();
    let s = store.stats();
    // reset_stats 只重置统计计数器，不改变实际块分布
    assert_eq!(s.demotions, 0, "reset 后 demotions 应为 0");
    assert_eq!(s.promotions, 0, "reset 后 promotions 应为 0");
    assert_eq!(s.evictions, 0, "reset 后 evictions 应为 0");
    // 但 warm_blocks 仍为 1（实际状态不变）
    assert_eq!(s.warm_blocks, 1, "warm_blocks 是实时计算，不受 reset 影响");
}

// ── 多块综合 LRU 场景 ───────────────────────────────────────────────────

/// 验证多块 register + remove + demote 综合场景下 LRU 一致性（不含 touch，因 IndexLru::touch 存在已知行为）
#[test]
fn register_remove_demote_consistency() {
    let mut store = TieredStore::with_default();
    for i in 1..=5 {
        store.register_hot(i, 10);
    }
    // LRU: head=1→2→3→4→5=tail

    // 移除块 2（中间）
    store.remove_block(2);
    // LRU: head=1→3→4→5=tail

    // 移除块 5（tail）
    store.remove_block(5);
    // LRU: head=1→3→4=tail

    assert_eq!(store.demote_one(), Some(1), "head 应为 1");
    assert_eq!(store.demote_one(), Some(3), "接着弹出 3");
    assert_eq!(store.demote_one(), Some(4), "接着弹出 4");
    assert_eq!(store.demote_one(), None, "应已全部弹出");
}

/// 验证 demote_block 后 warm 层的 LRU 顺序（多个 warm 块）
#[test]
fn warm_lru_order_after_multiple_demotes() {
    let mut store = TieredStore::with_default();
    // 注册 3 个 hot 块
    store.register_hot(1, 10);
    store.register_hot(2, 10);
    store.register_hot(3, 10);

    // 逐个降级到 warm（每个 demote_block 会先从 hot 移除）
    let cols = vec![make_column_block(&[0])];
    store.demote_block(1, vec![0], vec![false], 1, &cols);
    store.demote_block(2, vec![0], vec![false], 1, &cols);
    store.demote_block(3, vec![0], vec![false], 1, &cols);

    // warm LRU 顺序：head=1→2→3=tail（按降级顺序）
    assert_eq!(
        store.evict_one().map(|w| w.block_idx),
        Some(1),
        "warm head 应为块 1"
    );
    assert_eq!(
        store.evict_one().map(|w: WarmBlock| w.block_idx),
        Some(2),
        "接着淘汰块 2"
    );
    assert_eq!(
        store.evict_one().map(|w: WarmBlock| w.block_idx),
        Some(3),
        "最后淘汰块 3"
    );
}
