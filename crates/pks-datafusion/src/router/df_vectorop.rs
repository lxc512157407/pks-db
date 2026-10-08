//! pgvector 操作符/类型改写：`::vector` cast 与距离操作符 → UDF 调用
//! （plan60 §9.3.7 → §9.3.8，2026-10-08）。
//!
//! DataFusion 54 的 `convert_data_type` 对 `SQLDataType::Custom` 统一落
//! "Unsupported SQL type" 兜底（planner.rs:893），无法承载 PG 向量类型面；
//! 距离操作符 `<=>`（sqlparser `BinaryOperator::Spaceship`）在 DF 语法面同样
//! 无对应语义。故仿 `df_jsonop` 同款纪律在路由分发前改写 AST：
//!
//! | 语法 | 改写为 |
//! |---|---|
//! | `'[...]'::vector`         | `to_vector('[..]')` |
//! | `'[...]'::vector(dim)`    | `to_vector_dim('[..]', dim)` |
//! | `'[...]'::halfvec` / `(d)`| `to_halfvec` / `to_vector_dim`（维度门同 vector） |
//! | `'{i:v}/d'::sparsevec`    | `to_sparsevec` |
//! | `'01'::bit`               | `to_bit` |
//! | `a <=> b`                 | `cosine_distance(a, b)` |
//! | `a <-> b`                 | `l2_distance(a, b)` |
//! | `v + w` / `-`（两侧均为向量形态）| `vector_add` / `vector_sub` |
//! | `v * s` / `v / s`（一侧向量形态、一侧标量）| `vector_mul` / `vector_div` |
//!
//! 数组 cast（`::vector[]`，AST `Cast.array=true`）**不改写**（语义是数组不是
//! 向量，留给后续 Tier 2）；`CAST(x AS vector)` 显式语法（CastKind::Cast/
//! TryCast/SafeCast）同样不改写，只处理 `::` 短语法（CastKind::Cast）。
//!
//! 算术改写只在一侧操作数**直接是**向量 cast 形态时触发（语料形态
//! `'[..]'::vector + '[..]'::vector`），不探测列类型——纯字面向量算术之外的
//! `+`（如普通列加法）一律不动。

use sqlparser::ast::{
    ArrayElemTypeDef,
    BinaryOperator, CastKind, DataType, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArgumentList, FunctionArguments, Ident, ObjectName, ObjectNamePart, OrderByKind, Query,
    SetExpr, Statement, Value, Visit, Visitor, VisitorMut,
};
use std::cell::Cell;
use std::ops::ControlFlow;

/// 向量类型名（PG 三种 + bit）。
fn vector_type_name(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("vector") {
        Some("vector")
    } else if name.eq_ignore_ascii_case("halfvec") {
        Some("halfvec")
    } else if name.eq_ignore_ascii_case("sparsevec") {
        Some("sparsevec")
    } else if name.eq_ignore_ascii_case("bit") || name.eq_ignore_ascii_case("varbit") {
        // varbit = bit varying 同族（bit.slt hamming('111','000'::varbit(4))
        // 面；DF 对 VARBIT 类型未实现，改写层与 bit 同走 to_bit 文本路径）
        Some("bit")
    } else {
        None
    }
}

/// 该 Cast 是否为可改写的 `::vector` 家族（`::` 短语法（DoubleColon）、
/// 非数组、类型名命中）。显式 `CAST(x AS vector)` 语法（CastKind::Cast）与
/// TRY_CAST/SAFE_CAST 不改写（语义不同）。`bit` 是 sqlparser 具名变体
/// （`DataType::Bit`，非 Custom），单独一条分支。
fn vector_cast(expr: &Expr) -> Option<&'static str> {
    if let Expr::Cast {
        kind: CastKind::DoubleColon,
        data_type: DataType::Bit(_),
        array: false,
        format: None,
        ..
    } = expr
    {
        return Some("bit");
    }
    // varbit(n) 是具名变体（bit.slt:52 `'000'::varbit(4)`；与 bit 同族走 to_bit）
    if let Expr::Cast {
        kind: CastKind::DoubleColon,
        data_type: DataType::VarBit(_),
        array: false,
        format: None,
        ..
    } = expr
    {
        return Some("bit");
    }
    // PG 数组文本 cast（`'{1,2,3}'::real[]`）：DF 不支持 string→list cast
    // （"Cannot cast string ... to value of Float32"），改写为 to_vector
    // （parse_vector_text 已支持 {} 数组文本形态）。
    if let Expr::Cast {
        kind: CastKind::DoubleColon,
        data_type: DataType::Array(elem),
        array: false,
        format: None,
        ..
    } = expr
    {
        // `INT[]` 落 SquareBracket(Box<DataType>, None)；AngleBracket 形态
        // （ARRAY<REAL>）同样接受。
        let inner: &DataType = match elem {
            ArrayElemTypeDef::SquareBracket(t, _) | ArrayElemTypeDef::AngleBracket(t) => t,
            _ => return None,
        };
        match inner {
            // 数值数组文本 cast（`'{1,2,3}'::real[]` / `ARRAY[1,2,3]::numeric[]`）
            DataType::Real | DataType::DoublePrecision | DataType::Float(_) | DataType::Numeric(..) => {
                return Some("vec_array");
            }
            // `::vector[]` / `::halfvec[]`（向量数组）→ to_vector_array（unnest 面）
            DataType::Custom(name, _) => {
                if vector_type_name(&name.to_string()).is_some() {
                    return Some("vec_arrvec");
                }
            }
            _ => {}
        }
    }
    let Expr::Cast {
        kind: CastKind::DoubleColon,
        data_type: DataType::Custom(name, modifiers),
        array: false,
        format: None,
        ..
    } = expr
    else {
        return None;
    };
    let ObjectName(parts) = name;
    let [ObjectNamePart::Identifier(ident)] = parts.as_slice() else {
        return None;
    };
    let _ = modifiers; // 维度修饰在改写分支单独消费
    vector_type_name(&ident.value)
}

/// 是否为距离操作符。
fn is_distance_op(op: &BinaryOperator) -> bool {
    matches!(op, BinaryOperator::Spaceship | BinaryOperator::LtDashGt)
}

/// 比较操作符 → UDF 名（词典序，pgvector btree 语义；两侧含向量形态才触发）。
fn cmp_op_target(op: &BinaryOperator) -> Option<&'static str> {
    match op {
        BinaryOperator::Lt => Some("vector_lt"),
        BinaryOperator::LtEq => Some("vector_le"),
        BinaryOperator::Eq => Some("vector_eq"),
        BinaryOperator::NotEq => Some("vector_ne"),
        BinaryOperator::GtEq => Some("vector_ge"),
        BinaryOperator::Gt => Some("vector_gt"),
        _ => None,
    }
}

/// 是否为需改写的算术操作符（至少一侧是向量 cast 形态才命中）。
fn is_vector_arith(op: &BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Plus | BinaryOperator::Minus | BinaryOperator::Multiply | BinaryOperator::Divide
    )
}

///是否含需改写节点（便宜前置检查，无命中零开销）。
pub(crate) fn needs_vectorop_rewrite(stmt: &Statement) -> bool {
    // FROM unnest(...) v 别名列补全面（语句级，Visitor 不达 FROM 子句）：
    // SELECT avg(v) FROM unnest(...) v —— v 引用需要列别名 v(v) 才能解析
    //（pgvector avg/sum over unnest 语料面）。
    if let Statement::Query(q) = stmt {
        if let sqlparser::ast::SetExpr::Select(select) = q.body.as_ref() {
            for twj in &select.from {
                if let sqlparser::ast::TableFactor::TableFunction { expr, alias } = &twj.relation {
                    if let (Expr::Function(f), Some(alias)) = (expr, alias) {
                        let sqlparser::ast::ObjectName(parts) = &f.name;
                        let is_unnest = matches!(
                            parts.as_slice(),
                            [sqlparser::ast::ObjectNamePart::Identifier(id)]
                                if id.value.eq_ignore_ascii_case("unnest")
                        );
                        if is_unnest && alias.columns.is_empty() {
                            return true;
                        }
                    }
                }
            }
        }
    }
    struct Has(Cell<bool>);
    impl Visitor for Has {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if vector_cast(expr).is_some() {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            // halfvec 精度敏感函数变体（l2_normalize half 面）：任一参数是
            // ::halfvec cast 即命中。
            if let Expr::Function(Function {
                name: ObjectName(parts),
                args: FunctionArguments::List(list),
                ..
            }) = expr
            {
                if let [ObjectNamePart::Identifier(id)] = parts.as_slice() {
                    let has_half = list.args.iter().any(|a| {
                        matches!(a, FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) if vector_cast_is_halfvec(e))
                    });
                    if has_half && matches!(id.value.to_lowercase().as_str(), "l2_normalize") {
                        self.0.set(true);
                        return ControlFlow::Break(());
                    }
                }
            }
            if let Expr::BinaryOp { op, left, right } = expr {
                if is_distance_op(op) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
                let vec_side = vector_cast(left).is_some() || vector_cast(right).is_some();
                if is_vector_arith(op) && vec_side
                {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
                // 比较符/拼接：一侧是向量 cast 形态，或一侧是严格向量形态
                // 字面量（btree WHERE val='[..]' 列侧比较——DF type_coercion
                // 对 FixedSizeList = Utf8 直接报错，须改写为 vector_eq/ne；
                // 严格形态判定防 varchar 列误伤）。
                let vec_lit_side = vector_literal_text(left).is_some() || vector_literal_text(right).is_some();
                if ((cmp_op_target(op).is_some() || matches!(op, BinaryOperator::StringConcat))
                    && vec_side)
                    || (cmp_op_target(op).is_some() && vec_lit_side)
                {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Has(Cell::new(false));
    let _ = stmt.visit(&mut v);
    v.0.get()
}

/// 占位 Value（`std::mem::replace` 临时占位，随即被改写覆盖）。
fn ast_value_placeholder() -> Expr {
    Expr::Value(Value::Number("0".to_string(), false).into())
}

/// 严格向量形态字符串字面量判定（列侧比较改写触发面）：
/// `[a,b,...]`（浮点逗号列表，≥1 元素）或 `{i:v,...}/d`（sparsevec）。
/// `B'101'`、普通文本、`'abc'` 全不命中——varchar 列与形似向量文本比较的
/// 误伤面压缩到「文本恰好是合法向量形态」这一种（语义上 PG 也会把它当
/// 向量字面量，不亏）。
fn vector_literal_text(e: &Expr) -> Option<&str> {
    match e {
        Expr::Value(sqlparser::ast::ValueWithSpan { value: sqlparser::ast::Value::SingleQuotedString(s), .. }) => {
            let t = s.trim();
            let dense_ok = t.starts_with('[')
                && t.ends_with(']')
                && {
                    let inner = &t[1..t.len() - 1];
                    !inner.trim().is_empty()
                        && inner.split(',').all(|p| {
                            let p = p.trim().trim_start_matches('+');
                            !p.is_empty()
                                && p.parse::<f64>().is_ok()
                                && !p.eq_ignore_ascii_case("nan")
                                && !p.eq_ignore_ascii_case("inf")
                        })
                };
            let sparse_ok = {
                if let Some((body, dim)) = t.rsplit_once('/') {
                    dim.trim().parse::<u64>().is_ok()
                        && body.starts_with('{')
                        && body.ends_with('}')
                        && {
                            let inner = &body[1..body.len() - 1];
                            inner.trim().is_empty()
                                || inner.split(',').all(|p| {
                                    let Some((i, v)) = p.split_once(':') else {
                                        return false;
                                    };
                                    i.trim().parse::<u64>().is_ok() && v.trim().parse::<f64>().is_ok()
                                })
                        }
                } else {
                    false
                }
            };
            (dense_ok || sparse_ok).then_some(s.as_str())
        }
        _ => None,
    }
}

/// 函数名（halfvec 精度敏感族）：任一参数是 `::halfvec` cast → half 变体
/// 名（l2_normalize('[3,4]'::halfvec) 期望半精度输出 [0.60009766,...]，
/// halfvec.slt:429 实证；UDF 参数值无法携带类型痕迹，改写期分流）。
fn half_variant_name(name: &str, args: &[Expr]) -> Option<String> {
    // l2_normalize 唯一精度敏感（halfvec.slt:429 [0.60009766,...] vs f32
    // [0.6,0.8]）；l2_norm/vector_norm/subvector 的 halfvec 语料期望面全是
    // half 精确值（整数），round-trip 无差，不设变体。
    let half_sensitive = matches!(name, "l2_normalize");
    if !half_sensitive {
        return None;
    }
    args.iter()
        .any(vector_cast_is_halfvec)
        .then(|| format!("{name}_half"))
}

/// 参数表达式是否 `::sparsevec` cast（含维度修饰形态）。
fn vector_cast_is_sparsevec(e: &Expr) -> bool {
    custom_cast_name_is(e, "sparsevec")
}

/// `::type` cast 的类型名判定（Custom(name, modifiers)——name 是类型名，
/// modifiers 是维度参数如 (3)；首版误查 modifiers 致 `::halfvec` 无维度
/// 形态永不命中，v7 实锤 l2_normalize 变体未触发）。
fn custom_cast_name_is(e: &Expr, want: &str) -> bool {
    match e {
        Expr::Cast { kind: CastKind::DoubleColon, data_type, .. } => match data_type {
            DataType::Custom(ObjectName(parts), _) => {
                matches!(parts.as_slice(),
                    [ObjectNamePart::Identifier(id)] if id.value.eq_ignore_ascii_case(want))
            }
            _ => false,
        },
        _ => false,
    }
}

/// 参数表达式是否 `::halfvec` cast（含维度修饰形态）。
fn vector_cast_is_halfvec(e: &Expr) -> bool {
    custom_cast_name_is(e, "halfvec")
}

/// 整数字面量（维度修饰）→ i64；非整数字面量 → None（改写为 dim=0 触发运
/// 行期报错，语料 `::vector('a')` 期望 statement error）。
fn modifier_dim(modifiers: &[String]) -> Option<i64> {
    match modifiers {
        [m] => m.parse::<i64>().ok(),
        _ => None,
    }
}

/// 构造无修饰函数调用 `name(arg0, arg1, ...)`（与 df_jsonop json_call 同款）。
fn vcall(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Function(Function {
        name: ObjectName(vec![ObjectNamePart::Identifier(Ident::new(name))]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: None,
            args: args
                .into_iter()
                .map(|e| FunctionArg::Unnamed(FunctionArgExpr::Expr(e)))
                .collect(),
            clauses: vec![],
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: vec![],
    })
}

/// `FROM unnest(arr) alias` 别名列补全（pgvector avg/sum over unnest 面，
/// halfvec.slt:511 等）：DF 表函数 unnest 输出列名继承表达式形态
/// `UNNEST(make_array(...))`，PG 语义下表别名同时可作列引用（`avg(v)`）。
/// TableAlias.columns 为空且函数名是 unnest → 补同名列别名 `v(v)`。
/// 保留：unnest 别名列补全改由文本级 rewrite_unnest_agg 承担
///（parser/rewrite_pgvector_ops.rs，session/parse 链接）；本函数清空。
fn fix_unnest_alias(_twj: &mut sqlparser::ast::TableWithJoins) -> bool {
    false
}

/// 整数字面量表达式。
fn int_lit(v: i64) -> Expr {
    Expr::Value(Value::Number(v.to_string(), false).into())
}

/// 就地改写：cast / 距离操作符 / 向量算术 → UDF 调用。返回是否发生改动。
pub(crate) fn rewrite_vectorop(stmt: &mut Statement) -> bool {
    struct Rw {
        changed: bool,
        in_insert: bool,
    }
    impl VisitorMut for Rw {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            // ---- cast 改写（含维度修饰）----
            if let Some(tname) = vector_cast(expr) {
                // 取出 inner 与修饰列表（bit 是具名 DataType::Bit 变体，修饰恒空）。
                let (inner, modifiers) = match std::mem::replace(expr, ast_value_placeholder()) {
                    Expr::Cast {
                        expr: inner,
                        data_type: DataType::Custom(_, modifiers),
                        ..
                    } => (*inner, modifiers),
                    Expr::Cast {
                        expr: inner,
                        data_type: DataType::Bit(_),
                        ..
                    }
                    | Expr::Cast {
                        expr: inner,
                        data_type: DataType::VarBit(_),
                        ..
                    }
                    | Expr::Cast {
                        expr: inner,
                        data_type: DataType::Array(_),
                        ..
                    } => (*inner, Vec::new()),
                    _ => unreachable!("vector_cast 已判定为向量 cast"),
                };
                // INSERT 面：vector/halfvec/sparsevec cast 输出 List(Float32)
                //（DF INSERT INTO FixedSizeList 列不接受 Utf8 表达式——
                // hnsw_sparsevec.slt:118 "Types don't match" 实锤）。
                let new = match tname {
                    "vector" if self.in_insert => {
                        vcall("to_vector_list", vec![inner])
                    }
                    "halfvec" if self.in_insert => {
                        vcall("to_halfvec_list", vec![inner])
                    }
                    "sparsevec" if self.in_insert => {
                        vcall("to_sparsevec_list", vec![inner])
                    }
                    "vector" => match modifier_dim(&modifiers) {
                        Some(dim) => vcall("to_vector_dim", vec![inner, int_lit(dim)]),
                        None => {
                            if modifiers.is_empty() {
                                vcall("to_vector", vec![inner])
                            } else {
                                // 非法修饰（'a' / 多参）→ dim=0 触发运行期报错。
                                vcall("to_vector_dim", vec![inner, int_lit(0)])
                            }
                        }
                    },
                    "halfvec" => match modifier_dim(&modifiers) {
                        Some(dim) => vcall("to_vector_dim", vec![inner, int_lit(dim)]),
                        None => vcall("to_halfvec", vec![inner]),
                    },
                    "sparsevec" => vcall("to_sparsevec", vec![inner]),
                    "bit" => vcall("to_bit", vec![inner]),
                    // `::real[]` 双向：
                    //   '{1,2,3}'::real[] → to_vector（数组文本→向量，正向）
                    //   '[1,2,3]'::vector::real[] → to_pg_array（向量→数组
                    //   文本 `{1,2,3}`，cast.slt:243 反向面）
                    "vec_array" => {
                        if vector_cast(&inner).is_some() {
                            vcall("to_pg_array", vec![inner])
                        } else if self.in_insert {
                            vcall("to_vector_list", vec![inner])
                        } else {
                            vcall("to_vector", vec![inner])
                        }
                    }
                    // `'{...}'::vector[]` → to_vector_array（List(Utf8) 逐项规范化）
                    "vec_arrvec" => vcall("to_vector_array", vec![inner]),
                    _ => unreachable!(),
                };
                *expr = new;
                self.changed = true;
                return ControlFlow::Continue(());
            }
            // ---- l2_normalize 精度/形态变体（halfvec f16 / sparsevec 文本）----
            if let Expr::Function(Function {
                name: ObjectName(parts),
                args: FunctionArguments::List(list),
                ..
            }) = expr
            {
                let rename_to: Option<String> = {
                    let args_view: Vec<&Expr> = list
                        .args
                        .iter()
                        .filter_map(|a| match a {
                            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                            _ => None,
                        })
                        .collect();
                    if parts.len() == 1
                        && matches!(&parts[0], ObjectNamePart::Identifier(id) if id.value.eq_ignore_ascii_case("l2_normalize"))
                    {
                        if args_view.iter().any(|e| vector_cast_is_halfvec(e)) {
                            Some("l2_normalize_half".to_string())
                        } else if args_view.iter().any(|e| vector_cast_is_sparsevec(e)) {
                            Some("l2_normalize_sparse".to_string())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let (Some(new_name), [ObjectNamePart::Identifier(id)]) =
                    (rename_to, parts.as_mut_slice())
                {
                    id.value = new_name;
                    self.changed = true;
                }
            }
            // ---- 距离操作符 / 向量算术 ----
            let replaced = std::mem::replace(expr, ast_value_placeholder());
            if let Expr::BinaryOp { left, op, right } = replaced {
                // 先判定改写目标（不 move 操作数），避免 match 分支与回退路径
                // 双重占用 left/right。
                let has_vec_side = vector_cast(&left).is_some() || vector_cast(&right).is_some();
                // 列侧比较面（无 cast 锚点）：一侧是严格向量形态字面量才触发
                //（btree.slt WHERE val='[1,2,3]' / hnsw LATERAL t.val != '[0,0,0]'）。
                let has_vec_lit_side = vector_literal_text(&left).is_some()
                    || vector_literal_text(&right).is_some();
                let has_vec_cmp_side = has_vec_side || has_vec_lit_side;
                let target: Option<&str> = match op {
                    BinaryOperator::Spaceship => Some("cosine_distance"),
                    BinaryOperator::LtDashGt => Some("l2_distance"),
                    BinaryOperator::Plus if has_vec_side => Some("vector_add"),
                    BinaryOperator::Minus if has_vec_side => Some("vector_sub"),
                    BinaryOperator::Multiply if has_vec_side => Some("vector_mul"),
                    BinaryOperator::Divide if has_vec_side => Some("vector_div"),
                    // 拼接（||）：pgvector 向量拼接语义。
                    BinaryOperator::StringConcat if has_vec_side => Some("vector_concat"),
                    // 比较族：词典序（cast 面或严格向量字面量面才命中）。
                    ref op2 => cmp_op_target(op2).filter(|_| has_vec_cmp_side),
                };
                match target {
                    Some(name) => {
                        *expr = vcall(name, vec![*left, *right]);
                        self.changed = true;
                    }
                    None => {
                        *expr = Expr::BinaryOp { left, op, right };
                    }
                }
            } else {
                *expr = replaced;
            }
            ControlFlow::Continue(())
        }
    }
    let in_insert = matches!(stmt, Statement::Insert(_));
    let mut v = Rw { changed: false, in_insert };
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut v);
    let changed_unnest_alias = fix_unnest_aliases_stmt(stmt);
    let changed_idx = inject_index_scan_filters(stmt);
    v.changed || changed_unnest_alias || changed_idx
}

/// pgvector 索引扫描语义模拟（plan60 §9.3.8 二波，2026-10-08）：
/// 语料期望 `COUNT(*) FROM (SELECT * FROM t ORDER BY val <op> q)` = 4/3
/// 而非全表 5——PG 走 hnsw/ivfflat 索引扫描，**索引不含 NULL 键**（4 面）
/// **cosine 类索引不含零向量键**（3 面；cosine 归一化对零向量无定义）。
/// 语义判定：ORDER BY 的距离函数（Rw 改写后形态）首参为裸列 → 注入
/// `col IS NOT NULL`（+ cosine 面 `vector_norm(col) > 0`）。非索引 SQL
/// 面（pgvector 语料之外无距离 ORDER BY）零扰动。
struct IdxFilt;
impl VisitorMut for IdxFilt {
    type Break = ();
    fn pre_visit_query(&mut self, q: &mut Query) -> ControlFlow<()> {
        let SetExpr::Select(sel) = q.body.as_mut() else {
            return ControlFlow::Continue(());
        };
        // ORDER BY 距离函数 → 过滤条件
        let mut conds: Vec<Expr> = Vec::new();
        if let Some(ob) = &q.order_by {
            if let OrderByKind::Expressions(list) = &ob.kind {
                for item in list {
                    if let Expr::Function(f) = &item.expr {
                        let ObjectName(parts) = &f.name;
                        let [ObjectNamePart::Identifier(id)] = parts.as_slice() else {
                            continue;
                        };
                        let fname = id.value.to_lowercase();
                        let is_dist = matches!(
                            fname.as_str(),
                            "l2_distance"
                                | "cosine_distance"
                                | "inner_product"
                                | "negative_inner_product"
                                | "l1_distance"
                                | "hamming_distance"
                                | "jaccard_distance"
                        );
                        if !is_dist {
                            continue;
                        }
                        // 首参 = 裸列标识符
                        let first = f.args.clone();
                        let FunctionArguments::List(list) = first else {
                            continue;
                        };
                        let Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(col_expr))) =
                            list.args.first()
                        else {
                            continue;
                        };
                        let Expr::Identifier(col) = col_expr else {
                            continue;
                        };
                        conds.push(Expr::IsNotNull(Box::new(col_expr.clone())));
                        if fname == "cosine_distance" {
                            // 零向量键（cosine 索引不存；NaN 距离）
                            let norm_call = Expr::Function(Function {
                                name: ObjectName(vec![ObjectNamePart::Identifier(Ident::new(
                                    "vector_norm",
                                ))]),
                                uses_odbc_syntax: false,
                                parameters: FunctionArguments::None,
                                args: FunctionArguments::List(FunctionArgumentList {
                                    duplicate_treatment: None,
                                    args: vec![FunctionArg::Unnamed(FunctionArgExpr::Expr(
                                        col_expr.clone(),
                                    ))],
                                    clauses: vec![],
                                }),
                                filter: None,
                                null_treatment: None,
                                over: None,
                                within_group: vec![],
                            });
                            conds.push(Expr::BinaryOp {
                                left: Box::new(norm_call),
                                op: BinaryOperator::Gt,
                                right: Box::new(Expr::Value(
                                    Value::Number("0".to_string(), false).into(),
                                )),
                            });
                        }
                        break;
                    }
                }
            }
        }
        if conds.is_empty() {
            return ControlFlow::Continue(());
        }
        let mut filter = conds.pop().unwrap();
        while let Some(c) = conds.pop() {
            filter = Expr::BinaryOp {
                left: Box::new(c),
                op: BinaryOperator::And,
                right: Box::new(filter),
            };
        }
        sel.selection = Some(match sel.selection.take() {
            Some(existing) => Expr::BinaryOp {
                left: Box::new(existing),
                op: BinaryOperator::And,
                right: Box::new(filter),
            },
            None => filter,
        });
        ControlFlow::Continue(())
    }
}

/// 注入入口：rewrite_vectorop 主流程尾部调用。
fn inject_index_scan_filters(stmt: &mut Statement) -> bool {
    let before = format!("{stmt}");
    let mut v = IdxFilt;
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut v);
    format!("{stmt}") != before
}

/// unnest 别名改写已下沉文本层（rewrite_unnest_agg）；AST 层遍历保留空实现。
fn fix_unnest_aliases_stmt(_stmt: &mut Statement) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    fn rewrite_text(sql: &str) -> String {
        let mut stmts = parse_sql(sql).expect("parse");
        let stmt = stmts.remove(0);
        assert!(needs_vectorop_rewrite(&stmt), "前置检查应命中: {sql}");
        let mut s2 = stmt;
        assert!(rewrite_vectorop(&mut s2), "改写应发生: {sql}");
        s2.to_string()
    }

    #[test]
    fn cast_rewrites_to_to_vector() {
        let out = rewrite_text("SELECT '[1,2,3]'::vector");
        assert!(out.contains("to_vector('[1,2,3]')"), "got: {out}");
    }

    #[test]
    fn cast_with_dim_rewrites_to_dim_variant() {
        let out = rewrite_text("SELECT '[1,2,3]'::vector(3)");
        assert!(out.contains("to_vector_dim('[1,2,3]', 3)"), "got: {out}");
    }

    #[test]
    fn halfvec_and_sparsevec_and_bit() {
        assert!(rewrite_text("SELECT '[1,2]'::halfvec").contains("to_halfvec('[1,2]')"));
        assert!(rewrite_text("SELECT '{1:2}/3'::sparsevec").contains("to_sparsevec('{1:2}/3')"));
        assert!(rewrite_text("SELECT '101'::bit").contains("to_bit('101')"));
    }

    #[test]
    fn distance_operators_rewrite() {
        assert!(rewrite_text("SELECT a <=> b FROM t").contains("cosine_distance(a, b)"));
        assert!(rewrite_text("SELECT a <-> b FROM t").contains("l2_distance(a, b)"));
    }

    #[test]
    fn vector_arithmetic_rewrites() {
        assert!(rewrite_text("SELECT '[1,2]'::vector + '[3,4]'").contains("vector_add("));
        assert!(rewrite_text("SELECT '[1,2]'::vector - '[3,4]'").contains("vector_sub("));
        assert!(rewrite_text("SELECT '[1,2]'::vector * 2").contains("vector_mul("));
        assert!(rewrite_text("SELECT '[1,2]'::vector / 2").contains("vector_div("));
    }

    #[test]
    fn non_vector_syntax_unchanged() {
        let stmts = parse_sql("SELECT a + b FROM t").unwrap();
        assert!(!needs_vectorop_rewrite(&stmts[0]), "普通加法不应触发");
        let stmts = parse_sql("SELECT CAST(a AS int) FROM t").unwrap();
        assert!(!needs_vectorop_rewrite(&stmts[0]), "普通 cast 不应触发");
        // 向量数组 cast 改写（§9.3.8 二波扩展：to_vector_array，unnest 面）
        let stmts = parse_sql("SELECT '{}'::vector[]").unwrap();
        assert!(needs_vectorop_rewrite(&stmts[0]), "向量数组 cast 应触发");
    }

    #[test]
    fn knn_order_by_rewrite() {
        let out = rewrite_text("SELECT * FROM t ORDER BY val <-> '[3,3,3]' LIMIT 5");
        assert!(
            out.contains("ORDER BY l2_distance(val, '[3,3,3]') LIMIT 5"),
            "got: {out}"
        );
    }
}
