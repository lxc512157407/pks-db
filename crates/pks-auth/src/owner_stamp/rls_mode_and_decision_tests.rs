use super::*;

/// RAII 还原全局 RLS 模式（进程级静态，测完复位防串扰其他测试）
struct ModeGuard(RlsMode);
impl ModeGuard {
    fn set(mode: RlsMode) -> Self {
        set_rls_mode(mode);
        ModeGuard(rls_mode())
    }
}
impl Drop for ModeGuard {
    fn drop(&mut self) {
        set_rls_mode(self.0);
    }
}

// === RlsMode 解析矩阵 ===

#[test]
fn rls_mode_parse_all_aliases() {
    assert_eq!(RlsMode::parse("off"), Some(RlsMode::Off));
    assert_eq!(RlsMode::parse("lenient"), Some(RlsMode::Off));
    assert_eq!(RlsMode::parse("disabled"), Some(RlsMode::Off));
    assert_eq!(RlsMode::parse("owner"), Some(RlsMode::Owner));
    assert_eq!(RlsMode::parse("on"), Some(RlsMode::Owner));
    assert_eq!(RlsMode::parse("enabled"), Some(RlsMode::Owner));
    assert_eq!(RlsMode::parse("strict"), Some(RlsMode::Strict));
    // 大小写不敏感 + trim
    assert_eq!(RlsMode::parse(" STRICT "), Some(RlsMode::Strict));
    assert_eq!(RlsMode::parse("garbage"), None);
    assert_eq!(RlsMode::parse(""), None);
}

#[test]
fn rls_mode_as_str_roundtrip() {
    for m in [RlsMode::Off, RlsMode::Owner, RlsMode::Strict] {
        assert_eq!(RlsMode::parse(m.as_str()), Some(m), "{m:?} as_str 可回解析");
    }
}

// === 全局模式切换 ===

#[test]
fn global_mode_set_and_read() {
    let _g = ModeGuard::set(RlsMode::Off);
    assert_eq!(rls_mode(), RlsMode::Off);
    set_rls_mode(RlsMode::Strict);
    assert_eq!(rls_mode(), RlsMode::Strict);
    set_rls_mode(RlsMode::Owner);
    assert_eq!(rls_mode(), RlsMode::Owner);
}

// === owner_read_decision 矩阵 ===

fn user(id: &str) -> Principal {
    let mut p = Principal::anonymous();
    p.id = id.into();
    p
}

#[test]
fn decision_off_mode_always_skip() {
    let _g = ModeGuard::set(RlsMode::Off);
    assert!(matches!(
        owner_read_decision("t", true, Some(&user("u"))),
        OwnerReadDecision::Skip
    ));
    assert!(matches!(
        owner_read_decision("t", false, None),
        OwnerReadDecision::Skip
    ));
}

#[test]
fn decision_internal_table_always_skip() {
    let _g = ModeGuard::set(RlsMode::Strict);
    assert!(
        matches!(
            owner_read_decision("__audit_log", true, None),
            OwnerReadDecision::Skip
        ),
        "内部表豁免，Strict 也不拦"
    );
}

#[test]
fn decision_super_admin_exempt() {
    let _g = ModeGuard::set(RlsMode::Strict);
    assert!(
        matches!(
            owner_read_decision("t", false, Some(&Principal::super_admin("root"))),
            OwnerReadDecision::Skip
        ),
        "超管显式豁免"
    );
}

#[test]
fn decision_no_column_strict_denies_owner_mode_skips() {
    let u = user("u");
    let _g = ModeGuard::set(RlsMode::Strict);
    assert!(
        matches!(
            owner_read_decision("t", false, Some(&u)),
            OwnerReadDecision::DenyAll
        ),
        "Strict：无归属列表对非管理员也不可见"
    );

    let _g2 = ModeGuard::set(RlsMode::Owner);
    assert!(
        matches!(
            owner_read_decision("t", false, Some(&u)),
            OwnerReadDecision::Skip
        ),
        "Owner 档：存量表放行（linter 告警）"
    );
}

#[test]
fn decision_protected_table_no_principal_fails_closed() {
    let _g = ModeGuard::set(RlsMode::Owner);
    assert!(
        matches!(
            owner_read_decision("t", true, None),
            OwnerReadDecision::DenyAll
        ),
        "18.102：有归属列无 principal 即 fail-closed"
    );
}

#[test]
fn decision_with_column_injects_owner_group() {
    let _g = ModeGuard::set(RlsMode::Owner);
    let u = user("alice");
    match owner_read_decision("t", true, Some(&u)) {
        OwnerReadDecision::Inject(group) => {
            assert!(!group.is_empty(), "注入组非空");
            assert!(group.iter().any(|v| v.contains("alice")), "组含自身：{group:?}");
        }
        other => panic!("应 Inject，实际 {other:?}"),
    }
}

// === schema 辅助 ===

#[test]
fn has_owner_field_and_def_shape() {
    let defs = vec![owner_field_def()];
    assert!(has_owner_field(&defs));
    assert!(!has_owner_field(&[]));
    let d = owner_field_def();
    // 源码语义：nullable=true（内部写路径后填 owner，插入时值未定）+
    // hidden=true（不回显客户端）+ zone_map=true（PAX 块级剪枝对齐归属过滤）
    assert!(d.nullable, "归属列 nullable（写路径后填）");
    assert!(d.hidden, "归属列不回显");
    assert!(d.zone_map, "归属列带 PAX zone_map 剪枝");
    assert!(!d.primary_key && !d.sensitive && !d.embed);
}

#[test]
fn owner_value_tenant_placeholder() {
    let mut p = user("bob");
    assert_eq!(owner_value(&p), "_:bob", "无租户用 _ 占位");
    p.tenant_id = Some("acme".into());
    assert_eq!(owner_value(&p), "acme:bob");
