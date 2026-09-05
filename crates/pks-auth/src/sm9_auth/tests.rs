//! sm9_auth 单元测试（自 sm9_auth.rs 内嵌 mod tests 平移，第二十六拆）。

use super::*;
use pks_crypto::crypto::sm9::Sm9MasterKey;

/// 生成 KGC 主密钥 + 为 id 派生用户私钥（模拟客户端 + 服务端信任锚分发）
fn fixture() -> (Sm9MasterKey, Sm9Authenticator) {
    let master = Sm9MasterKey::generate().expect("KGC 主密钥生成");
    let authenticator = Sm9Authenticator::new(master.master_public);
    (master, authenticator)
}

#[test]
fn sm9_valid_signature_passes() {
    let (master, authenticator) = fixture();
    let id = "agent-xyz@org1@tenant1";
    let user_key = master.generate_user_key(id.as_bytes()).expect("派生私钥");

    let body = br#"{"operation":"select","table":"messages"}"#;
    let canonical = canonical_request("POST", "/dsqp", now_secs(), "nonce-1", body);
    let sig = Sm9Signature::sign(&user_key, &canonical).expect("签名");

    let principal = authenticator
        .verify_request(
            id,
            &canonical,
            &sig,
            now_secs(),
            "nonce-1",
            PrincipalKind::Agent,
        )
        .expect("已验证 Principal");
    assert_eq!(principal.id, id);
    assert_eq!(principal.kind, PrincipalKind::Agent);
    assert_eq!(principal.tenant_id.as_deref(), Some("tenant1"));
    assert!(
        principal.roles.is_empty(),
        "🔴-18.98: verify_request 应返回空 roles"
    );
}

#[test]
fn tampered_body_rejected() {
    let (master, authenticator) = fixture();
    let id = "agent-1";
    let user_key = master.generate_user_key(id.as_bytes()).unwrap();

    let canonical = canonical_request("POST", "/dsqp", now_secs(), "n1", b"body-A");
    let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();

    // 篡改 body → 规范化串变化 → 验签失败
    let tampered = canonical_request("POST", "/dsqp", now_secs(), "n1", b"body-B");
    let err = authenticator
        .verify_request(id, &tampered, &sig, now_secs(), "n2", PrincipalKind::Agent)
        .unwrap_err();
    assert!(matches!(err, PksError::PermissionDenied(_)));
}

#[test]
fn wrong_id_rejected() {
    let (master, authenticator) = fixture();
    let user_key = master.generate_user_key(b"real-id").unwrap();
    let canonical = canonical_request("POST", "/dsqp", now_secs(), "n1", b"body");
    let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();

    // 冒用他人身份 → 验签失败（IBC：私钥与 id 绑定）
    let err = authenticator
        .verify_request(
            "impostor-id",
            &canonical,
            &sig,
            now_secs(),
            "n2",
            PrincipalKind::Agent,
        )
        .unwrap_err();
    assert!(matches!(err, PksError::PermissionDenied(_)));
}

#[test]
fn replayed_nonce_rejected() {
    let (master, authenticator) = fixture();
    let id = "agent-replay";
    let user_key = master.generate_user_key(id.as_bytes()).unwrap();
    let ts = now_secs();
    let canonical = canonical_request("POST", "/dsqp", ts, "nonce-X", b"body");
    let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();

    // 首次通过
    authenticator
        .verify_request(id, &canonical, &sig, ts, "nonce-X", PrincipalKind::Agent)
        .expect("首次应通过");
    // 相同 nonce 重放 → 拒绝
    let err = authenticator
        .verify_request(id, &canonical, &sig, ts, "nonce-X", PrincipalKind::Agent)
        .unwrap_err();
    assert!(matches!(err, PksError::PermissionDenied(_)));
}

#[test]
fn stale_timestamp_rejected() {
    let (master, authenticator) = fixture();
    let id = "agent-old";
    let user_key = master.generate_user_key(id.as_bytes()).unwrap();
    let stale = now_secs().saturating_sub(DEFAULT_REPLAY_WINDOW_SECS + 10);
    let canonical = canonical_request("POST", "/dsqp", stale, "n-old", b"body");
    let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();

    let err = authenticator
        .verify_request(id, &canonical, &sig, stale, "n-old", PrincipalKind::Agent)
        .unwrap_err();
    assert!(matches!(err, PksError::PermissionDenied(_)));
}

#[test]
fn authenticator_holds_no_private_key() {
    // 服务端零密钥约束：authenticator 仅存 master_public（Copy 的公开 G2 点）
    let (master, authenticator) = fixture();
    let _pub_only = authenticator.master_public();
    // master 本身（含私钥）在本测试作用域结束后 Drop 自动清零（ZeroizeOnDrop）
    drop(master);
}

/// 🟠-2 回归：超出 2×max_skew 窗口的过期 nonce 条目应被回收，
/// 避免低频持续发送不同 nonce 导致内存无界增长。
#[test]
fn replay_window_prunes_expired_nonces() {
    let window = ReplayWindow::new(DEFAULT_REPLAY_WINDOW_SECS);
    let now = now_secs();
    // 插入一个"很久以前"的过期 nonce（超出 2× 窗口）
    let stale_ts = now.saturating_sub(DEFAULT_REPLAY_WINDOW_SECS * 3);
    window
        .check_and_remember("stale-nonce", stale_ts)
        .expect("首次插入应成功");
    assert!(window.seen.lock().unwrap().contains_key("stale-nonce"));
    // 插入一个当前 nonce —— 触发过期清扫
    window
        .check_and_remember("fresh-nonce", now)
        .expect("当前窗口内 nonce 应成功");
    let seen = window.seen.lock().unwrap();
    assert!(
        !seen.contains_key("stale-nonce"),
        "过期 nonce 应在后续插入时被回收"
    );
    assert!(seen.contains_key("fresh-nonce"));
}

// ── 配置加载 + 头解析测试 ──────────────────────────────────────────────

#[test]
fn from_master_public_hex_roundtrip() {
    let (master, _auth) = fixture();
    let hex = hex_encode(&master.master_public.to_uncompressed_bytes());
    // 129 字节 = 258 hex 字符
    assert_eq!(hex.len(), 258);
    let restored = Sm9Authenticator::from_master_public_hex(&hex).expect("hex 加载应成功");
    assert_eq!(restored.master_public(), master.master_public);
}

#[test]
fn from_master_public_hex_rejects_garbage() {
    assert!(
        Sm9Authenticator::from_master_public_hex("xyz").is_err(),
        "奇数长度"
    );
    assert!(
        Sm9Authenticator::from_master_public_hex("00").is_err(),
        "长度不对"
    );
    assert!(
        Sm9Authenticator::from_master_public_hex(&"04".repeat(65)).is_err(),
        "非曲线点"
    );
}

#[test]
fn is_sm9_scheme_detection() {
    assert!(is_sm9_authorization("SM9 id=agent@t1"));
    assert!(is_sm9_authorization("sm9 id=x"), "小写也应识别");
    assert!(is_sm9_authorization("  SM9 id=x"), "前导空格容忍");
    assert!(!is_sm9_authorization("Bearer abc"));
    assert!(!is_sm9_authorization(""));
}

#[test]
fn parse_sm9_scheme_extracts_id() {
    assert_eq!(parse_sm9_scheme("SM9 id=agent@t1").unwrap(), "agent@t1");
    assert!(parse_sm9_scheme("Bearer x").is_err(), "非 SM9 scheme 拒绝");
    assert!(parse_sm9_scheme("SM9 foo=bar").is_err(), "缺 id= 拒绝");
    assert!(parse_sm9_scheme("SM9 id=").is_err(), "空 id 拒绝");
}

#[test]
fn build_sm9_credential_roundtrip_and_errors() {
    let (master, _auth) = fixture();
    let id = "agent@t1";
    let user_key = master.generate_user_key(id.as_bytes()).unwrap();
    let canonical = canonical_request("POST", "/dsqp", 1000, "n1", b"body");
    let sig = Sm9Signature::sign(&user_key, &canonical).unwrap();
    use base64::Engine;
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.to_bytes());

    // 正常路径
    let cred = build_sm9_credential(id, Some("1000"), Some("n1"), &sig_b64, Some("admin,user"))
        .expect("合法凭据应构造成功");
    assert_eq!(cred.id, id);
    assert_eq!(cred.timestamp, 1000);
    assert_eq!(cred.nonce, "n1");
    assert_eq!(cred.roles, vec!["admin".to_string(), "user".to_string()]);

    // 缺 timestamp
    let no_ts: Option<&str> = None;
    let no_roles: Option<&str> = None;
    assert!(build_sm9_credential(id, no_ts, Some("n1"), &sig_b64, no_roles).is_err());
    // 非法 timestamp
    assert!(build_sm9_credential(id, Some("abc"), Some("n1"), &sig_b64, no_roles).is_err());
    // 空 nonce
    assert!(build_sm9_credential(id, Some("1"), Some(""), &sig_b64, no_roles).is_err());
    // 非法 base64
    assert!(build_sm9_credential(id, Some("1"), Some("n"), "!!!notb64!!!", no_roles).is_err());
    // 签名字节长度错（应 97 字节）
    assert!(build_sm9_credential(id, Some("1"), Some("n"), "AA==", no_roles).is_err());
}
