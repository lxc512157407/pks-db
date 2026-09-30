use super::*;
/// 回滚执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackResult {
    pub version_id: String,
    pub target_table: String,
    pub executed: bool,
    pub message: String,
}

/// 回滚指定版本——优先用精确 key 区间逐行删除，回退到 rollback_script。
///
/// 回滚策略（按安全优先级）：
/// 1. **精确 key 区间删除**（推荐）：版本记录了 `key_range_min/max` 时，遍历该区间
///    逐 key 调 `storage.delete`，只删本次导入写入的行，不影响其它版本/手动写入的数据。
/// 2. **回滚脚本兜底**：无 key 区间时（旧版本记录），执行 `rollback_script`（通常是
///    `DELETE FROM ... WHERE ...`，正确性由生成方保证）。
/// 3. 无任何回滚信息 → 返回 `executed=false`。
///
/// 回滚成功后版本状态置为 `RolledBack`（终态，防重复回滚）。
pub async fn rollback_version(
    db: &PksDb,
    ctx: &crate::datafusion::PksSessionContext,
    version_id: &str,
) -> PksResult<RollbackResult> {
    let version = match get_version(db, version_id)? {
        Some(v) => v,
        None => {
            return Ok(RollbackResult {
                version_id: version_id.into(),
                target_table: String::new(),
                executed: false,
                message: format!("version {version_id} does not exist"),
            });
        }
    };

    // 防重复回滚：已回滚的版本不可再回滚
    if version.status.is_rolled_back() {
        return Ok(RollbackResult {
            version_id: version.version_id.clone(),
            target_table: version.target_table.clone(),
            executed: false,
            message: "version already rolled back (terminal state, cannot roll back again)".into(),
        });
    }

    // 策略 1：精确 key 区间删除（最安全，只删本次写入的行）
    if let (Some(min), Some(max)) = (version.key_range_min, version.key_range_max) {
        if min > max {
            // 区间非法（min 应是最负值），记录后继续尝试脚本回滚
            tracing::warn!(
                version_id,
                min,
                max,
                "key_range_min > key_range_max, invalid interval"
            );
        } else {
            // 安全防护：区间异常大时拒绝（防误删全表）
            let range_span = max - min + 1;
            if range_span > 10_000_000 {
                return Ok(RollbackResult {
                    version_id: version.version_id.clone(),
                    target_table: version.target_table.clone(),
                    executed: false,
                    message: format!(
                        "key range span too large ({range_span}, limit 10_000_000), suspected data corruption, refusing rollback"
                    ),
                });
            }
            let storage = db.storage();
            // 获取表写锁，防回滚期间有并发写入
            let _guard = db
                .executor
                .acquire_write_lock(&version.target_table, None)?;
            let mut deleted = 0i64;
            for key in min..=max {
                // 预检查存在性：降级逐行写入时某些 key 可能不存在（被跳过），
                // delete_binary 对不存在 key 是静默 Ok，这里用 get 确保计数准确。
                if storage.get(&version.target_table, key)?.is_some() {
                    storage.delete_binary(&version.target_table, key)?;
                    deleted += 1;
                }
            }
            // 回写状态为 RolledBack
            mark_version_rolled_back(db, &version.version_id)?;
            return Ok(RollbackResult {
                version_id: version.version_id.clone(),
                target_table: version.target_table.clone(),
                executed: true,
                message: format!(
                    "precise rollback done: {deleted} rows deleted (key range [{min}, {max}]), version marked as rolled back"
                ),
            });
        }
    }

    // 策略 2：回滚脚本兜底（旧版本无 key 区间时）
    let script = match &version.rollback_script {
        Some(s) if !s.trim().is_empty() => s.clone(),
        _ => {
            return Ok(RollbackResult {
                version_id: version.version_id.clone(),
                target_table: version.target_table.clone(),
                executed: false,
                message: "version has no recorded key range or rollback script, cannot roll back".into(),
            });
        }
    };

    tracing::warn!(
        version_id,
        script = %script,
        "version has no key range, falling back to rollback_script (full-table delete may affect other versions)"
    );

    // 执行回滚脚本（通常是 DELETE FROM <table> WHERE ...）
    ctx.sql(&script)
        .await
        .map_err(crate::error::PksError::DataFusion)?;

    // 回写状态为 RolledBack
    mark_version_rolled_back(db, &version.version_id)?;

    Ok(RollbackResult {
        version_id: version.version_id.clone(),
        target_table: version.target_table.clone(),
        executed: true,
        message: format!(
            "rollback script executed ({} imported rows affected), version marked as rolled back",
            version.rows_processed
        ),
    })
}

/// 把指定版本的状态更新为 `RolledBack`。
pub(crate) fn mark_version_rolled_back(db: &PksDb, version_id: &str) -> PksResult<()> {
    let mut version = match get_version(db, version_id)? {
        Some(v) => v,
        None => return Ok(()), // 版本已被并发删除，幂等返回
    };
    version.status = VersionStatus::RolledBack;
    let key = crate::datafusion::mapping_engine::stable_str_key(&version.version_id);
    let values = version_to_values(&version);
    db.storage().insert(SYS_MIGRATION_VERSIONS, key, values)
}

pub(crate) fn version_to_values(version: &MigrationVersion) -> HashMap<String, serde_json::Value> {
    use serde_json::json;
    HashMap::from([
        ("version_id".into(), json!(version.version_id)),
        ("task_id".into(), json!(version.task_id)),
        ("target_table".into(), json!(version.target_table)),
        ("source".into(), json!(version.source)),
        ("write_mode".into(), json!(version.write_mode)),
        ("rows_processed".into(), json!(version.rows_processed)),
        ("rows_skipped".into(), json!(version.rows_skipped)),
        ("created_at".into(), json!(version.created_at)),
        (
            "rollback_script".into(),
            version
                .rollback_script
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "note".into(),
            version
                .note
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        ("status".into(), json!(version.status.as_str())),
        (
            "key_range_min".into(),
            version
                .key_range_min
                .map(|v| json!(v))
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "key_range_max".into(),
            version
                .key_range_max
                .map(|v| json!(v))
                .unwrap_or(serde_json::Value::Null),
        ),
    ])
}

pub(crate) fn values_to_version(map: &HashMap<String, CompactValue>) -> PksResult<MigrationVersion> {
    let get_str = |k: &str| {
        map.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let get_opt_str = |k: &str| {
        map.get(k).and_then(|v| {
            if v.is_null() {
                None
            } else {
                v.as_str().map(|s| s.to_string())
            }
        })
    };
    let get_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64());
    let get_opt_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64());

    Ok(MigrationVersion {
        version_id: get_str("version_id"),
        task_id: get_str("task_id"),
        target_table: get_str("target_table"),
        source: get_str("source"),
        write_mode: get_str("write_mode"),
        rows_processed: get_i64("rows_processed").unwrap_or(0),
        rows_skipped: get_i64("rows_skipped").unwrap_or(0),
        created_at: get_str("created_at"),
        rollback_script: get_opt_str("rollback_script"),
        note: get_opt_str("note"),
        status: VersionStatus::from_str(&get_str("status")),
        key_range_min: get_opt_i64("key_range_min"),
        key_range_max: get_opt_i64("key_range_max"),
    })
}

