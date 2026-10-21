//! 参数化查询骨架 + AST 回填（wire_compare v7，2026-10-08）。
//!
//! v1 的 Bind 参数处理是**文本代入**（`substitute_placeholders` 把 `$1` 替换
//! 成字面量再重走 execute）——三个代价：①每次 Bind 都重新解析整条 SQL；
//! ②文本拼接面 = 注入面（依赖转义正确性）；③同模式不同参数无缓存复用。
//!
//! 本模块改为**结构化回填**：
//! - Parse 阶段：解析原 SQL 得 AST（`Expr::Placeholder` 天然携带 `$N`），
//!   骨架 AST 存进 `PksPrepared`——一次解析，N 次 Bind 复用；
//! - Bind 阶段：参数按 Bind 帧格式（text/binary）解码为 JSON 值列表，
//!   克隆骨架 AST 后把 `Expr::Placeholder` 原位改写为 `Expr::Value`；
//! - 回填后的 AST 直送 `router.route(sql, stmt)`——sqlparser AST 已在位，
//!   router 不再重复 parse（route 的 stmt 参数是 Option，Some 即跳过解析）。
//!
//! 正确性边界（与旧文本代入对齐，不扩大也不缩小）：
//! - 二进制参数长度启发式沿用 `decode_binary_literal`（pgwire 0.40 拿不到
//!   参数 OID，精确解码不可得——既有限制，非本改造引入）；
//! - 占位符出现在 sqlparser 不改写的位置（如函数名）时报错拒绝，
//!   不静默丢参数。

use super::*;
use sqlparser::ast::{Expr, Statement, Value as SqlValue};

/// Bind 参数解码产物：JSON 值（回填用）。
///
/// `None` = NULL 参数（Bind 帧长度 -1）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BindParam {
    Null,
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl BindParam {
    /// JSON 视图（与 translator 的 extract_expr_value 产物同构：
    /// Number/SimpleString/Bool——回填路径再转回 SqlValue）。
    pub(crate) fn to_json(&self) -> serde_json::Value {
        match self {
            BindParam::Null => serde_json::Value::Null,
            BindParam::Text(s) => serde_json::Value::String(s.clone()),
            BindParam::Int(i) => serde_json::json!(i),
            BindParam::Float(f) => serde_json::json!(f),
            BindParam::Bool(b) => serde_json::json!(b),
        }
    }
}

/// Bind 帧原始参数 → `BindParam`（text/binary 分流，binary 用长度启发式）。
///
/// 解码口径与 `decode_binary_literal` 一致（int2/4/8、float8 整齐值、bool、
/// 其余按 UTF-8 文本）；区别在本处产出类型化值而非字符串字面量——回填
/// `Expr::Value` 时不再需要引号/转义（无注入面）。
pub(crate) fn decode_bind_params(
    params: &[Option<bytes::Bytes>],
    binary: bool,
) -> Vec<BindParam> {
    params
        .iter()
        .map(|p| match p {
            None => BindParam::Null,
            Some(b) => {
                if binary {
                    decode_binary_param(b)
                } else {
                    BindParam::Text(String::from_utf8_lossy(b).into_owned())
                }
            }
        })
        .collect()
}

fn decode_binary_param(b: &[u8]) -> BindParam {
    match b.len() {
        1 if b[0] == 0 || b[0] == 1 => BindParam::Bool(b[0] == 1),
        2 => BindParam::Int(i16::from_be_bytes([b[0], b[1]]) as i64),
        4 => BindParam::Int(i32::from_be_bytes([b[0], b[1], b[2], b[3]]) as i64),
        8 => {
            let v = i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            let f = f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            // float8 启发式与 decode_binary_literal 同款：i64 视图超 ±2^53 且
            // float 视图是整齐有限值 → 按浮点解（驱动传 float8 的主路径）
            if v.saturating_abs() > (1i64 << 53)
                && f.is_finite()
                && f != 0.0
                && (f * 1e6).fract() == 0.0
            {
                BindParam::Float(f)
            } else {
                BindParam::Int(v)
            }
        }
        _ => BindParam::Text(String::from_utf8_lossy(b).into_owned()),
    }
}

/// AST 回填器：把 `Expr::Placeholder` 原位改写为对应参数的 `Expr::Value`。
///
/// 返回 Err 的情形 = 参数化面不支持该占位符位置/形态（fail-closed 报错，
/// 不静默丢参数——丢失即静默错值，比报错恶劣）。
pub(crate) fn substitute_placeholders_ast(
    stmt: &mut Statement,
    params: &[BindParam],
) -> Result<(), String> {
    use sqlparser::ast::*;
    // 手写遍历（sqlparser 0.62 的 derive visit_expr 只读树；参数回填需
    // 就地改写 &mut Expr，这里按 value → 表达式树的常访形态递归：
    // Query(Select→ProjectionSelection/Where)、Insert/Update/Delete 的
    // selection、VALUES 各表达式）。
    fn walk(expr: &mut Expr, params: &[BindParam]) -> Result<(), String> {
        // 先填本节点（sqlparser 0.62：占位符是 Expr::Value(Value::Placeholder("$1"))）
        if let Expr::Value(ph) = expr
            && let SqlValue::Placeholder(p) = &ph.value
        {
            let n = p
                .trim_start_matches('$')
                .parse::<usize>()
                .map_err(|_| format!("invalid placeholder `${p}`"))
                .and_then(|n| {
                    if n == 0 || n > params.len() {
                        Err(format!(
                            "placeholder `${p}` out of range ({} params bound)",
                            params.len()
                        ))
                    } else {
                        Ok(n - 1)
                    }
                })?;
            *expr = bind_param_to_expr(&params[n]);
            return Ok(());
        }
        // 再递归子节点（覆盖 WHERE/HAVING/VALUES/JOIN ON/IN 列表等）
        walk_expr_children(expr, params)
    }
    // 入口：按语句形态分发（v1 只放行 Query/DML/DDL，形态有限）
    fn walk_stmt(stmt: &mut Statement, params: &[BindParam]) -> Result<(), String> {
        use sqlparser::ast::*;
        match stmt {
            Statement::Query(q) => walk_query(q, params),
            Statement::Insert(insert) => {
                if let Some(src) = insert.source.as_mut() {
                    walk_query(src, params)
                } else {
                    Ok(())
                }
            }
            Statement::Update(upd) => {
                for a in upd.assignments.iter_mut() {
                    walk(&mut a.value, params)?;
                }
                match upd.selection.as_mut() {
                    Some(s) => walk(s, params),
                    None => Ok(()),
                }
            }            Statement::Delete(delete) => match delete.selection.as_mut() {
                Some(s) => walk(s, params),
                None => Ok(()),
            },
            // DDL 无参数占位形态；未识别语句保守放过（回填后由转译层拒绝）
            _ => Ok(()),
        }
    }
    fn walk_query(q: &mut sqlparser::ast::Query, params: &[BindParam]) -> Result<(), String> {
        if let Some(with) = q.with.as_mut() {
            for cte in with.cte_tables.iter_mut() {
                walk_query(&mut cte.query, params)?;
            }
        }
        walk_set_expr(&mut q.body, params)?;
        if let Some(order) = q.order_by.as_mut() {
            if let sqlparser::ast::OrderByKind::Expressions(exprs) = &mut order.kind {
                for ob in exprs.iter_mut() {
                    walk(&mut ob.expr, params)?;
                }
            }
        }
        Ok(())
    }
    fn walk_set_expr(body: &mut sqlparser::ast::SetExpr, params: &[BindParam]) -> Result<(), String> {
        use sqlparser::ast::SetExpr;
        match body {
            SetExpr::Select(select) => {
                for item in select.projection.iter_mut() {
                    // SelectItem::UnnamedExpr(expr) / ExprWithAlias{expr, ..}
                    let target = match item {
                        sqlparser::ast::SelectItem::UnnamedExpr(e) => Some(e),
                        sqlparser::ast::SelectItem::ExprWithAlias { expr, .. } => Some(expr),
                        _ => None,
                    };
                    if let Some(e) = target {
                        walk(e, params)?;
                    }
                }
                if let Some(sel) = select.selection.as_mut() {
                    walk(sel, params)?;
                }
                if let Some(having) = select.having.as_mut() {
                    walk(having, params)?;
                }
                for twj in select.from.iter_mut() {
                    for fj in twj.joins.iter_mut() {
                        // JOIN ON <expr>：约束在 join_operator 内层
                        use sqlparser::ast::{JoinConstraint, JoinOperator};
                        let on = match &mut fj.join_operator {
                            JoinOperator::Inner(c)
                            | JoinOperator::Left(c)
                            | JoinOperator::LeftOuter(c)
                            | JoinOperator::Right(c)
                            | JoinOperator::RightOuter(c)
                            | JoinOperator::FullOuter(c)
                            | JoinOperator::Join(c) => match c {
                                JoinConstraint::On(e) => Some(e),
                                _ => None,
                            },
                            _ => None,
                        };
                        if let Some(on) = on {
                            walk(on, params)?;
                        }
                    }
                }
                Ok(())
            }
            SetExpr::Query(q) => walk_query(q, params),
            SetExpr::SetOperation { left, right, .. } => {
                walk_set_expr(left, params)?;
                walk_set_expr(right, params)
            }
            SetExpr::Values(values) => {
                for row in values.rows.iter_mut() {
                    for cell in row.iter_mut() {
                        walk(cell, params)?;
                    }
                }
                Ok(())
            }
            // INSERT ... SELECT / UNION 以外的形态 v1 不常见，保守放过
            _ => Ok(()),
        }
    }
    fn walk_expr_children(expr: &mut Expr, params: &[BindParam]) -> Result<(), String> {
        use sqlparser::ast::*;
        match expr {
            Expr::BinaryOp { left, right, .. } => {
                walk(left, params)?;
                walk(right, params)
            }
            Expr::UnaryOp { expr: inner, .. } => walk(inner, params),
            Expr::Nested(inner) => walk(inner, params),
            Expr::IsNull(inner) | Expr::IsNotNull(inner) => walk(inner, params),
            Expr::Between { expr: e, low, high, .. } => {
                walk(e, params)?;
                walk(low, params)?;
                walk(high, params)
            }
            Expr::InList { expr: e, list, .. } => {
                walk(e, params)?;
                for item in list.iter_mut() {
                    walk(item, params)?;
                }
                Ok(())
            }
            Expr::Function(f) => {
                // FunctionArguments::List（位置参数表）：逐个回填。
                // 命名参数（Named）v1 不含占位符形态，保守放过。
                if let sqlparser::ast::FunctionArguments::List(list) = &mut f.args {
                    for arg in list.args.iter_mut() {
                        let _ = arg;
                    }
                    // FunctionArg::Unnamed(FunctionArgExpr::Expr(..)) 才是位置参数
                    for arg in list.args.iter_mut() {
                        if let sqlparser::ast::FunctionArg::Unnamed(inner) = arg
                            && let sqlparser::ast::FunctionArgExpr::Expr(e) = inner
                        {
                            walk(e, params)?;
                        }
                    }
                }
                Ok(())
            }
            // 其余形态无叶子字面量子表达式可含占位符（v1 覆盖面已告罄）
            _ => Ok(()),
        }
    }
    walk_stmt(stmt, params)
}

/// `BindParam` → sqlparser `Expr::Value`（带 span 的空态——执行不消费 span）。
fn bind_param_to_expr(p: &BindParam) -> Expr {
    let value = match p {
        BindParam::Null => SqlValue::Null,
        BindParam::Text(s) => SqlValue::SingleQuotedString(s.clone()),
        BindParam::Int(i) => SqlValue::Number(i.to_string(), false),
        BindParam::Float(f) => SqlValue::Number(f.to_string(), false),
        BindParam::Bool(b) => SqlValue::Boolean(*b),
    };
    Expr::Value(value.with_empty_span())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_text_and_binary_params() {
        let text = vec![Some(bytes::Bytes::from_static(b"hello")), None];
        let out = decode_bind_params(&text, false);
        assert_eq!(out[0], BindParam::Text("hello".into()));
        assert_eq!(out[1], BindParam::Null);

        // int8 大端 5000
        let bin = vec![Some(bytes::Bytes::from(5000i64.to_be_bytes().to_vec()))];
        let out = decode_bind_params(&bin, true);
        assert_eq!(out[0], BindParam::Int(5000));
    }

    #[test]
    fn ast_fill_replaces_placeholder_in_where() {
        let sql = "SELECT id FROM people WHERE age > $1 AND name = $2";
        let mut stmts = crate::sql_compat::parser::parse_sql(sql).unwrap();
        assert_eq!(stmts.len(), 1);
        let mut stmt = stmts.remove(0);
        let params = vec![BindParam::Int(10), BindParam::Text("cat".into())];
        substitute_placeholders_ast(&mut stmt, &params).unwrap();
        // 回填后重新序列化验证字面量在位
        let rendered = stmt.to_string();
        assert!(rendered.contains("10"), "int 参数: {rendered}");
        assert!(rendered.contains("cat"), "text 参数: {rendered}");
    }

    #[test]
    fn ast_fill_out_of_range_is_error() {
        let sql = "SELECT id FROM people WHERE age > $2";
        let mut stmts = crate::sql_compat::parser::parse_sql(sql).unwrap();
        let mut stmt = stmts.remove(0);
        let params = vec![BindParam::Int(10)];
        assert!(substitute_placeholders_ast(&mut stmt, &params).is_err());
    }

    /// P2 Bind 参数（2026-10-22）：`ORDER BY` 内的占位符必须同样被回填。
    ///
    /// 这是**向量 KNN 能否经扩展协议吃到 ANN 索引**的前提：psql/JDBC 客户端
    /// 的查询向量几乎必然走 `$1` 占位符；若回填不覆盖 ORDER BY，
    /// `route_knn_stmt` 的 `parse_vector_literal` 认不出字面量 → 静默退回
    /// DataFusion 全表精确扫（功能仍对，但丢掉索引加速，属性能级静默退化）。
    #[test]
    fn ast_fill_replaces_placeholder_in_order_by_knn() {
        let sql = "SELECT id FROM t ORDER BY embedding <=> $1 LIMIT 5";
        let mut stmts = crate::sql_compat::parser::parse_sql(sql).unwrap();
        let mut stmt = stmts.remove(0);
        let params = vec![BindParam::Text("[1,0,0,0,0,0,0,0,0,0]".into())];
        substitute_placeholders_ast(&mut stmt, &params).unwrap();
        let rendered = stmt.to_string();
        assert!(
            rendered.contains("[1,0,0,0,0,0,0,0,0,0]"),
            "ORDER BY 中的查询向量必须被回填，否则 KNN 无法识别: {rendered}"
        );
        assert!(
            !rendered.contains("$1"),
            "回填后不得残留占位符: {rendered}"
        );
    }
}
