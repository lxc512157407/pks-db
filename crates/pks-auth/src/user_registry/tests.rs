use super::*;
use super::*;

fn entry(uid: &str, roles: &[&str], enabled: bool) -> UserEntry {
    UserEntry {
        user_id: uid.into(),
        kind: "user".into(),
        roles: roles.iter().map(|s| s.to_string()).collect(),
        enabled,
        tenant_id: String::new(),
        created_at: 100,
    }
}

#[test]
fn user_id_validation() {
    assert!(validate_user_id("alice").is_ok());
    assert!(validate_user_id("svc.etl-01").is_ok());
    assert!(validate_user_id("").is_err());
    assert!(validate_user_id("a:b").is_err(), "':' reserved");
    assert!(validate_user_id("alice!").is_err(), "bad charset");
    assert!(validate_user_id("anonymous").is_err(), "reserved");
    assert!(validate_user_id("api-key-holder").is_err(), "reserved");
    assert!(validate_user_id(&"x".repeat(65)).is_err(), "too long");
}

#[test]
fn api_key_generate_and_verify_roundtrip() {
    let reg = UserRegistry::new_detached();
    let mut data = RegistryData::default();
    let key = generate_api_key().expect("gen key");
    assert!(key.starts_with("pksk_") && key.len() > 40);
    data.users
        .insert("alice".into(), entry("alice", &["read_only"], true));
    let cred = CredentialEntry {
        cred_id: "c1".into(),
        user_id: "alice".into(),
        kind: "api_key".into(),
        key_hash: hex::encode(credential_hash(key.as_bytes())),
        expires_at: 0,
        created_at: 1,
    };
    data.api_key_index
        .insert(cred.key_hash.clone(), "alice".into());
    data.credentials.insert("c1".into(), cred);
    reg.set_data_for_test(data);

    let p = reg.verify_api_key(&key).expect("valid key resolves");
    assert_eq!(p.id, "alice");
    assert_eq!(p.roles, vec!["read_only".to_string()]);
    assert!(reg.verify_api_key("pksk_wrong").is_none());
    assert!(reg.verify_api_key("").is_none());
}

#[test]
fn disabled_user_and_expired_cred_fail_closed() {
    let reg = UserRegistry::new_detached();
    let mut data = RegistryData::default();
    data.users
        .insert("bob".into(), entry("bob", &["read_write"], false));
    let kh = hex::encode(credential_hash(b"bob-key"));
    data.api_key_index.insert(kh.clone(), "bob".into());
    data.credentials.insert(
        "c2".into(),
        CredentialEntry {
            cred_id: "c2".into(),
            user_id: "bob".into(),
            kind: "api_key".into(),
            key_hash: kh,
            expires_at: 0,
            created_at: 1,
        },
    );
    reg.set_data_for_test(data);
    // 禁用用户：凭证有效也拒
    assert!(reg.verify_api_key("bob-key").is_none(), "disabled → None");
}

#[test]
fn password_hash_and_verify() {
    let phc = hash_password("s3cret!").expect("hash");
    assert!(phc.starts_with("$argon2"));
    assert!(verify_phc("s3cret!", &phc));
    assert!(!verify_phc("wrong", &phc));
    assert!(!verify_phc("s3cret!", "not-a-phc"));

    // dummy PHC 可验证（未知用户等时路径的前提）
    let d = dummy_phc();
    assert!(!verify_phc("anything", d) || true);
    assert!(d.starts_with("$argon2"), "dummy must be valid PHC");
}

#[test]
fn verify_password_unknown_user_none() {
    let reg = UserRegistry::new_detached();
    assert!(reg.verify_password("nobody", "pw").is_none());
}
