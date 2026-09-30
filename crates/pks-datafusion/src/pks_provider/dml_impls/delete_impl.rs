//! DELETE FROM 执行（自 dml_impls.rs 1:1 下沉）。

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

pub(crate) async fn delete_from_impl(
    provider: &PksTableProvider,
    state: &dyn datafusion::catalog::Session,
    filters: Vec<Expr>,
) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {
    // 不可变表保护（第二层防御）
    if crate::protocol::system_tables::is_immutable_table(&provider.table) {
        return Err(DataFusionError::External(
            format!("table '{}' is an immutable system table, DELETE is forbidden", provider.table).into(),
        ));
    }
    // P2x→P3 演进（lazy DML）：P2x 期此处 fail-closed 拒绝（scan/do_scan 只见
    // delta 表 + bitcask，磁盘驻留行静默漏删）。P3 落地 PaxBackend::
    // lazy_scan_all_rows（磁盘 stable + delta 尾块 + bitcask 热区三源合并，
    // 与 lazy 读路径同语义），lazy 表不再拒绝——行集经它枚举后照常行级
    // 复核 + 逐键点删（delete_row 对 evicted 块 force 回提，磁盘行可达）。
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
    let mut push_filters = build_push_filters(&filters, &provider.entity.fields);
    // 🔴 SLT index/delete 实锤（2026-09-05）：filters **非空**但全部不可下推
    // （OR / NOT 复合谓词在 try_push_filter 返回 None 被跳过）时，push_filters
    // 为空——原实现把它当"无 WHERE"走 truncate **全删**（`DELETE WHERE OR复合`
    // 删光全表）。必须区分「调用方没给 filters」与「给了但全不可下推」：
    // 后者退回全表扫 + 逐行求值原始 filter 表达式（数据面安全第一）。
    let filters_unpushable = !filters.is_empty() && push_filters.is_empty();
    // 归属条件并入（含无 WHERE 场景：注入 owner 后 push_filters 非空，
    // 走 scan_filtered 而非 truncate 快捷路径——B1 修复核心）。
    if let Err(e) = crate::auth::apply_owner_read_filter(
        &mut push_filters,
        &provider.table,
        crate::auth::has_owner_field(&provider.entity.fields),
    ) {
        return Err(DataFusionError::Execution(format!("{e}")));
    }
    // P3（lazy DML）：lazy 表行集来自三源合并枚举（磁盘+delta+bitcask）；
    // eager 表走原 scan_filtered 路径。
    let is_lazy = lazy_rows.is_some();
    let rows = if let Some(lazy) = lazy_rows {
        lazy
    } else if !push_filters.is_empty() {
        provider.storage
            .scan_filtered(&provider.table, &push_filters)
            .map_err(|e| {
                DataFusionError::External(format!("PKS scan_filtered failed: {e}").into())
            })?
    } else if filters_unpushable {
        // WHERE 有条件但一条都下推不了（OR/NOT 复合等）→ 全表扫，行级求值
        provider.storage
            .scan_filtered(&provider.table, &HashMap::new())
            .map_err(|e| {
                DataFusionError::External(
                    format!("PKS scan_filtered(full-table) failed: {e}").into(),
                )
            })?
    } else {
        // 无 filter 且无归属注入（off 档 / 超管 / 内部表）。
        // 🔴 SLT index/delete/1 实锤（2026-09-06 第三刀）：**不得 truncate**。
        // DF 契约"Empty filters deletes all rows"里的空集是 optimizer 视角
        // 的（计划里已看不见 Filter 层）——矛盾式 WHERE（如 col0=3 AND
        // col0=0）的两谓词被 push_down_filter 剥进 TableScan.filters 后，
        // delete_from 实收 filters=[]，truncate 会把本应 0 删的语句放大成
        // 全表清空（SLT 探针实证：DIAG filters=[] + 唯一行被删）。
        // 这里区分不了"真无 WHERE"与"WHERE 被剥走"，一律走全表扫逐行删：
        // 语义等价、无核弹分支；显式 TRUNCATE 由 truncate() 单独入口承担。
        provider.storage
            .scan_filtered(&provider.table, &HashMap::new())
            .map_err(|e| {
                DataFusionError::External(
                    format!("PKS scan_filtered(full-table) failed: {e}").into(),
                )
            })?
    };
    // 🔴 SLT index/delete/1 实锤（2026-09-06 第四刀）：filters=[] 时拒绝执行。
    // DF optimizer 在 DML DELETE 场景会吞 WHERE（矛盾式 col0=3 AND col0=0
    // 的两谓词被 push_down_filter 剥进 TableScan.filters，delete_from 实收
    // filters=[]），这与 DF 契约"Empty filters deletes all rows"冲突——
    // 我们无法区分"真无 WHERE"与"WHERE 被 optimizer 吞掉"。安全起见：
    // filters=[] → 视为"无法安全执行"，返回删 0 行（比误删数据好）。
    // 用户如需删全表请用 TRUNCATE TABLE（走专门的 truncate() 入口）。
    if filters.is_empty() {
        tracing::warn!(
            table = %provider.table,
            "DELETE with empty filters rejected (possible optimizer filter stripping); use TRUNCATE TABLE to delete all rows"
        );
        return count_plan(state, 0).await;
    }
    // 🔴 SLT index/delete/slt_good_4 实锤（2026-09-05 第二刀）：**部分下推成功**
    // （如 AND 链里只有 `col3 >= 85` 可推）时，scan 产出的是已下推子集的超集——
    // 未下推的剩余条件（IS NULL / OR / 常量谓词）此前被静默忽略 → 删除范围
    // 超集（多删行）。只要调用方给了 filters，删除行集一律对**全部原始
    // filters** 行级复核（多 filter 间 AND）。
    // 注释撒谎清扫（2026-09-09）：下方 else 分支（filters 为空直接放行）为
    // **不可达死代码**——上方第四刀的 early return 已把空 filters 拦截；
    // 第三刀注释"一律走全表扫逐行删"描述的也正是已被第四刀覆盖的路径。
    // 不可求值形态 row_matches_expr 返回 false（宁不删不误删）。
    let rows: Vec<_> = if !filters.is_empty() {
        rows.into_iter()
            .filter(|row| filters.iter().all(|f| row_matches_expr(row, f)))
            .collect()
    } else {
        // 不可达：上方 filters.is_empty() 已 early return（第四刀）。
        rows
    };
    // P3（lazy DML）：lazy 行集未经 owner 过滤（eager 路径在 scan_filtered
    // 注入，lazy 路径 lazy_rows 是全量）——复核后对归属列再做白名单把关，
    // 与 eager 注入语义等价（B2：枚举性 WHERE 只能枚举到自己 scope 内的行）。
    let rows: Vec<_> = if is_lazy {
        let decision = crate::auth::owner_read_decision(
            &provider.table,
            crate::auth::has_owner_field(&provider.entity.fields),
            crate::auth::current_principal().as_ref(),
        );
        match decision {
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
                                _ => false, // owner NULL/缺失 = 无归属，拒绝（fail-closed）
                            })
                    })
                    .collect()
            }
            _ => rows,
        }
    } else {
        rows
    };
    // 🟡-17c.2 修复：原先失败行用 `is_ok()` 静默跳过，返回 deleted 低于实际，
    // 调用方无感知。现累计失败数并 warn，让操作者能发现部分删除失败。
    let mut deleted: u64 = 0;
    let mut failed: u64 = 0;
    for row in &rows {
        // Row 结构自带 key: i64（主键），无需从 values 提取
        match provider.storage.delete(&provider.table, row.key) {
            Ok(()) => deleted += 1,
            Err(e) => {
                failed += 1;
                tracing::warn!(
                    table = %provider.table,
                    key = row.key,
                    error = %e,
                    "delete_from: single-row delete failed, skipped"
                );
            }
        }
    }
    if failed > 0 {
        tracing::error!(
            table = %provider.table,
            deleted,
            failed,
            "delete_from: {} row deletes failed, partial success",
            failed
        );
    }
    Ok(count_plan(state, deleted).await?)
}
