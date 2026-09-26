use super::*;
/// 抽样比对：取源/目标各前 N 行，按公共字段逐字段比较。
///
/// 源表通过 DataFusion 查询（可能是外部文件/库）；目标表优先用 storage.scan
/// （PKS 本地表，避免 DataFusion catalog 缓存陈旧问题），失败则回退 DataFusion。
pub(crate) async fn sample_comparison(
    db: &PksDb,
    session: &PksSessionContext,
    source_table: &str,
    target_table: &str,
    sample_size: usize,
) -> PksResult<Vec<SampleComparison>> {
    if sample_size == 0 {
        return Ok(vec![]);
    }

    let src_sql = format!(
        "SELECT * FROM {} LIMIT {}",
        quote_ident(source_table),
        sample_size
    );

    let src_batches = session
        .sql(&src_sql)
        .await
        .map_err(crate::error::PksError::DataFusion)?;
    let src_rows = record_batches_to_rows(&src_batches);

    // 目标表优先用 storage.scan（PKS 本地表快路径，规避 catalog 缓存）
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
            // 回退到 DataFusion（目标也可能是外部表）
            let tgt_sql = format!(
                "SELECT * FROM {} LIMIT {}",
                quote_ident(target_table),
                sample_size
            );
            let tgt_batches = session.sql(&tgt_sql).await.map_err(crate::error::PksError::DataFusion)?;
            record_batches_to_rows(&tgt_batches)
        }
    };

    // 集合比对：将每行规范化为可比较的字符串（字段排序后序列化），构建 multiset。
    // 这样行顺序不影响比对结果——只要数据集合一致即视为通过。
    // （行序在迁移后不保证一致：PAX 存储按块/key 返回，外部源按文件序返回。）
    let src_set = rows_to_normalized_set(&src_rows);
    let tgt_set = rows_to_normalized_set(&tgt_rows);

    let mut results = Vec::new();

    // 源中有、目标中没有的行
    for (i, (key, count)) in src_set.iter().enumerate() {
        let tgt_count = tgt_set.get(key).copied().unwrap_or(0);
        if count > &tgt_count {
            // 找到对应的原始源行用于展示
            let src_val = src_rows
                .iter()
                .find(|r| normalize_row(r) == *key)
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            results.push(SampleComparison {
                row_index: i,
                field: "*".into(),
                source_value: src_val,
                target_value: serde_json::Value::Null,
                status: SampleStatus::Mismatch,
                diff_note: format!(
                    "present in source but missing in target (source {} times, target {} times)",
                    count, tgt_count
                ),
            });
        }
    }

    // 目标中有、源中没有的行
    for (i, (key, count)) in tgt_set.iter().enumerate() {
        let src_count = src_set.get(key).copied().unwrap_or(0);
        if count > &src_count {
            let tgt_val = tgt_rows
                .iter()
                .find(|r| normalize_row(r) == *key)
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            results.push(SampleComparison {
                row_index: i,
                field: "*".into(),
                source_value: serde_json::Value::Null,
                target_value: tgt_val,
                status: SampleStatus::Mismatch,
                diff_note: format!(
                    "present in target but missing in source (target {} times, source {} times)",
                    count, src_count
                ),
            });
        }
    }

    Ok(results)
}

