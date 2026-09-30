//! UPDATE 执行（自 dml_impls.rs 1:1 下沉）。

use super::*;
use datafusion::arrow::datatypes::{Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::Session;
use datafusion::common::{DataFusionError, Result};
use datafusion::logical_expr::dml::InsertOp;
use datafusion::logical_expr::Expr;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::scalar::ScalarValue;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) async fn update_impl(
    provider: &PksTableProvider,
    state: &dyn datafusion::catalog::Session,
    assignments: Vec<(String, Expr)>,
    filters: Vec<Expr>,
) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {
    // 不可变表保护（第二层防御）
    if crate::protocol::system_tables::is_immutable_table(&provider.table) {
        return Err(DataFusionError::External(
            format!("table '{}' is an immutable system table, UPDATE is forbidden", provider.table).into(),
        ));
    }
    let (mut updates, row_exprs) = split_assignments(&assignments);
    // 归属列不可 SET（B7）：UPDATE 永不改归属（整行重写以原行 owner 为准，
    // 下面"以 existing 为基础合并"天然保留原归属，此处剥离防显式 SET 走私）。
    crate::auth::strip_owner_from_update(&mut updates);

    // 7-🟠-5③: 主键列不可 SET（DF 链 fail-closed）。NotImplemented 语义 =
    // DataFusion 语境下"不支持的操作形态"（与 executor 层 pk_modification_error
    // 同判：改主键须走 DELETE+INSERT），错误前缀可被消费方稳定识别。
    if let Some(pk) = provider.entity.primary_key().map(|f| f.name.clone()) {
        if updates.contains_key(&pk) {
            return Err(DataFusionError::NotImplemented(format!(
                "UPDATE SET primary key column '{}' is not allowed; use DELETE+INSERT",
                pk
            )));
        }
    }

    // P2x→P3 演进（lazy DML）：P2x 期 fail-closed 拒绝（磁盘驻留行静默漏改）。
    // P3 落地 lazy_scan_all_rows 三源合并枚举（同 delete_from），照常行级
    // 复核 + owner 白名单把关 + 逐键点更（update_row force 回提磁盘行可达）。
    let lazy_rows: Option<Vec<crate::storage::pks_backend::Row>> =
        if provider.storage.has_lazy_scan(&provider.table) {
            match provider
                .storage
                .as_any()
                .downcast_ref::<crate::storage::pks_backend::PaxBackend>()
            {
                Some(pax) => pax.lazy_scan_all_rows(&provider.table).map_err(|e| {
                    DataFusionError::External(
                        format!("PKS lazy_scan_all_rows failed: {e}").into(),
                    )
                })?,
                None => Some(
                    provider.storage
                        .scan(&provider.table)
                        .map_err(|e| DataFusionError::External(
                            format!("PKS scan failed: {e}").into(),
                        ))?,
                ),
            }
        } else {
            None
        };
    // scan 匹配行 + 归属过滤（B2：枚举性 WHERE 只能枚举到自己 scope 内的行）
    let mut push_filters = build_push_filters(&filters, &provider.entity.fields);
    if let Err(e) = crate::auth::apply_owner_read_filter(
        &mut push_filters,
        &provider.table,
        crate::auth::has_owner_field(&provider.entity.fields),
    ) {
        return Err(DataFusionError::Execution(format!("{e}")));
    }
    let is_lazy = lazy_rows.is_some();
    let rows = if let Some(lazy) = lazy_rows {
        lazy
    } else if !push_filters.is_empty() {
        provider.storage
            .scan_filtered(&provider.table, &push_filters)
            .map_err(|e| {
                DataFusionError::External(format!("PKS scan_filtered failed: {e}").into())
            })?
    } else {
        provider.storage
            .scan(&provider.table)
            .map_err(|e| DataFusionError::External(format!("PKS scan failed: {e}").into()))?
    };
    // P2x 修复（WHERE 放大为全表更新）：部分下推（AND 链只有一腿可推）或
    // 完全不可下推（OR/NOT/函数）时，scan 产出的是 WHERE 结果的超集甚至全表
    // ——逐行对**原始 filters** 复核（多 filter 间 AND），不可求值形态
    // row_matches_expr 返回 false（宁不更新不误更新）。与 delete_from 的行级
    // 复核同款防御；filters 为空（无 WHERE）时 all() 恒真，语义不变。
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|row| filters.iter().all(|f| row_matches_expr(row, f)))
        .collect();
    // P3（lazy DML）：lazy 行集未经 owner 过滤——复核后白名单把关
    // （与 delete_from 同款；eager 路径在 scan_filtered 已注入，这里只对
    // lazy 分支补齐，语义与 B2 等价）。
    let rows: Vec<_> = if is_lazy {
        match crate::auth::owner_read_decision(
            &provider.table,
            crate::auth::has_owner_field(&provider.entity.fields),
            crate::auth::current_principal().as_ref(),
        ) {
            crate::auth::OwnerReadDecision::Inject(group) => {
                let allowed: std::collections::HashSet<&str> =
                    group.iter().map(|s| s.as_str()).collect();
                rows.into_iter()
                    .filter(|row| {
                        row.field_names
                            .iter()
                            .position(|f| f == crate::auth::OWNER_FIELD)
                            .and_then(|idx| row.values.get(idx))
                            .is_some_and(|cv| match cv {
                                crate::storage::pks_backend::CompactValue::SmallStr(s) => {
                                    allowed.contains(s.as_str())
                                }
                                crate::storage::pks_backend::CompactValue::String(s) => {
                                    allowed.contains(s.as_str())
                                }
                                _ => false,
                            })
                    })
                    .collect()
            }
            _ => rows,
        }
    } else {
        rows
    };

    let mut updated: u64 = 0;
    for row in &rows {
        if apply_assignments_to_row(provider, row, &updates, &row_exprs)? {
            updated += 1;
        }
    }
    Ok(count_plan(state, updated).await?)
}

/// 拆分 assignments 为字面量模板 + 逐行表达式（与 `update_impl` 同口径）。
fn split_assignments(
    assignments: &[(String, Expr)],
) -> (
    HashMap<String, serde_json::Value>,
    Vec<(String, Expr)>,
) {
    let mut updates: HashMap<String, serde_json::Value> = HashMap::new();
    let mut row_exprs: Vec<(String, Expr)> = Vec::new();
    for (col, expr) in assignments {
        if let Some(v) = expr_to_json_value(expr) {
            updates.insert(col.clone(), v);
        } else {
            row_exprs.push((col.clone(), expr.clone()));
        }
    }
    (updates, row_exprs)
}

/// 对单行应用 UPDATE assignments（字面量模板 + 表达式逐行求值），整行重写。
/// 返回 `true` 表示该行存在并被更新；`false` 表示 key 已不存在（无操作）。
pub(crate) fn apply_assignments_to_row(
    provider: &PksTableProvider,
    row: &crate::storage::pks_backend::Row,
    updates: &HashMap<String, serde_json::Value>,
    row_exprs: &[(String, Expr)],
) -> datafusion::common::Result<bool> {
    if let Ok(Some(existing)) = provider.storage.get(&provider.table, row.key) {
        // existing 是 Arc<Row>，以原行为基础应用 updates 覆盖
        let mut new_values: HashMap<String, serde_json::Value> = HashMap::new();
        for (i, fname) in existing.field_names.iter().enumerate() {
            if let Some(cv) = existing.values.get(i) {
                new_values.insert(
                    fname.clone(),
                    compact_value_to_json(cv).unwrap_or(serde_json::Value::Null),
                );
            }
        }
        // 覆盖被 SET 的字段：字面量模板 + 表达式逐行求值（P3：SET col = col + 1
        // 等非常量赋值按本行现值代入求值；求值失败报错而非静默跳过）
        for (k, v) in updates {
            new_values.insert(k.clone(), v.clone());
        }
        for (col, expr) in row_exprs {
            match eval_expr_with_row(expr, &existing) {
                Some(v) => {
                    new_values.insert(col.clone(), v);
                }
                None => {
                    return Err(DataFusionError::NotImplemented(format!(
                        "UPDATE SET {col} = {expr:?}：表达式无法对行 key={} 求值（支持列引用/字面量/算术/比较；子查询等不支持）",
                        row.key
                    )));
                }
            }
        }
        provider
            .storage
            .update(&provider.table, row.key, new_values)
            .map_err(|e| DataFusionError::External(format!("PKS update failed: {e}").into()))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// 仅更新指定 key 集合的行（供 `UPDATE ... ORDER BY ... LIMIT` 等需要精确控制
/// 受影响行集的场景）。赋值拆分 / 归属剥离 / 主键保护口径与 `update_impl` 一致。
pub(crate) async fn update_rows_by_keys(
    provider: &PksTableProvider,
    state: &dyn datafusion::catalog::Session,
    assignments: Vec<(String, Expr)>,
    keys: &[i64],
) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {
    if crate::protocol::system_tables::is_immutable_table(&provider.table) {
        return Err(DataFusionError::External(
            format!(
                "table '{}' is an immutable system table, UPDATE is forbidden",
                provider.table
            )
            .into(),
        ));
    }
    let (mut updates, row_exprs) = split_assignments(&assignments);
    crate::auth::strip_owner_from_update(&mut updates);
    if let Some(pk) = provider.entity.primary_key().map(|f| f.name.clone()) {
        if updates.contains_key(&pk) {
            return Err(DataFusionError::NotImplemented(format!(
                "UPDATE SET primary key column '{}' is not allowed; use DELETE+INSERT",
                pk
            )));
        }
    }
    let mut updated: u64 = 0;
    for key in keys {
        let row = provider
            .storage
            .get(&provider.table, *key)
            .map_err(|e| DataFusionError::External(format!("PKS get failed: {e}").into()))?;
        if let Some(row) = row {
            if apply_assignments_to_row(provider, &row, &updates, &row_exprs)? {
                updated += 1;
            }
        }
    }
    Ok(count_plan(state, updated).await?)
}
