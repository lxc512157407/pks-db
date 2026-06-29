//! crypto/sm9/session.rs 专项覆盖测试
//!
//! 覆盖 Sm9Session 全部 public API：
//! - new（构造空缓存）
//! - h1（miss 计算 / hit 缓存命中 / 不同 ID 多次 miss）
//! - q_id（miss 计算 / hit 缓存命中）
//! - wrap_key（会话内封装）
//! - verify（正确签名验证成功 / 错误消息验证失败）
//! - stats（hits/misses 计数 / clear 重置）
//! - master_public / curve 访问器
//! - clear（清空缓存 + 重置 stats）
//! - 缓存容量上限 truncate（SESSION_CACHE_CAP=32）

use pks_db::crypto::sm9::{Sm9MasterKey, Sm9Session, Sm9Signature};

// ====================================================================
// new + h1
// ====================================================================

/// new 构造空 session，首次 h1 调用触发 miss 计算。
#[test]
fn h1_first_call_triggers_miss_computation() {
    // Arrange
    let master = Sm9MasterKey::generate().expect("master 生成");

    // Act
    let mut session = Sm9Session::new(&master);
    let h1 = session.h1(b"Alice").expect("h1 计算");

    // Assert — h1 是 32 字节标量
    assert_eq!(h1.to_bytes_be().len(), 32);
    let stats = session.stats();
    assert_eq!(stats.id_misses, 1, "首次调用应记 miss");
    assert_eq!(stats.id_hits, 0);
}

/// 重复 h1 同一 ID 触发缓存命中（hit 路径）。
#[test]
fn h1_repeated_same_id_triggers_cache_hit() {
    // Arrange
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    // Act
    let h1_first = session.h1(b"Bob").expect("首次 h1");
    let h1_second = session.h1(b"Bob").expect("二次 h1");

    // Assert — 两次结果一致
    assert_eq!(h1_first.to_bytes_be(), h1_second.to_bytes_be());
    let stats = session.stats();
    assert_eq!(stats.id_misses, 1);
    assert_eq!(stats.id_hits, 1, "二次调用应记 hit");
}

/// 不同 ID 的 h1 各自 miss。
#[test]
fn h1_different_ids_each_trigger_miss() {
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

// ====================================================================
// q_id
// ====================================================================

/// q_id 首次调用触发 miss 计算。
#[test]
fn q_id_first_call_computes_point() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    let q_id = session.q_id(b"Alice").expect("q_id 计算");

    // Q_ID 是 G2 点（EcPoint2），非无穷远
    assert_eq!(q_id.x.a.v.to_bytes_be().len(), 32);
    let stats = session.stats();
    assert_eq!(stats.id_misses, 1);
}

/// q_id 重复调用触发缓存命中。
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

/// h1 和 q_id 交叉调用同一 ID：第二次应命中缓存。
#[test]
fn h1_then_q_id_same_id_second_call_hits_cache() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    // 首次 h1 → miss
    session.h1(b"Carol").expect("h1");
    // 同 ID q_id → 应命中缓存（cached_id_public 内部复用）
    session.q_id(b"Carol").expect("q_id");

    let stats = session.stats();
    assert_eq!(stats.id_misses, 1, "同 ID 只算一次 miss");
    assert_eq!(stats.id_hits, 1, "第二次应 hit");
}

// ====================================================================
// wrap_key
// ====================================================================

/// wrap_key 封装密钥返回 (key, encapsulation)。
#[test]
fn wrap_key_returns_key_and_encapsulation() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let session = Sm9Session::new(&master);

    let (key, enc) = session.wrap_key(b"Bob", 32).expect("wrap 应成功");

    assert_eq!(key.len(), 32, "封装密钥应为 32 字节");
    // SM9 封装为 G1 点（65 字节：0x04 + 32x + 32y）
    assert_eq!(enc.len(), 65, "封装应为 65 字节");
    assert_eq!(enc[0], 0x04, "封装首字节应为 0x04");
}

/// wrap_key 不同 key_length 产生不同长度密钥。
#[test]
fn wrap_key_different_lengths_produce_correct_key_size() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let session = Sm9Session::new(&master);

    let (key16, _) = session.wrap_key(b"User", 16).expect("16 字节");
    let (key64, _) = session.wrap_key(b"User", 64).expect("64 字节");

    assert_eq!(key16.len(), 16);
    assert_eq!(key64.len(), 64);
}

// ====================================================================
// verify
// ====================================================================

/// verify 对正确签名返回 true。
#[test]
fn verify_accepts_valid_signature() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let user_key = master.generate_user_key(b"Alice").expect("用户私钥");
    let message = b"session verify test";

    let sig = Sm9Signature::sign(&user_key, message).expect("签名");

    let mut session = Sm9Session::new(&master);
    let is_valid = session.verify(b"Alice", message, &sig);

    assert!(is_valid, "正确签名应验证通过");
}

/// verify 对错误消息返回 false。
#[test]
fn verify_rejects_tampered_message() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let user_key = master.generate_user_key(b"Alice").expect("用户私钥");

    let sig = Sm9Signature::sign(&user_key, b"original message").expect("签名");

    let mut session = Sm9Session::new(&master);
    let is_valid = session.verify(b"Alice", b"tampered message", &sig);

    assert!(!is_valid, "篡改消息后应验证失败");
}

/// verify 对错误 ID 返回 false。
#[test]
fn verify_rejects_wrong_user_id() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let user_key = master.generate_user_key(b"Alice").expect("用户私钥");
    let message = b"message";

    let sig = Sm9Signature::sign(&user_key, message).expect("签名");

    let mut session = Sm9Session::new(&master);
    let is_valid = session.verify(b"Bob", message, &sig);

    assert!(!is_valid, "错误 ID 应验证失败");
}

/// verify 重复调用同一 ID：第二次命中缓存但仍正确验证。
#[test]
fn verify_repeated_id_hits_cache_and_still_validates() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let user_key = master.generate_user_key(b"Alice").expect("用户私钥");
    let msg = b"repeated verify";

    let sig = Sm9Signature::sign(&user_key, msg).expect("签名");

    let mut session = Sm9Session::new(&master);
    let v1 = session.verify(b"Alice", msg, &sig);
    let v2 = session.verify(b"Alice", msg, &sig);

    assert!(v1 && v2, "两次验证都应通过");
    let stats = session.stats();
    assert_eq!(stats.id_hits, 1, "第二次 verify 应命中 Q_ID 缓存");
}

// ====================================================================
// stats + clear
// ====================================================================

/// stats 返回累计的 hits/misses。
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

/// clear 清空缓存并重置 stats。
#[test]
fn clear_empties_cache_and_resets_stats() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    session.h1(b"A").expect("miss");
    session.h1(b"A").expect("hit");
    assert_eq!(session.stats().id_misses, 1);
    assert_eq!(session.stats().id_hits, 1);

    // Act — clear
    session.clear();

    // Assert — stats 重置
    let stats = session.stats();
    assert_eq!(stats.id_misses, 0);
    assert_eq!(stats.id_hits, 0);

    // clear 后同 ID 再次调用应为 miss（缓存已清空）
    session.h1(b"A").expect("miss after clear");
    assert_eq!(session.stats().id_misses, 1, "clear 后应重新 miss");
    assert_eq!(session.stats().id_hits, 0);
}

// ====================================================================
// master_public / curve 访问器
// ====================================================================

/// master_public 返回 master key 的公开点。
#[test]
fn master_public_returns_master_public_point() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let session = Sm9Session::new(&master);

    let pub_point = session.master_public();

    // EcPoint2 的 x 分量 a 是 Fp（低维分量），v 是 U256（32 字节）
    assert_eq!(pub_point.x.a.v.to_bytes_be().len(), 32);
}

/// curve 返回 master key 的曲线参数。
#[test]
fn curve_returns_master_curve_params() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let session = Sm9Session::new(&master);

    let curve = session.curve();

    // Sm9Curve 有 p/n/a/b 等参数（U256）
    assert_eq!(curve.n.to_bytes_be().len(), 32);
}

// ====================================================================
// 缓存容量上限 truncate（SESSION_CACHE_CAP=32）
// ====================================================================

/// 插入 33 个不同 ID 后，缓存截断到 32（LRU 淘汰最旧条目）。
/// 验证方式：前 1 个 ID（最先插入的）在 33 个 ID 后变为 miss（被淘汰），
/// 而最近 32 个仍为 hit。
#[test]
fn cache_truncates_to_cap_after_33_unique_ids() {
    let master = Sm9MasterKey::generate().expect("master 生成");
    let mut session = Sm9Session::new(&master);

    // 插入 ID_0 到 ID_32（共 33 个），SESSION_CACHE_CAP=32 会淘汰 ID_0
    for i in 0..33u8 {
        let id = vec![b'U', i];
        session.h1(&id).expect("h1 insert");
    }
    // 此时缓存有 ID_1..ID_32（32 个），ID_0 被淘汰

    let stats_after_insert = session.stats();
    assert_eq!(stats_after_insert.id_misses, 33);
    assert_eq!(stats_after_insert.id_hits, 0);

    // ID_1（仍在缓存中）→ hit
    session.h1(&[b'U', 1u8]).expect("h1 hit");
    assert_eq!(session.stats().id_hits, 1, "ID_1 应命中缓存");

    // ID_0（已被淘汰）→ miss
    session.h1(&[b'U', 0u8]).expect("h1 re-miss");
    assert_eq!(
        session.stats().id_misses,
        34,
        "ID_0 被淘汰后重新插入应为 miss"
    );
}
