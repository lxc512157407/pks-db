use super::*;
/// 探测目标表 storage 行 schema 的字段数（取首行 field_names，排除系统列，+1 主键列）。
///
/// storage 行的 `Row.key`(i64) 是主键，**不**计入 `field_names`——它作为物理排序键
/// 独立存储。系统注入列（`_pks_uid`）不应计入用户可见字段数。
/// 因此逻辑字段总数 = (field_names 去除系统列后的长度) + 1(主键列)。
/// entity 可能因推断路径（LIMIT 0 回退）返回空字段，故以 storage 行为准。
/// 表为空时返回 None（无法判定）。
pub(crate) fn probe_target_field_count(db: &PksDb, target_table: &str) -> Option<usize> {
    match db.storage().scan(target_table) {
        Ok(rows) => rows.first().map(|r| {
            // field_names 已包含全部用户列（含名为 id 的主键列，它与物理 Row.key 分开存储），
            // 故直接统计非系统字段数即可，不另加 +1（否则会重复计数）。
            r.field_names
                .iter()
                .filter(|n| !n.starts_with("_pks_"))
                .count()
        }),
        Err(_) => None,
    }
}

/// 主键唯一性检查：扫描目标表全部行，统计主键值出现次数，找出重复值。
///
/// 仅当目标 entity 存在且定义了 `primary_key` 字段时执行。
/// 返回 (重复条目总数, 重复值示例列表最多 10 个)。
pub(crate) fn check_pk_uniqueness(
    db: &PksDb,
    target_table: &str,
    target_entity: Option<&crate::entity::entity_def::EntityDef>,
) -> PksResult<(u64, Vec<String>)> {
    // 确定主键字段名：优先 entity.primary_key()；若 entity 无主键（或字段为空），
    // 回退到目标 storage 首列（导入路径通常将首列标记为主键）。
    let mut pk_field = target_entity
        .and_then(|e| e.primary_key())
        .map(|f| f.name.clone());

    // 扫描目标表全部行，提取主键值
    let rows = db.storage().scan(target_table)?;
    if pk_field.is_none() {
        // 从首行的 field_names 取首列作为主键启发式
        pk_field = rows.first().and_then(|r| r.field_names.first()).cloned();
    }
    let pk_field = match pk_field {
        Some(f) => f,
        None => return Ok((0, vec![])), // 无法确定主键列，跳过
    };
    let mut counts: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for row in &rows {
        let pk_val = row
            .field_names
            .iter()
            .position(|name| name == &pk_field)
            .and_then(|idx| row.values.get(idx))
            .map(|v| match v {
                crate::storage::pks_backend::CompactValue::String(s) => s.clone(),
                crate::storage::pks_backend::CompactValue::SmallStr(s) => s.to_string(),
                crate::storage::pks_backend::CompactValue::I64(i) => i.to_string(),
                crate::storage::pks_backend::CompactValue::F64(f) => f.to_string(),
                crate::storage::pks_backend::CompactValue::Bool(b) => b.to_string(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        *counts.entry(pk_val).or_insert(0) += 1;
    }

    // 统计重复
    let mut duplicate_count = 0u64;
    let mut duplicate_samples = Vec::new();
    for (val, cnt) in &counts {
        if *cnt > 1 {
            duplicate_count += cnt - 1; // 每个 PK 值额外多出的重复数
            if duplicate_samples.len() < 10 {
                duplicate_samples.push(format!("{val} (×{cnt})"));
            }
        }
    }
    duplicate_samples.sort();

    Ok((duplicate_count, duplicate_samples))
}

/// 空值丢失检测：比对源/目标各前 N 行抽样，找出「源非空 → 目标变空」的字段。
///
/// 仅检测共有的字段名。返回 `SampleComparison` 列表（status=Mismatch）。
pub(crate) async fn check_null_loss(
    db: &PksDb,
    session: &PksSessionContext,
    source_table: &str,
    target_table: &str,
    sample_size: usize,
    target_entity: Option<&crate::entity::entity_def::EntityDef>,
) -> PksResult<Vec<SampleComparison>> {
    if sample_size == 0 {
        return Ok(vec![]);
    }

    // 源抽样（DataFusion）
    let src_sql = format!(
        "SELECT * FROM {} LIMIT {}",
        quote_ident(source_table),
        sample_size
    );
    let src_batches = session.sql(&src_sql).await.map_err(crate::error::PksError::DataFusion)?;
    let src_rows = record_batches_to_rows(&src_batches);

    // 目标抽样（优先 storage.scan）
    let tgt_rows: Vec<serde_json::Value> = match db.storage().scan(target_table) {
        Ok(rows) => rows
            .iter()
            .take(sample_size)
            .map(|row| {
                let mut map = serde_json::Map::new();
                for (name, val) in row.field_names.iter().zip(row.values.iter()) {
                    let v = match val {
                        crate::storage::pks_backend::CompactValue::Null => serde_json::Value::Null,
                        crate::storage::pks_backend::CompactValue::Bool(b) => serde_json::json!(b),
                        crate::storage::pks_backend::CompactValue::I64(i) => serde_json::json!(i),
                        crate::storage::pks_backend::CompactValue::F64(f) => serde_json::json!(f),
                        crate::storage::pks_backend::CompactValue::String(s) => {
                            serde_json::json!(s)
                        }
                        crate::storage::pks_backend::CompactValue::SmallStr(s) => {
                            serde_json::json!(s.as_str())
                        }
                        other => serde_json::json!(other.to_string()),
                    };
                    map.insert(name.clone(), v);
                }
                serde_json::Value::Object(map)
            })
            .collect(),
        Err(_) => {
            // 回退 DataFusion
            let tgt_sql = format!(
                "SELECT * FROM {} LIMIT {}",
                quote_ident(target_table),
                sample_size
            );
            let tgt_batches = session.sql(&tgt_sql).await.map_err(crate::error::PksError::DataFusion)?;
            record_batches_to_rows(&tgt_batches)
        }
    };

    // 逐字段检测：对每个共有字段，找出源非空但目标为空的位置。
    // 注意：行序不保证一致（PAX 按 key 返回），因此这里采用「聚合统计」而非逐行对齐——
    // 若某字段在源中非空出现次数 > 目标中非空出现次数，则视为有空值丢失。
    let mut results = Vec::new();

    // 主键字段名（在 storage 行中作为 Row.key 独立存储，不进 field_names，需跳过）
    let pk_field = target_entity
        .and_then(|e| e.primary_key())
        .map(|f| f.name.clone());

    // 收集源字段名集合，排除主键（主键在目标里是 key 不是字段，比较无意义）
    // 也排除系统列（_pks_uid 等）
    let src_fields: std::collections::HashSet<String> = src_rows
        .iter()
        .filter_map(|r| r.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()))
        .flatten()
        .filter(|name| {
            name != "id"
                && name != "_id"
                && !name.starts_with("_pks_")
                && Some(name.as_str()) != pk_field.as_deref()
        })
        .collect();

    // 收集目标字段名集合（用于判断某字段是否在目标中存在）
    let tgt_fields: std::collections::HashSet<String> = tgt_rows
        .iter()
        .filter_map(|r| r.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()))
        .flatten()
        .collect();

    for field in &src_fields {
        // 仅对「源和目标都存在」的字段做空值丢失检测。
        // 若目标不含该字段（schema 推断差异），无法判定，跳过避免误报。
        if !tgt_fields.contains(field) {
            continue;
        }
        // 统计源中该字段非空次数
        let src_non_null = src_rows
            .iter()
            .filter_map(|r| r.get(field))
            .filter(|v| !v.is_null())
            .count();
        let tgt_non_null = tgt_rows
            .iter()
            .filter_map(|r| r.get(field))
            .filter(|v| !v.is_null())
            .count();

        if src_non_null > tgt_non_null {
            results.push(SampleComparison {
                row_index: 0,
                field: field.clone(),
                source_value: serde_json::json!(format!("non-null x{src_non_null}")),
                target_value: serde_json::json!(format!("non-null x{tgt_non_null}")),
                status: SampleStatus::Mismatch,
                diff_note: format!(
                    "null loss: source has {src_non_null} non-null -> target only {tgt_non_null} non-null ({} lost)",
                    src_non_null - tgt_non_null
                ),
            });
        }
    }

    Ok(results)
}

/// 执行 `SELECT COUNT(*) FROM <table>`，返回行数。
pub(crate) async fn count_rows(session: &PksSessionContext, table: &str) -> PksResult<u64> {
    let sql = format!("SELECT COUNT(*) AS cnt FROM {}", quote_ident(table));
    let batches = session
        .sql(&sql)
        .await
        .map_err(crate::error::PksError::DataFusion)?;
    extract_count(&batches)
}

/// 从 `SELECT COUNT(*)` 结果中提取计数值。
pub(crate) fn extract_count(batches: &[RecordBatch]) -> PksResult<u64> {
    let batch = batches
        .first()
        .ok_or_else(|| crate::error::PksError::StorageError("COUNT result is empty".into()))?;

    if batch.num_columns() == 0 || batch.num_rows() == 0 {
        return Ok(0);
    }

    use datafusion::arrow::array::Array;
    let col = batch.column(0);
    let any = col.as_any();

    // COUNT(*) 在 DataFusion 中通常返回 Int64
    if let Some(arr) = any.downcast_ref::<Int64Array>() {
        if arr.is_null(0) {
            return Ok(0);
        }
        return Ok(arr.value(0) as u64);
    }
    // 兜底：尝试 Int32
    if let Some(arr) = any.downcast_ref::<datafusion::arrow::array::Int32Array>() {
        if arr.is_null(0) {
            return Ok(0);
        }
        return Ok(arr.value(0) as u64);
    }

    Err(crate::error::PksError::DataFusion(
        datafusion::error::DataFusionError::Execution(format!(
            "COUNT result type unparseable: {:?}",
            col.data_type()
        )),
    ))
}

/// 探测源表 schema。
///
/// 用 `SELECT * FROM <table> LIMIT 1` 获取（LIMIT 0 在某些场景返回空 batch 列表，
/// 无法取 schema）。结果行会被丢弃，仅取 schema。
pub(crate) async fn probe_schema(
    session: &PksSessionContext,
    table: &str,
) -> PksResult<datafusion::arrow::datatypes::SchemaRef> {
    let sql = format!("SELECT * FROM {} LIMIT 1", quote_ident(table));
    let batches = session
        .sql(&sql)
        .await
        .map_err(crate::error::PksError::DataFusion)?;

    // 优先从首批次取 schema
    if let Some(b) = batches.first() {
        return Ok(b.schema());
    }
    // 空结果也应有 schema（DataFusion 通常返回 1 个空 batch）
    Err(crate::error::PksError::StorageError(
        "schema probe returned empty (table may not exist or has no columns)".into(),
    ))
}

