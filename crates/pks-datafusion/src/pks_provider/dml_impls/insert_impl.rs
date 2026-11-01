//! INSERT INTO 执行（自 dml_impls.rs 1:1 下沉）。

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

    // 4.5 PK 判重（2026-10-09 补，与 DSQP 通道 ensure_pk_unique 同语义）：
    // insert_many 是 LWW 覆盖写（bitcask 同 key 后写盖前写），无判重时
    // INSERT INTO ... SELECT 产出的重复 PK 静默吞行（DSQP 单行路径报
    // DuplicateKey），双通道契约不一致。两级检查：
    // - 批内 HashSet（SELECT 产出自重复，如自表 SELECT 缺 DISTINCT）；
    // - 存量 storage.get（与已提交数据撞）。
    // 豁免：nopk/自增分配通道（key 由水位分配，批内天然唯一）不判——
    // 分配器保证不撞既有数据；Overwrite 已先 truncate，存量必空。
    if let Some(pk) = &pk_name
        && !matches!(insert_op, InsertOp::Overwrite)
        && auto_pk.is_none()
    {
        let mut seen: std::collections::HashSet<i64> =
            std::collections::HashSet::with_capacity(rows.len());
        for (k, _) in &rows {
            if !seen.insert(*k) {
                return Err(DataFusionError::External(
                    format!(
                        "Duplicate primary key '{pk}': key {k} appears more than once in INSERT INTO result set (use DISTINCT or deduplicate the SELECT)"
                    )
                    .into(),
                ));
            }
        }
        for k in seen.iter() {
            let exists = provider
                .storage
                .get(&provider.table, *k)
                .map_err(|e| DataFusionError::External(e.into()))?
                .is_some();
            if exists {
                return Err(DataFusionError::External(
                    format!(
                        "Duplicate primary key '{pk}': key {k} already exists in table '{}' (INSERT INTO does not overwrite; use INSERT OVERWRITE or delete first)",
                        provider.table
                    )
                    .into(),
                ));
            }
        }
    }

    // 5. 写入（复用 CopyEngine 同款 storage.insert_many 路径）
    // plan71 P1-①续（BATCH-144 cast 旁路封堵）：DF 通道（`INSERT ...
    // VALUES ('10e70'::float8)` 形态——DF planner 先求值成 Number 再落
    // 本通道）此前绕过 executor 侧的窄域检查（float4.slt 六条 ::float8
    // cast 实锚，17 行 vs 期望 5 的主因残余）。与 insert_main 同口径：
    // 超 f32 上域（abs > f32::MAX）或超下域（非零 abs <
    // f32::MIN_POSITIVE）→ PG 同款 out of range 拒整批。
    for field in &provider.entity.fields {
        if field.narrow_float {
            for (_, row) in &rows {
                if let Some(serde_json::Value::Number(n)) = row.get(&field.name)
                    && let Some(f) = n.as_f64()
                    && f != 0.0
                    && !(f.abs() <= f32::MAX as f64 && f.abs() >= f32::MIN_POSITIVE as f64)
                {
                    return Err(DataFusionError::External(
                        format!("\"{n}\" is out of range for type real ({}.{}", provider.table, field.name).into(),
                    ));
                }
            }
        }
    }
    // plan71 三十二（BATCH-144）：DF 通道窄整型域检查——int2/int4 列折 I64
    // 后经此通道落库的数值同样要守 i16/i32 域（与 insert_main 同口径，
    // narrow_float DF 旁路封堵同款教训）。
    for field in &provider.entity.fields {
        if field.narrow_int_bits > 0 {
            let (lo, hi, ty) = match field.narrow_int_bits {
                16 => (i16::MIN as i64, i16::MAX as i64, "smallint"),
                _ => (i32::MIN as i64, i32::MAX as i64, "integer"),
            };
            for (_, row) in &rows {
                if let Some(serde_json::Value::Number(n)) = row.get(&field.name)
                    && let Some(v) = n.as_i64()
                    && !(lo..=hi).contains(&v)
                {
                    return Err(DataFusionError::External(
                        format!("\"{n}\" is out of range for type {ty} ({}.{}", provider.table, field.name).into(),
                    ));
                }
            }
        }
    }
    // plan71 P1-②（BATCH-144）：DF 通道外键强制——DSQP 通道已有
    // enforce_foreign_keys（insert_main:219），本通道此前绕过
    //（cluster.slt clstr_tst_con 引用不存在 b 的 INSERT 静默收，
    // 15 行 vs 期望 12 实锚）。同口径 SIMPLE 匹配：父键集合命中才放行，
    // NULL 引用列（MATCH SIMPLE 语义）跳过。
    if !provider.entity.foreign_keys.is_empty() {
        for fk in provider.entity.foreign_keys.values() {
            let parent_entity = provider.storage.scan(&fk.ref_table).map_err(|e| {
                DataFusionError::External(format!("FK parent scan failed: {e}").into())
            })?;
            // 父表引用键集合（未写列清单 → 父 PK；复合键 U+001F 拼接）
            let ref_cols: Vec<String> = if fk.ref_columns.is_empty() {
                provider
                    .entity
                    .primary_key()
                    .map(|f| vec![f.name.clone()])
                    .unwrap_or_default()
            } else {
                fk.ref_columns.clone()
            };
            let mut parent_keys: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            for prow in &parent_entity {
                let mut parts: Vec<String> = Vec::with_capacity(ref_cols.len());
                let mut ok = true;
                for rc in &ref_cols {
                    match prow.get(rc) {
                        Some(v) if !v.is_null() => parts.push(v.to_string()),
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    parent_keys.insert(parts.join("\u{1f}"));
                }
            }
            for (_, row) in &rows {
                let mut parts: Vec<String> = Vec::with_capacity(fk.columns.len());
                let mut ok = true;
                for c in &fk.columns {
                    match row.get(c) {
                        Some(v) if !v.is_null() => parts.push(v.to_string()),
                        _ => {
                            ok = false; // MATCH SIMPLE：任一引用列 NULL → 该行免检
                            break;
                        }
                    }
                }
                if ok && !parent_keys.contains(&parts.join("\u{1f}")) {
                    return Err(DataFusionError::External(
                        format!(
                            "insert or update on table \"{}\" violates foreign key constraint \"{}\"",
                            provider.table, fk.name
                        )
                        .into(),
                    ));
                }
            }
        }
    }
    if !rows.is_empty() {
        provider.storage.insert_many(&provider.table, &rows).map_err(|e| {
            DataFusionError::External(format!("PKS insert_many failed: {e}").into())
        })?;
    }

    // 6. 返回单行 count plan
    Ok(count_plan(state, count).await?)
}
