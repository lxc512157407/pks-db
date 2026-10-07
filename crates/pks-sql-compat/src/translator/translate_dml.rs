use super::*;
use crate::translator_filters::{extract_column_name, extract_expr_value, extract_filters_from_expr};
use pks_common::protocol_types::request::UpsertClause;
/// 转译 INSERT（支持单行和多行 VALUES）
///
/// upsert 形态：
/// - `REPLACE INTO` → `replace_into == true`
/// - `INSERT OR REPLACE | INSERT OR IGNORE`（SQLite）→ `or`
/// - `INSERT ... ON CONFLICT DO UPDATE | DO NOTHING`（PostgreSQL）→ `on`
/// - `INSERT ... ON DUPLICATE KEY UPDATE`（MySQL）→ `on`
pub(crate) fn translate_insert(
    table_name: String,
    columns: Vec<String>,
    source: Query,
    schema_columns: &dyn Fn(&str) -> Option<Vec<String>>,
    on: Option<sqlparser::ast::OnInsert>,
    replace_into: bool,
    or_conflict: Option<sqlparser::ast::SqliteOnConflict>,
) -> Result<DsqpRequest, String> {
    // 从 source 中提取所有行 VALUES
    let all_rows = extract_values_from_query(source)?;

    // 🔴 无显式列清单的 INSERT（`INSERT INTO t VALUES (...)`）：原实现 columns
    // 为空 → 下方循环零次 → data 空对象 → 插入"成功"但零字段（静默丢整行数据，
    // sqllogictest 骨架接入时实锤）。修复：列序取表 schema 用户列（`_pks_` 前缀
    // 系统列不参与对位——nullable，data 缺失时内核默认处理）；用户列数与
    // VALUES 列数不符时报错而非静默吞数据。
    let columns = if columns.is_empty() {
        let row_width = all_rows.first().map(Vec::len).unwrap_or(0);
        let user_cols: Option<Vec<String>> = schema_columns(&table_name).map(|cols| {
            cols.into_iter()
                .filter(|c| !c.starts_with("_pks_"))
                .collect()
        });
        match user_cols {
            Some(user_cols) if user_cols.len() == row_width => user_cols,
            _ => {
                return Err(pks_common::i18n::msg(
                    "INSERT INTO {0} has no column list and the column order cannot be determined (schema user column count does not match VALUES, VALUES has {1} columns)",
                    &[&table_name, &row_width.to_string()],
                ));
            }
        }
    } else {
        columns
    };

    // P2x 修复（静默丢值/补空）：显式列清单下，每行 VALUES 表达式数必须与列数
    // 严格一致——原实现 values.get(i) 逐位取，多了静默丢、少了静默让列走空，
    // 且照常报成功（PG 两者均报 "INSERT has more/fewer expressions than target
    // columns"）。无列清单路径已有同款校验（schema 列序对位，见上方 user_cols）。
    for (row_no, values) in all_rows.iter().enumerate() {
        if values.len() != columns.len() {
            return Err(format!(
                "INSERT INTO {table_name}: row {} has {} expressions but {} target columns were given",
                row_no + 1,
                values.len(),
                columns.len()
            ));
        }
    }

    if all_rows.len() == 1 {
        // 单行：保持向后兼容，用 Value::Object
        let mut data = HashMap::new();
        let values = &all_rows[0];
        for (i, col) in columns.iter().enumerate() {
            if let Some(value) = values.get(i) {
                data.insert(col.clone(), value.clone());
            }
        }
        build_insert_request(table_name, serde_json::json!(data), on, replace_into, or_conflict)
    } else {
        // 多行：构造 Value::Array 批量数据
        let rows: Vec<HashMap<String, serde_json::Value>> = all_rows
            .iter()
            .map(|row_values| {
                let mut row_map = HashMap::new();
                for (i, col) in columns.iter().enumerate() {
                    if let Some(value) = row_values.get(i) {
                        row_map.insert(col.clone(), value.clone());
                    }
                }
                row_map
            })
            .collect();

        build_insert_request(
            table_name,
            serde_json::json!(rows),
            on,
            replace_into,
            or_conflict,
        )
    }
}

/// 根据 upsert 形态决定 operation 与 `upsert` 冲突子句，构造 `DsqpRequest`。
///
/// `excluded` 用于解析 `ON CONFLICT DO UPDATE SET col = excluded.col` 中的
/// `excluded` 引用（对位输入行的值）。多行场景下取首行作为解析基准
/// （批量 + 带 excluded 引用的组合极罕见，见 docs 限制说明）。
fn build_insert_request(
    table_name: String,
    data: serde_json::Value,
    on: Option<sqlparser::ast::OnInsert>,
    replace_into: bool,
    or_conflict: Option<sqlparser::ast::SqliteOnConflict>,
) -> Result<DsqpRequest, String> {
    let is_bulk = matches!(&data, serde_json::Value::Array(_));
    // excluded 解析基准：单行取 data 本身，多行取首元素
    let excluded: HashMap<String, serde_json::Value> = match &data {
        serde_json::Value::Object(m) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        serde_json::Value::Array(arr) => arr
            .first()
            .and_then(|v| v.as_object())
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        _ => HashMap::new(),
    };

    // 解析冲突动作 → (operation, upsert_clause)
    let (operation, upsert) = resolve_upsert_mode(replace_into, or_conflict, on.as_ref(), &excluded)?;
    // 批量 → Bulk* 变体
    let operation = match operation {
        DsqpOperation::Upsert if is_bulk => DsqpOperation::BulkUpsert,
        DsqpOperation::Insert if is_bulk => DsqpOperation::BulkInsert,
        other => other,
    };

    Ok(DsqpRequest {
        operation,
        table: table_name,
        data,
        upsert,
        ..Default::default()
    })
}

/// 解析 upsert 冲突动作，返回 (operation, upsert 子句)。
fn resolve_upsert_mode(
    replace_into: bool,
    or_conflict: Option<sqlparser::ast::SqliteOnConflict>,
    on: Option<&sqlparser::ast::OnInsert>,
    excluded: &HashMap<String, serde_json::Value>,
) -> Result<(DsqpOperation, Option<UpsertClause>), String> {
    use sqlparser::ast::{OnConflictAction, SqliteOnConflict};
    // 优先 ON CONFLICT / ON DUPLICATE KEY UPDATE（PostgreSQL / MySQL）
    if let Some(on) = on {
        match on {
            sqlparser::ast::OnInsert::OnConflict(oc) => match &oc.action {
                OnConflictAction::DoNothing => {
                    return Ok((DsqpOperation::Upsert, Some(UpsertClause::DoNothing)));
                }
                OnConflictAction::DoUpdate(do_update) => {
                    let map = resolve_upsert_assignments(&do_update.assignments, excluded)?;
                    return Ok((DsqpOperation::Upsert, Some(UpsertClause::Update(map))));
                }
            },
            sqlparser::ast::OnInsert::DuplicateKeyUpdate(assignments) => {
                let map = resolve_upsert_assignments(assignments, excluded)?;
                return Ok((DsqpOperation::Upsert, Some(UpsertClause::Update(map))));
            }
            // OnInsert 标记为 non_exhaustive，保留通配臂以兼容未来变体
            &_ => {}
        }
    }
    // SQLite 风格 INSERT OR ...
    if let Some(or_c) = or_conflict {
        match or_c {
            SqliteOnConflict::Replace => {
                return Ok((DsqpOperation::Upsert, Some(UpsertClause::Replace)));
            }
            SqliteOnConflict::Ignore => {
                return Ok((DsqpOperation::Upsert, Some(UpsertClause::DoNothing)));
            }
            // ROLLBACK/ABORT/FAIL：冲突即报错——退化为普通 INSERT（冲突触发 PK 报错），
            // 不进入 upsert 语义。
            SqliteOnConflict::Rollback | SqliteOnConflict::Abort | SqliteOnConflict::Fail => {
                return Ok((DsqpOperation::Insert, None));
            }
        }
    }
    // MySQL REPLACE INTO
    if replace_into {
        return Ok((DsqpOperation::Upsert, Some(UpsertClause::Replace)));
    }
    // 普通 INSERT
    Ok((DsqpOperation::Insert, None))
}

/// 解析 upsert SET 赋值列表（ON CONFLICT DO UPDATE SET ... / ON DUPLICATE KEY UPDATE ...）。
///
/// 支持：字面量常量、`NULL`、以及 `excluded.<col>`（对位输入行值）。
/// 其余非常量表达式（列引用/运算/函数）显式报错（半更新比报错更危险）。
fn resolve_upsert_assignments(
    assignments: &[sqlparser::ast::Assignment],
    excluded: &HashMap<String, serde_json::Value>,
) -> Result<HashMap<String, serde_json::Value>, String> {
    let mut map = HashMap::new();
    for a in assignments {
        let col = extract_target_column(&a.target)?;
        let value = match &a.value {
            sqlparser::ast::Expr::Value(v) if matches!(v.value, sqlparser::ast::Value::Null) => {
                serde_json::Value::Null
            }
            sqlparser::ast::Expr::CompoundIdentifier(parts) if parts.len() == 2 => {
                let first = parts[0].value.to_ascii_lowercase();
                if first == "excluded" {
                    let ref_col = parts[1].value.to_ascii_lowercase();
                    match excluded.get(&ref_col) {
                        Some(v) => v.clone(),
                        None => {
                            return Err(format!(
                                "upsert SET {col} = excluded.{ref_col}: column not present in the inserted row"
                            ))
                        }
                    }
                } else {
                    match extract_expr_value(&a.value)? {
                        Some(v) => v,
                        None => {
                            return Err(format!(
                                "upsert SET {col}: only literal values or excluded.<col> are supported"
                            ))
                        }
                    }
                }
            }
            _ => match extract_expr_value(&a.value)? {
                Some(v) => v,
                None => {
                    return Err(format!(
                        "upsert SET {col}: only literal values or excluded.<col> are supported; got a non-constant expression"
                    ))
                }
            },
        };
        map.insert(col, value);
    }
    Ok(map)
}

/// 转译 UPDATE
pub(crate) fn translate_update(
    table: sqlparser::ast::TableWithJoins,
    assignment_list: Vec<sqlparser::ast::Assignment>,
    selection: Option<Expr>,
) -> Result<DsqpRequest, String> {
    let table_name = extract_table_from_table_with_joins(&table)?;

    let mut data = HashMap::new();
    for assignment in assignment_list {
        let key = extract_target_column(&assignment.target)?;
        // P2x 修复（UPDATE SET x = NULL 静默丢赋值）：原实现 extract_expr_value 对
        // NULL 字面量返回 Ok(None)，`if let Some` 把整条赋值丢掉——`SET note = NULL`
        // 报成功但字段值不变（pgwire 直达无兜底）。NULL 字面量显式落 null；
        // 非常量表达式（列引用/运算）从"静默丢"改为显式报错（半更新比报错更危险）。
        let value = match &assignment.value {
            sqlparser::ast::Expr::Value(v)
                if matches!(v.value, sqlparser::ast::Value::Null) =>
            {
                serde_json::Value::Null
            }
            _ => match extract_expr_value(&assignment.value)? {
                Some(v) => v,
                None => {
                    return Err(format!(
                        "UPDATE SET {key}: only literal values (number/string/bool/NULL) are supported; got a non-constant expression"
                    ))
                }
            },
        };
        data.insert(key, value);
    }

    let filters = if let Some(sel) = selection {
        extract_filters_from_expr(&sel)?
    } else {
        return Err("UPDATE must include a WHERE clause (to prevent full-table update)".into());
    };

    Ok(DsqpRequest {
        operation: DsqpOperation::Update,
        table: table_name,
        data: serde_json::json!(data),
        filters,
        ..Default::default()
    })
}

/// 转译 DELETE
pub(crate) fn translate_delete(table_name: String, selection: Option<Expr>) -> Result<DsqpRequest, String> {
    let filters = if let Some(sel) = selection {
        extract_filters_from_expr(&sel)?
    } else {
        return Err("DELETE must include a WHERE clause (to prevent full-table deletion)".into());
    };

    Ok(DsqpRequest {
        operation: DsqpOperation::Delete,
        table: table_name,
        filters,
        ..Default::default()
    })
}

/// 从 TableWithJoins 提取表名
pub(crate) fn extract_table_from_table_with_joins(
    twj: &sqlparser::ast::TableWithJoins,
) -> Result<String, String> {
    extract_table_from_table_factor(&twj.relation)
}

/// 从 TableFactor 提取表名
fn extract_table_from_table_factor(table: &sqlparser::ast::TableFactor) -> Result<String, String> {
    match table {
        sqlparser::ast::TableFactor::Table { name, .. } => Ok(extract_object_name(name)),
        _ => Err("unsupported table reference format".into()),
    }
}

/// 提取目标列名
pub(crate) fn extract_target_column(target: &sqlparser::ast::AssignmentTarget) -> Result<String, String> {
    match target {
        sqlparser::ast::AssignmentTarget::ColumnName(obj_name) => Ok(extract_object_name(obj_name)),
        _ => Err("unsupported assignment target".into()),
    }
}

/// 提取 VALUES 中的值
fn extract_values_from_query(query: Query) -> Result<Vec<Vec<serde_json::Value>>, String> {
    match *query.body {
        SetExpr::Values(values) => {
            // 修复：提取所有行 VALUES，而非只取 first()
            // sqlparser 0.62 使用 rows 字段
            let rows: Vec<Vec<serde_json::Value>> = values
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|expr| {
                            extract_expr_value(expr).map(|v| v.unwrap_or(serde_json::json!(null)))
                        })
                        .collect::<Result<_, _>>()
                })
                .collect::<Result<_, _>>()?;
            // BATCH-16：VALUES 含函数调用等非常量表达式时，DSQP 行模型无法求值
            //（extract_expr_value 对函数落 None → 补 NULL → NOT NULL 违约/值静默
            // 丢失，binary.slt unhex/repeat 实锤）。显式 Err 让 route 层降级
            // DataFusion（ctx.sql → insert_into，DF 内置 repeat 与注册 UDF 真求值）。
            // 判据与 extract_expr_value 的常量面一致：Value / TypedString /
            // 一元负号数字之外的表达式全部视为非常量。
            for row in &values.rows {
                for expr in row.iter() {
                    let is_constant = matches!(
                        expr,
                        sqlparser::ast::Expr::Value(_)
                            | sqlparser::ast::Expr::TypedString(_)
                            | sqlparser::ast::Expr::UnaryOp {
                                op: sqlparser::ast::UnaryOperator::Minus,
                                ..
                            }
                    );
                    if !is_constant {
                        return Err(
                            "INSERT VALUES contains non-constant expressions; DataFusion path required"
                                .into(),
                        );
                    }
                }
            }
            if rows.len() > MAX_INSERT_ROWS {
                return Err(format!(
                    "INSERT row count exceeds limit ({}), current: {}",
                    MAX_INSERT_ROWS,
                    rows.len()
                ));
            }
            Ok(rows)
        }
        _ => Err("INSERT-SELECT not yet supported".into()),
    }
}

const MAX_INSERT_ROWS: usize = 65536;

/// SQL 翻译层对显式 LIMIT 的钳位上限（与 protocol ABSOLUTE_MAX_LIMIT 一致）。
/// 真 bug #10：原值 1_000_000 与两层校验门不一致——仅 OFFSET 查询的 limit
/// 兜底值传入后被 protocol（10 万）拒绝；显式 LIMIT 大值被钳到 100 万再被
/// executor 门（1 万）拒绝，报错口径混乱。
pub(crate) const MAX_LIMIT: u64 = pks_protocol::validate::ABSOLUTE_MAX_LIMIT;

/// 仅 OFFSET（无 LIMIT）时 limit 的兜底值：语义=返回 OFFSET 后全部剩余行，
/// 取 executor 部署默认门（state.max_limit=10_000，dispatch.rs:124 校验用）
/// 一致值——超过此门的无界查询本就该显式写 LIMIT。OFFSET-only 大结果集
/// 场景走 DF 路径（无此门）不受影响。
pub(crate) const OFFSET_ONLY_LIMIT: u64 = 10_000;
