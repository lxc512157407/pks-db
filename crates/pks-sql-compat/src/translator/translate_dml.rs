use super::*;
use crate::translator_filters::{extract_column_name, extract_expr_value, extract_filters_from_expr};
/// 转译 INSERT（支持单行和多行 VALUES）
pub(crate) fn translate_insert(
    table_name: String,
    columns: Vec<String>,
    source: Query,
    schema_columns: &dyn Fn(&str) -> Option<Vec<String>>,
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
        Ok(DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table_name,
            data: serde_json::json!(data),
            ..Default::default()
        })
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

        Ok(DsqpRequest {
            operation: DsqpOperation::BulkInsert, // 多行用 BulkInsert
            table: table_name,
            data: serde_json::json!(rows),
            ..Default::default()
        })
    }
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
fn extract_target_column(target: &sqlparser::ast::AssignmentTarget) -> Result<String, String> {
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
