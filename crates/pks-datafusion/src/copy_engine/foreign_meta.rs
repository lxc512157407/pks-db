use super::*;
/// __foreign_tables 系统表名（PKS 内部元数据表，双下划线前缀表示系统表）。
pub const SYS_FOREIGN_TABLES: &str = "__foreign_tables";

/// __foreign_tables 系统表定义（主键 source_id，9 个字段）。
pub(crate) fn foreign_tables_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_FOREIGN_TABLES.into(),
        fields: vec![
            FieldDef {
                name: "source_id".into(),
                field_type: FieldType::String,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "source_table".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "pks_table".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "kind".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "localized".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "rows_copied".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "row_count".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "last_query_at".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "last_copy_at".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保 __foreign_tables 表存在（幂等），并把旧"字节求和" key 迁移到稳定 key。
///
/// 如果表不存在，则创建；如果已存在，则把历史写入的"字节求和" key（对 anagram
/// 必碰撞）迁移为 [`stable_str_key`]（SipHash），迁移幂等。
/// 供 CopyEngine / PksSessionContext 调用。
pub fn ensure_foreign_tables_table(db: &PksDb) -> PksResult<()> {
    let storage = db.storage();
    match storage.scan(SYS_FOREIGN_TABLES) {
        Ok(_) => migrate_foreign_table_keys(db),
        Err(e) if crate::datafusion::mapping_engine::is_table_missing(&e) => {
            let entity = foreign_tables_entity_def();
            db.create_table(entity)
        }
        Err(e) => Err(e),
    }
}

/// 一次性把 `__foreign_tables` 中所有行的存储 key 迁移到 [`stable_str_key`]。
///
/// 幂等：再次运行时所有行 key 已正确，不产生任何写操作。
pub(crate) fn migrate_foreign_table_keys(db: &PksDb) -> PksResult<()> {
    use crate::datafusion::mapping_engine::stable_str_key;
    let storage = db.storage();
    let rows = storage.scan(SYS_FOREIGN_TABLES)?;
    for row in &rows {
        let source_id = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "source_id")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        let new_key = stable_str_key(source_id);
        if row.key == new_key {
            continue;
        }
        let values: HashMap<String, serde_json::Value> = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .map(|(k, v)| (k.clone(), v.to_json_value()))
            .collect();
        storage.insert(SYS_FOREIGN_TABLES, new_key, values)?;
        storage.delete(SYS_FOREIGN_TABLES, row.key)?;
    }
    Ok(())
}

/// 保存/更新外部表元数据到 __foreign_tables（upsert 语义）。
///
/// 用 source_id 的稳定哈希（SipHash，[`stable_str_key`]）作为 key，同一 source_id
/// 重复调用会覆盖旧数据。旧"字节求和"策略对 anagram（如 `"ab"`/`"ba"`）必碰撞，
/// 已由 [`ensure_foreign_tables_table`] 一次性迁移。
pub fn persist_foreign_table_meta(db: &PksDb, meta: &ForeignTableMeta) -> PksResult<()> {
    ensure_foreign_tables_table(db)?;
    let storage = db.storage();
    let kind_str = meta
        .kind
        .as_ref()
        .map(serialize_kind)
        .unwrap_or_default();

    // source_id 的稳定哈希作为 key（SipHash，碰撞概率 ~2^-64）
    let key = crate::datafusion::mapping_engine::stable_str_key(&meta.source_id);

    let values = HashMap::from([
        (
            "source_id".into(),
            serde_json::Value::String(meta.source_id.clone()),
        ),
        (
            "source_table".into(),
            serde_json::Value::String(meta.source_table.clone()),
        ),
        (
            "pks_table".into(),
            serde_json::Value::String(meta.pks_table.clone()),
        ),
        ("kind".into(), serde_json::Value::String(kind_str)),
        ("localized".into(), serde_json::Value::Bool(meta.localized)),
        (
            "rows_copied".into(),
            serde_json::Value::Number(meta.rows_copied.into()),
        ),
        (
            "row_count".into(),
            serde_json::Value::Number(meta.row_count.into()),
        ),
        (
            "last_query_at".into(),
            meta.last_query_at
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "last_copy_at".into(),
            meta.last_copy_at
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
    ]);

    storage.insert(SYS_FOREIGN_TABLES, key, values)?;
    Ok(())
}

/// 删除指定 source_id 的外部表元数据。返回是否确实删除了。
///
/// 读路径：先 O(1) 点查（[`stable_str_key`] 命中），再做 source_id 校验防哈希碰撞
/// 误删；若未命中（尚未迁移的旧 key 或极端碰撞）则回退 scan 定位。
pub fn delete_foreign_table_meta(db: &PksDb, source_id: &str) -> PksResult<bool> {
    ensure_foreign_tables_table(db)?;
    let storage = db.storage();
    // scan 定位（按 source_id 字段匹配，防哈希碰撞误删），再用该行存储 key 删除
    for row in storage.scan(SYS_FOREIGN_TABLES)? {
        let row_id = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "source_id")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        if row_id == source_id {
            storage.delete(SYS_FOREIGN_TABLES, row.key)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// 从 __foreign_tables 加载全部外部表元数据。
///
/// 供 PksSessionContext::new() 恢复内存中的 foreign_tables DashMap。
pub fn load_foreign_tables(db: &PksDb) -> PksResult<Vec<(String, ForeignTableMeta)>> {
    let storage = db.storage();
    let rows = storage.scan(SYS_FOREIGN_TABLES)?;

    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let map: HashMap<String, CompactValue> = row
                .field_names
                .iter()
                .zip(row.values.iter())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();

            let source_id = map.get("source_id")?.as_str()?.to_string();
            let kind_str = map.get("kind")?.as_str().unwrap_or_default();
            let kind = if kind_str.is_empty() {
                None
            } else {
                Some(parse_external_source_kind(kind_str))
            };

            Some((
                source_id.clone(),
                ForeignTableMeta {
                    source_id,
                    source_table: map
                        .get("source_table")?
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    pks_table: map
                        .get("pks_table")?
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    kind,
                    localized: map.get("localized")?.as_bool().unwrap_or(false),
                    rows_copied: map.get("rows_copied")?.as_i64().unwrap_or(0),
                    row_count: map.get("row_count")?.as_i64().unwrap_or(0),
                    last_query_at: map
                        .get("last_query_at")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    last_copy_at: map
                        .get("last_copy_at")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                },
            ))
        })
        .collect())
}

/// 把 `ExternalSourceKind` 序列化为持久化字符串。
///
/// 使用 JSON 格式（`serde_json::to_string`），保留完整连接信息（含 conn_str），
/// 供编辑功能预填表单。旧格式（`description()` 如 `"PostgreSQL:public.orders"`）
/// 仍由 [`parse_external_source_kind`] 回退解析。
pub(crate) fn serialize_kind(kind: &ExternalSourceKind) -> String {
    serde_json::to_string(kind).unwrap_or_else(|_| kind.description())
}

/// 从持久化字符串反解析 `ExternalSourceKind`。
///
/// 先尝试 JSON 反序列化（新格式，保留 conn_str）；
/// 失败则回退到旧 `description()` 格式解析（兼容历史数据）。
pub fn parse_external_source_kind(s: &str) -> ExternalSourceKind {
    // 新格式：JSON（以 `{` 开头）
    let trimmed = s.trim_start();
    if trimmed.starts_with('{')
        && let Ok(kind) = serde_json::from_str::<ExternalSourceKind>(s) {
            return kind;
        }
    // 旧格式：description() 字符串（无 conn_str，仅 type:schema.table）
    parse_external_source_kind_legacy(s)
}

/// 旧版 description() 字符串反解析（兼容历史数据，conn_str 丢失）。
pub(crate) fn parse_external_source_kind_legacy(s: &str) -> ExternalSourceKind {
    if let Some(rest) = s.strip_prefix("CSV:") {
        return ExternalSourceKind::Csv { path: rest.into() };
    }
    if let Some(rest) = s.strip_prefix("Parquet:") {
        return ExternalSourceKind::Parquet { path: rest.into() };
    }
    if let Some(rest) = s.strip_prefix("JSON:") {
        return ExternalSourceKind::Json { path: rest.into() };
    }
    if let Some(rest) = s.strip_prefix("PostgreSQL:") {
        let parts: Vec<&str> = rest.split('.').collect();
        if let [schema, table] = parts.as_slice() {
            return ExternalSourceKind::Postgres {
                conn_str: "".into(),
                schema: (*schema).into(),
                table: (*table).into(),
            };
        }
    }
    if let Some(rest) = s.strip_prefix("MySQL:") {
        let parts: Vec<&str> = rest.split('.').collect();
        if let [schema, table] = parts.as_slice() {
            return ExternalSourceKind::MySql {
                conn_str: "".into(),
                schema: (*schema).into(),
                table: (*table).into(),
            };
        }
    }
    if let Some(rest) = s.strip_prefix("SQLite:") {
        return ExternalSourceKind::Sqlite {
            path: "".into(),
            table: rest.into(),
        };
    }
    if let Some(rest) = s.strip_prefix("Generic:") {
        return ExternalSourceKind::Generic {
            conn_str: "".into(),
            table: rest.into(),
        };
    }
    if let Some(rest) = s.strip_prefix("Arrow:") {
        return ExternalSourceKind::Arrow { path: rest.into() };
    }
    ExternalSourceKind::Generic {
        conn_str: s.into(),
        table: "unknown".into(),
    }
}

