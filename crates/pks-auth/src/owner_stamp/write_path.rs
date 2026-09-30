use super::*;

pub fn stamp_insert_row(
    row: &mut HashMap<String, Value>,
    p: &Principal,
) -> pks_common::error::PksResult<()> {
    let explicit = row.remove(OWNER_FIELD);
    if p.is_super_admin()
        && let Some(v) = explicit
    {
        if let Some(s) = v.as_str() {
            row.insert(OWNER_FIELD.into(), Value::String(s.to_string()));
            return Ok(());
        }
        return Err(pks_common::error::PksError::ValidationError(
            pks_common::i18n::msg(
                "proxy-specified {0} must be a string (type mismatch)",
                &[OWNER_FIELD],
            ),
        ));
    }
    row.insert(OWNER_FIELD.into(), Value::String(owner_value(p)));
    Ok(())
}

/// INSERT 盖章（批量）。
pub fn stamp_insert_rows(
    rows: &mut [(i64, HashMap<String, Value>)],
    p: &Principal,
) -> pks_common::error::PksResult<()> {
    for (_, row) in rows.iter_mut() {
        stamp_insert_row(row, p)?;
    }
    Ok(())
}

/// UPDATE/整行替换防偷渡（B7）：归属列**永不可变更**——updates 里出现的
/// `_pks_owner` 一律剥离（含超管：归属转移是 v2 显式委派语义，不隐式发生）。
/// put_mode 整行替换的调用方负责从原行携带归属值（盖章=强制覆写为原行 owner）。
pub fn strip_owner_from_update(updates: &mut HashMap<String, Value>) {
    updates.remove(OWNER_FIELD);
}

// ── 启动 linter（P5）─────────────────────────────────────────────────────

/// 行级安全配置体检（builder 尾部调用，仅记日志不阻断启动）。
///
/// - `owner`/`strict` 档：扫全表，无归属列的用户表告警（owner 档=存量表被
///   放行未过滤；strict 档=该表对非管理员已不可见，可能非预期）。
/// - `off` 档 + 多用户形态（C/S·分布式）：info 提示建议 owner 档——off 是
///   嵌入式单用户的零开销默认，不该出现在多用户部署。
/// - `off` 档 + 嵌入式：静默（零认知成本承诺，不产生任何日志噪音）。
///
/// zone_map 不单独告警：归属列由 [`owner_field_def`] 归一化注入（恒
/// zone_map=true），客户端无法手工声明该列（建表归一化 + B9 表名校验双兜底）。
pub fn lint_rls_storage(storage: &dyn pks_common::storage_backend::StorageBackend, multi_user: bool) {
    let mode = rls_mode();
    if mode == RlsMode::Off {
        if multi_user {
            tracing::info!(
                rls_mode = "off",
                multi_user = true,
                "rls_mode=off with multi-user deployment: data stamped but not filtered; set pks.toml [security].rls_mode = \"owner\""
            );
        }
        return;
    }
    let tables = storage.list_tables().unwrap_or_default();
    let unprotected: Vec<String> = tables
        .into_iter()
        .filter(|t| !is_internal_table(t))
        .filter(|t| !storage.table_has_field(t, OWNER_FIELD))
        .collect();
    match (mode, unprotected.is_empty()) {
        (RlsMode::Owner, false) => tracing::warn!(
            rls_mode = "owner",
            tables = ?unprotected,
            "rls_mode=owner: existing tables without owner column are readable unfiltered; \
             recreate tables or wait for migration API to add the column"
        ),
        (RlsMode::Strict, false) => tracing::warn!(
            rls_mode = "strict",
            tables = ?unprotected,
            "rls_mode=strict: tables without owner column are hidden from non-admins (fail-closed); \
             add owner column or switch to owner mode if unexpected"
        ),
        _ => {}
    }
}
