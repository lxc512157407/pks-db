use super::*;
/// 执行迁移后验证。
///
/// # 参数
/// - `db`: PKS 数据库（用于读取目标表 EntityDef）
/// - `session`: DataFusion 会话（源/目标表都已注册为 catalog）
/// - `source_table`: 源表名（已在 session 注册）
/// - `target_table`: 目标 PKS 表名
/// - `sample_size`: 抽样行数（建议 100）
///
/// # 返回
/// `VerificationReport`。即便验证过程出错也会返回 `status = Failed`，
/// 错误详情记入 `errors`，方便前端展示。
/// 复杂度来自多项校验的串行步骤（行数/抽样/校验和）。
#[allow(clippy::cognitive_complexity)]
pub async fn verify_migration(
    db: &PksDb,
    session: &PksSessionContext,
    source_table: &str,
    target_table: &str,
    sample_size: usize,
) -> PksResult<VerificationReport> {
    let now = chrono::Utc::now().to_rfc3339();
    let mut errors = Vec::new();
    let mut precision_warnings = Vec::new();

    // 1. 行数检查
    let source_count = match count_rows(session, source_table).await {
        Ok(n) => n,
        Err(e) => {
            errors.push(format!("failed to count rows of source table '{source_table}': {e}"));
            return Ok(VerificationReport {
                source_table: source_table.into(),
                target_table: target_table.into(),
                source_row_count: 0,
                target_row_count: 0,
                field_count: 0,
                target_field_count: 0,
                pk_duplicate_count: 0,
                pk_duplicate_samples: vec![],
                null_loss_count: 0,
                null_loss_samples: vec![],
                errors,
                precision_warnings,
                sample_results: vec![],
                verified_at: now,
                status: VerificationStatus::Failed,
            });
        }
    };

    // 目标表是 PKS 本地表：优先用 storage.count()（准确、避免 DataFusion catalog 缓存陈旧问题）。
    // 若 storage 无此表（如目标也是外部表），回退到 DataFusion COUNT。
    let target_count = match db.storage().count(target_table) {
        Ok(n) => n,
        Err(_) => match count_rows(session, target_table).await {
            Ok(n) => n,
            Err(e) => {
                errors.push(format!("failed to count rows of target table '{target_table}': {e}"));
                return Ok(VerificationReport {
                    source_table: source_table.into(),
                    target_table: target_table.into(),
                    source_row_count: source_count,
                    target_row_count: 0,
                    field_count: 0,
                    target_field_count: 0,
                    pk_duplicate_count: 0,
                    pk_duplicate_samples: vec![],
                    null_loss_count: 0,
                    null_loss_samples: vec![],
                    errors,
                    precision_warnings,
                    sample_results: vec![],
                    verified_at: now,
                    status: VerificationStatus::Failed,
                });
            }
        },
    };

    if source_count != target_count {
        errors.push(format!(
            "row count mismatch: source {source_count} rows vs target {target_count} rows"
        ));
    }

    // 2. schema 探测 + 字段数 + 精度风险
    let source_schema = match probe_schema(session, source_table).await {
        Ok(s) => s,
        Err(e) => {
            errors.push(format!("failed to probe source table schema: {e}"));
            return Ok(VerificationReport {
                source_table: source_table.into(),
                target_table: target_table.into(),
                source_row_count: source_count,
                target_row_count: target_count,
                field_count: 0,
                target_field_count: 0,
                pk_duplicate_count: 0,
                pk_duplicate_samples: vec![],
                null_loss_count: 0,
                null_loss_samples: vec![],
                errors,
                precision_warnings,
                sample_results: vec![],
                verified_at: now,
                status: VerificationStatus::Failed,
            });
        }
    };

    let field_count = source_schema.fields().len();
    let target_entity = db.entity_graph().get(target_table).map(|e| e.clone());

    // 目标字段数：优先从 storage 行 schema（准确）取，回退到 entity。
    // （某些导入路径下 entity 的 fields 可能为空——见 infer_entity_from_external 的 LIMIT 0 回退——
    //  storage 行的 field_names 才是权威 schema。）
    let target_field_count = probe_target_field_count(db, target_table)
        .or_else(|| target_entity.as_ref().map(|e| e.fields.len()))
        .unwrap_or(0);

    // 字段数对比（源 schema vs 目标 schema）。
    // 注意：某些导入路径（CSV LIMIT 0 推断）下目标 schema 不可靠，字段数对比可能误报。
    // 因此字段数差异记为 **警告**（非致命），避免阻断验证流程。
    if target_field_count > 0 && field_count != target_field_count {
        precision_warnings.push(format!(
            "field count difference: source {field_count} fields vs target {target_field_count} fields (possibly due to schema inference differences, for reference only)"
        ));
    }

    // 精度风险检测（仅当目标 entity 存在时）
    if let Some(ref entity) = target_entity {
        let engine = MappingEngine::new();
        let mapping = engine.infer(&source_schema, entity);
        for risk in &mapping.risks {
            match risk {
                RiskLevel::PrecisionLoss { detail } => {
                    precision_warnings.push(format!("precision loss: {detail}"));
                }
                RiskLevel::TypeNarrowing { detail } => {
                    precision_warnings.push(format!("type narrowing: {detail}"));
                }
                _ => {}
            }
        }
    } else {
        precision_warnings.push(format!(
            "target table '{target_table}' has no EntityDef, skipping precision risk detection"
        ));
    }

    // 5. 主键唯一性检查（优先用 entity.primary_key()，回退到目标首列——
    //    CSV/导入路径通常将首列标记为主键）
    let (pk_duplicate_count, pk_duplicate_samples) =
        match check_pk_uniqueness(db, target_table, target_entity.as_ref()) {
            Ok((count, samples)) => {
                if count > 0 {
                    errors.push(format!(
                        "duplicate primary keys: target table '{target_table}' has {count} duplicate key records"
                    ));
                }
                (count, samples)
            }
            Err(e) => {
                errors.push(format!("primary key uniqueness check failed: {e}"));
                (0, vec![])
            }
        };

    // 6. 抽样比对
    let sample_results =
        match sample_comparison(db, session, source_table, target_table, sample_size).await {
            Ok(s) => s,
            Err(e) => {
                // 抽样失败不致命，记录后继续
                errors.push(format!("sampling comparison failed: {e}"));
                vec![]
            }
        };

    // 7. 空值丢失检测（基于抽样数据，源非空 → 目标变空）
    let null_loss_samples = match check_null_loss(
        db,
        session,
        source_table,
        target_table,
        sample_size,
        target_entity.as_ref(),
    )
    .await
    {
        Ok(samples) => {
            let count = samples.len() as u64;
            if count > 0 {
                errors.push(format!(
                    "null loss: {count} fields exhibit 'source non-null -> target null'"
                ));
            }
            samples
        }
        Err(e) => {
            // 空值丢失检测失败不致命
            errors.push(format!("null loss detection failed: {e}"));
            vec![]
        }
    };

    // 8. 汇总状态
    let status = if errors.iter().any(|e| e.contains("row count mismatch")) {
        VerificationStatus::RowCountMismatch
    } else if !errors.is_empty() {
        VerificationStatus::Failed
    } else {
        VerificationStatus::Passed
    };

    let null_loss_count = null_loss_samples.len() as u64;

    Ok(VerificationReport {
        source_table: source_table.into(),
        target_table: target_table.into(),
        source_row_count: source_count,
        target_row_count: target_count,
        field_count,
        target_field_count,
        pk_duplicate_count,
        pk_duplicate_samples,
        null_loss_count,
        null_loss_samples,
        errors,
        precision_warnings,
        sample_results,
        verified_at: now,
        status,
    })
}

// ===== 内部辅助函数 =====

