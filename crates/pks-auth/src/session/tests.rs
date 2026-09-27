//! session 单元测试（自 session.rs 内嵌 mod tests 平移，第二十三拆）。

use super::*;
use crate::PrincipalKind;


fn p(name: &str) -> Principal {
    Principal {
        id: name.into(),
        kind: PrincipalKind::Agent,
        tenant_id: None,
        roles: vec!["agent_scoped".into()],
        enabled: true,
    }
}

#[test]
fn issue_and_get_roundtrip() {
    let store = SessionStore::default();
    let session = store.issue(p("agent-1"));
    // 命中
    let got = store.get(&session.id).expect("应命中");
    assert_eq!(got.id, "agent-1");
    assert!(got.has_role("agent_scoped"));
}

#[test]
fn invalidate_clears_session() {
    let store = SessionStore::default();
    let session = store.issue(p("agent-1"));
    assert!(store.invalidate(&session.id));
    assert!(store.get(&session.id).is_none());
}

#[test]
fn invalidate_all_for_principal() {
    let store = SessionStore::default();
    store.issue(p("agent-1"));
    store.issue(p("agent-1"));
    store.issue(p("agent-2"));
    assert_eq!(store.active_count(), 3);
    assert_eq!(store.invalidate_all_for("agent-1"), 2);
    assert_eq!(store.active_count(), 1);
}

#[test]
fn quota_evicts_oldest() {
    let store = SessionStore::new(DEFAULT_SESSION_TTL_SECS, 2);
    // 单调序号保证创建顺序确定，无需 sleep 等待时间分辨率
    let s1 = store.issue(p("agent-1"));
    let s2 = store.issue(p("agent-1"));
    let s3 = store.issue(p("agent-1")); // 触发淘汰 s1（seq 最小）
    assert!(store.get(&s1.id).is_none(), "最早的 s1 应被淘汰");
    assert!(store.get(&s2.id).is_some());
    assert!(store.get(&s3.id).is_some());
}

#[test]
fn unknown_session_returns_none() {
    let store = SessionStore::default();
    assert!(store.get("pks_sess_bogus").is_none());
}

#[test]
fn session_id_format_and_entropy() {
    let id = generate_session_id();
    assert!(id.starts_with("pks_sess_"), "前缀应为 pks_sess_");
    // 时间戳 + 32 hex 字符随机
    assert!(id.len() > "pks_sess_".len() + 32);
}

// ── 新鲜度门测试 ──────────────────────────────────────────────────────

/// 测试辅助：直接把会话的 last_auth 设为指定时间（模拟"很久前验签过"）。
fn set_last_auth(store: &SessionStore, session_id: &str, last_auth: u64) {
    store.inner.write().get_mut(session_id).unwrap().last_auth = last_auth;
}

#[test]
fn freshness_read_always_fresh_within_ttl() {
    // 读宽松：会话有效即放行，无论 last_auth 多旧
    let store = SessionStore::default();
    let s = store.issue(p("agent-1"));
    // 把 last_auth 推到很久以前（模拟上次验签很久）
    set_last_auth(&store, &s.id, 1);
    // 读仍应 Fresh（Read 窗口 None）
    assert_eq!(
        store.check_freshness(&s.id, OpSensitivity::Read),
        FreshnessResult::Fresh
    );
}

#[test]
fn freshness_schema_stale_after_window() {
    // 用很短的 schema 窗口（1 秒）构造 store
    let policy = SessionPolicy {
        read_window_secs: None,
        write_window_secs: 60,
        schema_window_secs: 1,
    };
    let store = SessionStore::with_policy(3600, 16, policy);
    let s = store.issue(p("agent-1"));
    // last_auth 设为 35 分钟前，schema 窗口 1 秒 → Stale
    let now = now_secs();
    set_last_auth(&store, &s.id, now.saturating_sub(35 * 60));
    match store.check_freshness(&s.id, OpSensitivity::Schema) {
        FreshnessResult::Stale { window, .. } => assert_eq!(window, 1),
        other => panic!(
            "35min-old signature + 1s schema window should be Stale, got {:?}",
            other
        ),
    }
    // Write 窗口 60s，35min 也应 Stale
    assert!(matches!(
        store.check_freshness(&s.id, OpSensitivity::Write),
        FreshnessResult::Stale { .. }
    ));
}

#[test]
fn freshness_schema_fresh_within_window() {
    let policy = SessionPolicy {
        read_window_secs: None,
        write_window_secs: 60,
        schema_window_secs: 3600, // 1 小时窗口
    };
    let store = SessionStore::with_policy(7200, 16, policy);
    let s = store.issue(p("agent-1"));
    // last_auth 设为 5 分钟前，schema 窗口 1 小时 → Fresh
    let now = now_secs();
    set_last_auth(&store, &s.id, now.saturating_sub(5 * 60));
    assert_eq!(
        store.check_freshness(&s.id, OpSensitivity::Schema),
        FreshnessResult::Fresh
    );
}

#[test]
fn freshness_expired_when_session_missing() {
    let store = SessionStore::default();
    assert_eq!(
        store.check_freshness("pks_sess_bogus", OpSensitivity::Read),
        FreshnessResult::Expired
    );
}

#[test]
fn refresh_auth_extends_window() {
    // refresh_auth 后，原本 Stale 的应变 Fresh
    let policy = SessionPolicy {
        read_window_secs: None,
        write_window_secs: 1,
        schema_window_secs: 1,
    };
    let store = SessionStore::with_policy(3600, 16, policy);
    let s = store.issue(p("agent-1"));
    // last_auth 推到很久以前 → Schema Stale
    let now = now_secs();
    set_last_auth(&store, &s.id, now.saturating_sub(35 * 60));
    assert!(matches!(
        store.check_freshness(&s.id, OpSensitivity::Schema),
        FreshnessResult::Stale { .. }
    ));
    // 模拟客户端重签 → refresh_auth 把 last_auth 刷到现在
    assert!(store.refresh_auth(&s.id));
    assert_eq!(
        store.check_freshness(&s.id, OpSensitivity::Schema),
        FreshnessResult::Fresh
    );
}

#[test]
fn policy_default_windows() {
    let p = SessionPolicy::default();
    assert_eq!(p.window_for(OpSensitivity::Read), None);
    assert_eq!(p.window_for(OpSensitivity::Write), Some(30 * 60));
    assert_eq!(p.window_for(OpSensitivity::Schema), Some(10 * 60));
}

/// 变异杀手（2026-09-26 第四批）：policy 保真 / invalidate_by_seq 精确 /
/// sweep_expired 只清过期 / check_freshness 三档。
#[test]
fn killer_session_store_lifecycle_exact() {
    use super::*;
    use crate::{Principal, PrincipalKind};

    let store = SessionStore::new(1000, 10);
    let p = || Principal {
        id: "u1".into(), kind: PrincipalKind::User, tenant_id: None,
        roles: vec![], enabled: true,
    };
    // policy() 保真（无 PartialEq，比字段）
    let pol = store.policy();
    let def = SessionPolicy::default();
    assert_eq!(pol.window_for(OpSensitivity::Read), def.window_for(OpSensitivity::Read));
    assert_eq!(pol.window_for(OpSensitivity::Schema), def.window_for(OpSensitivity::Schema));

    let s1 = store.issue(p());
    let s2 = store.issue(p());
    assert!(store.get(&s1.id).is_some());
    assert!(store.get("ghost").is_none());

    // invalidate_by_seq：命中已发 seq → true 再查无；幽灵 seq → false
    assert!(store.invalidate_by_seq(s1.seq), "命中真 seq");
    assert!(store.get(&s1.id).is_none(), "逐出后 get 无");
    assert!(!store.invalidate_by_seq(s1.seq), "重复逐出 false");
    assert!(!store.invalidate_by_seq(999_999), "幽灵 seq false");

    // sweep_expired：TTL=0 店里全部立刻过期
    let ttl0 = SessionStore::new(0, 10);
    let a = ttl0.issue(p());
    let _b = ttl0.issue(p());
    // ttl=0 → expires_at=now，now_secs 走过即过期；get 已懒过期
    assert!(ttl0.get(&a.id).is_none(), "TTL=0 懒过期");
    let n = ttl0.sweep_expired();
    assert!(n >= 1, "sweep 至少清 1（剩 {n}）");

    // check_freshness：无会话 Expired；有效会话 Read=Fresh
    assert!(matches!(store.check_freshness(&s2.id, OpSensitivity::Read), FreshnessResult::Fresh));
    assert!(matches!(store.check_freshness("ghost", OpSensitivity::Read), FreshnessResult::Expired));
}
