//! JSON 操作符改写：PG JSON 操作符 → UDF 调用（handoff ②，2026-10-06）。
//!
//! 路由分发前（与 `df_compat` / `df_decorrelate` 同款 AST 改写纪律）把
//! `Expr::BinaryOp` 上的 PG JSON 操作符改写为对应 UDF 调用：
//!
//! | 操作符 | UDF |
//! |---|---|
//! | `->`  | `json_get` |
//! | `->>` | `json_get_text` |
//! | `#>`  | `json_path_get` |
//! | `#>>` | `json_path_get_text` |
//! | `@>`  | `json_contains`（左 @> 右） |
//! | `<@`  | `json_contains`（右 @> 左，因 `a <@ b` ≡ `b @> a`） |
//!
//! 改写后 `stmt.to_string()` 重生成文本——DSQP 直译路径消费 AST、DF 兜底消费
//! 文本，只改其一 = 两条路径看到不同的语句（同 G-19 PIVOT 纪律）。
//!
//! 解析可达性（已查 sqlparser 0.62 源码确认）：`PksDialect` 以 `PostgreSqlDialect`
//! 为基座，六个操作符在 `parse_operator` 中无条件映射为对应 `BinaryOperator`
//! （`parser/mod.rs:3805-3810`），故均可在 PKS 解析。

use sqlparser::ast::{
    AccessExpr, BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArgumentList, FunctionArguments, Ident, ObjectName, ObjectNamePart, SelectItem,
    SetExpr, Statement, Subscript, TableAlias, TableFactor, TableWithJoins, TypedString, Value,
    Visit, Visitor, VisitorMut, WildcardAdditionalOptions,
};
use std::cell::Cell;
use std::ops::ControlFlow;

/// 是否为需改写的 JSON 操作符（含批 D 的 @? / @@）。
fn is_json_op(op: &BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Arrow
            | BinaryOperator::LongArrow
            | BinaryOperator::HashArrow
            | BinaryOperator::HashLongArrow
            | BinaryOperator::HashMinus
            | BinaryOperator::AtArrow
            | BinaryOperator::ArrowAt
            | BinaryOperator::AtQuestion
            | BinaryOperator::AtAt
            | BinaryOperator::Question
            | BinaryOperator::QuestionPipe
            | BinaryOperator::QuestionAnd
    )
}

/// `jsonb 'x'` TypedString 剥壳判定（plan63 批 D）：JSON 家族前缀字面量 →
/// 裸字符串（`JSONB '{"a": 1}'` DF planner 落 "Unsupported SQL type JSONB"，
/// 71+9 条指纹面）。返回 Some(裸字符串 Expr)。
fn strip_json_typed_string(expr: &Expr) -> Option<Expr> {
    match expr {
        Expr::TypedString(ts @ TypedString { data_type, .. })
            if json_family_data_type(data_type) =>
        {
            let TypedString { value, .. } = ts;
            Some(Expr::Value(value.clone()))
        }
        _ => None,
    }
}

/// JSON 家族 DataType 判定（与 json_family_cast 同一白名单）。
fn json_family_data_type(dt: &sqlparser::ast::DataType) -> bool {
    match dt {
        sqlparser::ast::DataType::JSON | sqlparser::ast::DataType::JSONB => true,
        sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
            matches!(parts.as_slice(), [ObjectNamePart::Identifier(id)] if is_json_family_cast(&id.value))
        }
        _ => false,
    }
}

/// 是否为 JSON 家族 cast 目标类型（plan62 F-01：`::jsonb`/`::json`/
/// `::jsonpath`/`::tsvector` 等 Custom 类型在 DF convert_data_type 炸
/// "Unsupported SQL type"——373 条 pgregress 指纹面。JSON 文本即本引擎存储
/// 终态，cast 剥除为恒等语义；jsonpath/tsvector 无存储映射，cast 后仍会被
/// 函数面诚实拒绝（jsonpath 族维持拒绝面，仅消除类型炸点噪音）。plan68
/// 跟簇：regnamespace 入名单（`pg_my_temp_schema()::regnamespace::text`，
/// json.slt:297 pg_stats 锚——剥 cast 消类型炸点，oid 引用文本承载）。
/// plan71（BATCH-144 P0）：range 谓词运算符判别——构造器调用 / 界函数 /
/// 谓词函数结果 / `::range` cast / range 文本字面量（`[a,b)` 形态，用于
/// `nr @> '[1,2)'` 形态的右侧裸字面量）。json 侧优先：cast 到 json 家族
/// 或 json 函数结果不算 range。
fn is_range_ish_expr(e: &Expr) -> bool {
    match e {
        Expr::Function(f) => {
            let n = f.name.to_string().to_ascii_lowercase();
            n.ends_with("range") && n != "range"
                || matches!(
                    n.as_str(),
                    "lower" | "upper" | "lower_inc" | "upper_inc" | "isempty"
                        | "range_contains" | "range_contained_by" | "range_overlaps"
                        | "range_merge" | "range_adjacent" | "range_minus" | "range_intersect"
                )
        }
        Expr::Cast { data_type, .. } => is_range_family_type(data_type),
        Expr::Value(v) => match &v.value {
            sqlparser::ast::Value::SingleQuotedString(s) => range_literal_shape(s),
            _ => false,
        },
        _ => false,
    }
}

/// range 文本形态粗判（`[a,b)` / `(a,b]` / `empty`——宽松，误判代价仅是
/// 走 range 谓词 UDF 后报错，可接受；严格解析在 UDF 内）。
fn range_literal_shape(s: &str) -> bool {
    let t = s.trim();
    t.eq_ignore_ascii_case("empty")
        || (t.len() >= 3
            && matches!(t.as_bytes()[0], b'[' | b'(')
            && matches!(t.as_bytes()[t.len() - 1], b']' | b')')
            && t.contains(','))
}

/// plan70 第十刀：SIMILAR TO 模式 → POSIX 正则转译（SQL 标准）。/// `%`→`.*`、`_`→`.`；正则元字符（`. * + ? ( ) [ ] { } | ^ $ \`）与
/// 转换出的通配都会与字面冲突的按序处理——先转义元字符再替换通配（用
/// \x01/\x02 内部占位防二次转义）；`[...]` 字符类整段直通（SIMILAR TO
/// 允许 POSIX 类与枚举，类内 `_`/`%` 按 PG 文档也是通配——类内同样替换）。
/// 全串锚定 `^…$`。
fn similar_to_regex(pat: &str) -> String {
    let mut out = String::with_capacity(pat.len() + 8);
    out.push('^');
    let mut chars = pat.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '%' => out.push_str(".*"),
            '_' => out.push('.'),
            '[' => {
                // 字符类直通透传（含 POSIX [[:digit:]] 与枚举/区间），
                // 直到未转义的 ']'（首字符 ']' 是字面）
                out.push('[');
                let mut first = true;
                for cc in chars.by_ref() {
                    out.push(cc);
                    if cc == ']' && !first {
                        break;
                    }
                    if cc != '^' || !first {
                        first = false;
                    }
                }
            }
            // 正则元字符转义（'%'/'_' 已在上方消费，不会到这）
            '.' | '*' | '+' | '?' | '(' | ')' | '{' | '}' | '|' | '^' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out.push('$');
    out
}

/// 字符串字面量提取（SingleQuotedString）。
fn literal_string(e: &Expr) -> Option<String> {
    match e {
        Expr::Value(v) => match &v.value {
            sqlparser::ast::Value::SingleQuotedString(s) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn is_json_family_cast(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "json" | "jsonb" | "jsonpath" | "tsvector" | "tsquery" | "regnamespace"
    )
}

/// plan71（BATCH-144 P0）：range/multirange 家族 DataType 判定（`*range`/
/// `*multirange` 后缀 Custom 名——与 type_map 的 DDL 路径同口径）。
fn is_range_family_type(dt: &sqlparser::ast::DataType) -> bool {
    match dt {
        sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
            matches!(parts.as_slice(), [ObjectNamePart::Identifier(id)] if {
                let n = id.value.to_ascii_lowercase();
                // plan71 零查询解锁⑮：白名单扩容——range/multirange 之外，
                // 文本承载的 registry/网络/几何/杂项类型族一并恒等剥壳
                //（`'pg_class'::regclass`→'pg_class'；pg_catalog 里 oid 列
                // 本就是名字文本，剥壳后比对语义正确。Unsupported SQL type
                // 330 条主簇：regclass72/regtype35/money35/cidr24/regproc21
                // /name14/pg_lsn14/oid12/box11/macaddr8/point6…full19 实锚）。
                n.ends_with("range") || n.ends_with("multirange")
                    || matches!(
                        n.as_str(),
                        "regclass" | "regtype" | "regproc" | "regnamespace" | "regrole"
                            | "oid" | "name" | "xid" | "xid8" | "cid" | "tid" | "refcursor"
                            | "money" | "cidr" | "inet" | "macaddr" | "macaddr8"
                            | "pg_lsn" | "aclitem"
                            | "box" | "point" | "lseg" | "line" | "circle"
                            | "polygon" | "path"
                    )
            })
        }
        _ => false,
    }
}

/// Cast 目标是否为 JSON 家族类型（真实变体 JSON/JSONB + Custom 形态
/// jsonpath/tsvector）。
fn json_family_cast(expr: &Expr) -> bool {
    match expr {
        Expr::Cast { data_type, .. } => match data_type {
            // sqlparser 0.62 JSON/JSONB 是真实 DataType 变体（data_type.rs:393/395）
            sqlparser::ast::DataType::JSON
            | sqlparser::ast::DataType::JSONB => true,
            sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
                matches!(parts.as_slice(), [ObjectNamePart::Identifier(id)] if is_json_family_cast(&id.value))
            }
            _ => false,
        },
        _ => false,
    }
}

/// 整数类型目标（PG 的 `int2`/`int4`/`int8` 在 sqlparser 里是 Custom 名，
/// 不是原生 SmallInt/Int/BigInt 变体）。
fn is_int_data_type(dt: &sqlparser::ast::DataType) -> bool {
    match dt {
        // sqlparser 0.62：PG 的 `int2/int4/int8` 是**专属变体**
        // （data_type.rs:178/202/…），不是 Custom 名——漏掉这族会让
        // `'12345.05'::jsonb::int2` 的浮点中转永不触发。
        sqlparser::ast::DataType::Int(_)
        | sqlparser::ast::DataType::Integer(_)
        | sqlparser::ast::DataType::SmallInt(_)
        | sqlparser::ast::DataType::BigInt(_)
        | sqlparser::ast::DataType::Int2(_)
        | sqlparser::ast::DataType::Int4(_)
        | sqlparser::ast::DataType::Int8(_) => true,
        sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
            matches!(parts.as_slice(), [ObjectNamePart::Identifier(id)]
                if matches!(id.value.to_ascii_lowercase().as_str(),
                    "int2" | "int4" | "int8" | "smallint" | "integer" | "bigint"))
        }
        _ => false,
    }
}

/// **jsonb → 整数** cast（plan65 S17）：`<json 值>::intN`。
///
/// PG 语义是先把 jsonb numeric 取数值再按整数**截断**小数
/// （`'12345.05'::jsonb::int2` → `12345`，jsonb.slt:4499 实锚）。本层把
/// `::jsonb` 剥除后裸串直转整数，Arrow 拒带小数点的字符串
/// （`Cannot cast string '12345.05' to value of Int16`，6 条指纹）。
/// 内层是否已确定是 **JSON 值**：json 家族 cast，或批 J 由 `::jsonb`
/// 脱壳而来 的 `jsonb_normalize(…)` 调用（字面量 cast 走该形态，
/// 见 :1226）。
fn inner_is_json_value(inner: &Expr) -> bool {
    if json_family_cast(inner) {
        return true;
    }
    matches!(inner, Expr::Function(f)
        if matches!(f.name.0.as_slice(), [ObjectNamePart::Identifier(id)]
            if matches!(id.value.to_ascii_lowercase().as_str(), "jsonb_normalize" | "json_normalize")))
}

fn is_json_int_cast_expr(expr: &Expr) -> bool {
    matches!(expr, Expr::Cast { expr: inner, data_type, .. }
        if is_int_data_type(data_type) && inner_is_json_value(inner))
}

/// jsonpath 五函数名单（plan63 批 C）：命名参数需剥壳为位置参数。
const JSONPATH_FNS: [&str; 5] = [
    "jsonb_path_query",
    "jsonb_path_query_array",
    "jsonb_path_query_first",
    "jsonb_path_exists",
    "jsonb_path_match",
];

/// 是否为 jsonpath 函数调用。
fn is_jsonpath_fn(name: &ObjectName) -> bool {
    matches!(
        name.0.as_slice(),
        [ObjectNamePart::Identifier(id)]
            if JSONPATH_FNS
                .iter()
                .any(|f| id.value.eq_ignore_ascii_case(f))
    )
}

/// populate/to_record 族名单（plan65 S5）。
const RECORD_FNS: [&str; 8] = [
    "json_populate_record",
    "jsonb_populate_record",
    "json_to_record",
    "jsonb_to_record",
    "json_populate_recordset",
    "jsonb_populate_recordset",
    "json_to_recordset",
    "jsonb_to_recordset",
];

fn is_record_family_fn(name: &ObjectName) -> bool {
    matches!(
        name.0.as_slice(),
        [ObjectNamePart::Identifier(id)]
            if RECORD_FNS
                .iter()
                .any(|f| id.value.eq_ignore_ascii_case(f))
    )
}

/// jsonb 下标（plan65 S8）：`expr[sub]` 的表达式根是否已确定是 JSON 值
/// （cast 到 json/jsonb，或 json 族函数结果）。列引用无类型信息——文本键
/// 下标不依赖它（见 `rewrite_compound_field_access`），整数下标才需要。
fn is_jsonish_expr(e: &Expr) -> bool {
    match e {
        Expr::Cast { .. } => json_family_cast(e),
        // 括号包裹：`('…'::jsonb)[0]` 的 root 可能是 Nested(Cast)。
        Expr::Nested(inner) => is_jsonish_expr(inner),
        Expr::Function(f) => matches!(
            f.name.0.as_slice(),
            [ObjectNamePart::Identifier(id)] if id.value.to_ascii_lowercase().starts_with("json")
        ),
        _ => false,
    }
}

/// plan65 S25-B3：比较两侧是否该走 jsonb 结构化比较 UDF。
/// ①任一侧 jsonish（cast/函数，既有判据）；②一侧裸列引用 + 另一侧 JSON
/// 形裸字面量（`{`/`[` 开头——PG unknown 字面量按 jsonb 推断；全语料普查
/// 无 text 列与 JSON 形字面量比较的第二形态）。裸字符串**非** JSON 形不碰
/// （普通 text 比较）。
fn json_cmp_rewrite(left: &Expr, right: &Expr) -> bool {
    if is_jsonish_expr(left) || is_jsonish_expr(right) {
        return true;
    }
    fn bare_column(e: &Expr) -> bool {
        matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_))
    }
    fn json_shaped_string(e: &Expr) -> bool {
        matches!(
            e,
            Expr::Value(v)
                if matches!(
                    &v.value,
                    Value::SingleQuotedString(s)
                        if s.trim_start().starts_with('{') || s.trim_start().starts_with('[')
                )
        )
    }
    (bare_column(left) && json_shaped_string(right))
        || (bare_column(right) && json_shaped_string(left))
}

/// 下标是否为字符串字面量（`col['key']`，jsonb 语义键；数组不该这么写）。
fn is_text_key_index(index: &Expr) -> bool {
    matches!(
        index,
        Expr::Value(v) if matches!(&v.value, Value::SingleQuotedString(_))
    )
}

/// BATCH-123：双裸标识符下标（`test_json[id]`，root 与下标都是列引用）。
/// PKS 无 map 类型、且 PG 数组下标语法要求整数——`col1[col2]` 两边都是
/// 标识符时只可能是 jsonb 键语义（jsonb.slt:4310/:4316 实锚；全语料仅此
/// 一种形态，无误伤面）。DF 对裸列+列下标落 array_element(Utf8) 报错。
fn is_ident_key_index(root: &Expr, index: &Expr) -> bool {
    matches!(root, Expr::Identifier(_)) && matches!(index, Expr::Identifier(_))
}

/// `root[sub]` / 链式 `root[sub1][sub2]` → 逐级 `jsonb_subscript_get(root, sub)`。
///
/// 触发条件（plan65 S8）：文本键下标**总是**改写（PKS 无 map 类型，`x['k']`
/// 只可能是 jsonb 语义）；整数下标仅当当前根已是 JSON 值（cast/函数）——
/// 普通数组 `arr[1]` 保持原样交给 DF array_element。切片/点访问不归本改写
/// （jsonb 切片在 PG 里本就是错，点访问是结构体取字段）。
fn rewrite_compound_field_access(replaced: &Expr) -> Option<Expr> {
    let Expr::CompoundFieldAccess { root, access_chain } = replaced else {
        return None;
    };
    if access_chain.is_empty() {
        return None;
    }
    let mut cur = (**root).clone();
    for (i, acc) in access_chain.iter().enumerate() {
        let AccessExpr::Subscript(Subscript::Index { index }) = acc else {
            return None;
        };
        // BATCH-123：首级双裸标识符（`test_json[id]`）也是 jsonb 键语义
        // （is_ident_key_index 注）；链式后级 root 已是 JSON 调用，走原有判据。
        let hit = if i == 0 && is_ident_key_index(&cur, index) {
            true
        } else {
            is_text_key_index(index) || is_jsonish_expr(&cur)
        };
        if !hit {
            return None;
        }
        cur = json_call("jsonb_subscript_get", vec![cur, index.clone()]);
    }
    Some(cur)
}

/// record 族实参内的自定义类型 cast 递归剥除（`NULL::jpop` → `NULL`、
/// `row(…)::jpop` → `row(…)`）。已知类型（int/text/json 等 sqlparser
/// 原生变体）不动——剥的是 Custom 形态（语料自定义名），错剥面最小。
/// 返回是否发生剥除。
fn strip_custom_casts_expr(expr: &mut Expr) -> bool {
    match expr {
        Expr::Cast { expr: inner, data_type, .. } => {
            if matches!(data_type, sqlparser::ast::DataType::Custom(_, _)) {
                // 占位 = 内层恒有内容可移出；瞬间被 mem::swap 出的真实表达式覆盖
                let placeholder = Expr::Identifier(Ident::new("__pks_strip"));
                let taken = std::mem::replace(&mut **inner, placeholder);
                *expr = taken;
                // 剥出的内层可能再含 cast（row(x)::t1::t2 罕见但无害再走一层）
                strip_custom_casts_expr(expr);
                true
            } else {
                strip_custom_casts_expr(inner)
            }
        }
        Expr::Function(inner_f) => {
            if let FunctionArguments::List(list) = &mut inner_f.args {
                return strip_arg_list(&mut list.args);
            }
            false
        }
        _ => false,
    }
}

fn strip_arg_list(args: &mut [FunctionArg]) -> bool {
    let mut changed = false;
    for a in args {
        if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a {
            changed |= strip_custom_casts_expr(e);
        }
    }
    changed
}

fn strip_custom_casts_in_args(f: &mut Function) -> bool {
    if let FunctionArguments::List(list) = &mut f.args {
        return strip_arg_list(&mut list.args);
    }
    false
}

/// FROM 表函数形态同款剥除：`SELECT * FROM json_populate_record(NULL::jpop, …)`
/// 的自定义类型 cast 在 TableFactor 的实参里，表达式 visitor 的
/// `Expr::Function` 分支覆盖不到（sqlparser 按 TableFactor::Table{args} 建模）。
///
/// plan65 S6a：同时注入**列名提示**（`__pks_cols:a,b,c` 字面量实参）——
/// UDTF 据此建多列 schema，`SELECT ia FROM json_populate_record(NULL::jsrec, …)`
/// 的字段选择才可达。列名来源：①`AS x(a int, b text)` 别名列清单；
/// ②首参 cast 的复合类型名 → 进程级字段表镜像（domains.rs）。
fn rewrite_record_table_factor(tf: &mut TableFactor) -> bool {
    match tf {
        TableFactor::Table { name, alias, args: Some(targs), .. }
            if is_record_family_fn(name) =>
        {
            record_factor_impl(alias, &mut targs.args)
        }
        TableFactor::Function { name, args, alias, .. } if is_record_family_fn(name) => {
            record_factor_impl(alias, args)
        }
        _ => false,
    }
}

fn record_factor_impl(alias: &Option<TableAlias>, args: &mut Vec<FunctionArg>) -> bool {
    let type_name = first_custom_cast_type(args);
    let mut changed = strip_arg_list(args);
    let mut cols: Option<Vec<String>> = None;
    // plan65 S16：复合类型字段表带 PG 类型文本（`__pks_cols2:` 提示，UDTF
    // 按型渲染列值——int[] 族 JSON→PG 数组文本、json/jsonb/text 分型）。
    let mut typed: Option<Vec<(String, String)>> = None;
    if let Some(a) = alias {
        if !a.columns.is_empty() {
            cols = Some(a.columns.iter().map(|c| c.name.value.clone()).collect());
            // plan65 S22：`AS x(ia _int4, out json)` 的**声明列型**也进提示——
            // json[b]_to_record(set) 族没有复合类型名可查，列型只在别名清单里，
            // 丢型即退回 Utf8 文本承载（json.slt:1793/1834、jsonb.slt:2113/2154
            // 族 20 条实锚）。任一列缺型（`AS (a,b,c)` 纯名字清单）则整表不编型，
            // 维持 S6a 的 `__pks_cols:` 名清单口径。
            let declared: Option<Vec<(String, String)>> = a
                .columns
                .iter()
                .map(|c| {
                    c.data_type
                        .as_ref()
                        .map(|dt| (c.name.value.clone(), pg_type_text(dt)))
                })
                .collect();
            typed = declared;
        }
    }
    if cols.is_none() {
        if let Some(t) = type_name {
            let attrs = super::domains::mirrored_composite_fields(&t);
            if let Some(attrs) = attrs {
                typed = Some(
                    attrs
                        .into_iter()
                        .map(|(n, dt)| (n, pg_type_text(&dt)))
                        .collect(),
                );
                cols = typed.as_ref().map(|v| v.iter().map(|(n, _)| n.clone()).collect());
            }
        }
    }
    if let Some(cols) = cols {
        if !cols.is_empty() {
            let hint = match typed {
                Some(t) => cols2_hint_literal(&t),
                None => cols_hint_literal(&cols),
            };
            args.insert(0, FunctionArg::Unnamed(FunctionArgExpr::Expr(hint)));
            changed = true;
        }
    }
    changed
}

/// plan65 S16：sqlparser DataType → PG 类型文本（复合字段表的形态域；
/// 实现在 pks-datafusion 侧——pks-sql-compat 的 datafusion-integration
/// feature 不含 sqlparser 依赖）。
///
/// plan65 S21：命中**复合类型**字段表镜像时编出 `jpop(a:text,b:int4,c:timestamp)`
/// 形态（渲染层据此出 PG record 元组文本，见 json_populate_render
/// `composite_fields`）；`D::Array` 的元素与 `D::Custom` 的字段都递归，
/// 深度护栏防字段表自引用（PG 禁自引用类型，护栏针对镜像串名/异常定义）。
fn pg_type_text(dt: &sqlparser::ast::DataType) -> String {
    pg_type_text_depth(dt, 0)
}

const PG_TYPE_TEXT_MAX_DEPTH: usize = 4;

fn pg_type_text_depth(dt: &sqlparser::ast::DataType, depth: usize) -> String {
    use sqlparser::ast::DataType as D;
    match dt {
        // plan65 S22：sqlparser 0.62 对 PG int 别名有**独立变体**
        // （Int2/Int4/Int8/Integer/Float4/Float8），不编则落 `_ => text`
        // 兜底——`AS x(ia2 int4[][])` 声明列退 text[][]，二维数组按
        // jsonb 口径渲染（json.slt:1819 / jsonb.slt:2139 实锚）。
        D::Int(_) | D::Int4(_) | D::Integer(_) => "int4".into(),
        D::BigInt(_) | D::Int8(_) => "int8".into(),
        D::SmallInt(_) | D::Int2(_) => "int2".into(),
        D::Float(_) | D::Double(_) | D::DoublePrecision | D::Real | D::Float8 | D::Float64 => {
            "float8".into()
        }
        D::Float4 | D::Float32 => "float4".into(),
        D::Boolean | D::Bool => "bool".into(),
        D::Text => "text".into(),
        D::Varchar(_) => "varchar".into(),
        D::Char(n) => match n {
            Some(cl) => format!("bpchar({cl})"),
            None => "bpchar".into(),
        },
        D::JSON => "json".into(),
        D::JSONB => "jsonb".into(),
        D::Timestamp(_, tz) => {
            if matches!(tz, sqlparser::ast::TimezoneInfo::Tz) {
                "timestamptz".into()
            } else {
                "timestamp".into()
            }
        }
        // plan65 S22：sqlparser 把 `int4[][]` 建模为嵌套
        // `Array(SquareBracket(Array(SquareBracket(Int))))`——每层 `[...]`
        // 一层 Array。此前只编一层 `[]`，声明维度被降维
        // （`int4[][]` → `int4[]`），`{{{1},{2},{3}}}` 三维语料按二维渲染
        // 且元素退 jsonb 口径（json.slt:1819 / jsonb.slt:2139 实锚）。
        // 数 `LBracket` 层数（SquareBracket 层），元素型只编一次。
        D::Array(elem) => {
            fn bracket_layers(dt: &sqlparser::ast::DataType) -> (usize, &sqlparser::ast::DataType) {
                let mut layers = 0usize;
                let mut cur = dt;
                while let sqlparser::ast::DataType::Array(elem) = cur {
                    match elem {
                        sqlparser::ast::ArrayElemTypeDef::SquareBracket(inner, _) => {
                            layers += 1;
                            cur = inner;
                        }
                        sqlparser::ast::ArrayElemTypeDef::AngleBracket(inner)
                        | sqlparser::ast::ArrayElemTypeDef::Parenthesis(inner) => {
                            layers += 1;
                            cur = inner;
                        }
                        sqlparser::ast::ArrayElemTypeDef::None => {
                            return (layers, cur);
                        }
                    }
                }
                (layers, cur)
            }
            let (layers, base) = bracket_layers(dt);
            if layers == 0 {
                "text[]".into()
            } else {
                format!("{}{}", pg_type_text_depth(base, depth), "[]".repeat(layers))
            }
        },
        // 域类型列（js_int_array_1d 等）：先查域基型镜像（CREATE DOMAIN
        // 落账，plan65 S16）；再查复合字段表镜像（CREATE TYPE … AS，
        // plan65 S21）；两者未命中（其他库/未定义）按 Custom 名透传，
        // UDTF 端按未知型兜底文本承载。
        D::Custom(name, _) => {
            let bare = name
                .0
                .last()
                .map(|p| match p {
                    sqlparser::ast::ObjectNamePart::Identifier(i) => i.value.clone(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            if let Some(base) = super::domains::mirrored_domain_base(&bare) {
                return pg_type_text_depth(&base, depth);
            }
            if depth < PG_TYPE_TEXT_MAX_DEPTH {
                if let Some(attrs) = super::domains::mirrored_composite_fields(&bare) {
                    let fields: Vec<String> = attrs
                        .into_iter()
                        .map(|(n, dt)| format!("{}:{}", n, pg_type_text_depth(&dt, depth + 1)))
                        .collect();
                    return format!("{}({})", bare, fields.join(","));
                }
            }
            bare
        }
        _ => "text".into(),
    }
}

/// plan65 S6a：schema 提示字面量前缀（UDTF `split` 识别，不出现在 PG 语法面）。
const COLS_HINT_PREFIX: &str = "__pks_cols:";
/// plan65 S16：带类型提示前缀（`__pks_cols2:` + JSON `[[名,类型],…]`）。
const COLS2_HINT_PREFIX: &str = "__pks_cols2:";

fn cols_hint_literal(cols: &[String]) -> Expr {
    Expr::Value(
        Value::SingleQuotedString(format!("{COLS_HINT_PREFIX}{}", cols.join(","))).into(),
    )
}

fn cols2_hint_literal(cols: &[(String, String)]) -> Expr {
    let payload = crate::sql_compat::json_populate_render::encode_cols2(
        &cols
            .iter()
            .map(|(n, t)| crate::sql_compat::json_populate_render::ColSpec {
                name: n.clone(),
                pg_type: t.clone(),
            })
            .collect::<Vec<_>>(),
    );
    Expr::Value(
        Value::SingleQuotedString(format!("{COLS2_HINT_PREFIX}{payload}")).into(),
    )
}

/// 剥 cast 前读首参的自定义类型名（`NULL::jsrec` / `row(...)::jpop`）。
fn first_custom_cast_type(args: &[FunctionArg]) -> Option<String> {
    for a in args {
        if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a {
            if let Expr::Cast {
                data_type: sqlparser::ast::DataType::Custom(name, _),
                ..
            } = e
            {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// `Custom(复合名)` → 裸类型名（域基型链解析用：`create domain
/// j_ordered_pair as j_unordered_pair` 的基型是 `Custom("j_unordered_pair")`，
/// 字段表镜像按裸名建键）。非 Custom 型返回 None。
fn custom_composite_bare(dt: &sqlparser::ast::DataType) -> Option<String> {
    if let sqlparser::ast::DataType::Custom(name, _) = dt {
        return name.0.last().map(|p| match p {
            sqlparser::ast::ObjectNamePart::Identifier(i) => i.value.clone(),
            _ => String::new(),
        });
    }
    None
}

/// 调用是否含命名参数（`silent => true` / `vars => '...'`）。
fn has_named_jsonpath_arg(f: &Function) -> bool {
    let FunctionArguments::List(list) = &f.args else {
        return false;
    };
    list.args.iter().any(|a| {
        matches!(
            a,
            FunctionArg::Named { .. } | FunctionArg::ExprNamed { .. }
        )
    })
}

/// 命名参数剥壳为位置参数（plan63 批 C）：`jsonb_path_*(target, path,
/// silent => true)` → `jsonb_path_*(target, path, true)`。
///
/// 必须转写层剥壳的理由：DF55 的 `resolve_function_arguments` 只支持
/// **连续**可选参——参数表 [target, path, vars, silent] 下只给
/// `silent =>`（跳过 vars）会落 `Missing required parameter 'vars'`
/// （datafusion-expr-55 `arguments.rs:171`）。剥壳后 UDF 侧按值类型判别
/// 第 3 参（Boolean → silent、Utf8 → vars；handoff 决策 8）。
/// 返回是否发生改动。
fn strip_jsonpath_named_args(f: &mut Function) -> bool {
    // 第一趟探测：不认识的参数形态整体不动（零风险早退）。
    let FunctionArguments::List(list) = &f.args else {
        return false;
    };
    let mut changed = false;
    for arg in &list.args {
        match arg {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(_)) => {}
            FunctionArg::Named {
                arg: FunctionArgExpr::Expr(_),
                ..
            }
            | FunctionArg::ExprNamed {
                arg: FunctionArgExpr::Expr(_),
                ..
            } => changed = true,
            _ => return false,
        }
    }
    if !changed {
        return false;
    }
    // 第二趟搬迁：位置参保留在前；vars / silent 按 PG 签名序追加。
    let FunctionArguments::List(list) = &mut f.args else {
        unreachable!("第一趟已确认 List");
    };
    let old = std::mem::take(&mut list.args);
    let mut positional: Vec<Expr> = Vec::new();
    let mut vars: Option<Expr> = None;
    let mut silent: Option<Expr> = None;
    for arg in old {
        match arg {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => positional.push(e),
            FunctionArg::Named {
                name,
                arg: FunctionArgExpr::Expr(e),
                ..
            }
            | FunctionArg::ExprNamed {
                name: Expr::Identifier(name),
                arg: FunctionArgExpr::Expr(e),
                ..
            } => {
                if name.value.eq_ignore_ascii_case("vars") {
                    vars = Some(e);
                } else if name.value.eq_ignore_ascii_case("silent") {
                    silent = Some(e);
                } else {
                    positional.push(e);
                }
            }
            _ => unreachable!("第一趟已排除混合形态"),
        }
    }
    let mut out: Vec<FunctionArg> = positional
        .into_iter()
        .map(|e| FunctionArg::Unnamed(FunctionArgExpr::Expr(e)))
        .collect();
    if let Some(v) = vars {
        out.push(FunctionArg::Unnamed(FunctionArgExpr::Expr(v)));
    }
    if let Some(s) = silent {
        out.push(FunctionArg::Unnamed(FunctionArgExpr::Expr(s)));
    }
    list.args = out;
    true
}

/// SRF 改写名单（裸 `SELECT f(...)` → `SELECT * FROM f(...)`）：
/// - `jsonb_path_query(_tz)`（批 C）：PG set-returning，投影多行。
/// - `jsonb_array_elements(_text)` / `json_array_elements(_text)`（批 I-③）：
///   裸值 SRF，SELECT 投影多行。
/// ⚠️ each 族（`json_each`/`jsonb_each`/`json_each_text`/`jsonb_each_text`）
/// **不入**名单。PG 里它们是 set-returning，但裸 `SELECT jsonb_each(...)`
/// 的期望是**单个复合列** `(f1,"[1, 2, 3]")`，而 `SELECT * FROM jsonb_each(...)`
/// 才是双列——二者期望形态不同。曾尝试把裸调用归一为 `SELECT * FROM`（跑批
/// 实测：3 条从 `Invalid function` 变 mismatch，**净通过数 0**），产出的是
/// 形状错误的数据；按「诚实拒绝优于错误数据」纪律已回退。正解是注册返回
/// 复合文本的标量 UDF（jsonb 面可行，json 面受源文本保真缺口阻塞）。
fn is_srf_jsonpath_fn(name: &ObjectName) -> bool {
    matches!(
        name.0.as_slice(),
        [ObjectNamePart::Identifier(id)]
            if id.value.eq_ignore_ascii_case("jsonb_path_query")
                || id.value.eq_ignore_ascii_case("jsonb_path_query_tz")
                || id.value.eq_ignore_ascii_case("jsonb_array_elements")
                || id.value.eq_ignore_ascii_case("jsonb_array_elements_text")
                || id.value.eq_ignore_ascii_case("json_array_elements")
                || id.value.eq_ignore_ascii_case("json_array_elements_text")
    )
}

/// SELECT 投影恰为单个 `f(...)`（可带 `AS alias`）且无 FROM（plan63 批 C，
/// 扩 each 族）？命中 → `rewrite_jsonpath_srf` 归一为 `SELECT * FROM f(...)`，
/// 由 UDTF 表函数展开多行（PG SRF 语义；`:329`/`:577`/`:1184` 族多行块；
/// json.slt:656 / jsonb.slt:741,748 裸 each 族由此落 FROM 双列）。
fn needs_jsonpath_srf_rewrite(stmt: &Statement) -> bool {
    let Statement::Query(q) = stmt else {
        return false;
    };
    let SetExpr::Select(sel) = q.body.as_ref() else {
        return false;
    };
    if !sel.from.is_empty() {
        return false;
    }
    let Some(f) = single_proj_function(&sel.projection) else {
        return false;
    };
    is_srf_jsonpath_fn(&f.name)
}

/// 投影单表达式/别名表达式是单个函数调用？
fn single_proj_function(proj: &[SelectItem]) -> Option<&Function> {
    match proj {
        [SelectItem::UnnamedExpr(Expr::Function(f))] => Some(f),
        [SelectItem::ExprWithAlias {
            expr: Expr::Function(f),
            ..
        }] => Some(f),
        _ => None,
    }
}

/// `SELECT f(a, b, ...) [AS q]` → `SELECT * FROM f(a, b, ...) [AS q]`。
/// 必须在命名参数剥壳**之后**执行（同一次改写内按序调用）。返回是否发生改动。
fn rewrite_jsonpath_srf(stmt: &mut Statement) -> bool {
    if !needs_jsonpath_srf_rewrite(stmt) {
        return false;
    }
    let Statement::Query(q) = stmt else {
        unreachable!()
    };
    let SetExpr::Select(sel) = q.body.as_mut() else {
        unreachable!()
    };
    // 提取函数名/参数/别名，随后立即释放对 projection 的不可变借用。
    let (name, args, alias) = match sel.projection.as_slice() {
        [SelectItem::UnnamedExpr(Expr::Function(f))] => {
            let name = f.name.clone();
            let args = match &f.args {
                FunctionArguments::List(list) => list.args.clone(),
                _ => return false,
            };
            (name, args, None)
        }
        [SelectItem::ExprWithAlias {
            expr: Expr::Function(f),
            alias,
        }] => {
            let name = f.name.clone();
            let args = match &f.args {
                FunctionArguments::List(list) => list.args.clone(),
                _ => return false,
            };
            (
                name,
                args,
                Some(TableAlias {
                    explicit: true,
                    name: alias.clone(),
                    columns: vec![],
                    at: None,
                }),
            )
        }
        _ => return false,
    };
    sel.projection = vec![SelectItem::Wildcard(WildcardAdditionalOptions::default())];
    sel.from = vec![TableWithJoins {
        relation: TableFactor::Function {
            lateral: false,
            name,
            args,
            with_ordinality: false,
            alias,
        },
        joins: vec![],
    }];
    true
}

/// plan65 S22：populate/record 族**投影形态**的行输出改写。
///
/// `SELECT json_populate_record(base, doc)` PG 返回复合行 → 期望元组文本
/// `(0,1)`；标量 passthrough UDF 只会吐文档文本（s22a 台账 14 条 mm）。
/// 改写为 `SELECT row_output [AS alias] FROM f(<rowout 标记>, <cols2 提示>,
/// …原实参)`：UDTF 走已有 typed 链建多列，再折成单列元组文本
/// （`rowout_table`）。字段表来源按序：
/// ① 首参 cast 的类型名 → 复合字段表镜像（`jsrec`/`jpop` 直接命中）；
///   ② 域名 → 基型 `Custom(复合名)` → 字段表（`j_ordered_pair` →
///   `j_unordered_pair` → `(x int, y int)`）；③ 无类型名（裸 `row(1,2)`）
///   → 只注入 rowout 标记，UDTF 运行时按**基行 f1..fN**（型随基行值）
///   推 specs，文档按键覆盖、缺键留基行值（PG 匿名 record 语义）。
///   `null::record` 无基行亦无型名 → UDTF 诚实报错（PG 同报）。
///
/// 范围：投影恰为单个 populate/record 族调用（Unnamed/带别名）。FROM 形态
/// 已由 `record_factor_impl` 承担，不进本函数。**原查询带 FROM 一律不
/// 改写**——改写要把 UDTF 写进 `sel.from`，而表函数实参须常量、吃不
/// 了关联基行，覆盖原 FROM 必丢行数语义（`SELECT f(...) FROM t` 在 PG
/// 是每外层行一次调用）；留 passthrough 挂账（s22d 台账实证：
/// json.slt:1459 / jsonb.slt:2038 的
/// `json_populate_recordset(row(i,50), …) FROM (VALUES (1),(2)) v(i)`——
/// SRF 未按外行展开，预期 4 行得 2 行）。
/// 基行含非常量表达式（列引用/子查询/通配——如 `row(i,50)` 引用外层列
/// `i`，与上条同源）不改写——表函数实参必须常量（split_with_cols2
/// 契约），留 passthrough 挂账。
fn rewrite_record_projection(stmt: &mut Statement) -> bool {
    let Statement::Query(q) = stmt else {
        return false;
    };
    let SetExpr::Select(sel) = q.body.as_mut() else {
        return false;
    };
    // 原查询带 FROM：不改写（行数语义保不住，见函数文档）。
    if !sel.from.is_empty() {
        return false;
    }
    // 提取（克隆）投影里的目标函数——后续要改写 projection，先拿走数据。
    let target = match sel.projection.as_slice() {
        [SelectItem::UnnamedExpr(Expr::Function(f))] => Some((f.clone(), None)),
        [SelectItem::ExprWithAlias {
            expr: Expr::Function(f),
            alias,
        }] => Some((f.clone(), Some(alias.clone()))),
        _ => None,
    };
    let Some((f, proj_alias)) = target else {
        return false;
    };
    let Some(ObjectNamePart::Identifier(id)) = f.name.0.first() else {
        return false;
    };
    if !RECORD_FNS
        .iter()
        .any(|n| id.value.eq_ignore_ascii_case(n))
    {
        return false;
    }
    let FunctionArguments::List(list) = &f.args else {
        return false;
    };
    // 基行含非常量表达式 → 表函数语义装不下（LATERAL 挂账），不动。
    if list.args.iter().any(|a| {
        matches!(a, FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) if expr_has_column_ref(e))
    }) {
        return false;
    }
    // 字段表三级解析：① 类型名直接命中复合字段表镜像（jsrec/jpop，
    // CREATE TYPE … AS 落账）；② 域名 → 基型 `Custom(复合名)` → 字段表
    // （`j_ordered_pair` → `j_unordered_pair` → `(x int, y int)`）；
    // ③ 未命中 → 裸 rowout（UDTF 按文档键序 + 基行值推 specs）。
    // 注意：域基型不能走 `pg_type_text` 解——它把复合型展开成
    // `j_unordered_pair(x:int,y:int)` 文本，字段表按名查不到（首版实锤）。
    let type_name = first_custom_cast_type(&list.args);
    let cols2: Option<Vec<(String, String)>> = type_name
        .as_deref()
        .map(str::to_ascii_lowercase)
        .and_then(|t| {
            let attrs = if let Some(a) = super::domains::mirrored_composite_fields(&t) {
                Some(a)
            } else if let Some(base) = super::domains::mirrored_domain_base(&t) {
                custom_composite_bare(&base)
                    .and_then(|n| super::domains::mirrored_composite_fields(&n))
            } else {
                None
            };
            attrs.map(|attrs| {
                attrs
                    .into_iter()
                    .map(|(n, dt)| (n, pg_type_text(&dt)))
                    .collect::<Vec<_>>()
            })
        })
        .filter(|c| !c.is_empty());
    // 组新实参：[__pks_rowout:1, [__pks_cols2:…], …原实参（剥 cast 后）]。
    let mut args: Vec<FunctionArg> = vec![FunctionArg::Unnamed(FunctionArgExpr::Expr(
        Expr::Value(Value::SingleQuotedString("__pks_rowout:1".into()).into()),
    ))];
    if let Some(cols2) = &cols2 {
        args.push(FunctionArg::Unnamed(FunctionArgExpr::Expr(
            cols2_hint_literal(cols2),
        )));
    }
    args.extend(list.args.iter().cloned());
    // 剥自定义 cast（同 FROM 形态；UDTF 只认字面量/Struct）。
    let mut args_mut = args;
    strip_arg_list(&mut args_mut);
    let fname = f.name.clone();
    sel.projection = vec![match proj_alias {
        Some(alias) => SelectItem::ExprWithAlias {
            expr: Expr::Identifier(Ident::new("row_output")),
            alias,
        },
        None => SelectItem::UnnamedExpr(Expr::Identifier(Ident::new("row_output"))),
    }];
    sel.from = vec![TableWithJoins {
        relation: TableFactor::Function {
            lateral: false,
            name: fname,
            args: args_mut,
            with_ordinality: false,
            alias: None,
        },
        joins: vec![],
    }];
    true
}

/// plan65 S24a：each 族**投影形态**改写。裸 `SELECT json_each(doc)` PG 出
/// 单复合列 `(f1,"[1,2,3]")` 多行；直接归一 `SELECT * FROM` 出双列是形状
/// 错误（批 I-③ 实测净通过 0，见 `is_srf_jsonpath_fn` 警示注）。正解 =
/// FROM 形态 + `__pks_rowout:1` 提示（UDTF 出单列复合文本，
/// json.slt:656 / jsonb.slt:740 实锚；json 面源文本保真由 S20 raw_path_span
/// 解——批 I-③ 时的阻塞已不存在）。json/jsonb 四名全收。
fn rewrite_each_projection(stmt: &mut Statement) -> bool {
    let Statement::Query(q) = stmt else {
        return false;
    };
    let SetExpr::Select(sel) = q.body.as_mut() else {
        return false;
    };
    let target = match sel.projection.as_slice() {
        [SelectItem::UnnamedExpr(Expr::Function(f))] => Some(f.clone()),
        [SelectItem::ExprWithAlias {
            expr: Expr::Function(f),
            ..
        }] => Some(f.clone()),
        _ => None,
    };
    let Some(f) = target else {
        return false;
    };
    let Some(ObjectNamePart::Identifier(id)) = f.name.0.first() else {
        return false;
    };
    if !matches!(
        id.value.to_ascii_lowercase().as_str(),
        "json_each" | "jsonb_each" | "json_each_text" | "jsonb_each_text"
    ) {
        return false;
    }
    let FunctionArguments::List(list) = &f.args else {
        return false;
    };
    // 单参（文档）且非常量实参不改写（同 record 护栏）。
    if list.args.len() != 1
        || matches!(
            &list.args[0],
            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) if expr_has_column_ref(e)
        )
    {
        return false;
    }
    let fname = f.name.clone();
    let mut args_mut = list.args.clone();
    args_mut.insert(
        0,
        FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
            Value::SingleQuotedString("__pks_rowout:1".into()).into(),
        ))),
    );
    sel.projection = vec![SelectItem::UnnamedExpr(Expr::Identifier(Ident::new(
        "row_output",
    )))];
    sel.from = vec![TableWithJoins {
        relation: TableFactor::Function {
            lateral: false,
            name: fname,
            args: args_mut,
            with_ordinality: false,
            alias: None,
        },
        joins: vec![],
    }];
    true
}

/// plan65 S25-B3：`json[b]_object_keys` **投影/表达式面**改写——
/// `json_object_keys(expr)` → `unnest(jsonb_object_keys_arr(expr))`。
/// DF 55 裸 unnest 三形态全通（`probe_bare_unnest_and_object_keys` 实证：
/// 投影/FROM SRF/子查询计数各 2 行）；FROM 形态已有 UDTF 承载（批 I-③），
/// 仅当名字命中且**非 FROM TableFactor 语境**时在表达式位改写。覆盖三形态：
/// 裸投影（json.slt:517）/ 聚合子查询（json.slt:529）/ jsonb 双名
/// （jsonb.slt:397）。
fn rewrite_object_keys_expr(expr: &mut Expr) -> bool {
    let Expr::Function(f) = expr else {
        return false;
    };
    let Some(ObjectNamePart::Identifier(id)) = f.name.0.first() else {
        return false;
    };
    if !matches!(
        id.value.to_ascii_lowercase().as_str(),
        "json_object_keys" | "jsonb_object_keys"
    ) {
        return false;
    }
    let FunctionArguments::List(list) = &f.args else {
        return false;
    };
    if list.args.len() != 1 {
        return false;
    }
    // 取走唯一实参（克隆后整体替换函数），包两层：unnest(jsonb_object_keys_arr(arg))。
    let arg = match &list.args[0] {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => e.clone(),
        _ => return false,
    };
    let inner = json_call("jsonb_object_keys_arr", vec![arg]);
    *expr = json_call("unnest", vec![inner]);
    true
}

/// 表达式含列引用/子查询/通配（非常量）判定——record 族投影改写的护栏
/// （表函数实参必须常量，含外层列的基行 `row(i,50)` 不改写）。
fn expr_has_column_ref(e: &Expr) -> bool {
    struct Probe(bool);
    impl sqlparser::ast::Visitor for Probe {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            match expr {
                Expr::Identifier(_)
                | Expr::CompoundIdentifier(_)
                | Expr::Wildcard(_)
                | Expr::QualifiedWildcard(_, _)
                | Expr::Subquery(_)
                | Expr::Exists { .. }
                | Expr::InSubquery { .. } => {
                    self.0 = true;
                    return ControlFlow::Break(());
                }
                _ => {}
            }
            ControlFlow::Continue(())
        }
    }
    let mut p = Probe(false);
    let _ = sqlparser::ast::Visit::visit(e, &mut p);
    p.0
}

/// `jsonb_set` / `jsonb_set_lax` 改写（plan65 S15-3）：
/// 1. 剥 `null_value_treatment => 'X'` 命名参为第 5 位置参（treatment）；
/// 2. `jsonb_set_lax` 且**无**显式 treatment（命名或第 5 位置参）时 → 注入第
///    5 参 `'use_json_null'`（lax 变体默认；严格 jsonb_set 不注入，保持
///    raise_exception 默认，与 PG 一致）。第 4 参 create_missing 缺省以
///    NULL 占位（impl 视 NULL 为 true）。
/// 返回是否改动。
fn rewrite_jsonb_set_args(f: &mut Function) -> bool {
    let Some(ObjectNamePart::Identifier(id)) = f.name.0.first() else {
        return false;
    };
    let lower = id.value.to_ascii_lowercase();
    if lower != "jsonb_set" && lower != "jsonb_set_lax" {
        return false;
    }
    let is_lax = lower == "jsonb_set_lax";
    let FunctionArguments::List(list) = &f.args else {
        return false;
    };
    // 第一趟：探测命名参 + 收集位置参 / treatment。
    let mut has_named = false;
    let mut positional: Vec<Expr> = Vec::new();
    let mut treatment: Option<Expr> = None;
    for arg in &list.args {
        match arg {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => positional.push(e.clone()),
            FunctionArg::Named {
                name,
                arg: FunctionArgExpr::Expr(e),
                ..
            }
            | FunctionArg::ExprNamed {
                name: Expr::Identifier(name),
                arg: FunctionArgExpr::Expr(e),
                ..
            } => {
                if name.value.eq_ignore_ascii_case("null_value_treatment") {
                    treatment = Some(e.clone());
                    has_named = true;
                } else {
                    positional.push(e.clone());
                }
            }
            _ => return false, // 不认识的混合形态，整体不动（零风险早退）
        }
    }
    // lax 默认注入：无显式 treatment 且位置参 < 5（避免对已 5 参形态重复注入）→
    // 第 4 参 NULL 占位（create_missing 默认 true），第 5 参 'use_json_null'。
    if is_lax && treatment.is_none() && positional.len() < 5 {
        while positional.len() < 4 {
            positional.push(Expr::Value(sqlparser::ast::Value::Null.into()));
        }
        positional.push(Expr::Value(
            sqlparser::ast::Value::SingleQuotedString("use_json_null".to_string()).into(),
        ));
    }
    let changed = has_named || (is_lax && treatment.is_none() && positional.len() < 5);
    if !changed {
        return false;
    }
    // 重组：位置参在前；treatment（若有）置于第 5 位（必要时 NULL 占位）。
    let mut out: Vec<FunctionArg> = positional
        .into_iter()
        .map(|e| FunctionArg::Unnamed(FunctionArgExpr::Expr(e)))
        .collect();
    if let Some(t) = treatment {
        while out.len() < 4 {
            out.push(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
                sqlparser::ast::Value::Null.into(),
            ))));
        }
        out.push(FunctionArg::Unnamed(FunctionArgExpr::Expr(t)));
    }
    if let FunctionArguments::List(list) = &mut f.args {
        list.args = out;
    }
    true
}

/// 是否含需改写的 JSON 操作符/cast（便宜前置检查，无命中零开销）。
pub(crate) fn needs_jsonop_rewrite(stmt: &Statement) -> bool {
    // JSON 操作符/cast 检查走 visitor；jsonpath 形态（命名参数剥壳 + SRF 归一）直接看结构。
    if needs_jsonpath_srf_rewrite(stmt) {
        return true;
    }
    // plan70 第十刀：SIMILAR TO 语义修复改写（%/_ 通配，visitor 内改
    // regexp_like）——无 escape/any 的形态才接。
    struct HasSimilar(Cell<bool>);
    impl Visitor for HasSimilar {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if matches!(
                expr,
                Expr::SimilarTo {
                    escape_char: None,
                    ..
                }
            ) {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut hs = HasSimilar(Cell::new(false));
    stmt.visit(&mut hs);
    if hs.0.get() {
        return true;
    }
    struct Has(Cell<bool>);
    impl Visitor for Has {
        type Break = ();
        /// plan65 S5b：FROM 表函数形态的 record 族（自定义类型 cast 在
        /// TableFactor 实参，不在 Expr::Function 上）也要触发改写链路。
        fn pre_visit_table_factor(&mut self, tf: &TableFactor) -> ControlFlow<()> {
            let hit = match tf {
                TableFactor::Table { name, args: Some(_), .. } => is_record_family_fn(name),
                TableFactor::Function { name, .. } => is_record_family_fn(name),
                _ => false,
            };
            if hit {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let Expr::BinaryOp { left, op, right } = expr {
                if is_json_op(op)
                    // plan71（BATCH-144 P0）：range 谓词触发（@>/<@/&& 且任一
                    // 操作数 range 形态——&& 的 AST 是 And（PGOverlap 只在
                    // 跨方言文本直透时出现），And 需**两侧都** range 形态
                    // 才触发（单侧=真逻辑与，不误伤）。P0-②扩面：+/*/-/<<
                    // 双侧 range 形态同样触发（集合运算/比较）。
                    || ((matches!(
                        op,
                        BinaryOperator::PGOverlap
                            | BinaryOperator::And
                            | BinaryOperator::Plus
                            | BinaryOperator::Minus
                            | BinaryOperator::Multiply
                            | BinaryOperator::PGBitwiseShiftLeft
                    ) && is_range_ish_expr(&**left)
                        && is_range_ish_expr(&**right))
                        || (matches!(op, BinaryOperator::PGOverlap)
                            && (is_range_ish_expr(&**left) || is_range_ish_expr(&**right))))
                    // plan65 S9：jsonb `||` / `-`（仅确定 JSON 操作数时触发）。
                    || (matches!(op, BinaryOperator::StringConcat)
                        && (is_jsonish_expr(left) || is_jsonish_expr(right)))
                    || (matches!(op, BinaryOperator::Minus) && is_jsonish_expr(left))
                    // plan65 S25-B3：结构化比较六族（窄化判定同改写层）。
                    || (matches!(
                        op,
                        BinaryOperator::Gt
                            | BinaryOperator::GtEq
                            | BinaryOperator::Lt
                            | BinaryOperator::LtEq
                            | BinaryOperator::Eq
                            | BinaryOperator::NotEq
                    ) && json_cmp_rewrite(left, right))
                {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            // plan65 S3-MEMBER OF：`v MEMBER OF(arr)` 触发改写链路。
            if matches!(expr, Expr::MemberOf(_)) {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            // plan65 S17：jsonb → 整数 cast 需插浮点中转（`'12345.05'::jsonb::int2`）。
            if is_json_int_cast_expr(expr) {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            // plan65 S8：jsonb 下标 `('…'::jsonb)['k']` / `col['k']` 触发链路。
            if let Expr::CompoundFieldAccess { root, access_chain } = expr {
                let hit = access_chain.iter().any(|a| {
                    matches!(
                        a,
                        AccessExpr::Subscript(Subscript::Index { index })
                            if is_text_key_index(index)
                                || is_jsonish_expr(root)
                                // BATCH-123：首级双裸标识符（test_json[id]）
                                || (matches!(**root, Expr::Identifier(_))
                                    && matches!(index, Expr::Identifier(_)))
                    )
                });
                if hit {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            if json_family_cast(expr) {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            // plan71 零查询解锁③补口：range/multirange cast 的 needs 探测
            // ——剥壳分支（1718 行 is_range_family_type）已落地但 needs 未
            // 探测，`'{}'::textmultirange` 等裸字面量 cast（36 条 Unsupported
            // 实锚）根本进不了 rewrite。
            if let Expr::Cast { data_type, .. } = expr
                && is_range_family_type(data_type)
            {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            // plan63 批 D：`jsonb 'x'` TypedString 前缀字面量。
            if strip_json_typed_string(expr).is_some() {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            // plan71 零查询解锁⑪：Timestamp 家族 TypedString 的非 ISO
            // 日期字面量（美/德式）——探测同改写成对。
            // ⑬：time tz 字面量同款成对（T 前缀时刻+数字偏移）。
            if let Expr::TypedString(ts) = expr
                && matches!(
                    &ts.data_type,
                    sqlparser::ast::DataType::Timestamp(_, _)
                        | sqlparser::ast::DataType::Time(Some(_), _)
                        | sqlparser::ast::DataType::Date
                )
                && matches!(&ts.value.value, sqlparser::ast::Value::SingleQuotedString(v) if {
                    let dt = &ts.data_type;
                    if matches!(dt, sqlparser::ast::DataType::Date) {
                        normalize_pg_datetime_literal(v).is_some()
                            || normalize_pg_date_word_literal(v).is_some()
                    } else if matches!(dt, sqlparser::ast::DataType::Timestamp(_, _)) {
                        normalize_pg_datetime_literal(v).is_some()
                    } else {
                        normalize_timetz_literal(v).is_some()
                    }
                })
            {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            if let Expr::Function(f) = expr {
                if is_jsonpath_fn(&f.name) && has_named_jsonpath_arg(f) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
                // plan65 S15-3：jsonb_set / jsonb_set_lax 改写链路触发
                // （命名参剥壳 + lax 默认 treatment 注入，无 named 也需跑）。
                if matches!(
                    f.name.0.as_slice(),
                    [ObjectNamePart::Identifier(id)]
                        if id.value.eq_ignore_ascii_case("jsonb_set")
                            || id.value.eq_ignore_ascii_case("jsonb_set_lax")
                ) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            // plan65 S5：record 族（populate/to_record）——自定义类型 cast
            // 剥除链路（needs 不命中则 rewrite_jsonop 不被调用）。
            if let Expr::Function(f) = expr {
                if is_record_family_fn(&f.name) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            // plan65 S24a：each 族投影形态（rowout 单列复合文本改写）。
            if let Expr::Function(f) = expr {
                if matches!(
                    f.name.0.as_slice(),
                    [ObjectNamePart::Identifier(id)]
                        if matches!(
                            id.value.to_ascii_lowercase().as_str(),
                            "json_each" | "jsonb_each" | "json_each_text" | "jsonb_each_text"
                        )
                ) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            // plan65 S25-B3：object_keys 投影/表达式面（unnest+arr 承载）。
            if let Expr::Function(f) = expr {
                if matches!(
                    f.name.0.as_slice(),
                    [ObjectNamePart::Identifier(id)]
                        if matches!(
                            id.value.to_ascii_lowercase().as_str(),
                            "json_object_keys" | "jsonb_object_keys"
                        )
                ) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            // 批 K：row_to_json/array_to_json 调用（ROW 构造器改写为
            // make_array 后 UDF 直达，needs 只认这两个函数名即可触发链路）。
            if let Expr::Function(f) = expr {
                if matches!(
                    f.name.0.as_slice(),
                    [ObjectNamePart::Identifier(id)]
                        if id.value.eq_ignore_ascii_case("row_to_json")
                            || id.value.eq_ignore_ascii_case("array_to_json")
                ) {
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

/// 占位 Value（`std::mem::replace` 的临时占位，随即被改写后的函数调用覆盖）。
fn ast_value_placeholder() -> Expr {
    Expr::Value(Value::Number("0".to_string(), false).into())
}

/// 构造无修饰的函数调用 `name(arg0, arg1, ...)`。
/// 批 K：字面量 → JSON 文本值（`1` → `1`，`'foo'` → `"foo"`，NULL → null）。
fn json_literal_to_json_text(e: &Expr) -> String {
    let Expr::Value(v) = e else {
        return "null".into();
    };
    match &v.value {
        sqlparser::ast::Value::SingleQuotedString(s)
        | sqlparser::ast::Value::DoubleQuotedString(s) => {
            serde_json::to_string(s).unwrap_or_else(|_| "null".into())
        }
        sqlparser::ast::Value::Number(n, _) => n.clone(),
        sqlparser::ast::Value::Null => "null".into(),
        sqlparser::ast::Value::Boolean(b) => b.to_string(),
        _ => "null".into(),
    }
}

/// plan65 S21：嵌套全字面量 `row(…)` 实参 → JSON 数组文本（None = 形态不吃，
/// 外层照旧走 make_array）。基行里的复合字段靠这个折叠留住位次——否则
/// `row(…, row('x',3,…)::jpop, …)` 整行退化成 make_array，嵌套元组在混合
/// 类型统一中被丢成 NULL（json.slt:1346 实锚：基行 `rec.b = 3` 必须补得进
/// 文档给的 rec 对象）。
fn nested_row_json_text(e: &Expr) -> Option<String> {
    let Expr::Function(f) = e else { return None };
    if !matches!(
        f.name.0.as_slice(),
        [ObjectNamePart::Identifier(id)] if id.value.eq_ignore_ascii_case("row")
    ) {
        return None;
    }
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    let mut parts = Vec::with_capacity(list.args.len());
    for a in &list.args {
        let FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) = a else {
            return None;
        };
        match x {
            Expr::Value(_) => parts.push(json_literal_to_json_text(x)),
            Expr::Function(_) => parts.push(nested_row_json_text(x)?),
            _ => return None,
        }
    }
    Some(format!("[{}]", parts.join(",")))
}

/// 批 L：`#>` 左参是否 json 型（`'...'::json` TypedString/Cast 目标判定；
/// jsonb 与裸列均 false → PG 渲染路径）。
fn left_is_json_typed(e: &Expr) -> bool {
    match e {
        Expr::Cast { data_type, .. } => matches!(data_type, sqlparser::ast::DataType::JSON),
        Expr::TypedString(ts) => ts.data_type == sqlparser::ast::DataType::JSON,
        _ => false,
    }
}

/// `make_array(...)` 调用（批 K ROW 构造器承载；与
/// rewrite_pgvector_ops 文本层改写同款函数名，DF 内置求值）。
fn make_array_call(values: Vec<Expr>) -> Expr {
    json_call("make_array", values)
}

/// plan65 S14：`make_array(...)` 节点判定（数组构造器深度配平用）。
fn is_make_array_fn(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Function(f)
            if matches!(
                f.name.0.as_slice(),
                [ObjectNamePart::Identifier(id)]
                    if id.value.eq_ignore_ascii_case("make_array")
            )
    )
}

pub(crate) fn json_call(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Function(Function {
        name: ObjectName(vec![ObjectNamePart::Identifier(Ident::new(name))]),
        uses_odbc_syntax: false,        parameters: FunctionArguments::None,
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

/// `array['f4','f6']` / `ARRAY['f2','1']` → PG 路径文本字面量 `'{f4,f6}'` /
/// `'{f2,1}'`（plan63 批 G）。**两种右形态**：`Expr::Array`（AST 原生）与
/// `make_array(...)` 函数调用（parse 前 rewrite_pgvector_ops 文本层已改写，
/// jsonpath 前置检查实测命中此形态）。元素须为字面量，表达式退回 None。
fn array_to_path_text(right: &Expr) -> Option<Expr> {
    fn push_seg(segs: &mut Vec<String>, e: &Expr) -> bool {
        match e {
            Expr::Value(v) => match &v.value {
                Value::SingleQuotedString(s) => {
                    segs.push(s.clone());
                    true
                }
                Value::Number(n, _) => {
                    segs.push(n.clone());
                    true
                }
                _ => false,
            },
            Expr::UnaryOp { op, expr } => {
                let sign = match op {
                    sqlparser::ast::UnaryOperator::Minus => "-",
                    sqlparser::ast::UnaryOperator::Plus => "+",
                    _ => return false,
                };
                match expr.as_ref() {
                    Expr::Value(v) => match &v.value {
                        Value::Number(n, _) => {
                            segs.push(format!("{sign}{n}"));
                            true
                        }
                        _ => false,
                    },
                    _ => false,
                }
            }
            _ => false,
        }
    }
    let elems: &[Expr] = match right {
        Expr::Array(arr) => &arr.elem,
        Expr::Function(f) => {
            let is_make_array = matches!(
                f.name.0.as_slice(),
                [ObjectNamePart::Identifier(id)] if id.value.eq_ignore_ascii_case("make_array")
            );
            if !is_make_array {
                return None;
            }
            let FunctionArguments::List(list) = &f.args else {
                return None;
            };
            let mut out = Vec::new();
            for a in &list.args {
                match a {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => out.push(e.clone()),
                    _ => return None,
                }
            }
            if out.is_empty() {
                return None;
            }
            let mut segs = Vec::new();
            for e in &out {
                if !push_seg(&mut segs, e) {
                    return None;
                }
            }
            return Some(Expr::Value(
                Value::SingleQuotedString(format!("{{{}}}", segs.join(","))).into(),
            ));
        }
        _ => return None,
    };
    if elems.is_empty() {
        return None;
    }
    let mut segs = Vec::new();
    for e in elems {
        if !push_seg(&mut segs, e) {
            return None;
        }
    }
    Some(Expr::Value(
        Value::SingleQuotedString(format!("{{{}}}", segs.join(","))).into(),
    ))
}

/// 就地改写：把 JSON 操作符 BinaryOp 替换为对应 UDF 调用；
/// JSON 家族 cast（`::jsonb`/`::json`/`::jsonpath`/`::tsvector`）剥除内层
/// 表达式（JSON 文本即存储终态，DF Custom 类型必炸）。返回是否发生改动。
pub(crate) fn rewrite_jsonop(stmt: &mut Statement) -> bool {
    struct Rw {
        changed: bool,
        /// plan65 S14：ARRAY 构造器（文本层已改写为 make_array）嵌套深度。
        /// 顶层 ROW 照旧折 make_array；嵌套在数组里的 ROW 保留 DF 结构构造
        /// 器 `row(...)`（→ Struct）——PG 数组元素渲染为 `{"f1":…}` 对象
        /// （json.slt:222 z 列实锚），折成 List 会丢记录字段语义。
        array_depth: usize,
    }
    impl VisitorMut for Rw {
        type Break = ();
        /// plan65 S14：离开数组构造器时退深度（与 pre_visit 的递增配平）。
        fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if is_make_array_fn(expr) && self.array_depth > 0 {
                self.array_depth -= 1;
            }
            ControlFlow::Continue(())
        }
        /// FROM 表函数实参内的自定义类型 cast（plan65 S5b）：
        /// `json_populate_record(NULL::jpop, …)` 的 `TableFactor::Table{args}`
        /// 不经 `Expr::Function` 分支，单独在此剥除。
        fn pre_visit_table_factor(
            &mut self,
            tf: &mut TableFactor,
        ) -> ControlFlow<()> {
            if rewrite_record_table_factor(tf) {
                self.changed = true;
            }
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            // plan65 S14：进入数组构造器（ARRAY[...] 文本层已转 make_array）
            // 时记深度——其内的 ROW 不折 make_array（见 array_depth 注释）。
            if is_make_array_fn(expr) {
                self.array_depth += 1;
            }
            // 取出当前节点（用占位临时替换），以便把子表达式移入函数调用。
            let replaced = std::mem::replace(expr, ast_value_placeholder());
            // plan70 第十刀：`x SIMILAR TO 'p'` 语义修复——DF 55 把 SimilarTo
            // 当**字面 POSIX 正则**执行（`%`/`_` 是正则字面，strings.slt:389
            // `'_bcd%'` 期望 t 实得 f 实锚）；PG/SQL 标准语义 = %→`.*`、_→`.`
            // 通配 + 全串锚定。改写为 `regexp_like(x, trans(p))`（转译：
            // 通配符映射 + 正则元字符转义 + `^…$` 锚定；转译器见
            // `similar_to_regex`）。negated 外包 NOT。escape_char 语料仅
            // strings.slt 少量块，命中时保守不碰（维持 DF 原语义）。
            if let Expr::SimilarTo {
                negated,
                expr: inner,
                pattern,
                escape_char: None,
            } = &replaced
                && let Some(pat) = literal_string(pattern)
            {
                let rx = similar_to_regex(&pat);
                let call = Expr::Function(sqlparser::ast::Function {
                    name: sqlparser::ast::ObjectName(vec![sqlparser::ast::ObjectNamePart::Identifier(
                        sqlparser::ast::Ident::new("regexp_like"),
                    )]),
                    uses_odbc_syntax: false,
                    parameters: sqlparser::ast::FunctionArguments::None,
                    args: sqlparser::ast::FunctionArguments::List(
                        sqlparser::ast::FunctionArgumentList {
                            args: vec![
                                sqlparser::ast::FunctionArg::Unnamed(
                                    sqlparser::ast::FunctionArgExpr::Expr((**inner).clone()),
                                ),
                                sqlparser::ast::FunctionArg::Unnamed(
                                    sqlparser::ast::FunctionArgExpr::Expr(Expr::Value(
                                        sqlparser::ast::Value::SingleQuotedString(rx)
                                            .into(),
                                    )),
                                ),
                            ],
                            duplicate_treatment: None,
                            clauses: vec![],
                        },
                    ),
                    filter: None,
                    null_treatment: None,
                    over: None,
                    within_group: vec![],
                });
                *expr = if *negated {
                    Expr::UnaryOp {
                        op: sqlparser::ast::UnaryOperator::Not,
                        expr: Box::new(call),
                    }
                } else {
                    call
                };
                self.changed = true;
                return ControlFlow::Continue(());
            }
            // MySQL `v MEMBER OF(arr)`（plan65 S3-MEMBER OF，innodb 291 条
            // 实锚——multi_value/alter_multivalue 族）：值 ∈ 数组元素判定，
            // ≡ `json_contains(arr, v)`（json_deep_contains 的 (Array,
            // scalar) 分支即成员包含；`->` 子表达式由 visitor 随后下降改写
            // 为 json_get，嵌套序正确）。`NOT MEMBER OF` 语料普查为 0。
            // plan65 S17：jsonb → 整数 cast 插一层浮点中转（截断小数）。
            // 必须在 MemberOf / 二元操作符之前判定——节点形态互不重叠，
            // 顺序只为可读性。
            // plan71 零查询解锁③：range/multirange 家族 cast 剥壳恒等——
            // v9 曾试净负回退（彼时无归一化/谓词支撑，exec_err −52 但
            // mismatch +152）；现装载归一（range_text 位）+谓词/界函数族
            // 全链已就位，重上。`'{[a,c)}'::textmultirange` 的 Unsupported
            // SQL type 拒点（multirangetypes.slt:46 族）由此清除。
            if let Expr::Cast {
                expr: inner,
                data_type,
                ..
            } = &replaced
                && is_range_family_type(data_type)
            {
                // plan71 零查询解锁⑨：multirange 目标且内层**字面量** →
                // 规范形改写（empty 剔除/无穷界开括号/text 词素引号——
                // multirangetypes.slt:56-141 铁锚），否则恒等剥壳。
                let is_mr = matches!(data_type, sqlparser::ast::DataType::Custom(ObjectName(parts), _)
                    if matches!(parts.as_slice(), [ObjectNamePart::Identifier(id)] if id.value.to_ascii_lowercase().ends_with("multirange")));
                if is_mr
                    && let Expr::Value(vws) = &**inner
                    && let sqlparser::ast::Value::SingleQuotedString(s) = &vws.value
                {
                    let norm = normalize_multirange_literal(s);
                    let mut ni = (**inner).clone();
                    if let Expr::Value(v2) = &mut ni {
                        v2.value = sqlparser::ast::Value::SingleQuotedString(norm).into();
                    }
                    *expr = ni;
                    self.changed = true;
                    return ControlFlow::Continue(());
                }
                *expr = (**inner).clone();
                self.changed = true;
                return ControlFlow::Continue(());
            }
            if is_json_int_cast_expr(&replaced) {
                if let Expr::Cast {
                    expr: inner,
                    data_type,
                    format,
                    kind,
                    ..
                } = &replaced
                {
                    // 内层整体（json cast 或 jsonb_normalize(…) 调用）包一层
                    // 浮点 cast，外层整数目标不变——不必区分内层形态。
                    *expr = Expr::Cast {
                        kind: kind.clone(),
                        expr: Box::new(Expr::Cast {
                            kind: sqlparser::ast::CastKind::DoubleColon,
                            expr: inner.clone(),
                            // sqlparser 0.62 无 `Double` 变体；DOUBLE
                            // PRECISION 是 DF 接受的浮点目标类型。
                            data_type: sqlparser::ast::DataType::DoublePrecision,
                            format: None,
                            array: false,
                        }),
                        data_type: data_type.clone(),
                        format: format.clone(),
                        array: false,
                    };
                    self.changed = true;
                    return ControlFlow::Continue(());
                }
            }
            if let Expr::MemberOf(m) = replaced {
                *expr = json_call("json_contains", vec![*m.array, *m.value]);
                self.changed = true;
                return ControlFlow::Continue(());
            }
            // plan65 S25-B3：object_keys 投影/表达式面 → unnest(arr 承载)。
            // 判定用 replaced（只读克隆），命中则对 replaced 整节点改写后放回
            // expr——visitor 随后下降进入实参（嵌套 JSON 形态照常改写）。
            {
                let mut probe = replaced.clone();
                if rewrite_object_keys_expr(&mut probe) {
                    let mut new_expr = replaced;
                    rewrite_object_keys_expr(&mut new_expr);
                    *expr = new_expr;
                    self.changed = true;
                    return ControlFlow::Continue(());
                }
            }
            // plan65 S8：jsonb 下标读取（PG 语义：对象按文本键 / 数组 0 基、
            // 负下标从尾、越界与类型不符均 NULL；`[1.0]` 仍由 UDF 报错）。
            if let Some(new) = rewrite_compound_field_access(&replaced) {
                *expr = new;
                self.changed = true;
                return ControlFlow::Continue(());
            }
            if let Expr::BinaryOp { left, op, right } = replaced {
                let new = match op {
                    // plan65 S20：`->`/`->>` 双型分叉（与下方 `#>`/`#>>` 同族
                    // 先例）——左参 `::json` 走 raw 出口切源文本原文，jsonb/裸列
                    // 维持归一渲染（json.slt:463/:482 `[1,2,3]` 锚）。
                    BinaryOperator::Arrow => {
                        let raw = left_is_json_typed(&left);
                        json_call(
                            if raw { "json_get_raw" } else { "json_get" },
                            vec![*left, *right],
                        )
                    }
                    BinaryOperator::LongArrow => {
                        let raw = left_is_json_typed(&left);
                        json_call(
                            if raw {
                                "json_get_text_raw"
                            } else {
                                "json_get_text"
                            },
                            vec![*left, *right],
                        )
                    }
                    // `#>`/`#>>`（plan63 批 G）：右侧 `array['f4','f6']` → 文本
                    // 路径字面量 `'{f4,f6}'`（json_path_get 的解析口径）；
                    // 混合 int 元素原样进段（`array['f2','1']` → `{f2,1}`）。
                    // 批 L 双型分叉：json 型保原文（紧凑 serde 渲染近似
                    // byte-span 原文语义，json.slt:754-:894 锚）；jsonb 型
                    // PG 规范化渲染（jsonb.slt:2353-:2428 锚）。裸列（test
                    // 表 j 列）按 jsonb（存终态已规范化）。
                    BinaryOperator::HashArrow => {
                        let r = array_to_path_text(&right).unwrap_or_else(|| (*right).clone());
                        let raw = left_is_json_typed(&left);
                        json_call(
                            if raw { "json_path_get_raw" } else { "json_path_get" },
                            vec![*left, r],
                        )
                    }
                    BinaryOperator::HashLongArrow => {
                        let r = array_to_path_text(&right).unwrap_or_else(|| (*right).clone());
                        let raw = left_is_json_typed(&left);
                        json_call(
                            if raw { "json_path_get_text_raw" } else { "json_path_get_text" },
                            vec![*left, r],
                        )
                    }
                    // plan71（BATCH-144 P0）：range 谓词改写——`r @> x` /
                    // `x <@ r` / `r1 && r2`。@>/<@ 与 json 同符号，按操作数
                    // 形态判别：任一侧是 range 构造器调用/::range cast/
                    // range 谓词函数结果（is_range_ish_expr）或 range 文本
                    // 字面量 → range_contains/contained/overlaps UDF。
                    // **&& 的 AST 是 BinaryOperator::And**（PksDialect 词法
                    // 映射逻辑与，AST 探针实锚）——And 且**两侧都 range
                    // 形态**才改写（单侧 range 的 And 仍是逻辑与，不误伤）。
                    // plan71 P0-②（同批扩面）：**双侧 range 形态**的集合/
                    // 比较算符——`+`→range_union、`*`→range_intersect、
                    // `-`→range_minus、`<<`（PGBitwiseShiftLeft，PG 方言
                    // 形态）→range_strictly_left（bounds 比较）。单侧形态
                    // 的普通算术/移位不动（零误伤纪律）。
                    BinaryOperator::AtArrow
                        | BinaryOperator::ArrowAt
                        | BinaryOperator::PGOverlap
                        | BinaryOperator::And
                        | BinaryOperator::Plus
                        | BinaryOperator::Minus
                        | BinaryOperator::Multiply
                        | BinaryOperator::PGBitwiseShiftLeft
                        if match op {
                            BinaryOperator::And
                            | BinaryOperator::Plus
                            | BinaryOperator::Minus
                            | BinaryOperator::Multiply
                            | BinaryOperator::PGBitwiseShiftLeft => {
                                is_range_ish_expr(&left) && is_range_ish_expr(&right)
                            }
                            BinaryOperator::AtArrow | BinaryOperator::ArrowAt => {
                                is_range_ish_expr(&left) || is_range_ish_expr(&right)
                            }
                            _ => true,
                        } =>
                    {
                        let (l, r) = match op {
                            BinaryOperator::ArrowAt => ((*right).clone(), (*left).clone()),
                            _ => ((*left).clone(), (*right).clone()),
                        };
                        json_call(
                            match op {
                                BinaryOperator::PGOverlap | BinaryOperator::And => "range_overlaps",
                                BinaryOperator::ArrowAt => "range_contained_by",
                                BinaryOperator::Plus => "range_union",
                                BinaryOperator::Multiply => "range_intersect",
                                BinaryOperator::Minus => "range_minus",
                                BinaryOperator::PGBitwiseShiftLeft => "range_strictly_left",
                                _ => "range_contains",
                            },
                            vec![l, r],
                        )
                    }
                    BinaryOperator::AtArrow => json_call("json_contains", vec![*left, *right]),
                    // plan65 S9：`jsonb #- '{path}'`——按路径删除（对象键/数组
                    // 0 基下标/负下标从尾；PG 错误面由 UDF 报出）。
                    BinaryOperator::HashMinus => {
                        json_call("jsonb_delete_path", vec![*left, *right])
                    }
                    // plan65 S9：jsonb `||` 合并 / `-` 删除。**仅当操作数已确定
                    // 是 JSON 值**才改写——普通字符串拼接（`'a' || 'b'`）与算术
                    // 减法走 DF 原生，不误伤（is_jsonish_expr 判 cast/函数结果）。
                    BinaryOperator::StringConcat
                        if is_jsonish_expr(&left) || is_jsonish_expr(&right) =>
                    {
                        json_call("jsonb_concat", vec![*left, *right])
                    }
                    BinaryOperator::Minus if is_jsonish_expr(&left) => {
                        json_call("jsonb_delete", vec![*left, *right])
                    }
                    // `a <@ b` ≡ `b @> a`：交换操作数。
                    BinaryOperator::ArrowAt => json_call("json_contains", vec![*right, *left]),
                    // `a @? p`（plan63 批 D）→ jsonpath_op_exists：**吞软错**
                    // 口径——strict 结构错/溢出/算术错全吞成 false（PG16
                    // `:99`/`:114`/`:159` 空输出实锚）；未定义变量硬错照报
                    // （`:486`）。不能复用 jsonb_path_exists(silent)：silent
                    // 是前缀截断（`:2237`），@? 只看存在性。
                    BinaryOperator::AtQuestion => {
                        json_call("jsonpath_op_exists", vec![*left, *right])
                    }
                    // `a @@ p`（plan63 批 D）→ jsonpath_op_match：同吞软错，
                    // 谓词单布尔三态（null → NULL）。
                    BinaryOperator::AtAt => {
                        json_call("jsonpath_op_match", vec![*left, *right])
                    }
                    // `?`/`?|`/`?&` 键存在族（plan63 批 H+）→ jsonb_exists 族。
                    // PksDialect 解析可达（supports_geometric_types 开 →
                    // Token::Question 进 BinaryOperator，tokenizer.rs:1849），
                    // 但 DF55 方言不认 → 须改写成函数（`?|` 右参 ARRAY[..] 已被
                    // rewrite_array_constructor 前置改写为 make_array，UDF 按值
                    // 类型分列单键/列表）。
                    BinaryOperator::Question => json_call("jsonb_exists", vec![*left, *right]),
                    BinaryOperator::QuestionPipe => {
                        json_call("jsonb_exists_any", vec![*left, *right])
                    }
                    BinaryOperator::QuestionAnd => {
                        json_call("jsonb_exists_all", vec![*left, *right])
                    }
                    // plan65 S25-B3：jsonb 结构化比较序六族。PG 语义 = 结构化
                    // 比较（类型秩/键集/逐元素），非文本字节序（jsonb.slt:2666
                    // `j > '{"p":1}'` 期望 884，文本序远偏）。改写判定窄化：
                    // ①任一侧 jsonish（cast/函数结果，既有判据）；②一侧裸列
                    // + 另一侧 JSON 形裸字面量（`{`/`[` 开头——PG unknown
                    // 字面量按上下文推断为 jsonb；全语料普查无 text 列与
                    // JSON 形字面量比较的第二形态，误伤面为零）。
                    BinaryOperator::Gt if json_cmp_rewrite(&left, &right) => {
                        json_call("jsonb_gt", vec![*left, *right])
                    }
                    BinaryOperator::GtEq if json_cmp_rewrite(&left, &right) => {
                        json_call("jsonb_ge", vec![*left, *right])
                    }
                    BinaryOperator::Lt if json_cmp_rewrite(&left, &right) => {
                        json_call("jsonb_lt", vec![*left, *right])
                    }
                    BinaryOperator::LtEq if json_cmp_rewrite(&left, &right) => {
                        json_call("jsonb_le", vec![*left, *right])
                    }
                    BinaryOperator::Eq if json_cmp_rewrite(&left, &right) => {
                        json_call("jsonb_eq", vec![*left, *right])
                    }
                    BinaryOperator::NotEq if json_cmp_rewrite(&left, &right) => {
                        json_call("jsonb_ne", vec![*left, *right])
                    }
                    other => {
                        // 非 JSON 操作符：原样放回，不改动。
                        *expr = Expr::BinaryOp {
                            left,
                            op: other,
                            right,
                        };
                        return ControlFlow::Continue(());
                    }
                };
                *expr = new;
                self.changed = true;
                // 注意：visitor 随后会下降进入新函数调用的参数（即原 left/right），
                // 若其中还含 JSON 操作符会被继续改写（自底向上嵌套正确）。
            } else if let Expr::Struct { values, fields } = replaced {
                // plan63 批 K：PG `ROW(v1, v2, ...)` 构造器（sqlparser
                // `Expr::Struct`，PksDialect 下可达）→ `make_array(v1, v2)`
                // ——row_to_json UDF 把到达的数组文本转 `{"f1":..,"f2":..}`
                // 匿名字段对象（json.slt:145 锚）。非 JSON 语境的 Struct
                // 同改写无害：DF55 无原生 Struct 值语义，make_array 是唯一
                // 可执行承载。
                // plan65 S14：数组元素里的 ROW 保持 Struct（DF planner 的
                // `struct(...)` 承载），PG 数组元素渲染为 `{"f1":…}` 对象
                // （json.slt:222 z 列实锚）；折 List 会丢字段名。
                if self.array_depth > 0 {
                    *expr = Expr::Struct { values, fields };
                    return ControlFlow::Continue(());
                }
                let arr = make_array_call(values);
                self.array_depth += 1;
                *expr = arr;
                self.changed = true;
            } else if is_ft_family_cast(&replaced) {
                // plan71 零查询解锁⑤：tsvector/tsquery cast 改写为**带引
                // 规范形字面量**（PG 输出语义：数字 lexeme 引号包裹、
                // tsquery 词素间空格 = AND；tstypes.slt:7 `'1'::tsvector`
                // 期望 `'1'` 实得 `1` 实锚）。仅字面量内层改写（列引用/
                // 函数产物照旧剥壳直通——值渲染归一待类型子系统）。
                let Expr::Cast { expr: mut inner, data_type, .. } = replaced else {
                    unreachable!("is_ft_family_cast 已判定")
                };
                let target = match &data_type {
                    sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
                        match parts.as_slice() {
                            [ObjectNamePart::Identifier(id)] => id.value.to_ascii_lowercase(),
                            _ => String::new(),
                        }
                    }
                    _ => String::new(),
                };
                if let Expr::Value(vws) = &*inner
                    && let sqlparser::ast::Value::SingleQuotedString(s) = &vws.value
                {
                    let norm = if target == "tsquery" {
                        normalize_tsquery_literal(s)
                    } else {
                        normalize_tsvector_literal(s)
                    };
                    *inner = Expr::Value(
                        sqlparser::ast::Value::SingleQuotedString(norm).into(),
                    );
                    self.changed = true;
                }
                *expr = *inner;
                self.changed = true;
            } else if is_mr_family_cast(&replaced) {
                // plan71 零查询解锁⑨：multirange 家族 cast 改写为**字面量
                // 规范形**（PG 语义，multirangetypes.slt:56-141 全谱实锚）：
                // empty 剔除、无穷界开括号（{[,z]}→{(,z)}）、text 词素引号
                // 规则（纯字母数字不引；空格/括号/反斜杠等需引）。仅字面量
                // 内层（列引用/函数产物剥壳直通）。
                let Expr::Cast { expr: mut inner, .. } = replaced else {
                    unreachable!("is_mr_family_cast 已判定")
                };
                if let Expr::Value(vws) = &*inner
                    && let sqlparser::ast::Value::SingleQuotedString(s) = &vws.value
                {
                    let norm = normalize_multirange_literal(s);
                    *inner = Expr::Value(
                        sqlparser::ast::Value::SingleQuotedString(norm).into(),
                    );
                    self.changed = true;
                }
                *expr = *inner;
                self.changed = true;
            } else if json_family_cast(&replaced) {
                // JSON 家族 cast 剥除：x::jsonb → x（文本终态恒等；
                // plan62 F-01 373 条 Unsupported SQL type 指纹面）。
                // 批 J 分叉：目标 jsonb 且内层**字面量** → 包 jsonb_normalize
                //（PG jsonb 存储语义 = parse + 规范化：`\u0024` 解码/键序空格
                // 重排，json_encoding.slt:91/:96 锚；`json` 型透传不包、
                // 列引用不包——防全表逐行 normalize 的执行面塌陷）。
                let Expr::Cast { expr: inner, data_type, .. } = replaced else {
                    unreachable!("json_family_cast 已判定")
                };
                let is_jsonb_target = match &data_type {
                    sqlparser::ast::DataType::JSONB => true,
                    sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
                        matches!(
                            parts.as_slice(),
                            [ObjectNamePart::Identifier(id)]
                                if id.value.eq_ignore_ascii_case("jsonb")
                        )
                    }
                    _ => false,
                };
                // 批 M（2026-10-18）：`::jsonpath` → `jsonpath()` UDF——PG 把
                // jsonpath 文本解析后按规范形态重渲染（键引号 `$."a"`/算术
                // 括号 `($ + 1)`/filter 紧贴/lax 省略；jsonpath.slt ~40 条
                // 纯渲染口径差）。恒等透传曾是权宜（jsonb 无存储映射），
                // 渲染语义即 jsonpath_out。列引用不包（无字面量可规范化，
                // 全表逐行 UDF 执行面塌陷——批 J jsonb_normalize 同款守卫）。
                let is_jsonpath_target = match &data_type {
                    sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
                        matches!(
                            parts.as_slice(),
                            [ObjectNamePart::Identifier(id)]
                                if id.value.eq_ignore_ascii_case("jsonpath")
                        )
                    }
                    _ => false,
                };
                let is_literal = matches!(
                    inner.as_ref(),
                    Expr::Value(_)
                        | Expr::TypedString(_)
                        | Expr::UnaryOp {
                            op: sqlparser::ast::UnaryOperator::Minus,
                            ..
                        }
                );
                if is_jsonb_target && is_literal {
                    *expr = json_call("jsonb_normalize", vec![*inner]);
                } else if is_jsonpath_target && is_literal {
                    *expr = json_call("jsonpath", vec![*inner]);
                } else {
                    *expr = *inner;
                }
                self.changed = true;
                // visitor 下降进入内层继续处理嵌套 JSON 操作符。
            } else if let Expr::TypedString(ts) = &replaced
                && matches!(&ts.data_type, sqlparser::ast::DataType::Time(Some(_), _))
                && let sqlparser::ast::Value::SingleQuotedString(v) = &ts.value.value
                && let Some(norm) = normalize_timetz_literal(v)
            {
                // plan71 零查询解锁⑬：`time with time zone 'T040506.789 +08'`
                // → 纯文本字面量（DF 的 time-tz 类型走 arrow_cast 内错，
                // horology.slt:189 族；PG 输出即文本 `04:05:06.789+08`，
                // 剥 T 前缀 + 时区去空格即恒等形态）。typed_string 壳换
                // 裸 Value，类型退 Utf8 不进 time 算子链。
                *expr = Expr::Value(
                    sqlparser::ast::Value::SingleQuotedString(norm).into(),
                );
                self.changed = true;
                return ControlFlow::Continue(());
            } else if let Expr::TypedString(ts) = &replaced
                && matches!(
                    &ts.data_type,
                    sqlparser::ast::DataType::Timestamp(_, _) | sqlparser::ast::DataType::Date
                )
                && let Some(iso) = match &ts.value.value {
                    sqlparser::ast::Value::SingleQuotedString(v) => {
                        // ㉒续：Date 家族同款——`date '1/8/1999'`（美式 M/D/Y）
                        // /`'18-Jan-1999'`（DD-Mon-YYYY）/`'990108'` 紧凑——
                        // Arrow Date32 只认 ISO（date.slt 45 条 stmt_error 实锚）。
                        normalize_pg_datetime_literal(v)
                            .or_else(|| normalize_pg_date_word_literal(v))
                    }
                    _ => None,
                }
            {
                // plan71 零查询解锁⑪：`timestamp with time zone '12/27/2001…'`
                // 美/德式日期字面量 → ISO 规范形（Arrow parser 只认 ISO，
                // horology.slt:59-:144 实锚）。仅在可无损转换时改写。
                let mut nts = ts.clone();
                nts.value = sqlparser::ast::Value::SingleQuotedString(iso).into();
                *expr = Expr::TypedString(nts);
                self.changed = true;
                return ControlFlow::Continue(());
            } else if strip_json_typed_string(&replaced).is_some() {
                // plan63 批 D：`jsonb 'x'` 前缀字面量 → 裸字符串。
                // 批 J：TypedString 目标是 jsonb 时同样包 jsonb_normalize
                //（`jsonb 'x'` ≡ `'x'::jsonb` 存储语义一致；json 前缀透传）。
                let normalized = match &replaced {
                    Expr::TypedString(ts)
                        if ts.data_type == sqlparser::ast::DataType::JSONB =>
                    {
                        let Expr::Value(v) =
                            strip_json_typed_string(&replaced).expect("已判定 Some")
                        else {
                            unreachable!("strip 返回 Value")
                        };
                        json_call("jsonb_normalize", vec![Expr::Value(v)])
                    }
                    _ => strip_json_typed_string(&replaced).expect("已判定 Some"),
                };
                *expr = normalized;
                self.changed = true;
            } else if let Expr::Function(mut f) = replaced {
                // plan63 批 C：jsonb_path_* 命名参数剥壳（silent => / vars =>）。
                if is_jsonpath_fn(&f.name) && strip_jsonpath_named_args(&mut f) {
                    self.changed = true;
                }
                // plan65 S15-3：jsonb_set / jsonb_set_lax 命名参剥壳 +
                // lax 默认 treatment 注入。
                if rewrite_jsonb_set_args(&mut f) {
                    self.changed = true;
                }
                // plan65 S5：populate/to_record 族首参的**自定义类型 cast
                // 剥除**（`populate_record(NULL::jpop, …)` /
                // `populate_record(row(…)::jpop, …)`）。CREATE TYPE 定义在
                // 语料转换时被丢弃，类型名对 DF 是 Unknown → 拒收。语义上
                // 首参只是 base 行（提供缺省值），UDTF 只消费末参 JSON 文本
                // ——剥 cast（含 row() 里的嵌套）即语义无损。范围**只限这
                // 八个函数**的实参内，全语 cast 剥除会吞掉别处对未知类型
                // 的诚实拒绝（type_sanity 语料依赖）。
                if is_record_family_fn(&f.name) {
                    if strip_custom_casts_in_args(&mut f) {
                        self.changed = true;
                    }
                }
                // plan63 批 K：PG `ROW(v1, v2)` 构造器——sqlparser PG 方言下
                // 解析为普通函数 `row(...)`（非 Expr::Struct，改写测试实锚）。
                // 全字面量 → **JSON 数组文本常量**直折叠（make_array 对混合
                // 类型 1/'foo' 常量折叠成单类型数组 cast 炸——探针实锚）；
                // 含表达式 → make_array（运行时承载，row_to_json 消费）。
                if matches!(
                    f.name.0.as_slice(),
                    [ObjectNamePart::Identifier(id)]
                        if id.value.eq_ignore_ascii_case("row")
                ) {
                    // plan65 S14：数组元素里的 ROW 保持 DF 结构构造器
                    // （`row(...)` → Struct），不折 make_array——PG 数组元素
                    // 渲染为 `{"f1":…,"f2":…}` 对象（json.slt:222 实锚）。
                    if self.array_depth > 0 {
                        *expr = Expr::Function(f);
                        return ControlFlow::Continue(());
                    }
                    let fargs = match std::mem::replace(
                        &mut f.args,
                        FunctionArguments::None,
                    ) {
                        FunctionArguments::List(list) => list.args,
                        _ => vec![],
                    };
                    let mut exprs: Vec<Expr> = fargs
                        .into_iter()
                        .filter_map(|a| match a {
                            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                            // plan65 S14：`ROW(x.*, …)` 的限定通配是**函数实参**
                            // 形态（FunctionArgExpr::QualifiedWildcard），此前
                            // filter_map 静默丢弃该元素（z 列少字段实锚）。
                            // 还原成表达式交给 df_aliasrow 折叠为 `x.value`；
                            // 非表函数别名作用域下保持通配、DF 诚实报错。
                            FunctionArg::Unnamed(FunctionArgExpr::QualifiedWildcard(
                                name,
                            )) => Some(Expr::QualifiedWildcard(
                                name,
                                sqlparser::ast::helpers::attached_token::AttachedToken::empty(),
                            )),
                            FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => Some(
                                Expr::Wildcard(
                                    sqlparser::ast::helpers::attached_token::AttachedToken::empty(),
                                ),
                            ),
                            _ => None,
                        })
                        .collect();
                    // plan65 S21：全字面量嵌套 row 先折成文本字面量，外层才
                    // 进得了下面的文本直折叠分支（基行复合字段的位次承载）。
                    for e in exprs.iter_mut() {
                        if let Some(text) = nested_row_json_text(e) {
                            let v: sqlparser::ast::ValueWithSpan =
                                sqlparser::ast::Value::SingleQuotedString(text).into();
                            *e = Expr::Value(v);
                        }
                    }
                    if exprs.iter().all(|e| {
                        matches!(e, Expr::Value(_) | Expr::TypedString(_))
                    }) {
                        let items: Vec<String> = exprs
                            .iter()
                            .map(json_literal_to_json_text)
                            .collect();
                        let text = format!("[{}]", items.join(","));
                        let v: sqlparser::ast::ValueWithSpan =
                            sqlparser::ast::Value::SingleQuotedString(text).into();
                        *expr = Expr::Value(v);
                    } else {
                        *expr = make_array_call(exprs);
                        // 新构造的 make_array 不会再触发 pre_visit 计数，
                        // 这里补记以与 post_visit 的递减配平。
                        self.array_depth += 1;
                    }
                    self.changed = true;
                    return ControlFlow::Continue(());
                }
                // plan63 批 K：row_to_json/array_to_json 参数位的**数组 cast**
                // 剥除（`'{{1,5}}'::int[]` 的 cast 在 DF 规划层 Int32 折叠炸
                // ——Cast error 实锚；文本承载是 UDF 唯一可食形态）。
                if matches!(
                    f.name.0.as_slice(),
                    [ObjectNamePart::Identifier(id)]
                        if id.value.eq_ignore_ascii_case("array_to_json")
                            || id.value.eq_ignore_ascii_case("row_to_json")
                ) {
                    if let FunctionArguments::List(list) = &mut f.args {
                        for a in list.args.iter_mut() {
                            if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a {
                                // e: &mut Expr；Cast.expr 是 Box<Expr>
                                while let Expr::Cast { expr: inner, .. } = e {
                                    let taken = std::mem::replace(
                                        inner,
                                        Box::new(ast_value_placeholder()),
                                    );
                                    *e = *taken;
                                    self.changed = true;
                                }
                            }
                        }
                    }
                }
                *expr = Expr::Function(f);
                // visitor 下降进入参数继续处理嵌套 JSON 形态。
            } else {
                *expr = replaced;
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Rw { changed: false, array_depth: 0 };
    // plan65 S22：populate/record 族投影形态 → FROM 表函数行输出（元组文本）。
    // **必须置于表达式 visitor 之前**：visitor 的 record 分支
    // （`strip_custom_casts_in_args`，见 pre_visit_expr）会把首参
    // `::j_ordered_pair` 这类自定义 cast 剥掉——类型名丢了，域链三级
    // 解析就无从编 cols2 字段表，域形态全落裸 rowout（s22a 台账
    // 4 条 query_exec_error "record type cannot be resolved" + 8 条
    // 域形态 mm 实锤：json 1381/1386/1487/1492 + jsonb 1966/1971/
    // 2066/2071）。改写后的新 FROM 里 `row(1,2)` 基行仍会被 visitor
    // 折成文本基行（UDTF 兼容，与 FROM 形态同链）；record 分支对新
    // FROM 不重复注入提示（cast 已在改写内剥净、alias 为 None）。
    let rec_proj = rewrite_record_projection(stmt);
    // plan65 S24a：each 族投影形态 → FROM 表函数单列复合文本（rowout 模式）。
    // 与 record 改写形态互斥（函数名册不相交），单参护栏同款。
    let each_proj = rewrite_each_projection(stmt);
    // VisitorMut 入口方法是 `VisitMut::visit`（区别于 Visitor 的 `visit`，见 df_compat.rs）。
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut v);
    // plan63 批 C：SELECT 投影单表达式 jsonb_path_query → FROM 表函数（SRF 多行展开）。
    // 置于表达式 visitor 之后——命名参数剥壳（silent => / vars =>）先行。
    let srf = rewrite_jsonpath_srf(stmt);
    v.changed || srf || rec_proj || each_proj
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    /// 解析 + 改写 + 重渲染，返回改写后的 SQL 文本（AST 与文本同源纪律）。
    fn rewrite_text(sql: &str) -> String {
        let mut stmts = parse_sql(sql).expect("parse");
        let stmt = stmts.remove(0);
        assert!(needs_jsonop_rewrite(&stmt), "前置检查应命中: {sql}");
        let mut s2 = stmt;
        assert!(rewrite_jsonop(&mut s2), "改写应发生: {sql}");
        s2.to_string()
    }

    #[test]
    fn arrow_rewrites_to_json_get() {
        let out = rewrite_text("SELECT data -> 'a' FROM t");
        assert!(out.contains("json_get(data, 'a')"), "got: {out}");
    }

    /// plan65 S17 回归：`@@` 右操作数是 jsonpath 字面量（`'$…'`）时**不被**
    /// 全文检索层吃掉（旧行为：改写成 `match_against(...) > 0`，AtAt 节点
    /// 消失 → df_jsonop 前置检查永不命中 → 40 条 jsonb.slt `@@` 断言全落
    /// "Binary operator 'AtAt' is not supported"）。AST 须保 BinaryOp(AtAt)，
    /// 且能改写成 jsonpath_op_match。
    /// plan65 S17：`'12345.05'::jsonb::int2`（PG 截断小数得 12345）。
    /// json cast 剥除后若裸串直转整数，Arrow 拒带小数点的字符串
    /// （jsonb.slt:4499 族 6 条）——须插一层浮点中转。
    #[test]
    fn jsonb_to_int_cast_routes_through_double() {
        let out = rewrite_text("SELECT '12345.05'::jsonb::int2");
        assert!(
            out.contains("DOUBLE PRECISION"),
            "应插浮点中转: {out}"
        );
        // sqlparser 渲染 Int2 为大写 `INT2`
        assert!(out.to_uppercase().contains("INT2"), "目标整数类型须保留: {out}");
    }

    #[test]
    fn at_at_jsonpath_survives_fulltext_layer() {
        let stmts = parse_sql("SELECT '[1]' @@ '$[*] > 0'").unwrap();
        let text = stmts[0].to_string();
        assert!(text.contains("@@"), "jsonpath @@ 应原样保留: {text}");
        assert!(
            !text.contains("match_against"),
            "jsonpath @@ 不应落全文改写: {text}"
        );
        let out = rewrite_text("SELECT '[1]' @@ '$[*] > 0'");
        assert!(out.contains("jsonpath_op_match("), "got: {out}");
    }

    /// 解析形态探针（批 D 前置，转正回归）：@? / @@ / TypedString / _tz 均可达
    /// AST（sqlparser 0.62 PG 方言原生支持，实测 2026-10-16）。
    #[test]
    fn jsonpath_op_parse_shapes() {
        for sql in [
            "select jsonb '{\"a\": 12}' @? '$'",
            "select jsonb '[1]' @@ '$[*] > 0'",
            "select jsonb_path_query_tz('\"2020\"', '$')",
        ] {
            let stmts = parse_sql(sql).unwrap_or_else(|e| panic!("parse {sql}: {e}"));
            let text = stmts[0].to_string();
            let ok = text.contains("@?") || text.contains("@@") || text.contains("_tz")
                || text.contains("JSONB");
            assert!(ok, "形态丢失: {sql} => {text}");
        }
    }

    /// plan63 批 D：`jsonb 'x'` TypedString → 裸字符串。
    #[test]
    fn jsonb_typed_string_stripped() {
        let out = rewrite_text("SELECT jsonb '{\"a\": 1}' @? '$'");
        assert!(out.contains("'{\"a\": 1}'"), "TypedString 应剥成裸串: {out}");
        assert!(!out.contains("JSONB"), "前缀类型应剥净: {out}");
        assert!(
            out.contains("jsonpath_op_exists("),
            "@? 应改写为 op exists UDF: {out}"
        );
    }

    /// plan63 批 D：`@?` → exists(silent=false 软错吸收位)；`@@` → match。
    /// `:1037` 实锚：`@? '-$[*]'` on `["1",2,0,3]` → t（一元错误元素丢弃、
    //  存活值继续——silent=true 会在首错元素截断成空 → f，故必须 false）。
    #[test]
    fn at_question_at_at_rewritten() {
        let out = rewrite_text("SELECT '[1]' @? '$[0]'");
        assert!(
            out.contains("jsonpath_op_exists('[1]', '$[0]')"),
            "got: {out}"
        );
        let out2 = rewrite_text("SELECT '[1]' @@ '$[*] > 0'");
        assert!(
            out2.contains("jsonpath_op_match('[1]', '$[*] > 0')"),
            "got: {out2}"
        );
    }

    /// plan63 批 C：`silent => true` 剥壳为第 3 位置参（跳过 vars 的形态，
    /// DF55 命名参数 resolve 会落 Missing 'vars'，必须在转写层剥）。
    #[test]
    fn jsonpath_silent_named_arg_stripped() {
        let out = rewrite_text("SELECT jsonb_path_query('1', 'strict $[1]', silent => true)");
        assert!(
            out.contains("jsonb_path_query('1', 'strict $[1]', true)"),
            "got: {out}"
        );
        assert!(!out.contains("=>"), "命名参数应剥净: {out}");
    }

    /// `vars =>` 剥壳为第 3 位置参；vars + silent 同给时按 PG 签名序排列。
    #[test]
    fn jsonpath_vars_named_arg_stripped() {
        let out = rewrite_text(
            "SELECT jsonb_path_query('1', '$', vars => '{\"a\":1}', silent => false)",
        );
        assert!(
            out.contains("jsonb_path_query('1', '$', '{\"a\":1}', false)"),
            "got: {out}"
        );
        let out2 = rewrite_text("SELECT jsonb_path_exists('1', '$', vars => '{}')");
        assert!(out2.contains("jsonb_path_exists('1', '$', '{}')"), "got: {out2}");
    }

    /// 无命名参数且非 SRF 形态时不改（needs 前置检查不命中即零开销，直通既有链路）。
    #[test]
    fn jsonpath_positional_untouched() {
        let mut stmts =
            parse_sql("SELECT jsonb_path_query(t.j, '$') FROM t").expect("parse");
        let stmt = stmts.remove(0);
        assert!(
            !needs_jsonop_rewrite(&stmt),
            "带 FROM 的位置参数形态不应命中前置检查"
        );
    }

    /// plan63 批 C：SELECT 投影单表达式 jsonb_path_query → FROM 表函数（SRF 多行展开）。
    #[test]
    fn jsonpath_select_list_normalized_to_from() {
        let out = rewrite_text("SELECT jsonb_path_query('[1,2,3]', '$[*]')");
        assert!(out.contains("SELECT *"), "got: {out}");
        assert!(out.contains("FROM jsonb_path_query("), "got: {out}");
    }

    /// 标量语义面（query_array/first/exists/match）与多列投影不改写。
    #[test]
    fn jsonpath_non_srf_shapes_untouched() {
        let mut stmts =
            parse_sql("SELECT jsonb_path_query_array('[1,2,3]', '$[*]')").expect("parse");
        assert!(!rewrite_jsonop(&mut stmts[0]), "query_array 不应改写为 FROM");
        let mut stmts2 =
            parse_sql("SELECT 1, jsonb_path_query('[1]', '$')").expect("parse");
        assert!(!rewrite_jsonop(&mut stmts2[0]), "多列投影不应改写");
    }

    #[test]
    fn long_arrow_rewrites_to_json_get_text() {
        let out = rewrite_text("SELECT data ->> 'a' FROM t");
        assert!(out.contains("json_get_text(data, 'a')"), "got: {out}");
    }

    /// plan63 批 G：`#> array['f4','f6']` → 路径文本字面量。
    #[test]
    fn hash_arrow_array_literal() {
        let out = rewrite_text(
            "SELECT '{\"f2\":{\"f3\":1},\"f4\":{\"f5\":99,\"f6\":\"stringy\"}}' #> array['f4','f6']",
        );
        assert!(
            out.contains("json_path_get("),
            "应改写为 json_path_get: {out}"
        );
        assert!(out.contains("'{f4,f6}'"), "数组应转路径文本: {out}");
        // 混合 int 段
        let out2 = rewrite_text("SELECT j #> array['f2','1']");
        assert!(out2.contains("'{f2,1}'"), "got: {out2}");
    }

    #[test]
    fn hash_arrow_rewrites_to_json_path_get() {
        let out = rewrite_text("SELECT data #> '{a,b}' FROM t");
        assert!(out.contains("json_path_get(data, '{a,b}')"), "got: {out}");
    }

    #[test]
    fn hash_long_arrow_rewrites_to_json_path_get_text() {
        let out = rewrite_text("SELECT data #>> '{a,b}' FROM t");
        assert!(
            out.contains("json_path_get_text(data, '{a,b}')"),
            "got: {out}"
        );
    }

    #[test]
    fn at_arrow_rewrites_to_json_contains() {
        let out = rewrite_text("SELECT data @> '{\"a\":1}' FROM t");
        assert!(out.contains("json_contains(data, '{\"a\":1}')"), "got: {out}");
    }

    #[test]
    fn arrow_at_swaps_operands() {
        let out = rewrite_text("SELECT data <@ '{\"a\":1}' FROM t");
        // `data <@ x` ≡ `x @> data` → json_contains(x, data)
        assert!(
            out.contains("json_contains('{\"a\":1}', data)"),
            "got: {out}"
        );
    }

    #[test]
    fn nested_json_ops_rewrite_bottom_up() {
        // a->'b'->'c'：内层先改写，外层再改写，最终 json_get(json_get(a,'b'),'c')
        let out = rewrite_text("SELECT a -> 'b' -> 'c' FROM t");
        assert!(
            out.contains("json_get(json_get(a, 'b'), 'c')"),
            "got: {out}"
        );
    }

    #[test]
    fn array_index_form_rewrites_with_int_literal() {
        let out = rewrite_text("SELECT arr -> 2 FROM t");
        assert!(out.contains("json_get(arr, 2)"), "got: {out}");
    }

    #[test]
    fn ident_key_subscript_rewrites_to_jsonb_subscript_get() {
        // BATCH-123：`test_json[id]` 双裸标识符（jsonb.slt:4310/:4316 实锚）。
        let out = rewrite_text("SELECT length(id), test_json[id] FROM test_jsonb_subscript");
        assert!(
            out.contains("jsonb_subscript_get(test_json, id)"),
            "got: {out}"
        );
    }

    #[test]
    fn mixed_ident_subscript_untouched_for_plain_array_root() {
        // 保守边界：root 非裸标识符（函数/cast）+ 标识符下标 → 不触发本判据
        // （root 是 jsonish 时走 is_jsonish_expr 原路径，仍改写）。
        let out = rewrite_text("SELECT ('{\"a\": 1}'::jsonb)[k] FROM t");
        assert!(out.contains("jsonb_subscript_get"), "got: {out}");
    }

    #[test]
    fn non_json_ops_unchanged() {
        let sql = "SELECT a + b FROM t";
        let stmts = parse_sql(sql).unwrap();
        assert!(
            !needs_jsonop_rewrite(&stmts[0]),
            "纯算术不应触发 JSON 改写"
        );
    }
}

#[cfg(test)]
mod cast_strip_tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    /// plan62 F-01：JSON/JSONB/jsonpath cast 剥除（Unsupported SQL type 373 条面）。
    #[test]
    fn jsonb_cast_stripped() {
        let mut stmts = parse_sql("SELECT j::jsonb FROM t").expect("parse");
        let mut s = stmts.remove(0);
        assert!(needs_jsonop_rewrite(&s), "cast 应触发改写");
        assert!(rewrite_jsonop(&mut s), "cast 应被剥除");
        let out = s.to_string();
        assert!(!out.contains("JSONB"), "cast 应剥除: {out}");
        assert!(out.contains("j"), "内层表达式保留: {out}");
    }

    #[test]
    fn json_cast_and_nested_op() {
        // `j::jsonb -> 'a'`：cast 剥除 + 操作符改写并行（剥除后渲染残余括号
        // `(j)`——语义等价，断言按"含 json_get + j + 无 JSONB"锚定）。
        let mut stmts = parse_sql("SELECT (j::jsonb) -> 'a' FROM t").expect("parse");
        let mut s = stmts.remove(0);
        assert!(rewrite_jsonop(&mut s));
        let out = s.to_string();
        assert!(out.contains("json_get("), "got: {out}");
        assert!(out.contains("j"), "got: {out}");
        assert!(!out.to_ascii_uppercase().contains("JSONB"), "got: {out}");
    }

    #[test]
    fn jsonpath_cast_stripped() {
        let mut stmts = parse_sql("SELECT p::jsonpath FROM t").expect("parse");
        let mut s = stmts.remove(0);
        assert!(needs_jsonop_rewrite(&s));
        assert!(rewrite_jsonop(&mut s));
        let out = s.to_string();
        assert!(!out.to_ascii_lowercase().contains("jsonpath"), "got: {out}");
    }

    #[test]
    fn plain_cast_untouched() {
        let stmts = parse_sql("SELECT a::bigint FROM t").expect("parse");
        assert!(!needs_jsonop_rewrite(&stmts[0]), "bigint cast 不触发");
    }
}

#[cfg(test)]
mod batch_k_tests {
    use super::*;

    /// ROW 构造器 → make_array 改写 + row_to_json needs 门（json.slt:145 锚）。
    #[test]
    fn row_ctor_rewrites_to_make_array() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "SELECT row_to_json(row(1,'foo'))",
        )
        .expect("parse");
        assert!(
            needs_jsonop_rewrite(&stmts[0]),
            "row_to_json 应触发 needs 门"
        );
        rewrite_jsonop(&mut stmts[0]);
        let out = stmts[0].to_string();
        // 全字面量 ROW → JSON 数组文本直折叠（make_array 混合类型常量折叠
        // cast 炸——探针实锚；断言按批 K 终设计）
        assert!(
            out.contains("[1,\"foo\"]"),
            "ROW 字面量 → JSON 数组文本，got: {out}"
        );
        assert!(
            out.contains("row_to_json"),
            "函数名保留，got: {out}"
        );
    }

    /// array_to_json 参数位数组 cast 剥除（json.slt:140 锚）。
    #[test]
    fn array_cast_stripped_for_array_to_json() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "SELECT array_to_json('{{1,5}}'::int[])",
        )
        .expect("parse");
        assert!(needs_jsonop_rewrite(&stmts[0]));
        rewrite_jsonop(&mut stmts[0]);
        let out = stmts[0].to_string();
        assert!(
            !out.contains(":: INT"),
            "cast 应剥除，got: {out}"
        );
    }

    /// plan65 S22：populate 族投影形态 → FROM 表函数行输出。有类型名时
    /// 字段表提示 + rowout 标记齐上（jsrec 复合镜像，无需 CREATE TYPE——
    /// 测试进程无镜像，走 needs 门 + rowout 标记最小断言；字段表链路由
    /// 语料对拍 json.slt:1369 验证）。
    #[test]
    fn record_projection_rewrites_to_rowout_table() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "SELECT json_populate_record(row(1,2), '{\"f1\": 0, \"f2\": 1}')",
        )
        .expect("parse");
        assert!(needs_jsonop_rewrite(&stmts[0]), "record 族应触发 needs 门");
        assert!(
            rewrite_jsonop(&mut stmts[0]),
            "投影形态应改写"
        );
        let out = stmts[0].to_string();
        assert!(
            out.contains("__pks_rowout"),
            "rowout 标记应注入，got: {out}"
        );
        assert!(
            out.to_uppercase().contains("FROM"),
            "应改写为 FROM 表函数，got: {out}"
        );
        assert!(
            out.contains("row_output"),
            "投影应折单列 row_output，got: {out}"
        );
        // 裸 row 基行（无类型名）：无 cols2 提示、UDTF 运行时推 specs。
        assert!(
            !out.contains("__pks_cols2"),
            "无类型名不编字段表（UDTF 按文档键序），got: {out}"
        );
    }

    /// plan65 S24a：each 族投影形态 → FROM 表函数单列复合文本（rowout）。
    /// 四名全收（json_each 锚），双参/含列引用不改写护栏。
    #[test]
    fn each_projection_rewrites_to_rowout_table() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "select json_each('{\"f1\":[1,2,3]}')",
        )
        .expect("parse");
        assert!(needs_jsonop_rewrite(&stmts[0]), "each 族应触发 needs 门");
        assert!(rewrite_jsonop(&mut stmts[0]), "投影形态应改写");
        let out = stmts[0].to_string();
        assert!(out.contains("__pks_rowout"), "rowout 标记应注入，got: {out}");
        assert!(
            out.contains("row_output"),
            "投影应折单列 row_output，got: {out}"
        );
        // 双参形态不存在于 each 族（单参 SRF），非名单函数不动。
        let mut keep = crate::sql_compat::parser::parse_sql(
            "SELECT jsonb_each_text(doc) FROM t",
        )
        .expect("parse");
        // needs 门命中（函数名在册），含列引用 → 不改写。
        assert!(needs_jsonop_rewrite(&keep[0]));
        let changed = rewrite_jsonop(&mut keep[0]);
        let out2 = keep[0].to_string();
        assert!(
            !out2.contains("__pks_rowout") || !changed,
            "含列引用实参不应改写，got: {out2}"
        );
    }

    /// plan65 S25-B3：jsonb 结构化比较六族改写——裸列 + JSON 形裸字面量
    /// 触发（jsonb.slt:2666 形态）；非 JSON 形字面量不误伤。
    #[test]
    fn jsonb_comparison_rewrites_to_cmp_udf() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "SELECT count(*) FROM testjsonb WHERE j > '{\"p\":1}'",
        )
        .expect("parse");
        assert!(needs_jsonop_rewrite(&stmts[0]), "比较族应触发 needs 门");
        assert!(rewrite_jsonop(&mut stmts[0]), "应改写");
        let out = stmts[0].to_string();
        assert!(
            out.contains("jsonb_gt"),
            "应改写为 jsonb_gt，got: {out}"
        );
        // 普通文本比较（非 JSON 形字面量）不误伤。
        let mut keep = crate::sql_compat::parser::parse_sql(
            "SELECT count(*) FROM t WHERE name > 'abc'",
        )
        .expect("parse");
        assert!(
            !needs_jsonop_rewrite(&keep[0]),
            "普通文本比较不应触发 needs 门"
        );
    }

    /// plan65 S25-B3：object_keys 投影面 → unnest(jsonb_object_keys_arr)。
    /// 裸投影（json.slt:517 形态）与聚合子查询（json.slt:529）双锚。
    #[test]
    fn object_keys_projection_rewrites_to_unnest() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "SELECT json_object_keys(test_json) FROM test_json WHERE json_type = 'object'",
        )
        .expect("parse");
        assert!(needs_jsonop_rewrite(&stmts[0]), "object_keys 应触发 needs 门");
        assert!(rewrite_jsonop(&mut stmts[0]), "应改写");
        let out = stmts[0].to_string();
        assert!(
            out.contains("unnest") && out.contains("jsonb_object_keys_arr"),
            "应改写为 unnest(jsonb_object_keys_arr(…))，got: {out}"
        );
    }

    /// plan65 S22：基行含外层列引用（`row(i,50)`，json.slt:1447）不改写
    /// ——表函数实参须常量，改写会丢行数语义（每外层行一次调用）。
    /// 注意：S21 行折叠（全字面量→文本、含标识符→make_array）先于本改写
    /// 跑，`row(i,50)` 会变成 `make_array(i, 50)`——断言锚折叠后形态。
    #[test]
    fn record_projection_with_column_ref_base_kept() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "SELECT i, json_populate_recordset(row(i,50), '[{\"f1\":\"42\"}]') FROM (VALUES (1),(2)) v(i)",
        )
        .expect("parse");
        // needs 门命中（record 族在投影），但改写不动该函数。
        assert!(needs_jsonop_rewrite(&stmts[0]));
        let changed = rewrite_jsonop(&mut stmts[0]);
        let out = stmts[0].to_string();
        // 若有其他改写发生（这里没有），不误伤断言。
        assert!(
            !out.contains("__pks_rowout") || !changed,
            "含列引用的基行不应注入 rowout，got: {out}"
        );
        // 函数仍在投影位（未改成 FROM 表函数），FROM 子句原样保留。
        assert!(
            out.contains("json_populate_recordset(make_array(i, 50)"),
            "基行应保留在投影函数里（S21 折叠为 make_array），got: {out}"
        );
        assert!(
            out.contains("FROM (VALUES"),
            "原 FROM 子句应保留，got: {out}"
        );
    }

    /// plan65 S22：原查询带 FROM 的投影形态不改写——UDTF 改写会覆盖
    /// `sel.from` 丢行数语义（`SELECT f(...) FROM t` 每外层行一次调用）。
    #[test]
    fn record_projection_with_from_clause_kept() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "SELECT json_populate_record(row(1,2), '{\"f1\": 0}') FROM (VALUES (1)) v(x)",
        )
        .expect("parse");
        assert!(needs_jsonop_rewrite(&stmts[0]));
        let changed = rewrite_jsonop(&mut stmts[0]);
        let out = stmts[0].to_string();
        assert!(
            !out.contains("__pks_rowout") || !changed,
            "带 FROM 的查询不应改写为表函数，got: {out}"
        );
        assert!(
            out.contains("FROM (VALUES"),
            "原 FROM 子句应保留，got: {out}"
        );
    }

    /// plan65 S22：多维数组编型——sqlparser 嵌套 Array 建模的层数照实编
    /// （`int4[][]` 两层，此前降维一层）。
    #[test]
    fn multi_dim_array_type_text_keeps_layers() {
        let mut stmts = crate::sql_compat::parser::parse_sql(
            "SELECT * FROM json_to_record('{\"ia2\": [[1,2],[3,4]]}') AS x(ia2 int4[][])",
        )
        .expect("parse");
        assert!(rewrite_jsonop(&mut stmts[0]));
        let out = stmts[0].to_string();
        assert!(
            out.contains("int4[][]"),
            "二维列应编两层 []（此前降维 int4[]），got: {out}"
        );
    }
}

/// plan71 P0-②（BATCH-144）：range 无 token 运算符的**文本级预改写**——
/// `&<` `&>` `-|-` `|<<` `>>` 在 sqlparser 0.62 无 Token（ParserError 拦在
/// parse 前，AST 层无从改写），在 route 入口把**含这些符号的 SQL** 做
/// 引号/注释感知的符号替换为函数调用形态（操作数原样保留、符号改写——
/// `a &< b` → `a __pks_rnl b`，由下方 `rewrite_range_text_ops` 包成
/// `range_not_extend_right(a, b)` 的**中缀占位形态**再进 parse：占位符
/// `__pks_rnl` 等被 sqlparser 当作普通自定义中缀算符解析吗？——不，
/// 稳妥路径：直接替换为**逗号并包**不可行（操作数边界），故采用
/// `__pks_RANGE_OP_<name>__(a, b)` 的**前缀调用占位**：文本级做操作数
/// 边界扫描（BATCH-142 operand 边界同款回溯/前吞），把中缀式整体改写
/// 为函数调用。无符号命中返回 None（零开销）。
pub(crate) fn rewrite_range_text_ops(sql: &str) -> Option<String> {
    const OPS: [(&str, &str); 5] = [
        ("&<", "range_not_extend_right"),
        ("&>", "range_not_extend_left"),
        ("-|-", "range_adjacent"),
        ("|<<", "range_strictly_left"),
        (">>", "range_strictly_right"),
    ];
    if !OPS.iter().any(|(sym, _)| sql.contains(sym)) {
        return None;
    }
    // 逐符号扫描（引号/注释感知跳过），中缀 → f(left, right) 前缀化。
    // 操作数左界：回溯配对（括号/引号串/标识符链/函数调用组）；
    // 右界：对称前吞。简单形态（语料面）足够。
    let mut out: Option<String> = None;
    let mut work = sql.to_string();
    for (sym, fname) in OPS {
        loop {
            let Some(pos) = find_outside_quotes(&work, sym) else { break };
            let Some(lstart) = scan_operand_left(&work, pos) else { break };
            let Some(rend) = scan_operand_right(&work, pos + sym.len()) else { break };
            let left = work[lstart..pos].trim().to_string();
            let right = work[pos + sym.len()..rend].trim().to_string();
            let replaced = format!("{fname}({left}, {right})");
            work = format!("{}{}{}", &work[..lstart], replaced, &work[rend..]);
            out = Some(work.clone());
        }
    }
    out
}

/// plan71 零查询解锁⑫：PG 几何前缀/无 token 算符文本改写——sqlparser
/// 无这些 Token（ParserError 拦 parse 前，geometry.slt:7-:34 族实锚）。
/// 前缀算符 → UDF 调用（几何 UDF 族见 pks-sql-compat geometry 函数）：
///   @-@ x   → length of lseg/path      (geometry_length)
///   @@ x    → center of lseg/box/circle(geometry_center)
///   ?| x    → is vertical              (geometry_is_vertical)
///   ?- x    → is horizontal            (geometry_is_horizontal)
///   ## a b  → closest point a↔b        (geometry_closest_point, 中缀)
///   <-> a b → distance a↔b             (geometry_distance, 中缀)
pub(crate) fn rewrite_geometry_text_ops(sql: &str) -> Option<String> {
    // 前缀单目（注意 @@ 不得误伤 @>）与中缀双目分组；中缀先长后短防
    // 前缀吞噬（## 在 <-> 前）。
    const PREFIX_OPS: [(&str, &str); 4] = [
        ("@-@", "geometry_length"),
        ("?|", "geometry_is_vertical"),
        ("?-", "geometry_is_horizontal"),
        ("@@", "geometry_center"),
    ];
    const INFIX_OPS: [(&str, &str); 2] = [
        ("##", "geometry_closest_point"),
        ("<->", "geometry_distance"),
    ];
    // plan71 ⑫扩展：box 中缀比较算子（box.slt:37 族 41 条 stmt_err——
    // >>/<< 左右扫、&>&< 不延伸、|&> 等 quad 变体、@>/<@ 包含）。语义
    // 落 geometry_box_compare(左, 右, 'op') 统一 UDF。
    const BOX_CMP_OPS: [(&str, &str); 8] = [
        ("|&>", "box_q_above_overlap"),
        ("<<|", "box_q_left_overlap"),
        ("&<|", "box_q_below_overlap"),
        ("|>>", "box_q_below_strict"),
        ("&>", "box_not_extend_left"),
        ("&<", "box_not_extend_right"),
        (">>", "box_strictly_above"),
        ("<<", "box_strictly_below"),
    ];
    let mut hit = false;
    for (sym, _) in PREFIX_OPS.iter().chain(INFIX_OPS.iter()) {
        if sql.contains(sym) {
            hit = true;
            break;
        }
    }
    if !hit {
        return None;
    }
    let mut work = sql.to_string();
    let mut out: Option<String> = None;
    // 前缀单目：sym 后取一个操作数
    for (sym, fname) in PREFIX_OPS {
        loop {
            let Some(pos) = find_outside_quotes(&work, sym) else { break };
            // 左界须是 `( ` 或 `,` 或行首（前缀算符的语法位）
            let before_ok = pos == 0
                || matches!(work.as_bytes()[pos - 1], b'(' | b',' | b' ');
            if !before_ok {
                // 跳过本次（避免误伤串内）——从 pos+1 找下一处
                let rest = &work[pos + sym.len()..];
                if let Some(next) = find_outside_quotes(rest, sym) {
                    let _ = next;
                }
                break;
            }
            let Some(rend) = scan_operand_right(&work, pos + sym.len()) else { break };
            let arg = work[pos + sym.len()..rend].trim().to_string();
            let replaced = format!("{fname}({arg})");
            work = format!("{}{}{}", &work[..pos], replaced, &work[rend..]);
            out = Some(work.clone());
        }
    }
    // 中缀双目：复用 range 同款操作数扫描
    for (sym, fname) in INFIX_OPS {
        loop {
            let Some(pos) = find_outside_quotes(&work, sym) else { break };
            let Some(lstart) = scan_operand_left(&work, pos) else { break };
            let Some(rend) = scan_operand_right(&work, pos + sym.len()) else { break };
            let left = work[lstart..pos].trim().to_string();
            let right = work[pos + sym.len()..rend].trim().to_string();
            let replaced = format!("{fname}({left}, {right})");
            work = format!("{}{}{}", &work[..lstart], replaced, &work[rend..]);
            out = Some(work.clone());
        }
    }
    // box 比较算子族（多字符优先序：|&>/<<| 先于 &>/&< 先于 >>/<<——
    // 否则 `&>` 会把 `|&>` 的尾部吃掉）
    for (sym, fname) in BOX_CMP_OPS {
        loop {
            let Some(pos) = find_outside_quotes(&work, sym) else { break };
            let Some(lstart) = scan_operand_left(&work, pos) else { break };
            let Some(rend) = scan_operand_right(&work, pos + sym.len()) else { break };
            let left = work[lstart..pos].trim().to_string();
            let right = work[pos + sym.len()..rend].trim().to_string();
            let replaced = format!("geometry_box_compare({left}, {right}, '{fname}')");
            work = format!("{}{}{}", &work[..lstart], replaced, &work[rend..]);
            out = Some(work.clone());
        }
    }
    out
}

/// 引号（'/"/`）与行注释（--）外的首个 sym 位置。
fn find_outside_quotes(s: &str, sym: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        match quote {
            Some(q) => {
                if b[i] == q {
                    quote = None;
                }
            }
            None => {
                match b[i] {
                    b'\'' | b'"' | b'`' => quote = Some(b[i]),
                    b'-' if i + 1 < b.len() && b[i + 1] == b'-' => {
                        // 行注释：跳到行尾
                        while i < b.len() && b[i] != b'\n' {
                            i += 1;
                        }
                    }
                    _ => {
                        if s[i..].starts_with(sym) {
                            return Some(i);
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// 操作数左界（BATCH-142 operand_left 同款：括号配对/串整体/词链回吞）。
fn scan_operand_left(s: &str, op_pos: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut j = op_pos;
    while j > 0 && (b[j - 1] as char).is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 {
        return None;
    }
    if b[j - 1] == b')' {
        let mut depth = 0i32;
        let mut k = j;
        while k > 0 {
            k -= 1;
            match b[k] {
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        // 函数名吸附：f( 形态时继续回吞词
                        let mut m = k;
                        while m > 0 && (b[m - 1].is_ascii_alphanumeric() || b[m - 1] == b'_') {
                            m -= 1;
                        }
                        return Some(m);
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    // 词/点链/串
    let mut m = j;
    if b[m - 1] == b'\'' || b[m - 1] == b'"' {
        let q = b[m - 1];
        m -= 1;
        while m > 0 && b[m - 1] != q {
            m -= 1;
        }
        return Some(m.saturating_sub(1));
    }
    while m > 0 && (b[m - 1].is_ascii_alphanumeric() || b[m - 1] == b'_' || b[m - 1] == b'.') {
        m -= 1;
    }
    Some(m)
}

/// 操作数右界（对称：括号配对/串整体/词链前吞）。
fn scan_operand_right(s: &str, start: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut j = start;
    while j < b.len() && (b[j] as char).is_ascii_whitespace() {
        j += 1;
    }
    if j >= b.len() {
        return None;
    }
    if b[j] == b'(' {
        let mut depth = 0i32;
        let mut k = j;
        while k < b.len() {
            match b[k] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(k + 1);
                    }
                }
                _ => {}
            }
            k += 1;
        }
        return None;
    }
    if b[j] == b'\'' || b[j] == b'"' {
        let q = b[j];
        let mut k = j + 1;
        while k < b.len() && b[k] != q {
            k += 1;
        }
        return Some((k + 1).min(b.len()));
    }
    let mut k = j;
    while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_' || b[k] == b'.') {
        k += 1;
    }
    // plan71 修正：`numrange(3.0, 70.0)` 是"词+括号组"一体——词链吞完后
    // 紧随非空字符若是 `(` 继续配对（否则截成 `numrange)`，插桩实锚）。
    while k < b.len() && (b[k] as char).is_ascii_whitespace() {
        k += 1;
    }
    if k < b.len() && b[k] == b'(' {
        let mut depth = 0i32;
        while k < b.len() {
            match b[k] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(k + 1);
                    }
                }
                _ => {}
            }
            k += 1;
        }
    }
    Some(k)
}

/// plan71 零查询解锁⑤：全文检索家族 cast 判定（tsvector/tsquery 目标）。
fn is_ft_family_cast(expr: &Expr) -> bool {
    matches!(expr, Expr::Cast { data_type, .. } if match data_type {
        sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
            matches!(parts.as_slice(), [ObjectNamePart::Identifier(id)] if {
                matches!(id.value.to_ascii_lowercase().as_str(), "tsvector" | "tsquery")
            })
        }
        _ => false,
    })
}

/// tsvector 字面量规范形：词素按空白切分、**数字形态词素加引号**（PG 渲染
/// 规则——纯数字/含标点 lexeme 需引号区分位置权重），其余原样。
fn normalize_tsvector_literal(s: &str) -> String {
    s.split_ascii_whitespace()
        .map(|w| {
            let needs_quote =
                !w.is_empty() && w.chars().all(|c| c.is_ascii_digit() || c == ':');
            if needs_quote && !w.starts_with('\'') {
                format!("'{w}'")
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// tsquery 字面量规范形（plan71 零查询解锁⑤修正，tstypes.slt:115/120
/// PG 源 out 铁证：lexeme **恒带引号**（`!'1'`/`'1' | '2'`），算子两侧
/// 空格分隔）。保守口径：引号化非算子/括号 token；`&`/`|` 算子两侧
/// 补空格。
fn normalize_tsquery_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    let mut prev_emit = false; // 前一 token 是否为"词素/右括号"（决定隐式 AND 空格）
    let mut it = s.split_ascii_whitespace().peekable();
    while let Some(tok) = it.next() {
        match tok {
            "|" | "&" => {
                out.push(' ');
                out.push_str(tok);
                out.push(' ');
                prev_emit = false;
            }
            "!" => {
                out.push(' ');
                out.push('!');
                prev_emit = false;
            }
            "(" => {
                out.push(' ');
                out.push('(');
                out.push(' ');
                prev_emit = false;
            }
            ")" => {
                out.push(')');
                out.push(' ');
                prev_emit = true;
            }
            w => {
                if prev_emit {
                    out.push(' '); // PG 隐式 AND 渲染为空格
                }
                // 内嵌算子拆分（`1|2` 是单 token——split_ascii_whitespace
                // 不分 |）：按 | & ! ( ) 切开逐段处理，词素引号、算子留外
                let mut seg = String::new();
                let mut flush_seg = |seg: &mut String, out: &mut String, prev: &mut bool| {
                    if seg.is_empty() {
                        return;
                    }
                    if *prev {
                        out.push(' ');
                    }
                    if seg.starts_with('\'') && seg.ends_with('\'') && seg.len() >= 2 {
                        out.push_str(seg);
                    } else {
                        out.push('\'');
                        out.push_str(seg);
                        out.push('\'');
                    }
                    *prev = true;
                    seg.clear();
                };
                for ch in w.chars() {
                    match ch {
                        '|' | '&' => {
                            flush_seg(&mut seg, &mut out, &mut prev_emit);
                            out.push(' ');
                            out.push(ch);
                            out.push(' ');
                            prev_emit = false;
                        }
                        '!' => {
                            flush_seg(&mut seg, &mut out, &mut prev_emit);
                            out.push(' ');
                            out.push('!');
                            prev_emit = false;
                        }
                        '(' => {
                            flush_seg(&mut seg, &mut out, &mut prev_emit);
                            out.push_str(" ( ");
                            prev_emit = false;
                        }
                        ')' => {
                            flush_seg(&mut seg, &mut out, &mut prev_emit);
                            out.push_str(" ) ");
                            prev_emit = true;
                        }
                        _ => seg.push(ch),
                    }
                }
                flush_seg(&mut seg, &mut out, &mut prev_emit);
            }
        }
    }
    out.trim().to_string()
}

/// plan71 零查询解锁⑨：multirange 家族 cast 判定（*multirange 目标）。
fn is_mr_family_cast(expr: &Expr) -> bool {
    matches!(expr, Expr::Cast { data_type, .. } if match data_type {
        sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
            matches!(parts.as_slice(), [ObjectNamePart::Identifier(id)] if {
                id.value.to_ascii_lowercase().ends_with("multirange")
            })
        }
        _ => false,
    })
}

/// multirange 字面量规范形（PG 语义，multirangetypes.slt:56-141 铁锚）：
/// `{ empty, empty }`→`{}`（空集剔除）；`{[,z]}`→`{(,z)}`（无穷界开括号）；
/// `{[a,]}`→`{[a,)}`；text 词素按需引号（纯字母数字裸；含空格/括号/
/// 反斜杠/引号 → `"` 包裹，内部 `"` 与 `\` 翻倍转义）；相邻段排序合并
/// 是语义级操作留批。
fn normalize_multirange_literal(s: &str) -> String {
    let t = s.trim();
    if !(t.starts_with('{') && t.ends_with('}')) {
        return s.to_string();
    }
    let inner = &t[1..t.len() - 1];
    if inner.trim().is_empty() {
        return "{}".to_string();
    }
    // 顶层逗号分割（括号/引号深度感知）
    let mut segs: Vec<&str> = Vec::new();
    {
        let b = inner.as_bytes();
        let mut depth = 0i32;
        let mut quote = false;
        let mut start = 0usize;
        for (i, &c) in b.iter().enumerate() {
            match c {
                b'"' if depth > 0 => quote = !quote,
                b'(' | b'[' if !quote => depth += 1,
                b')' | b']' if !quote => depth -= 1,
                b',' if depth == 0 && !quote => {
                    segs.push(inner[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        segs.push(inner[start..].trim());
    }
    // 界值归一（plan71 零查询解锁⑩修正，:61/:96/:101-:111 实锚）：
    // - 已引词素（`"…"`）：去外层引号 + 反转义（`""`→`"`、`\\`→`\`），
    //   再走按需引号（幂等）；
    // - 非引号词素：trim 首尾空白；**trim 后空但原文含空白** → 词素是
    //   空白串（`'[ , ]'` 期望 `[" "," "]`），不能当无穷界。
    let lexeme = |raw: &str| -> String {
        let r = raw.trim();
        if r.len() >= 2 && r.starts_with('"') && r.ends_with('"') {
            let inner_l = &r[1..r.len() - 1];
            let mut out = String::with_capacity(inner_l.len());
            let mut ch = inner_l.chars();
            while let Some(c) = ch.next() {
                match c {
                    '"' => {
                        if ch.clone().next() == Some('"') {
                            ch.next();
                            out.push('"');
                        }
                    }
                    '\\' => {
                        if ch.clone().next() == Some('\\') {
                            ch.next();
                        }
                        out.push('\\');
                    }
                    _ => out.push(c),
                }
            }
            return out;
        }
        if r.is_empty() && !raw.is_empty() {
            // 原文非空但 trim 空：空白词素——取原文（首空白字符语义）
            return raw.to_string();
        }
        r.to_string()
    };
    let quote_lexeme = |v: &str| -> String {
        let needs = !v.chars().all(|c| c.is_ascii_alphanumeric());
        if !needs || v.is_empty() {
            v.to_string()
        } else {
            let esc = v.replace('\\', "\\\\").replace('"', "\"\"");
            format!("\"{esc}\"")
        }
    };
    let mut parts: Vec<String> = Vec::new();
    for seg in segs {
        let seg = seg.trim();
        if seg.is_empty() || seg.eq_ignore_ascii_case("empty") {
            continue;
        }
        let sb = seg.as_bytes();
        if sb.len() < 3 {
            continue;
        }
        let lo_inc = matches!(sb[0], b'[');
        let up_inc = matches!(sb[sb.len() - 1], b']');
        // 顶层逗号分割界值（引号深度感知）
        let mut split = None;
        {
            let mut q = false;
            for i in 1..sb.len() - 1 {
                match sb[i] {
                    b'"' => q = !q,
                    b',' if !q => {
                        split = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
        }
        let Some(sp) = split else { continue };
        let lo = lexeme(&seg[1..sp]);
        let hi = lexeme(&seg[sp + 1..sb.len() - 1]);
        let lo_b = if lo.is_empty() { '(' } else if lo_inc { '[' } else { '(' };
        let hi_b = if hi.is_empty() { ')' } else if up_inc { ']' } else { ')' };
        let lo_q = quote_lexeme(&lo);
        let hi_q = quote_lexeme(&hi);
        parts.push(format!("{lo_b}{lo_q},{hi_q}{hi_b}"));
    }
    format!("{{{}}}", parts.join(","))
}

/// plan71 零查询解锁⑪：PG 日期时间字面量 → ISO 规范形（Arrow parser 只认
/// ISO；horology.slt:59-:144 实锚）。覆盖：`M/D/Y[ H:M:S[.f]][±TZ]` /
/// `M.D.Y …` / `D.M.Y …` / `Y M D` 空格式月名；时刻 `T040506.789` 去 T
/// 前缀。无法无损转换返回 None（儒略日 J 前缀/时区名等留批）。
fn normalize_pg_datetime_literal(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    // 日期段与时段按首个空白分离
    let (date_part, rest) = match t.find(' ') {
        Some(i) => (&t[..i], t[i + 1..].trim_start()),
        None => (t, ""),
    };
    let iso_date = parse_pg_date(date_part)?;
    let mut out = iso_date;
    if !rest.is_empty() {
        let time_part = rest.trim_start_matches('T');
        out.push(' ');
        out.push_str(&time_part.replace(' ', " "));
    }
    Some(out)
}

/// 日期段（无时间）→ `YYYY-MM-DD`。支持 `M/D/Y`、`M.D.Y`、`D.M.Y`（>12
/// 的首段按日）、月名三字母（`Jan 18, 2001` 无逗号空格段在调用方已切）。
fn parse_pg_date(d: &str) -> Option<String> {
    let d = d.trim();
    if d.contains('/') || d.contains('.') {
        let sep = if d.contains('/') { '/' } else { '.' };
        let parts: Vec<&str> = d.split(sep).collect();
        if parts.len() != 3 {
            return None;
        }
        let a: u32 = parts[0].parse().ok()?;
        let b: u32 = parts[1].parse().ok()?;
        let y: i32 = parts[2].parse().ok()?;
        // plan71 ⑪修正：首段>12 只能是日（欧式 D.M.Y）；否则按 US 式 M/D
        //（horology.slt:131 `12.27.2001`=12 月 27 日——PG DateStyle=US
        // 默认，M.D.Y 歧义时 US 优先，:144 `27.12.2001` 走首段>12 分岔）
        let (m, day) = if a > 12 { (b, a) } else { (a, b) };
        if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
            return None;
        }
        return Some(format!("{y:04}-{m:02}-{day:02}"));
    }
    // `YYYYMMDD` 紧凑格式（PG 接受）
    if d.len() == 8 && d.chars().all(|c| c.is_ascii_digit()) {
        let y: i32 = d[0..4].parse().ok()?;
        let m: u32 = d[4..6].parse().ok()?;
        let day: u32 = d[6..8].parse().ok()?;
        if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
            return None;
        }
        return Some(format!("{y:04}-{m:02}-{day:02}"));
    }
    // `YYMMDD` 紧凑格式（date.slt:115 `990108`——PG 两字节年，1~49→2000+，
    // 50~99→1900+，同 word 形规则）
    if d.len() == 6 && d.chars().all(|c| c.is_ascii_digit()) {
        let y2: i32 = d[0..2].parse().ok()?;
        let m: u32 = d[2..4].parse().ok()?;
        let day: u32 = d[4..6].parse().ok()?;
        let y = if y2 <= 49 { 2000 + y2 } else { 1900 + y2 };
        if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
            return None;
        }
        return Some(format!("{y:04}-{m:02}-{day:02}"));
    }
    None
}

/// plan71 零查询解锁⑬：`time with time zone` 字面量规范形——
/// `T040506.789 +08`→`04:05:06.789+08`（PG 渲染文本；剥 T、时区去空格）。
/// 仅简单时刻+数字偏移形态；时区名（America/…）返回 None 留批。
pub(crate) fn normalize_timetz_public(s: &str) -> Option<String> {
    normalize_timetz_literal(s)
}

fn normalize_timetz_literal(s: &str) -> Option<String> {
    let t = s.trim();
    let mut out = String::with_capacity(t.len());
    let mut in_tz = false;
    for (i, ch) in t.char_indices() {
        match ch {
            'T' | 't' if i == 0 => continue, // 前缀 T 剥除
            ' ' => {
                // 时刻与时区间的空白：时区段内也剥
                let rest = t[i..].trim_start();
                if rest.starts_with('+')
                    || rest.starts_with('-')
                    || rest.chars().all(|c| c.is_ascii_alphabetic() || c == '/' || c == ' ')
                {
                    in_tz = true;
                    continue;
                }
                out.push(' ');
            }
            _ => {
                if in_tz && ch == ' ' {
                    continue;
                }
                out.push(ch);
            }
        }
    }
    if out.is_empty() || out.contains("America") || out.contains('/') {
        return None; // 时区名形态留批
    }
    // 紧凑时刻 `040506.789` → `04:05:06.789`（PG 渲染恒带冒号）
    let head = out.split(['+', '-']).next().unwrap_or(&out);
    let (hhmmss, frac) = match head.split_once('.') {
        Some((h, f)) => (h, Some(f)),
        None => (head, None),
    };
    if hhmmss.len() == 6 && hhmmss.chars().all(|c| c.is_ascii_digit()) {
        let mut iso = format!("{}:{}:{}", &hhmmss[0..2], &hhmmss[2..4], &hhmmss[4..6]);
        if let Some(f) = frac {
            iso.push('.');
            iso.push_str(f);
        }
        let tz = &out[head.len()..];
        return Some(format!("{iso}{tz}"));
    }
    Some(out)
}

/// plan71 ㉒续：PG 词形日期 → ISO（`18-Jan-1999`/`January 8, 99`/
/// `99-Jan-08`——date.slt 45 条 stmt_error 主体词形）。紧凑 6/8 位数字
/// 由 normalize_pg_datetime_literal 的 YYYYMMDD 分支覆盖，此处只收
/// 月名/短横线变体。两千年系缩写年（<100）按 PG 规则：1~49 加 2000，
/// 50~99 加 1900。
fn normalize_pg_date_word_literal(s: &str) -> Option<String> {
    let t = s.trim().trim_end_matches(',');
    const MONTHS: [(&str, u32); 12] = [
        ("jan", 1), ("feb", 2), ("mar", 3), ("apr", 4),
        ("may", 5), ("jun", 6), ("jul", 7), ("aug", 8),
        ("sep", 9), ("oct", 10), ("nov", 11), ("dec", 12),
    ];
    let find_month = |w: &str| -> Option<u32> {
        let wl = w.to_ascii_lowercase();
        MONTHS.iter().find(|(m, _)| wl.starts_with(m)).map(|(_, n)| *n)
    };
    let norm_year = |y: i32| -> i32 {
        if (1..=49).contains(&y) { 2000 + y } else if (50..=99).contains(&y) { 1900 + y } else { y }
    };
    // DD-Mon-YYYY / DD-Mon-YY / YY-Mon-DD（date.slt:133 `99-Jan-08`——
    // 首段两位数字年 + 中段月名；PG DateStyle 语境词形首数字段按年）
    let parts: Vec<&str> = t.split('-').collect();
    if parts.len() == 3 {
        if let (Ok(d), Some(m)) = (parts[0].trim().parse::<u32>(), find_month(parts[1])) {
            if let Ok(y) = parts[2].trim().parse::<i32>() {
                let (y, d) = (norm_year(y), d);
                if (1..=12).contains(&m) && (1..=31).contains(&d) {
                    return Some(format!("{:04}-{:02}-{:02}", y, m, d));
                }
            }
        }
        if let (Ok(y), Some(m), Ok(d)) = (
            parts[0].trim().parse::<i32>(),
            find_month(parts[1]),
            parts[2].trim().parse::<u32>(),
        ) {
            if parts[0].trim().len() == 2 {
                let (y, d) = (norm_year(y), d);
                if (1..=12).contains(&m) && (1..=31).contains(&d) {
                    return Some(format!("{:04}-{:02}-{:02}", y, m, d));
                }
            }
        }
    }
    // Mon DD, YYYY / Mon DD YYYY / Mon-DD-YY / YY Mon DD（逗号已剥；
    // date.slt:149 `Jan-08-99` 横线词形/`:163` `99 Jan 08` 空格前年）
    let hyphen_word = t.replace('-', " ");
    let parts: Vec<&str> = hyphen_word.split_ascii_whitespace().collect();
    if parts.len() == 3 {
        // Mon DD YY
        if let (Some(m), Ok(d), Ok(y)) = (
            find_month(parts[0]),
            parts[1].trim_end_matches(',').parse::<u32>(),
            parts[2].parse::<i32>(),
        ) {
            let (y, d) = (norm_year(y), d);
            if (1..=12).contains(&m) && (1..=31).contains(&d) {
                return Some(format!("{:04}-{:02}-{:02}", y, m, d));
            }
        }
        // YY Mon DD（首段两位数字年）
        if let (Ok(y), Some(m), Ok(d)) = (
            parts[0].parse::<i32>(),
            find_month(parts[1]),
            parts[2].parse::<u32>(),
        ) {
            if parts[0].len() == 2 {
                let (y, d) = (norm_year(y), d);
                if (1..=12).contains(&m) && (1..=31).contains(&d) {
                    return Some(format!("{:04}-{:02}-{:02}", y, m, d));
                }
            }
        }
    }
    None
}
