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
pub(crate) async fn insert_into_impl(
    provider: &PksTableProvider,
    state: &dyn datafusion::catalog::Session,
    input: Arc<dyn ExecutionPlan>,
    insert_op: datafusion::logical_expr::dml::InsertOp,
) -> datafusion::common::Result<Arc<dyn ExecutionPlan>> {
    // 1. 执行 input plan 收集 batch
    let batches = collect_batches(input, state).await?;

    // 2. 取主键字段名（PKS schema 决定，非来自 batch）。
    // 无 PK 表兜底（2026-09-13，topn 语料实锤）：DuckDB/SQLite 允许无主键表，
    // DSQP 单行路径对此有 auto_id 回退（insert.rs 的 next_auto_id），而本
    // DF 通道原实现直接拒绝——同库两写入通道语义不一致，且 INSERT INTO
    // ... SELECT 形态只能走本通道（语料 `INSERT INTO t SELECT ...` 建表
    // 成功后必 0 行）。兜底=行序生成递增 key（1..=n，与 auto_id 的
    // "分配即身份"同语义；表有既有数据时沿用 max(key)+i 起点防撞键）。
    let pk_name: Option<String> = provider.entity.primary_key().map(|f| f.name.clone());

    // 3. batch → (i64 主键, HashMap 行)：有 PK 按 PK 列提取；无 PK 从
    //    storage 统一高水位批量取 key（next_nopk_keys：首次 scan 对齐、
    //    此后 O(1)——与 DSQP 单行通道共享水位，防两通道撞键静默覆盖，
    //    2026-09-16 in1.test t4n 实证修复；勿回退为裸 scan max 续号）。
    //    BATCH-32：AUTO_INCREMENT 主键的 NULL/缺列（部分列 INSERT 含函数
    //    降本 DF 通道——gis-rtree `INSERT (g) VALUES (ST_GeomFromText(...))`
    //    实锤）此前 extract_i64 直接拒 "primary key field is NULL"。
    //    修：自增 PK 先按行序批量分配 key，batch 提取前把 batch 里该列
    //    的 NULL 行回填（DF 已物化的 batch 不可变，改在行组装后回填 rows）。
    let auto_pk = provider
        .entity
        .primary_key()
        .filter(|f| f.auto_increment)
        .map(|f| f.name.clone());
    let mut rows = match &pk_name {
        Some(pk) => {
            let mut extracted = record_batches_to_pk_rows_allow_null_pk(
                &batches,
                pk,
                auto_pk.is_some(),
            )
            .map_err(|e| DataFusionError::External(e.into()))?;
            if let (Some(pk_name), true) = (&auto_pk, extracted.iter().any(|(k, _)| *k == NULL_PK_SENTINEL))
            {
                // 自增分配：与 DSQP 通道同源计数器不可达（provider 无
                // executor state），按表高水位批量分配——与 nopk 兜底同法
                let n = extracted.iter().filter(|(k, _)| *k == NULL_PK_SENTINEL).count() as u64;
                let base = provider
                    .storage
                    .next_nopk_keys(&provider.table, n.max(1))
                    .map_err(|e| {
                        DataFusionError::Execution(format!("auto-inc key alloc: {e}"))
                    })?
                    .start as i64;
                let mut next = base;
                for (k, row) in extracted.iter_mut() {
                    if *k == NULL_PK_SENTINEL {
                        *k = next;
                        next += 1;
                        row.insert(pk_name.clone(), serde_json::json!(*k));
                    }
                }
            }
            extracted
        }
        None => {
            let n: u64 = batches.iter().map(|b| b.num_rows() as u64).sum();
            let base = provider
                .storage
                .next_nopk_keys(&provider.table, n)
                .map_err(|e| DataFusionError::Execution(format!("nopk key alloc: {e}")))?
                .start as i64;
            record_batches_to_pk_rows_nopk(&batches)
                .map_err(|e| DataFusionError::External(e.into()))?
                .into_iter()
                .enumerate()
                .map(|(offset, (_ph, row))| (base + offset as i64, row))
                .collect()
        }
    };
    let count = rows.len() as u64;

    // 4. Overwrite 语义：先清空（PKS 无 truncate-by-key，用 scan+delete 兜底）
    // 不可变表保护（第二层防御）：__audit_log 等表禁止 Overwrite（会先 truncate）。
    if matches!(insert_op, InsertOp::Overwrite) {
        if crate::protocol::system_tables::is_immutable_table(&provider.table) {
            return Err(DataFusionError::External(
                format!(
                    "表 '{}' 为不可变系统表，禁止 INSERT OVERWRITE（会触发清空）",
                    provider.table
                )
                .into(),
            ));
        }
        provider.truncate_table()?;
    }

    // 5. 归属盖章（B3）：DataFusion DML 通道不经过 executor 盖章层，此处是
    // INSERT INTO ... SELECT 产出行的唯一盖章点。剥离客户端（SELECT 列表里
    // 带出他人归属列）的值后盖当前主体章；超管显式值 = 代写保留。
    // 无归属列 / 内部表 → 跳过（与 DSQP 路径同语义）。
    if crate::auth::has_owner_field(&provider.entity.fields)
        && !crate::auth::is_internal_table(&provider.table)
    {
        let principal = crate::auth::current_principal();
        match &principal {
            Some(p) => {
                crate::auth::stamp_insert_rows(&mut rows, p).map_err(|e| {
                    DataFusionError::External(format!("ownership stamping failed: {e}").into())
                })?;
            }
            None => {
                // 过滤模式下的受保护表无 principal = fail-closed（无章行在
                // owner/strict 档连写入者自己都不可见，静默落库 = 自我 DoS）。
                if crate::auth::rls_mode() != crate::auth::RlsMode::Off {
                    return Err(DataFusionError::Execution(format!(
                        "表 '{}'：写入需要已认证主体（{}）",
                        provider.table,
                        crate::auth::DENY_OR_MISSING
                    )));
                }
            }
        }
    }

    // 5. 写入（复用 CopyEngine 同款 storage.insert_many 路径）
    if !rows.is_empty() {
        provider.storage.insert_many(&provider.table, &rows).map_err(|e| {
            DataFusionError::External(format!("PKS insert_many failed: {e}").into())
        })?;
    }

    // 6. 返回单行 count plan
    Ok(count_plan(state, count).await?)
}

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
                    "delete_from: 单行删除失败（已跳过，继续处理剩余行）"
                );
            }
        }
    }
    if failed > 0 {
        tracing::error!(
            table = %provider.table,
            deleted,
            failed,
            "delete_from: {} 行删除失败（部分成功）",
            failed
        );
    }
    Ok(count_plan(state, deleted).await?)
}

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
    // assignments 分两类：字面量（静态模板，一次转换）与非常量表达式
    // （P3 支持：逐行代入求值——`SET col = col + 1`/`SET a = b`/`SET x = 7*6`）
    let mut updates: HashMap<String, serde_json::Value> = HashMap::new();
    let mut row_exprs: Vec<(String, Expr)> = Vec::new();
    for (col, expr) in &assignments {
        if let Some(v) = expr_to_json_value(expr) {
            updates.insert(col.clone(), v);
        } else {
            // 非字面量：交逐行求值器（eval_expr_with_row 支持的算术/列引用
            // 形态）；完全不支持的形态求值时返回 None → 逐行报错
            row_exprs.push((col.clone(), expr.clone()));
        }
    }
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
        // Row.key 是 i64 主键；storage.update 签名是 (table, key, HashMap<字段,Value>)
        // 先取原行 → 合并 updates → 整行重写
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
            for (k, v) in &updates {
                new_values.insert(k.clone(), v.clone());
            }
            for (col, expr) in &row_exprs {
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
            provider.storage
                .update(&provider.table, row.key, new_values)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS update failed: {e}").into())
                })?;
            updated += 1;
        }
    }
    Ok(count_plan(state, updated).await?)
}
