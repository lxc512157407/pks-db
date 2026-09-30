//! #9 过程化 SQL 与游标执行引擎（真实现版）。
//!
//! 提供 CREATE FUNCTION / CREATE PROCEDURE / CREATE TRIGGER / CALL 与
//! DECLARE CURSOR / FETCH / CLOSE 的真实执行：
//!
//! - `CREATE PROCEDURE`：抽取执行体语句序列并登记；`CALL` 时按序逐条走完整
//!   router 链路**真正执行**（写/读路径、鉴权、索引均生效），而非返回空结果。
//! - `CREATE FUNCTION`：优先透传给 DataFusion 原生注册；失败则降级为目录登记，
//!   并抽取 SQL 体函数表达式，使后续 `SELECT f()` 经文本重写落到真实执行。
//! - `CREATE TRIGGER`：登记进目录并**真挂载 DML 钩子**——匹配的 INSERT/UPDATE/
//!   DELETE 完成后，自动执行触发器体（BEGIN...END 语句序列或 EXECUTE PROCEDURE）。
//! - 游标：DECLARE CURSOR FOR <查询> 物化查询结果为内存批次；`FETCH [NEXT n]
//!   [FROM] <cursor>` 返回当前窗口并**推进游标位置**（服务端流式分页迭代器），
//!   `CLOSE` 释放。
//!
//! 目录（过程/函数/触发器/游标）按 `PksDb` 实例（指针）隔离，避免多库/多测试间
//! 互相污染（例如触发器按表名全局误触发）。
//!
//! 注：sqlparser 0.62 无 CREATE EVENT 语法，事件（EVENT）超出解析器范围。

use once_cell::sync::Lazy;
use sqlparser::ast::{
    ArgMode, BinaryOperator, ConditionalStatementBlock, CreateFunction, CreateFunctionBody,
    CreateTrigger, Declare, Expr, FetchDirection, FromTable, Function, FunctionArg, FunctionArgExpr,
    FunctionArguments, FunctionDesc, Ident, ObjectName, Statement, TableFactor, TableObject,
    TriggerEvent, TriggerPeriod, TriggerExecBody, UnaryOperator, Value, ValueWithSpan,
};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use serde_json::{Map, Value as JsonValue};

use datafusion::arrow::array::{Array, BooleanArray, Float64Array, Int64Array, StringArray};
use datafusion::arrow::datatypes::DataType as ArrowDataType;
use datafusion::arrow::record_batch::RecordBatch;

use crate::engine::PksDb;
use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::router::{PksSqlRouter, RouteResult, RouterError};

/// 过程化对象类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcKind {
    Function,
    Procedure,
    Trigger,
}

/// 过程化对象定义（存储过程 / 函数 / 触发器共用）。
#[derive(Debug, Clone)]
struct ProcDef {
    kind: ProcKind,
    name: String,
    #[allow(dead_code)]
    sql: String,
    /// 执行体语句序列（可被 IF/WHILE/CASE/RETURN 控制流包裹）。
    body: Vec<Statement>,
    /// 形式参数：(名称, 模式, 默认值)。CALL 时按 @名称 占位符代入过程体。
    params: Vec<ProcParam>,
}

/// 存储过程形式参数（CREATE PROCEDURE 抽取）。
#[derive(Debug, Clone)]
struct ProcParam {
    /// 参数名（不含 @ 前缀；体内以 @name 引用）。
    name: String,
    /// IN / OUT / INOUT / VARIADIC。
    mode: ArgMode,
    /// 可选默认值表达式（CALL 缺省实参时使用）。
    default: Option<Expr>,
}

/// 过程体内求值用的标量值（条件表达式与 @param 实参的统一表示）。
#[derive(Debug, Clone, PartialEq)]
enum Scalar {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

/// WHILE 循环最大迭代次数（防失控死循环）。
const MAX_WHILE_ITERS: usize = 10_000;

/// 过程体执行出口：正常完成或遇 RETURN 提前返回。
enum ExecOut {
    Completed(RouteResult),
    Returned(RouteResult),
}

/// 将过程体 SQL 文本中的 `@param` 占位符替换为对应实参文本（大小写不敏感）。
/// `@` 前缀保证不与列名/SQL 关键字碰撞（列名与关键字不会以 `@` 开头）。
/// 以 `@` 作为边界锚点直接匹配 `@name`，避免 `\b` 词边界在 `@` 前后皆为非词字符时
/// 无法落位而导致 `@x` 漏替换（此前 `@x` 经 DataFusion 报 "has no type information"）。
fn substitute_text_params(sql: &str, subst: &HashMap<String, String>) -> String {
    if subst.is_empty() {
        return sql.to_string();
    }
    let re = match regex::Regex::new(r"(?i)@([A-Za-z_][A-Za-z0-9_]*)") {
        Ok(re) => re,
        Err(_) => return sql.to_string(),
    };
    re.replace_all(sql, |caps: &regex::Captures| {
        let key = format!("@{}", caps.get(1).unwrap().as_str().to_lowercase());
        match subst.get(&key) {
            Some(v) => v.clone(),
            None => caps.get(0).unwrap().as_str().to_string(),
        }
    })
    .to_string()
}

/// 从 FunctionArg 抽取其表达式（仅支持表达式型参数，通配符等不支持）。
fn arg_expr_of(arg: &FunctionArg) -> Option<&Expr> {
    match arg {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
        FunctionArg::Named {
            arg: FunctionArgExpr::Expr(e),
            ..
        } => Some(e),
        FunctionArg::ExprNamed {
            arg: FunctionArgExpr::Expr(e),
            ..
        } => Some(e),
        _ => None,
    }
}

/// 将字面量表达式求值为基础标量（用于 CALL 实参/默认值的范围绑定）。
fn expr_to_scalar(e: &Expr) -> Result<Scalar, String> {
    match e {
        Expr::Value(v) => match &v.value {
            Value::Number(s, _) => {
                if let Ok(i) = s.parse::<i64>() {
                    Ok(Scalar::Int(i))
                } else if let Ok(f) = s.parse::<f64>() {
                    Ok(Scalar::Float(f))
                } else {
                    Err(format!("unsupported numeric literal: {s}"))
                }
            }
            Value::SingleQuotedString(s) | Value::DoubleQuotedString(s) => Ok(Scalar::Str(s.clone())),
            Value::Boolean(b) => Ok(Scalar::Bool(*b)),
            Value::Null => Ok(Scalar::Null),
            other => Err(format!("unsupported literal value: {other}")),
        },
        Expr::Nested(inner) => expr_to_scalar(inner),
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => match expr_to_scalar(expr)? {
            Scalar::Int(i) => Ok(Scalar::Int(-i)),
            Scalar::Float(f) => Ok(Scalar::Float(-f)),
            other => Err(format!("cannot negate {other:?}")),
        },
        other => Err(format!("unsupported argument expression: {other}")),
    }
}

/// 从路由结果取首个标量值（首个 batch 首列首行），用于条件子查询求值。
fn scalar_from_result(res: &RouteResult) -> Result<Scalar, RouterError> {
    let RouteResult::DataFusion(batches) = res else {
        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            "subquery in procedure condition returned a non-DataFusion result".into(),
        )));
    };
    let b = batches
        .first()
        .ok_or_else(|| {
            RouterError::Dsqp(crate::error::PksError::ValidationError(
                "subquery in procedure condition returned no rows".into(),
            ))
        })?;
    if b.num_rows() == 0 || b.num_columns() == 0 {
        return Ok(Scalar::Null);
    }
    let col = b.column(0);
    let v = match col.data_type() {
        ArrowDataType::Int64 => {
            let a = col.as_any().downcast_ref::<Int64Array>().unwrap();
            if a.is_null(0) {
                Scalar::Null
            } else {
                Scalar::Int(a.value(0))
            }
        }
        ArrowDataType::Int32 => {
            let a = col.as_any().downcast_ref::<datafusion::arrow::array::Int32Array>().unwrap();
            if a.is_null(0) {
                Scalar::Null
            } else {
                Scalar::Int(a.value(0) as i64)
            }
        }
        ArrowDataType::Float64 => {
            let a = col.as_any().downcast_ref::<Float64Array>().unwrap();
            if a.is_null(0) {
                Scalar::Null
            } else {
                Scalar::Float(a.value(0))
            }
        }
        ArrowDataType::Utf8 => {
            let a = col.as_any().downcast_ref::<StringArray>().unwrap();
            if a.is_null(0) {
                Scalar::Null
            } else {
                Scalar::Str(a.value(0).to_string())
            }
        }
        ArrowDataType::Boolean => {
            let a = col.as_any().downcast_ref::<BooleanArray>().unwrap();
            if a.is_null(0) {
                Scalar::Null
            } else {
                Scalar::Bool(a.value(0))
            }
        }
        other => {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                format!("unsupported scalar type from subquery: {other:?}"),
            )))
        }
    };
    Ok(v)
}

/// 两个标量是否相等（数值按同型比较；跨 Int/Float 不默认相等）。
fn scalars_equal(l: &Scalar, r: &Scalar) -> bool {
    match (l, r) {
        (Scalar::Null, Scalar::Null) => true,
        (Scalar::Bool(a), Scalar::Bool(b)) => a == b,
        (Scalar::Int(a), Scalar::Int(b)) => a == b,
        (Scalar::Float(a), Scalar::Float(b)) => a == b,
        (Scalar::Str(a), Scalar::Str(b)) => a == b,
        _ => false,
    }
}

/// 比较两个标量（用于 <, <=, >, >=），返回 Ordering。
fn compare_ord(l: &Scalar, r: &Scalar) -> Result<std::cmp::Ordering, RouterError> {
    if let (Some(a), Some(b)) = (scalar_as_f64(l), scalar_as_f64(r)) {
        return Ok(a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal));
    }
    match (l, r) {
        (Scalar::Str(a), Scalar::Str(b)) => Ok(a.cmp(b)),
        (Scalar::Bool(a), Scalar::Bool(b)) => Ok((*a as i8).cmp(&(*b as i8))),
        _ => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            "type mismatch in comparison (expected two numbers, two strings, or two booleans)".into(),
        ))),
    }
}

/// 提取标量的浮点值（Int/Float）；非数值返回错误。
fn scalar_as_f64(s: &Scalar) -> Option<f64> {
    match s {
        Scalar::Int(i) => Some(*i as f64),
        Scalar::Float(f) => Some(*f),
        _ => None,
    }
}

/// 算术运算类型错误。
fn ari_err(op: &BinaryOperator) -> RouterError {
    RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
        "type mismatch in arithmetic ({op}: expected numbers)"
    )))
}

/// 除零错误。
fn div_zero() -> RouterError {
    RouterError::Dsqp(crate::error::PksError::ValidationError(
        "division by zero in procedure expression".into(),
    ))
}

/// JSON 值 → 过程化标量（生成列求值用）。非标量值（数组/对象）返回 None。
fn json_to_scalar(v: &JsonValue) -> Option<Scalar> {
    match v {
        JsonValue::Null => Some(Scalar::Null),
        JsonValue::Bool(b) => Some(Scalar::Bool(*b)),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(Scalar::Int(i))
            } else if let Some(f) = n.as_f64() {
                Some(Scalar::Float(f))
            } else {
                None
            }
        }
        JsonValue::String(s) => Some(Scalar::Str(s.clone())),
        _ => None,
    }
}

/// 过程化标量 → JSON 值（生成列回填用）。
fn scalar_to_json(s: &Scalar) -> JsonValue {
    match s {
        Scalar::Null => JsonValue::Null,
        Scalar::Bool(b) => JsonValue::Bool(*b),
        Scalar::Int(i) => JsonValue::Number((*i).into()),
        Scalar::Float(f) => serde_json::Number::from_f64(*f)
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null),
        Scalar::Str(s) => JsonValue::String(s.clone()),
    }
}

/// 控制流语句缺少条件表达式的错误。
fn missing_cond(kind: &str) -> RouterError {
    RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
        "{kind} statement requires a condition expression"
    )))
}

/// 按比较运算符比较两个标量（Eq/NotEq/Lt/LtEq/Gt/GtEq）。LIKE 走 Expr::Like 分支单独处理。
fn compare_scalar(
    op: &BinaryOperator,
    l: &Scalar,
    r: &Scalar,
) -> Result<bool, RouterError> {
    use BinaryOperator::*;
    match op {
        Eq => Ok(scalars_equal(l, r)),
        NotEq => Ok(!scalars_equal(l, r)),
        Lt => Ok(compare_ord(l, r)? == std::cmp::Ordering::Less),
        LtEq => Ok(matches!(
            compare_ord(l, r)?,
            std::cmp::Ordering::Less | std::cmp::Ordering::Equal
        )),
        Gt => Ok(compare_ord(l, r)? == std::cmp::Ordering::Greater),
        GtEq => Ok(matches!(
            compare_ord(l, r)?,
            std::cmp::Ordering::Greater | std::cmp::Ordering::Equal
        )),
        _ => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            format!("unsupported comparison operator: {op}"),
        ))),
    }
}

/// 简化 LIKE 匹配：仅支持 `%`（任意序列）与 `_`（单字符）通配符。
fn like_match(s: &str, pattern: &str) -> bool {
    // 递归匹配（模式串通常较短，足够过程化场景）。
    fn rec(s: &[char], p: &[char]) -> bool {
        let (mut i, mut j) = (0, 0);
        let (mut si, mut sj) = (0usize, 0usize);
        let n = s.len();
        let m = p.len();
        loop {
            if j == m {
                return i == n;
            }
            if p[j] == '%' {
                // 贪心：尝试从各位置展开 %。
                sj = j;
                si = i;
                j += 1;
                continue;
            }
            if i < n && (p[j] == '_' || p[j] == s[i]) {
                i += 1;
                j += 1;
                continue;
            }
            if si < n {
                si += 1;
                i = si;
                j = sj + 1;
                continue;
            }
            return false;
        }
    }
    rec(
        &s.chars().collect::<Vec<_>>(),
        &pattern.chars().collect::<Vec<_>>(),
    )
}

/// UDF 目录项：SQL 体函数表达式（用于 SELECT 调用重写）。
#[derive(Debug, Clone, Default)]
struct UdfDef {
    name: String,
    /// 形参名（用于 SELECT 调用时实参替换）。
    params: Vec<String>,
    /// 成功抽取到的函数体表达式文本（如 `x + 1`），None 表示无法内联。
    body: Option<String>,
}

/// 触发器事件（内部枚举，独立于协议 DsqpOperation，以区分 DELETE 与 TRUNCATE）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrigOp {
    Insert,
    Update,
    Delete,
    Truncate,
}

/// 触发器触发阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriggerPhase {
    Before,
    After,
}

/// 触发器定义（真挂载 DML 钩子）。
#[derive(Debug, Clone)]
struct TriggerDef {
    /// 目标表（叶名）。
    table: String,
    /// 触发事件集合。
    events: Vec<TrigOp>,
    /// true=AFTER（FOR EACH STATEMENT/ROW 后置触发）；false=BEFORE。
    after: bool,
    /// true=INSTEAD OF（替代原 DML；本 MVP 仅登记，触发阶段暂不执行）。
    instead_of: bool,
    /// 触发器体语句序列（BEGIN...END 形式）。
    body_stmts: Vec<Statement>,
    /// 或 EXECUTE PROCEDURE/FUNCTION 引用的过程名。
    exec_proc: Option<String>,
}

/// 游标状态：物化后的结果批次 + 当前读取位置 + 原始查询。
struct CursorState {
    #[allow(dead_code)]
    query: String,
    batches: Vec<RecordBatch>,
    /// 下一次 FETCH 的起始行偏移（流式分页游标）。
    pos: usize,
}

/// 库级隔离的目录：外键 = `PksDb` 实例指针（usize），内键 = 对象名。
type DbKey = usize;
fn db_key(db: &Arc<PksDb>) -> DbKey {
    Arc::as_ptr(db) as DbKey
}

static PROC_CATALOG: Lazy<Mutex<HashMap<DbKey, HashMap<String, ProcDef>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static UDF_CATALOG: Lazy<Mutex<HashMap<DbKey, HashMap<String, UdfDef>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static TRIGGERS: Lazy<Mutex<HashMap<DbKey, HashMap<String, TriggerDef>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static CURSORS: Lazy<Mutex<HashMap<DbKey, HashMap<String, CursorState>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
/// 生成列目录：外键 = `PksDb` 实例指针，内键 = 表名，值 = [(列名, 生成表达式文本)]。
/// 与过程/函数/触发器/游标同口径，按 PksDb 实例隔离；不侵入 EntityDef 持久化 JSON
/// （实体定义保持纯净，生成逻辑仅存活于运行期内存目录）。
static GENERATED_COLUMNS: Lazy<Mutex<HashMap<DbKey, HashMap<String, Vec<(String, String)>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// 把某表的生成列定义登记进运行期目录（CREATE TABLE 解析期调用）。
/// 空表（无生成列）直接忽略，不占目录项。
pub(crate) fn register_generated_columns(
    db: &Arc<PksDb>,
    table: &str,
    cols: Vec<(String, String)>,
) {
    if cols.is_empty() {
        return;
    }
    GENERATED_COLUMNS
        .lock()
        .unwrap()
        .entry(db_key(db))
        .or_default()
        .insert(table.to_string(), cols);
}

/// 取对象名的叶段（去掉 schema 前缀）。
fn leaf_name(name: &ObjectName) -> String {
    let s = name.to_string();
    s.rsplit('.').next().unwrap_or(&s).to_string()
}

/// 从 `CreateFunctionBody` 抽取可内联的 SQL 表达式文本。
fn udf_body_expr(b: &CreateFunctionBody) -> Option<String> {
    use CreateFunctionBody::*;
    match b {
        AsBeforeOptions { body, .. } => string_literal_value(body),
        AsAfterOptions(e) => string_literal_value(e),
        Return(e) => string_literal_value(e),
        AsReturnExpr(e) => Some(e.to_string()),
        AsReturnSelect(s) => Some(format!("({s})")),
        // 过程式体（BEGIN...END）无法内联为标量子查询，降级跳过。
        AsBeginEnd(_) => None,
    }
}

/// 抽取 CREATE FUNCTION 的形参名列表（用于 SELECT 调用时的实参替换）。
fn udf_params(cf: &CreateFunction) -> Vec<String> {
    cf.args
        .iter()
        .flatten()
        .filter_map(|a| a.name.as_ref().map(|n| n.value.clone()))
        .collect()
}

/// 若函数体是字符串字面量（如 `AS 'x + 1'`），抽取其文本作为内联表达式。
fn string_literal_value(e: &Expr) -> Option<String> {
    match e {
        Expr::Value(v) => match &v.value {
            Value::SingleQuotedString(s) => Some(s.clone()),
            Value::DoubleQuotedString(s) => Some(s.clone()),
            Value::DollarQuotedString(s) => Some(s.value.clone()),
            _ => None,
        },
        _ => None,
    }
}

impl PksSqlRouter {
    /// CREATE FUNCTION：优先透传 DataFusion 原生注册；失败则降级为目录登记，
    /// 并抽取 SQL 体函数表达式，使后续 `SELECT f()` 经文本重写真实执行。
    pub(crate) async fn handle_create_function(
        &self,
        sql: &str,
        cf: &CreateFunction,
    ) -> Result<RouteResult, RouterError> {
        let name = cf.name.to_string();
        // 优先尝试 DataFusion 原生注册（支持则真执行，无需重写）；
        // 失败（如本方言尚不支持的 SQL 体函数）则降级为目录登记 + SELECT 重写兜底。
        let native_ok = self.ctx.sql(sql).await.is_ok();
        if !native_ok {
            let params = udf_params(cf);
            let body = cf.function_body.as_ref().and_then(udf_body_expr);
            let mut cat = UDF_CATALOG.lock().unwrap();
            cat.entry(db_key(&self.db)).or_default().insert(
                name.clone(),
                UdfDef {
                    name: name.clone(),
                    params,
                    body,
                },
            );
            tracing::warn!(
                function = %name,
                "CREATE FUNCTION: DataFusion 原生注册失败，降级为目录登记（SELECT 调用经重写执行）"
            );
        } else {
            tracing::info!(function = %name, "CREATE FUNCTION: registered via DataFusion");
        }
        Ok(RouteResult::DataFusion(vec![]))
    }

    /// CREATE PROCEDURE：登记进目录，并抽取执行体语句序列（#9 执行引擎 MVP）。
    pub(crate) async fn handle_create_procedure(
        &self,
        sql: &str,
        stmt: &Statement,
    ) -> Result<RouteResult, RouterError> {
        let (name, body, params) = match stmt {
            Statement::CreateProcedure { name, body, params, .. } => {
                let body: Vec<Statement> = body.statements().iter().cloned().collect();
                let params: Vec<ProcParam> = params
                    .as_ref()
                    .map(|ps| {
                        ps.iter()
                            .map(|p| ProcParam {
                                name: p.name.value.clone(),
                                mode: p.mode.clone().unwrap_or(ArgMode::In),
                                default: p.default.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                (name.to_string(), body, params)
            }
            _ => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "CREATE PROCEDURE: internal error (unexpected statement kind)".into(),
                )))
            }
        };
        let mut cat = PROC_CATALOG.lock().unwrap();
        cat.entry(db_key(&self.db)).or_default().insert(
            name.clone(),
            ProcDef {
                kind: ProcKind::Procedure,
                name: name.clone(),
                sql: sql.to_string(),
                body,
                params,
            },
        );
        tracing::info!(procedure = %name, "CREATE PROCEDURE: 已登记（含执行体，可经 CALL 执行）");
        Ok(RouteResult::DataFusion(vec![]))
    }

    /// CREATE TRIGGER：登记进目录并**真挂载 DML 钩子**（#9 触发器真执行）。
    pub(crate) async fn handle_create_trigger(
        &self,
        _sql: &str,
        ct: &CreateTrigger,
    ) -> Result<RouteResult, RouterError> {
        let table = leaf_name(&ct.table_name);
        let events: Vec<TrigOp> = ct
            .events
            .iter()
            .filter_map(|e| match e {
                TriggerEvent::Insert => Some(TrigOp::Insert),
                TriggerEvent::Update(_) => Some(TrigOp::Update),
                TriggerEvent::Delete => Some(TrigOp::Delete),
                TriggerEvent::Truncate => Some(TrigOp::Truncate),
            })
            .collect();
        // BEFORE → 前置触发；INSTEAD OF → 替代原 DML（本 MVP 仅登记，触发阶段暂不执行）；
        // AFTER / FOR（FOR EACH ROW）/ 缺省 → 后置触发。
        let (after, instead_of) = match ct.period {
            Some(TriggerPeriod::Before) => (false, false),
            Some(TriggerPeriod::InsteadOf) => (false, true),
            _ => (true, false),
        };
        let (body_stmts, exec_proc) = match (&ct.statements, &ct.exec_body) {
            (Some(cs), _) => (cs.statements().iter().cloned().collect(), None),
            (None, Some(eb)) => {
                let name = trigger_exec_name(eb);
                (vec![], Some(name))
            }
            _ => (vec![], None),
        };
        let def = TriggerDef {
            table: table.clone(),
            events,
            after,
            instead_of,
            body_stmts,
            exec_proc,
        };
        TRIGGERS
            .lock()
            .unwrap()
            .entry(db_key(&self.db))
            .or_default()
            .insert(ct.name.to_string(), def);
        tracing::info!(trigger = %ct.name, table = %table, "CREATE TRIGGER: 已登记（真挂载 DML 钩子）");
        Ok(RouteResult::DataFusion(vec![]))
    }

    /// CALL <proc>：查目录；已登记则绑定实参（@name 占位符）后按其执行体真执行，
    /// 支持 IF/WHILE/CASE/RETURN 控制流；未登记则报错。
    pub(crate) async fn handle_call(
        &self,
        _sql: &str,
        func: &Function,
    ) -> Result<RouteResult, RouterError> {
        let name = func.name.to_string();
        let def = {
            let cat = PROC_CATALOG.lock().unwrap();
            cat.get(&db_key(&self.db))
                .and_then(|m| m.get(&name))
                .cloned()
        };
        let def = match def {
            Some(d) => d,
            None => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!("CALL: procedure '{name}' is not registered"),
                )))
            }
        };
        if def.body.is_empty() {
            return Ok(RouteResult::DataFusion(vec![]));
        }
        // 绑定 CALL 实参 → `scope`（条件求值标量）与 `subst`（@param → 实参文本，用于语句替换）。
        let (scope, subst) = self.bind_call_args(&def.params, func)?;
        match self.execute_block(&def.body, &scope, &subst).await? {
            ExecOut::Completed(r) | ExecOut::Returned(r) => Ok(r),
        }
    }

    /// 将 CALL 实参绑定到形式参数：位置或命名匹配，缺省走默认值；
    /// 返回 `scope`（条件求值用标量）与 `subst`（文本替换用 @param → 实参文本）。
    fn bind_call_args(
        &self,
        params: &[ProcParam],
        func: &Function,
    ) -> Result<(HashMap<String, Scalar>, HashMap<String, String>), RouterError> {
        let args: Vec<FunctionArg> = match &func.args {
            FunctionArguments::List(l) => l.args.clone(),
            FunctionArguments::None => vec![],
            _ => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "CALL: unsupported argument form (only positional/named literals)".into(),
                )))
            }
        };
        let has_named = args.iter().any(|a| matches!(a, FunctionArg::Named { .. }));
        let mut scope = HashMap::new();
        let mut subst = HashMap::new();
        for (i, p) in params.iter().enumerate() {
            // 键统一小写（SQL 标识符大小写不敏感），便于大小写不敏感的文本替换。
            let key = format!("@{}", p.name.to_lowercase());
            // 取实参表达式：命名优先，否则按位置。
            let arg_expr: Option<&Expr> = if has_named {
                args.iter().find_map(|a| match a {
                    FunctionArg::Named { name, .. } if name.value.eq_ignore_ascii_case(&p.name) => {
                        arg_expr_of(a)
                    }
                    _ => None,
                })
            } else {
                args.get(i).and_then(|a| arg_expr_of(a))
            };
            let value_expr: Option<Expr> = match arg_expr {
                Some(e) => Some(e.clone()),
                None => p.default.clone(),
            };
            match p.mode {
                // OUT 仅有输出语义，本 MVP 不捕获返回值（无会话级变量）；不做代入。
                ArgMode::Out => {}
                // IN / INOUT / VARIADIC 按输入代入（值域用于条件求值，文本用于语句替换）。
                ArgMode::In | ArgMode::InOut | ArgMode::Variadic => match value_expr {
                    Some(e) => {
                        let sc = expr_to_scalar(&e).map_err(|m| {
                            RouterError::Dsqp(crate::error::PksError::ValidationError(m))
                        })?;
                        scope.insert(key.clone(), sc);
                        subst.insert(key, e.to_string());
                    }
                    None => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            format!("CALL: missing argument for parameter '@{}'", p.name),
                        )))
                    }
                },
            }
        }
        Ok((scope, subst))
    }

    /// 按名执行已登记过程（供触发器 EXECUTE PROCEDURE 路径复用）：查目录后空参执行。
    async fn execute_proc_by_name(&self, name: &str) -> Result<RouteResult, RouterError> {
        let def = {
            let cat = PROC_CATALOG.lock().unwrap();
            cat.get(&db_key(&self.db))
                .and_then(|m| m.get(name))
                .cloned()
        };
        let def = match def {
            Some(d) => d,
            None => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!("procedure '{name}' is not registered"),
                )))
            }
        };
        if def.body.is_empty() {
            return Ok(RouteResult::DataFusion(vec![]));
        }
        let scope: HashMap<String, Scalar> = HashMap::new();
        let subst: HashMap<String, String> = HashMap::new();
        match Box::pin(self.execute_block(&def.body, &scope, &subst)).await? {
            ExecOut::Completed(r) | ExecOut::Returned(r) => Ok(r),
        }
    }

    /// 递归执行过程体语句序列（解释器）：顺序执行普通语句；解释 IF/WHILE/CASE/RETURN。
    /// 返回最后一条结果或 RETURN 提前返回的结果。
    async fn execute_block(
        &self,
        stmts: &[Statement],
        scope: &HashMap<String, Scalar>,
        subst: &HashMap<String, String>,
    ) -> Result<ExecOut, RouterError> {
        let mut last = RouteResult::DataFusion(vec![]);
        for stmt in stmts {
            match stmt {
                Statement::If(if_stmt) => {
                    let mut taken: Option<&ConditionalStatementBlock> = None;
                    let cond = if_stmt
                        .if_block
                        .condition
                        .as_ref()
                        .ok_or_else(|| missing_cond("IF"))?;
                    if self.eval_cond(cond, scope, subst).await? {
                        taken = Some(&if_stmt.if_block);
                    } else {
                        for eb in &if_stmt.elseif_blocks {
                            let c = eb.condition.as_ref().ok_or_else(|| missing_cond("ELSEIF"))?;
                            if self.eval_cond(c, scope, subst).await? {
                                taken = Some(eb);
                                break;
                            }
                        }
                        if taken.is_none() {
                            taken = if_stmt.else_block.as_ref();
                        }
                    }
                    if let Some(block) = taken {
                        match Box::pin(self.execute_block(block.statements(), scope, subst)).await? {
                            ExecOut::Returned(r) => return Ok(ExecOut::Returned(r)),
                            ExecOut::Completed(r) => last = r,
                        }
                    }
                }
                Statement::While(while_stmt) => {
                    let cond = while_stmt
                        .while_block
                        .condition
                        .as_ref()
                        .ok_or_else(|| missing_cond("WHILE"))?;
                    let mut iters = 0usize;
                    while self.eval_cond(cond, scope, subst).await? {
                        iters += 1;
                        if iters > MAX_WHILE_ITERS {
                            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                                format!(
                                    "WHILE loop exceeded {MAX_WHILE_ITERS} iterations (possible infinite loop)"
                                ),
                            )));
                        }
                        match Box::pin(
                            self.execute_block(while_stmt.while_block.statements(), scope, subst),
                        )
                        .await?
                        {
                            ExecOut::Returned(r) => return Ok(ExecOut::Returned(r)),
                            ExecOut::Completed(r) => last = r,
                        }
                    }
                }
                Statement::Case(case_stmt) => {
                    // 简单 CASE（match_expr 存在）：与各 WHEN 常量比较；否则搜索式 CASE。
                    let mut matched: Option<&ConditionalStatementBlock> = None;
                    if let Some(m) = case_stmt.match_expr.as_ref() {
                        let mv = self.eval_scalar(m, scope, subst).await?;
                        for wb in &case_stmt.when_blocks {
                            if let Some(c) = wb.condition.as_ref() {
                                if self.eval_scalar(c, scope, subst).await? == mv {
                                    matched = Some(wb);
                                    break;
                                }
                            }
                        }
                    } else {
                        for wb in &case_stmt.when_blocks {
                            if let Some(c) = wb.condition.as_ref() {
                                if self.eval_cond(c, scope, subst).await? {
                                    matched = Some(wb);
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(block) = matched.or(case_stmt.else_block.as_ref()) {
                        match Box::pin(self.execute_block(block.statements(), scope, subst)).await? {
                            ExecOut::Returned(r) => return Ok(ExecOut::Returned(r)),
                            ExecOut::Completed(r) => last = r,
                        }
                    }
                }
                Statement::Return(_) => {
                    return Ok(ExecOut::Returned(last));
                }
                // 普通语句：将 @param 占位符替换为实参文本后，走完整 router 链路真执行。
                // （sqlparser 将过程体/分支体内的 BEGIN...END 扁平化为语句序列，无需专门处理块语句。）
                _ => {
                    let raw = stmt.to_string();
                    let sql_text = substitute_text_params(&raw, subst);
                    // Box::pin 打断 `route → handle_call → execute_block → route` 异步递归链（E0733）。
                    let res = Box::pin(self.route(&sql_text, None)).await?;
                    last = res;
                }
            }
        }
        Ok(ExecOut::Completed(last))
    }

    /// 求标量表达式（条件比较的左右操作数、子查询结果等）。
    /// 支持字面量、@param 范围变量、算术、IS NULL、IN、BETWEEN，以及子查询（经 route 执行取首个标量）。
    async fn eval_scalar(
        &self,
        e: &Expr,
        scope: &HashMap<String, Scalar>,
        subst: &HashMap<String, String>,
    ) -> Result<Scalar, RouterError> {
        match e {
            // @param 在条件/表达式中按 Generic dialect 解析为 Placeholder（而非 Identifier）。
            // 必须放在 `Expr::Value(v)` 之前，否则会被其（匹配所有 Value 变体）抢先捕获。
            Expr::Value(ValueWithSpan {
                value: Value::Placeholder(name),
                ..
            }) => {
                let key = if name.starts_with('@') {
                    name.clone()
                } else {
                    format!("@{name}")
                };
                scope.get(&key).cloned().ok_or_else(|| {
                    RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                        "procedure expression references unknown parameter '@{name}'"
                    )))
                })
            }
            Expr::Value(v) => expr_to_scalar(e).map_err(|m| {
                RouterError::Dsqp(crate::error::PksError::ValidationError(m))
            }),
            Expr::Identifier(ident) => scope.get(&ident.value).cloned().ok_or_else(|| {
                RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                    "procedure condition references unknown identifier '@{}'",
                    ident.value
                )))
            }),
            Expr::Nested(inner) => Box::pin(self.eval_scalar(inner, scope, subst)).await,
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                expr,
            } => match Box::pin(self.eval_scalar(expr, scope, subst)).await? {
                Scalar::Int(i) => Ok(Scalar::Int(-i)),
                Scalar::Float(f) => Ok(Scalar::Float(-f)),
                other => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!("cannot negate {other:?}"),
                ))),
            },
            Expr::BinaryOp { left, op, right } => {
                use BinaryOperator::*;
                let l = Box::pin(self.eval_scalar(left, scope, subst)).await?;
                let r = Box::pin(self.eval_scalar(right, scope, subst)).await?;
                match op {
                    Plus => match (&l, &r) {
                        (Scalar::Int(a), Scalar::Int(b)) => Ok(Scalar::Int(a + b)),
                        _ => Ok(Scalar::Float(
                            scalar_as_f64(&l).ok_or_else(|| ari_err(op))?
                                + scalar_as_f64(&r).ok_or_else(|| ari_err(op))?,
                        )),
                    },
                    Minus => match (&l, &r) {
                        (Scalar::Int(a), Scalar::Int(b)) => Ok(Scalar::Int(a - b)),
                        _ => Ok(Scalar::Float(
                            scalar_as_f64(&l).ok_or_else(|| ari_err(op))?
                                - scalar_as_f64(&r).ok_or_else(|| ari_err(op))?,
                        )),
                    },
                    Multiply => match (&l, &r) {
                        (Scalar::Int(a), Scalar::Int(b)) => Ok(Scalar::Int(a * b)),
                        _ => Ok(Scalar::Float(
                            scalar_as_f64(&l).ok_or_else(|| ari_err(op))?
                                * scalar_as_f64(&r).ok_or_else(|| ari_err(op))?,
                        )),
                    },
                    Divide => match (&l, &r) {
                        (Scalar::Int(a), Scalar::Int(b)) => {
                            if *b == 0 {
                                Err(div_zero())
                            } else {
                                Ok(Scalar::Int(a / b))
                            }
                        }
                        _ => {
                            let rb = scalar_as_f64(&r).ok_or_else(|| ari_err(op))?;
                            if rb == 0.0 {
                                Err(div_zero())
                            } else {
                                Ok(Scalar::Float(
                                    scalar_as_f64(&l).ok_or_else(|| ari_err(op))? / rb,
                                ))
                            }
                        }
                    },
                    Modulo => match (&l, &r) {
                        (Scalar::Int(a), Scalar::Int(b)) => {
                            if *b == 0 {
                                Err(div_zero())
                            } else {
                                Ok(Scalar::Int(a % b))
                            }
                        }
                        _ => Err(ari_err(op)),
                    },
                    _ => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("unsupported scalar operator: {op}"),
                    ))),
                }
            }
            Expr::Subquery(q) => {
                // 子查询中的 @param 同样需代入后执行。
                let sql = substitute_text_params(&q.to_string(), subst);
                let res = Box::pin(self.route(&sql, None)).await?;
                scalar_from_result(&res)
            }
            Expr::IsNull(inner) => {
                let v = Box::pin(self.eval_scalar(inner, scope, subst)).await?;
                Ok(match v {
                    Scalar::Null => Scalar::Bool(true),
                    _ => Scalar::Bool(false),
                })
            }
            Expr::InList {
                expr,
                list,
                negated,
            } => {
                let v = Box::pin(self.eval_scalar(expr, scope, subst)).await?;
                let mut found = false;
                for item in list {
                    if Box::pin(self.eval_scalar(item, scope, subst)).await? == v {
                        found = true;
                        break;
                    }
                }
                Ok(Scalar::Bool(found != *negated))
            }
            Expr::Between {
                expr,
                low,
                high,
                negated,
            } => {
                let v = Box::pin(self.eval_scalar(expr, scope, subst)).await?;
                let lo = Box::pin(self.eval_scalar(low, scope, subst)).await?;
                let hi = Box::pin(self.eval_scalar(high, scope, subst)).await?;
                let in_range = compare_ord(&v, &lo)? != std::cmp::Ordering::Less
                    && compare_ord(&v, &hi)? != std::cmp::Ordering::Greater;
                Ok(Scalar::Bool(in_range != *negated))
            }
            other => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                format!("unsupported scalar expression in procedure condition: {other}"),
            ))),
        }
    }

    /// 求布尔条件表达式（IF/WHILE/CASE WHEN 的分支判定）。
    async fn eval_cond(
        &self,
        e: &Expr,
        scope: &HashMap<String, Scalar>,
        subst: &HashMap<String, String>,
    ) -> Result<bool, RouterError> {
        match e {
            // @param 在条件中按 Generic dialect 解析为 Placeholder（而非 Identifier）。
            // 直接作为布尔条件（如 `IF @flag THEN ...`）时在此求值。
            Expr::Value(ValueWithSpan {
                value: Value::Placeholder(name),
                ..
            }) => {
                let key = if name.starts_with('@') {
                    name.clone()
                } else {
                    format!("@{name}")
                };
                match scope.get(&key) {
                    Some(Scalar::Bool(b)) => Ok(*b),
                    Some(other) => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("condition parameter '@{name}' is not boolean ({other:?})"),
                    ))),
                    None => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("condition references unknown parameter '@{name}'"),
                    ))),
                }
            }
            Expr::Value(v) => match &v.value {
                Value::Boolean(b) => Ok(*b),
                _ => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "condition requires a boolean value".into(),
                ))),
            },
            Expr::Identifier(ident) => match scope.get(&ident.value) {
                Some(Scalar::Bool(b)) => Ok(*b),
                Some(other) => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!("condition identifier '@{}' is not boolean ({other:?})", ident.value),
                ))),
                None => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                    "condition references unknown identifier '@{}'",
                    ident.value
                )))),
            },
            Expr::Nested(inner) => Box::pin(self.eval_cond(inner, scope, subst)).await,
            Expr::UnaryOp {
                op: UnaryOperator::Not,
                expr,
            } => Ok(!Box::pin(self.eval_cond(expr, scope, subst)).await?),
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                expr,
            } => {
                // 负数字面量作为条件无意义，但保持与标量一致。
                let v = self.eval_scalar(expr, scope, subst).await?;
                match v {
                    Scalar::Bool(b) => Ok(!b),
                    _ => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "condition requires a boolean value".into(),
                    ))),
                }
            }
            Expr::BinaryOp { left, op, right } => {
                use BinaryOperator::*;
                match op {
                    And => Ok(Box::pin(self.eval_cond(left, scope, subst)).await? && Box::pin(self.eval_cond(right, scope, subst)).await?),
                    Or => Ok(Box::pin(self.eval_cond(left, scope, subst)).await? || Box::pin(self.eval_cond(right, scope, subst)).await?),
                    // 比较运算：求两侧标量再比较（LIKE 走下方 Expr::Like 分支）。
                    Eq | NotEq | Lt | LtEq | Gt | GtEq => {
                        let l = self.eval_scalar(left, scope, subst).await?;
                        let r = self.eval_scalar(right, scope, subst).await?;
                        compare_scalar(op, &l, &r)
                    }
                    _ => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("unsupported condition operator: {op}"),
                    ))),
                }
            }
            Expr::Like {
                negated,
                expr,
                pattern,
                ..
            } => {
                let v = self.eval_scalar(expr, scope, subst).await?;
                let p = self.eval_scalar(pattern, scope, subst).await?;
                let (Scalar::Str(a), Scalar::Str(b)) = (&v, &p) else {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "LIKE requires two string operands".into(),
                    )));
                };
                let m = like_match(a, b);
                Ok(if *negated { !m } else { m })
            }
            Expr::ILike {
                negated,
                expr,
                pattern,
                ..
            } => {
                let v = self.eval_scalar(expr, scope, subst).await?;
                let p = self.eval_scalar(pattern, scope, subst).await?;
                let (Scalar::Str(a), Scalar::Str(b)) = (&v, &p) else {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "ILIKE requires two string operands".into(),
                    )));
                };
                // 大小写不敏感。
                let m = like_match(&a.to_lowercase(), &b.to_lowercase());
                Ok(if *negated { !m } else { m })
            }
            Expr::IsNull(inner) => {
                let v = self.eval_scalar(inner, scope, subst).await?;
                Ok(matches!(v, Scalar::Null))
            }
            Expr::Exists { subquery, negated } => {
                let sql = substitute_text_params(&subquery.to_string(), subst);
                let res = Box::pin(self.route(&sql, None)).await?;
                let RouteResult::DataFusion(batches) = &res else {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "EXISTS subquery returned non-DataFusion result".into(),
                    )));
                };
                let nonempty = batches.iter().any(|b| b.num_rows() > 0);
                Ok(if *negated { !nonempty } else { nonempty })
            }
            other => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                format!("unsupported condition expression: {other}"),
            ))),
        }
    }

    /// DECLARE CURSOR FOR <query>：物化查询结果为内存批次并登记游标（带位置）。
    pub(crate) async fn handle_declare(
        &self,
        _sql: &str,
        stmts: &[Declare],
    ) -> Result<RouteResult, RouterError> {
        for d in stmts {
            let query = match &d.for_query {
                Some(q) => q,
                None => continue,
            };
            let cursor_name = match d.names.first() {
                Some(n) => n.to_string(),
                None => {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "DECLARE CURSOR: missing cursor name".into(),
                    )))
                }
            };
            let query_sql = query.to_string();
            let batches = self.ctx.sql(&query_sql).await.map_err(RouterError::DataFusion)?;
            let mut cursors = CURSORS.lock().unwrap();
            cursors.entry(db_key(&self.db)).or_default().insert(
                cursor_name.clone(),
                CursorState {
                    query: query_sql,
                    batches,
                    pos: 0,
                },
            );
            tracing::info!(cursor = %cursor_name, "DECLARE CURSOR: 已物化结果集（可流式 FETCH）");
        }
        Ok(RouteResult::DataFusion(vec![]))
    }

    /// FETCH [NEXT n ROWS] [FROM] <cursor>：返回当前窗口并推进游标位置（流式分页）。
    pub(crate) async fn handle_fetch(
        &self,
        _sql: &str,
        name: &Ident,
        direction: &FetchDirection,
    ) -> Result<RouteResult, RouterError> {
        let cursor_name = name.to_string();
        let (batches, pos) = {
            let cursors = CURSORS.lock().unwrap();
            match cursors.get(&db_key(&self.db)).and_then(|m| m.get(&cursor_name)) {
                Some(st) => (st.batches.clone(), st.pos),
                None => {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("FETCH: cursor '{cursor_name}' is not declared"),
                    )))
                }
            }
        };
        let total: usize = batches.iter().map(|b| b.num_rows()).sum();
        if total == 0 {
            return Ok(RouteResult::DataFusion(vec![]));
        }
        let (start, end, new_pos) = fetch_window(direction, pos, total);
        let sliced = slice_batches(&batches, start, end);
        // 推进游标位置
        {
            let mut cursors = CURSORS.lock().unwrap();
            if let Some(m) = cursors.get_mut(&db_key(&self.db)) {
                if let Some(st) = m.get_mut(&cursor_name) {
                    st.pos = new_pos;
                }
            }
        }
        Ok(RouteResult::DataFusion(sliced))
    }

    /// CLOSE [ALL | <cursor>]：释放游标。
    pub(crate) async fn handle_close(
        &self,
        _sql: &str,
        cursor: &sqlparser::ast::CloseCursor,
    ) -> Result<RouteResult, RouterError> {
        let key = db_key(&self.db);
        match cursor {
            sqlparser::ast::CloseCursor::All => {
                CURSORS.lock().unwrap().remove(&key);
            }
            sqlparser::ast::CloseCursor::Specific { name } => {
                if let Some(m) = CURSORS.lock().unwrap().get_mut(&key) {
                    m.remove(&name.to_string());
                }
            }
        }
        Ok(RouteResult::DataFusion(vec![]))
    }

    /// #9 触发器真挂载：在 DML 执行**前(before=true)/后(before=false)** 据当前语句触发匹配触发器。
    /// 从 `route()` 的写路径调用；depth 防止触发器体内 DML 再次触发导致无限递归；
    /// `instead_of` 触发器本 MVP 仅登记、暂不在此执行（替代语义待补）。
    pub(crate) async fn fire_dml_triggers_from_stmt(
        &self,
        stmt: &Statement,
        before: bool,
    ) -> Result<(), RouterError> {
        let op = match stmt {
            Statement::Insert(_) => TrigOp::Insert,
            Statement::Update(_) => TrigOp::Update,
            Statement::Delete(_) => TrigOp::Delete,
            Statement::Truncate { .. } => TrigOp::Truncate,
            _ => return Ok(()),
        };
        // 注意：`statement_table_names` 仅对 SELECT 返回表名，DML 恒空；
        // 触发器需按 DML 目标表匹配，故用专用提取器。
        if let Some(t) = dml_target_table(stmt) {
            let phase = if before {
                TriggerPhase::Before
            } else {
                TriggerPhase::After
            };
            self.fire_dml_triggers(&t, op, phase, 0).await?;
        }
        Ok(())
    }

    /// #9 UDF 重写：将 SELECT 中已登记的 `f(args)` 调用替换为 `(<body>)`，并把形参
    /// 替换为实参，使其经 DataFusion 真实执行（当 DataFusion 原生 CREATE FUNCTION 不可用时）。
    pub(crate) fn rewrite_udf_calls(&self, sql: &str) -> String {
        let cat = UDF_CATALOG.lock().unwrap();
        let map = match cat.get(&db_key(&self.db)) {
            Some(m) if !m.is_empty() => m.clone(),
            _ => return sql.to_string(),
        };
        drop(cat);
        let mut out = sql.to_string();
        for udf in map.values() {
            if let Some(body) = &udf.body {
                out = rewrite_one_udf(&out, &udf.name, &udf.params, body);
            }
        }
        out
    }

    /// 触发匹配表/事件/阶段的触发器（执行体语句或 EXECUTE PROCEDURE）。
    async fn fire_dml_triggers(
        &self,
        table: &str,
        op: TrigOp,
        phase: TriggerPhase,
        depth: usize,
    ) -> Result<(), RouterError> {
        // 防递归：触发器体内 DML 不再触发更多触发器。
        if depth > 0 {
            return Ok(());
        }
        let want_after = matches!(phase, TriggerPhase::After);
        let matched: Vec<TriggerDef> = {
            let trig = TRIGGERS.lock().unwrap();
            match trig.get(&db_key(&self.db)) {
                Some(m) => m
                    .values()
                    .filter(|t| {
                        t.table == table
                            && t.events.contains(&op)
                            && !t.instead_of
                            && t.after == want_after
                    })
                    .cloned()
                    .collect(),
                None => vec![],
            }
        };
        for t in matched {
            if let Some(proc) = &t.exec_proc {
                self.execute_proc_by_name(proc).await?;
            } else {
                for s in &t.body_stmts {
                    let sql_text = s.to_string();
                    Box::pin(self.route(&sql_text, Some(s))).await?;
                }
            }
        }
        Ok(())
    }

    /// TRUNCATE 真清空表：逐主键删除（绕开全表 DELETE 的 intent_gate，且**不经** route 的
    /// DELETE 触发器路径，避免 TRUNCATE 意外触发 DELETE 触发器）。PKS 无原生 TRUNCATE，
    /// 故用「扫描 + 逐行按主键 DELETE」在 router 层实现语义等价清空。
    pub(crate) async fn truncate_table_rows(&self, table: &str) -> Result<(), RouterError> {
        let pk_cols: Vec<String> = self
            .db
            .entity_graph_handle()
            .get(table)
            .map(|e| {
                e.fields
                    .iter()
                    .filter(|f| f.primary_key)
                    .map(|f| f.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let rows = self.db.storage().scan(table)?;
        for r in rows.iter() {
            let mut filters = std::collections::HashMap::new();
            if pk_cols.is_empty() {
                // 无主键表：退化为整行所有非系统列等值，按唯一行签名删除。
                for (name, val) in r.field_names.iter().zip(r.values.iter()) {
                    if name.starts_with("_pks_") {
                        continue;
                    }
                    if let Some(j) = crate::pks_provider::compact_value_to_json(val) {
                        filters.insert(name.clone(), j);
                    }
                }
            } else {
                for pk in &pk_cols {
                    if let Some(i) = r.field_names.iter().position(|n| n == pk) {
                        if let Some(j) = crate::pks_provider::compact_value_to_json(&r.values[i]) {
                            filters.insert(pk.clone(), j);
                        }
                    }
                }
            }
            if filters.is_empty() {
                continue;
            }
            let req = DsqpRequest {
                operation: DsqpOperation::Delete,
                table: table.to_string(),
                filters,
                ..Default::default()
            };
            self.db.execute_async(req).await?;
        }
        Ok(())
    }

    /// 生成列（GENERATED ALWAYS AS (expr)）自动计算入口：在 INSERT/UPDATE 写前调用。
    /// 从运行期目录 `GENERATED_COLUMNS` 抽取该表的生成定义（与过程/触发器同口径，
    /// 不污染 EntityDef 持久化），对 `req.data` 的每行用列式求值器
    /// （复用 `eval_scalar`，列名→标量作用域）计算并回填。
    /// - INSERT/Upsert：`req.data` 为行对象数组（或单对象），逐行计算。
    /// - UPDATE：仅单 PK 等值过滤（精确一行）时读取该行合并 SET 后计算回填；多行或无
    ///   PK 过滤时安全跳过（避免对多行套用同一生成值造成错误——DSQP 单 SET 映射的固有边界）。
    pub(crate) async fn apply_generated_columns(
        &self,
        table: &str,
        req: &mut DsqpRequest,
    ) -> Result<(), RouterError> {
        let gen_fields: Vec<(String, String)> = {
            let cat = GENERATED_COLUMNS.lock().unwrap();
            cat.get(&db_key(&self.db))
                .and_then(|m| m.get(table))
                .cloned()
                .unwrap_or_default()
        };
        if gen_fields.is_empty() {
            return Ok(());
        }
        // 解析每个生成表达式一次（结构稳定，避免逐行重解析）。
        let mut parsed: Vec<(String, Expr)> = Vec::with_capacity(gen_fields.len());
        for (name, text) in &gen_fields {
            let expr = Self::parse_one_expr(text)
                .map_err(|m| RouterError::Dsqp(crate::error::PksError::ValidationError(m)))?;
            parsed.push((name.clone(), expr));
        }
        match req.operation {
            DsqpOperation::Insert
            | DsqpOperation::Upsert
            | DsqpOperation::BulkInsert
            | DsqpOperation::BulkUpsert => {
                let data = std::mem::take(&mut req.data);
                let rows: Vec<JsonValue> = match data {
                    JsonValue::Array(a) => a,
                    other @ JsonValue::Object(_) => vec![other],
                    _ => return Ok(()),
                };
                let mut new_rows = Vec::with_capacity(rows.len());
                for row in rows {
                    let mut row = row;
                    if let Some(obj) = row.as_object_mut() {
                        self.compute_generated_for_row(&parsed, obj).await?;
                    }
                    new_rows.push(row);
                }
                req.data = JsonValue::Array(new_rows);
            }
            DsqpOperation::Update => {
                let set_map = match req.data.as_object().cloned() {
                    Some(m) => m,
                    None => return Ok(()),
                };
                // 仅单列 PK 等值过滤视为精确一行（安全重算）。
                let pk = self
                    .db
                    .entity_graph_handle()
                    .get(table)
                    .and_then(|e| e.primary_key().map(|p| p.name.clone()));
                let single_pk = matches!((&pk, req.filters.len()), (Some(pk), 1) if req.filters.contains_key(pk));
                if !single_pk {
                    tracing::debug!(
                        table,
                        "UPDATE 含生成列但非单 PK 等值过滤，跳过生成列重算（已知边界）"
                    );
                    return Ok(());
                }
                let existing = self.fetch_existing_rows(table, &req.filters).await?;
                if existing.len() != 1 {
                    return Ok(());
                }
                let mut merged = existing.into_iter().next().unwrap();
                for (k, v) in &set_map {
                    merged.insert(k.clone(), v.clone());
                }
                self.compute_generated_for_row(&parsed, &mut merged).await?;
                // 仅把生成列回写 SET，避免覆盖用户其它赋值。
                let mut new_set = set_map;
                for (name, _) in &parsed {
                    if let Some(v) = merged.get(name) {
                        new_set.insert(name.clone(), v.clone());
                    }
                }
                req.data = JsonValue::Object(new_set);
            }
            _ => {}
        }
        Ok(())
    }

    /// 用已解析的生成表达式对单行 JSON 对象（Map）计算并回填生成列。
    /// 逐表达式计算并即时更新作用域，支持链式生成列（后列引用前列）。
    async fn compute_generated_for_row(
        &self,
        parsed: &[(String, Expr)],
        row: &mut serde_json::Map<String, JsonValue>,
    ) -> Result<(), RouterError> {
        let mut scope: HashMap<String, Scalar> = HashMap::new();
        for (k, v) in row.iter() {
            if let Some(s) = json_to_scalar(v) {
                // 同时登记原大小写与小写键，兼容表达式中任意大小写的列引用。
                scope.insert(k.clone(), s.clone());
                scope.insert(k.to_ascii_lowercase(), s);
            }
        }
        let empty_subst: HashMap<String, String> = HashMap::new();
        for (name, expr) in parsed {
            let val = self.eval_scalar(expr, &scope, &empty_subst).await?;
            let j = scalar_to_json(&val);
            row.insert(name.clone(), j.clone());
            let s = json_to_scalar(&j).unwrap_or(Scalar::Null);
            scope.insert(name.clone(), s.clone());
            scope.insert(name.to_ascii_lowercase(), s);
        }
        Ok(())
    }

    /// 读取匹配过滤的已存在行（用于 UPDATE 生成列重算），经 executor 直查。
    /// 返回 `serde_json::Map` 行（与 `compute_generated_for_row` / INSERT 行同构）。
    async fn fetch_existing_rows(
        &self,
        table: &str,
        filters: &HashMap<String, JsonValue>,
    ) -> Result<Vec<serde_json::Map<String, JsonValue>>, RouterError> {
        let sel = DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.to_string(),
            filters: filters.clone(),
            ..Default::default()
        };
        let resp = self.db.execute_async(sel).await?;
        Ok(resp.data.into_iter().map(serde_json::Map::from_iter).collect())
    }

    /// 解析单个 SQL 表达式为 AST（生成列用，Generic dialect）。
    fn parse_one_expr(text: &str) -> Result<Expr, String> {
        let dialect = GenericDialect;
        let mut parser = Parser::new(&dialect)
            .try_with_sql(text)
            .map_err(|e| format!("failed to parse generated expression '{text}': {e}"))?;
        parser
            .parse_expr()
            .map_err(|e| format!("failed to parse generated expression '{text}': {e}"))
    }
}

/// 取触发器 EXECUTE FUNCTION/PROCEDURE 引用的过程名。
fn trigger_exec_name(eb: &TriggerExecBody) -> String {
    let fd: &FunctionDesc = &eb.func_desc;
    leaf_name(&fd.name)
}

/// 计算 FETCH 窗口 [start, end) 与新游标位置。
fn fetch_window(dir: &FetchDirection, pos: usize, total: usize) -> (usize, usize, usize) {
    let count = |v: &ValueWithSpan| -> usize {
        match &v.value {
            Value::Number(s, _) => s.parse::<usize>().unwrap_or(usize::MAX),
            _ => usize::MAX,
        }
    };
    match dir {
        FetchDirection::All
        | FetchDirection::ForwardAll
        | FetchDirection::BackwardAll
        | FetchDirection::Next
        | FetchDirection::Forward { limit: None }
        | FetchDirection::Backward { limit: None } => (pos, total, total),
        FetchDirection::Forward { limit: Some(l) } | FetchDirection::Count { limit: l } => {
            let c = count(l);
            let end = (pos + c).min(total);
            (pos, end, end)
        }
        FetchDirection::Backward { limit: Some(l) } => {
            let c = count(l);
            let start = pos.saturating_sub(c);
            (start, pos, start)
        }
        FetchDirection::First => {
            let end = 1.min(total);
            (0, end, end)
        }
        FetchDirection::Last => {
            let start = total.saturating_sub(1);
            (start, total, total)
        }
        FetchDirection::Prior => {
            let start = pos.saturating_sub(1);
            (start, pos, start)
        }
        FetchDirection::Absolute { limit: l } => {
            let a = count(l).min(total);
            (a, total, total)
        }
        FetchDirection::Relative { limit: l } => {
            let r = count(l) as isize;
            let s = ((pos as isize) + r).max(0) as usize;
            (s, total, total)
        }
    }
}

/// 跨批次按全局行偏移切片 [start, end)。
fn slice_batches(batches: &[RecordBatch], start: usize, end: usize) -> Vec<RecordBatch> {
    if start >= end {
        return vec![];
    }
    let mut out = Vec::new();
    let mut skip = start;
    let mut remaining = end - start;
    for b in batches {
        let rows = b.num_rows();
        if skip >= rows {
            skip -= rows;
            continue;
        }
        let take = (rows - skip).min(remaining);
        out.push(b.slice(skip, take));
        remaining -= take;
        skip = 0;
        if remaining == 0 {
            break;
        }
    }
    out
}

/// 提取 DML（INSERT/UPDATE/DELETE）语句的目标表名（叶名）。
/// `statement_table_names` 仅对 SELECT 返回表名，触发器需按 DML 目标表匹配，故专用。
fn dml_target_table(stmt: &Statement) -> Option<String> {
    match stmt {
        Statement::Insert(insert) => match &insert.table {
            TableObject::TableName(n) => Some(leaf_name(n)),
            _ => None,
        },
        Statement::Update(update) => match &update.table.relation {
            TableFactor::Table { name, .. } => Some(leaf_name(name)),
            _ => None,
        },
        Statement::Delete(delete) => match &delete.from {
            FromTable::WithFromKeyword(twj) | FromTable::WithoutKeyword(twj) => twj
                .first()
                .and_then(|t| match &t.relation {
                    TableFactor::Table { name, .. } => Some(leaf_name(name)),
                    _ => None,
                }),
        },
        Statement::Truncate(truncate) => truncate.table_names.first().map(|t| leaf_name(&t.name)),
        _ => None,
    }
}

/// 将 SQL 文本中 `name(args)` 形式的 UDF 调用替换为 `(body)`，并把形参替换为实参。
fn rewrite_one_udf(sql: &str, name: &str, params: &[String], body: &str) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let call = format!("{name}(");
    let cb = call.as_bytes();
    let clen = cb.len();
    let mut result = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        if i + clen <= n && &b[i..i + clen] == cb {
            let prev_ok = i == 0 || !is_ident_byte(b[i - 1]);
            if let Some((args_inner, after)) = scan_call(b, i + clen) {
                if prev_ok {
                    let substituted = substitute_params(body, params, &args_inner);
                    result.push('(');
                    result.push_str(&substituted);
                    result.push(')');
                    i = after;
                    continue;
                }
            }
        }
        // 逐字符拷贝（兼容 UTF-8）
        let ch = sql[i..].chars().next().unwrap();
        result.push(ch);
        i += ch.len_utf8();
    }
    result
}

/// 从 `(` 后的位置扫描到匹配的 `)`，返回括号内文本与 `)` 之后的下标。
fn scan_call(b: &[u8], start: usize) -> Option<(String, usize)> {
    let mut depth = 1usize;
    let mut j = start;
    let n = b.len();
    while j < n {
        match b[j] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((String::from_utf8_lossy(&b[start..j]).to_string(), j + 1));
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// 把 body 中的形参逐一替换为对应实参（整词匹配）。
fn substitute_params(body: &str, params: &[String], args_inner: &str) -> String {
    let args = split_top_commas(args_inner);
    let mut out = body.to_string();
    for (p, a) in params.iter().zip(args.iter()) {
        if p.is_empty() {
            continue;
        }
        out = replace_word(&out, p, a);
    }
    out
}

/// 按顶层逗号切分实参列表（忽略括号嵌套内的逗号）。
fn split_top_commas(s: &str) -> Vec<String> {
    let b = s.as_bytes();
    let n = b.len();
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut i = 0;
    while i < n {
        match b[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(s[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(s[start..].trim().to_string());
    parts
}

/// 整词替换 `word` 为 `rep`（前后边界均为非标识符字符）。
fn replace_word(s: &str, word: &str, rep: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let n = bytes.len();
    let wb = word.as_bytes();
    let wlen = wb.len();
    let mut i = 0;
    while i < n {
        if n - i >= wlen && &bytes[i..i + wlen] == wb {
            let prev_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let next_ok = i + wlen >= n || !is_ident_byte(bytes[i + wlen]);
            if prev_ok && next_ok {
                out.push_str(rep);
                i += wlen;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 是否为标识符合法字符（用于整词边界判断）。
fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}
