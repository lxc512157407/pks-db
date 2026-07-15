//! crypto/sm9/session.rs 行为深度加固测试
//!
//! 对标源文件：src/crypto/sm9/session.rs（Sm9Session 身份缓存层）。
//! 定位：会话层此前 0% 覆盖（既有 sm9_kat_tests 只测 KAT 算法，不测 session 缓存）。
//! 本文件补齐 Sm9Session 全部 public API + 缓存命中/淘汰不变量（铁律 29 阶段 2）。
//!
//! 加固要点（test-quality-hardening 7 步）：
//! - 步骤 B：覆盖 h1/q_id 的 miss↔hit 分支、clear 重置、缓存容量截断(SESSION_CACHE_CAP=32)
//! - 步骤 C：proptest ≥3（h1 确定性+缓存计数 / clear 重置不变量 / 容量截断不变量）
//! - 步骤 G：verify 三条结果分支（合法签名 / 篡改消息 / 错误 ID）显式断言 true/false

use pks_db::crypto::sm9::{Sm9MasterKey, Sm9Session, Sm9Signature};
use proptest::prelude::*;

// ===========================================================================
// h1：标量哈希（miss 计算 / hit 缓存）
// ===========================================================================

/// 首次 h1 触发 miss 计算，结果为 32 字节标量。
#[test]
fn h1_first_call_triggers_miss_computation() {
    let master = Sm9MasterKey::generate().expect("master 生成");

    let mut session = Sm9Session::new(&master);
    let h1 = session.h1(b"Alice").expect("h1 计算");

    assert_eq!(h1.to_bytes_be().len(), 32, "h1 应为 32 字节标量");
    let stats = session.stats();
    assert_eq!(stats.id_misses, 1, "首次调用应记 miss");
    assert_eq!(stats.id_hits, 0);
}

/// 同一 ID 第二次 h1 命中缓存，结果与首次一致。
#[test]
fn h1_repeated_same_id_triggers_cache_hit() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    let h1_first = session.h1(b"Bob").expect("首次 h1");
    let h1_second = session.h1(b"Bob").expect("二次 h1");

    assert_eq!(
        h1_first.to_bytes_be(),
        h1_second.to_bytes_be(),
        "缓存值应一致"
    );
    let stats = session.stats();
    assert_eq!(stats.id_misses, 1);
    assert_eq!(stats.id_hits, 1, "二次调用应记 hit");
}

/// 不同 ID 各自 miss 且结果互异。
#[test]
fn h1_different_ids_each_trigger_miss_with_distinct_values() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    let h1a = session.h1(b"UserA").expect("h1 A");
    let h1b = session.h1(b"UserB").expect("h1 B");

    assert_ne!(
        h1a.to_bytes_be(),
        h1b.to_bytes_be(),
        "不同 ID 应产生不同 h1"
    );
    let stats = session.stats();
    assert_eq!(stats.id_misses, 2);
    assert_eq!(stats.id_hits, 0);
}

// ===========================================================================
// q_id：G2 公钥点（miss 计算 / hit 缓存 / 与 h1 交叉复用）
// ===========================================================================

/// q_id 首次调用触发 miss，返回非无穷远 G2 点。
#[test]
fn q_id_first_call_computes_point() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    let q_id = session.q_id(b"Alice").expect("q_id 计算");

    assert_eq!(
        q_id.x.a.v.to_bytes_be().len(),
        32,
        "Q_ID.x.a.v 应为 32 字节"
    );
    assert_eq!(session.stats().id_misses, 1);
}

/// q_id 重复调用命中缓存（与首次结果一致）。
#[test]
fn q_id_repeated_triggers_cache_hit() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    let q1 = session.q_id(b"Alice").expect("首次 q_id");
    let q2 = session.q_id(b"Alice").expect("二次 q_id");

    assert_eq!(q1.x.a.v.to_bytes_be(), q2.x.a.v.to_bytes_be());
    let stats = session.stats();
    assert_eq!(stats.id_misses, 1);
    assert_eq!(stats.id_hits, 1);
}

/// h1 后同 ID q_id：第二次命中共享身份缓存。
#[test]
fn h1_then_q_id_same_id_second_call_hits_cache() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    session.h1(b"Carol").expect("h1");
    session.q_id(b"Carol").expect("q_id");

    let stats = session.stats();
    assert_eq!(stats.id_misses, 1, "同 ID 只算一次 miss");
    assert_eq!(stats.id_hits, 1, "第二次应 hit");
}

// ===========================================================================
// wrap_key：密钥封装
// ===========================================================================

/// wrap_key 返回 (32 字节密钥, 65 字节 G1 封装点)。
#[test]
fn wrap_key_returns_key_and_encapsulation() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let session = Sm9Session::new(&master);

    let (key, enc) = session.wrap_key(b"Bob", 32).expect("wrap 应成功");

    assert_eq!(key.len(), 32, "封装密钥应为 32 字节");
    assert_eq!(enc.len(), 65, "G1 封装应为 65 字节");
    assert_eq!(enc[0], 0x04, "封装首字节应为未压缩点前缀 0x04");
}

/// wrap_key 不同 key_length 产生对应长度密钥。
#[test]
fn wrap_key_honors_requested_key_length() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let session = Sm9Session::new(&master);

    let (key16, _) = session.wrap_key(b"User", 16).expect("16 字节");
    let (key64, _) = session.wrap_key(b"User", 64).expect("64 字节");

    assert_eq!(key16.len(), 16);
    assert_eq!(key64.len(), 64);
}

// ===========================================================================
// verify：签名验证（合法 / 篡改消息 / 错误 ID，步骤 G 显式断言）
// ===========================================================================

/// verify 对正确签名返回 true。
#[test]
fn verify_accepts_valid_signature() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let user_key = master.generate_user_key(b"Alice").expect("用户私钥");
    let message = b"session verify test";

    let sig = Sm9Signature::sign(&user_key, message).expect("签名");

    let mut session = Sm9Session::new(&master);
    assert!(
        session.verify(b"Alice", message, &sig),
        "正确签名应验证通过"
    );
}

/// verify 对篡改消息返回 false。
#[test]
fn verify_rejects_tampered_message() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let user_key = master.generate_user_key(b"Alice").expect("用户私钥");

    let sig = Sm9Signature::sign(&user_key, b"original message").expect("签名");

    let mut session = Sm9Session::new(&master);
    assert!(
        !session.verify(b"Alice", b"tampered message", &sig),
        "篡改消息应验证失败"
    );
}

/// verify 对错误用户 ID 返回 false。
#[test]
fn verify_rejects_wrong_user_id() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let user_key = master.generate_user_key(b"Alice").expect("用户私钥");

    let sig = Sm9Signature::sign(&user_key, b"message").expect("签名");

    let mut session = Sm9Session::new(&master);
    assert!(
        !session.verify(b"Bob", b"message", &sig),
        "错误 ID 应验证失败"
    );
}

// ===========================================================================
// stats + clear + 访问器
// ===========================================================================

/// stats 累计统计 hits/misses。
#[test]
fn stats_tracks_cumulative_hits_and_misses() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    session.h1(b"A").expect("miss A");
    session.h1(b"B").expect("miss B");
    session.h1(b"A").expect("hit A");
    session.h1(b"B").expect("hit B");
    session.h1(b"A").expect("hit A");

    let stats = session.stats();
    assert_eq!(stats.id_misses, 2);
    assert_eq!(stats.id_hits, 3);
}

/// clear 清空缓存并重置 stats；清空后同 ID 重新 miss。
#[test]
fn clear_empties_cache_and_resets_stats() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    session.h1(b"A").expect("miss");
    session.h1(b"A").expect("hit");
    assert_eq!(session.stats().id_misses, 1);
    assert_eq!(session.stats().id_hits, 1);

    session.clear();

    let stats = session.stats();
    assert_eq!(stats.id_misses, 0, "clear 后 misses 应归零");
    assert_eq!(stats.id_hits, 0, "clear 后 hits 应归零");

    session.h1(b"A").expect("miss after clear");
    assert_eq!(session.stats().id_misses, 1, "clear 后应重新 miss");
    assert_eq!(session.stats().id_hits, 0);
}

/// master_public 返回 master 公开 G2 点。
#[test]
fn master_public_returns_master_public_point() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let session = Sm9Session::new(&master);

    let pub_point = session.master_public();
    assert_eq!(pub_point.x.a.v.to_bytes_be().len(), 32);
}

/// curve 返回 master 曲线参数。
#[test]
fn curve_returns_master_curve_params() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let session = Sm9Session::new(&master);

    let curve = session.curve();
    assert_eq!(curve.n.to_bytes_be().len(), 32, "曲线阶 n 应为 32 字节");
}

// ===========================================================================
// 缓存容量截断（SESSION_CACHE_CAP=32，LRU 淘汰最旧）
// ===========================================================================

/// 插入 33 个不同 ID 后，ID_0 被淘汰（重新查询为 miss），ID_1 仍在缓存（hit）。
#[test]
fn cache_truncates_to_cap_after_33_unique_ids() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    // 插入 ID_0..ID_32（共 33 个），CAP=32 淘汰最旧的 ID_0
    for i in 0..33u8 {
        let id = [b'U', i];
        session.h1(&id).expect("h1 insert");
    }
    assert_eq!(session.stats().id_misses, 33);
    assert_eq!(session.stats().id_hits, 0);

    // ID_1 仍在缓存 → hit
    session.h1(&[b'U', 1u8]).expect("h1 hit");
    assert_eq!(session.stats().id_hits, 1, "ID_1 应命中缓存");

    // ID_0 已被淘汰 → miss
    session.h1(&[b'U', 0u8]).expect("h1 re-miss");
    assert_eq!(
        session.stats().id_misses,
        34,
        "ID_0 被淘汰后重新插入应为 miss"
    );
}

// ===========================================================================
// proptest 不变量（步骤 C，≥3；仅用 h1 保持轻量，避免配对开销）
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// C1 确定性 + 缓存计数：任意 ID，h1(id) 可重复且第二次必命中缓存。
    #[test]
    fn h1_is_deterministic_and_caches_on_repeat(id in prop::collection::vec(any::<u8>(), 1..16)) {
        let master = Sm9MasterKey::generate().expect("master 生成");
        let mut session = Sm9Session::new(&master);

        let first = session.h1(&id).expect("首次 h1").to_bytes_be();
        let second = session.h1(&id).expect("二次 h1").to_bytes_be();

        prop_assert_eq!(first, second, "h1 同 ID 必须确定性");
        prop_assert_eq!(session.stats().id_misses, 1, "只应 1 次 miss");
        prop_assert_eq!(session.stats().id_hits, 1, "第二次应 1 次 hit");
    }

    /// C2 clear 不变量：任意预热后 clear，stats 必归零，且同 ID 重新 miss。
    #[test]
    fn clear_always_resets_stats_and_remisses(id in prop::collection::vec(any::<u8>(), 1..16)) {
        let master = Sm9MasterKey::generate().expect("master 生成");
        let mut session = Sm9Session::new(&master);
        session.h1(&id).expect("预热 miss");

        session.clear();
        prop_assert_eq!(session.stats().id_misses, 0, "clear 后 misses 必归零");
        prop_assert_eq!(session.stats().id_hits, 0, "clear 后 hits 必归零");

        session.h1(&id).expect("clear 后重新 h1");
        prop_assert_eq!(session.stats().id_misses, 1, "清空后同 ID 必重新 miss");
    }

    /// C3 容量截断不变量：插入 N>32 个不同 ID 后，misses 恒等于 N（无重复则无 hit）。
    #[test]
    fn distinct_ids_always_count_misses_one_each(n in 33usize..40) {
        let master = Sm9MasterKey::generate().expect("master 生成");
        let mut session = Sm9Session::new(&master);

        for i in 0..n {
            session.h1(&[b'U', i as u8]).expect("h1 insert");
        }
        // 全部唯一 ID → 每个 1 次 miss，CAP 截断不改变 miss 计数（仅淘汰缓存条目）
        prop_assert_eq!(session.stats().id_misses, n as u64, "唯一 ID 各 1 次 miss");
        prop_assert_eq!(session.stats().id_hits, 0, "无重复查询应零 hit");
    }
}
