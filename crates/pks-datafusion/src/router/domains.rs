//! CREATE DOMAIN / CREATE TYPE（用户定义类型）。
//!
//! ## 背景
//! sqlparser 能解析 `CREATE DOMAIN` / `CREATE TYPE`，但 router 此前**没有对应
//! 分支**——语句一路落到 DataFusion 兜底报 "not implemented"，且即便建出来也
//! 无处存放（跨请求即丢）。G-12 收口时按诚实子集处理并挂账。
//!
//! ## 设计（为什么不改引擎类型系统）
//! 引擎 `FieldType` 是封闭枚举（I64/F64/Bool/String/...），加"用户定义类型"
//! 需要改类型系统 + 序列化 + 全链路求值器，代价极大。这里采用**建表期解糖**：
//! - `CREATE DOMAIN pos AS INT CHECK (VALUE > 0)` 登记「基类型 + CHECK 表达式」；
//! - `CREATE TABLE t (a pos)` 时把 `a` 解糖成 `INT` 列 **+ 一条表级 CHECK**
//!   （`VALUE` 替换为列名 `a`）——CHECK 强制已由既有 `EntityDef::checks` 落地，
//!   零新增写路径逻辑即得到域约束语义；
//! - `CREATE TYPE money AS DECIMAL(10,2)`（别名）/ `AS ENUM (...)`（枚举）
//!   同样在建表期解糖成基类型（枚举另加一条值域 CHECK）。
//!
//! ## 作用域边界（诚实标注）
//! - 注册表是**实例级内存态**（挂 `PksDb` 槽，与 TxnSessionRegistry 同机制），
//!   不落盘；重启后 `CREATE TYPE` 需重建，但**已建表的列定义不受影响**（解糖
//!   在建表期完成，表里存的是基类型 + CHECK，不引用域名）。
//! - `CREATE TYPE ... AS (composite)` / `AS RANGE` 不做（需要行类型/区间类型
//!   语义引擎支撑），诚实拒绝而非静默接受。
//! - 域的 DEFAULT / NOT NULL 在建表期一并落到列定义上。

use sqlparser::ast::{DataType, Expr, Ident, ObjectName, TableConstraint};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::RwLock;

/// 域定义：`CREATE DOMAIN name AS <base> [DEFAULT e] [<constraints>]`
#[derive(Debug, Clone)]
pub struct DomainDef {
    /// 基类型（建表期解糖成列类型）。
    pub base: DataType,
    /// 域的 CHECK 表达式（原文含 `VALUE` 占位，建表期替换为列名）。
    pub checks: Vec<String>,
    /// NOT NULL（域约束里的 `NOT NULL`）。
    pub not_null: bool,
    /// DEFAULT 表达式文本。
    pub default: Option<String>,
}

/// 用户定义类型定义。
#[derive(Debug, Clone)]
pub enum TypeDef {
    /// `CREATE TYPE n AS <base>`：标量类型别名。
    Alias { base: DataType },
    /// `CREATE TYPE n AS ENUM (...)`：枚举（解糖为 String + 值域 CHECK）。
    Enum { labels: Vec<String> },
    /// `CREATE TYPE n AS (f1 t1, ...)`：复合类型（plan65 S6）。
    /// 引擎无行类型存储语义——本定义**不做列解糖**，只作为 record 族表函数
    /// （json_populate_record 等）的字段表来源：`SELECT ia FROM
    /// json_populate_record(NULL::jsrec, ...)` 需要知道 jsrec 有哪些字段。
    Composite { attributes: Vec<(String, DataType)> },
}

/// DOMAIN / TYPE 注册表（实例级）。
#[derive(Default)]
pub struct TypeRegistry {
    domains: RwLock<HashMap<String, DomainDef>>,
    types: RwLock<HashMap<String, TypeDef>>,
}

impl TypeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_domain(&self, name: &str, def: DomainDef) -> Result<(), String> {
        let mut g = self.domains.write().unwrap_or_else(|e| e.into_inner());
        if g.contains_key(name) {
            return Err(format!("domain \"{name}\" already exists"));
        }
        g.insert(name.to_string(), def);
        Ok(())
    }

    pub fn create_type(&self, name: &str, def: TypeDef) -> Result<(), String> {
        let mut g = self.types.write().unwrap_or_else(|e| e.into_inner());
        if g.contains_key(name) {
            return Err(format!("type \"{name}\" already exists"));
        }
        g.insert(name.to_string(), def);
        Ok(())
    }

    /// 删除域；返回 false 表示不存在。
    pub fn drop_domain(&self, name: &str) -> bool {
        self.domains
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name)
            .is_some()
    }

    pub fn drop_type(&self, name: &str) -> bool {
        self.types
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name)
            .is_some()
    }

    pub fn domain(&self, name: &str) -> Option<DomainDef> {
        self.domains.read().ok()?.get(name).cloned()
    }

    pub fn user_type(&self, name: &str) -> Option<TypeDef> {
        self.types.read().ok()?.get(name).cloned()
    }

    pub fn has_domain(&self, name: &str) -> bool {
        self.domains
            .read()
            .map(|g| g.contains_key(name))
            .unwrap_or(false)
    }

    pub fn has_type(&self, name: &str) -> bool {
        self.types
            .read()
            .map(|g| g.contains_key(name))
            .unwrap_or(false)
    }

    pub fn list_domains(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .domains
            .read()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    pub fn list_types(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .types
            .read()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default();
        v.sort();
        v
    }
}

/// 取本实例的类型注册表（`PksDb` 类型擦除槽，见 schemas.rs 同款机制）。
#[allow(clippy::expect_used)]
pub fn type_registry_for(db: &crate::engine::PksDb) -> &TypeRegistry {
    let slot = db.sql_type_registry_slot();
    slot.get_or_init(|| {
        let reg: Arc<TypeRegistry> = Arc::new(TypeRegistry::new());
        reg as Arc<dyn std::any::Any + Send + Sync>
    })
    .downcast_ref::<TypeRegistry>()
    .expect("sql_type_registry_slot only ever initialized by type_registry_for")
}

/// 归一化类型/域名（小写；限定名取末段——域名不支持 schema 限定，超出范围即拒）。
pub fn normalize_type_name(name: &ObjectName) -> String {
    name.0
        .last()
        .and_then(|p| match p {
            sqlparser::ast::ObjectNamePart::Identifier(i) => Some(i.value.clone()),
            _ => None,
        })
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// 从 `CREATE DOMAIN` 的 constraints 抽取 CHECK / NOT NULL / DEFAULT 语义。
///
/// 只识别本引擎能落地的三类；其余（UNIQUE / PRIMARY KEY / FK / 命名约束的
/// deferrable 等）诚实忽略——域级 UNIQUE/FK 需要延迟到行集合层面校验，不做
/// 半吊子实现。
pub(crate) fn extract_domain_constraints(
    constraints: &[TableConstraint],
) -> (Vec<String>, bool, Option<String>) {
    let mut checks = Vec::new();
    let mut not_null = false;
    let mut default = None;
    for c in constraints {
        match c {
            // sqlparser 0.62：`TableConstraint::Check` 是**元组变体**，持有
            // `CheckConstraint { name, expr: Box<Expr>, enforced }`——要的是内部
            // 纯布尔表达式（`VALUE > 0`），不是 `Display` 的 `CHECK (...)` 全文。
            TableConstraint::Check(chk) => {
                let text = trim_expr_paren(&chk.expr.to_string());
                // plan65 S22：域 `NOT NULL` 在 parse_sql 前被文本层折成
                // `CHECK (VALUE IS NOT NULL)`（sqlparser 域约束只收 CHECK，
                // NOT NULL 无 AST 落点，见 parser/rewrite_domain_not_null.rs）。
                // 此处识别该规范形回填 not_null（PG 口径：列级 NOT NULL，
                // information_schema.is_nullable 亦如实报 false），CHECK
                // 不重复落库——引擎 NOT NULL 链路已覆盖 INSERT/UPDATE 两条
                // 写路径，双落只增一次无用求值。用户显式写同款 CHECK 时
                // 语义与 NOT NULL 严格等价（IS NOT NULL 永不返回 NULL），
                // 识别不会改变行为。
                if is_value_is_not_null(&text) {
                    not_null = true;
                } else {
                    checks.push(text);
                }
            }
            _ => {}
        }
    }
    (checks, not_null, default)
}

/// `VALUE IS NOT NULL` 规范形识别（大小写/连续空白不敏感）——域 NOT NULL
/// 经文本层折叠后的 CHECK 形态（见 parser/rewrite_domain_not_null.rs）。
fn is_value_is_not_null(text: &str) -> bool {
    let mut words = text.split_whitespace();
    matches!(
        (
            words.next(),
            words.next(),
            words.next(),
            words.next(),
            words.next()
        ),
        (Some(a), Some(b), Some(c), Some(d), None)
            if a.eq_ignore_ascii_case("value")
                && b.eq_ignore_ascii_case("is")
                && c.eq_ignore_ascii_case("not")
                && d.eq_ignore_ascii_case("null")
    )
}

fn trim_expr_paren(s: &str) -> String {
    let t = s.trim();
    if t.starts_with('(') && t.ends_with(')') {
        return t[1..t.len() - 1].trim().to_string();
    }
    t.to_string()
}

/// 把域 CHECK 里的 `VALUE` 占位替换为实际列名（PG 的 `VALUE` 关键字语义）。
///
/// 只替换**整词** `VALUE`（大小写不敏感），避免命中 `values` 这类标识符的
/// 前缀；字节级扫描，切点均落在 ASCII 边界（UTF-8 安全）。
pub fn substitute_value_placeholder(expr: &str, column: &str) -> String {
    let lower = expr.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut out = String::with_capacity(expr.len());
    let mut last = 0usize;
    let mut i = 0usize;
    while i + 5 <= b.len() {
        if &b[i..i + 5] == b"value"
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
            && (i + 5 == b.len() || !(b[i + 5].is_ascii_alphanumeric() || b[i + 5] == b'_'))
        {
            out.push_str(&expr[last..i]);
            out.push_str(column);
            last = i + 5;
            i += 5;
            continue;
        }
        i += 1;
    }
    out.push_str(&expr[last..]);
    out
}

/// 字面量文本 → JSON 值（域 DEFAULT 落 `FieldDef.default` 用）。
///
/// 只接受数字 / 布尔 / 单引号字符串；其余（函数调用、表达式、NULL 之外的复杂
/// 形态）返回 None —— `FieldDef.default` 存的是 JSON 值，塞不进去的宁可不落，
/// 也不伪造。
pub fn literal_text_to_json(s: &str) -> Option<serde_json::Value> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("null") {
        return Some(serde_json::Value::Null);
    }
    if t.eq_ignore_ascii_case("true") {
        return Some(serde_json::Value::Bool(true));
    }
    if t.eq_ignore_ascii_case("false") {
        return Some(serde_json::Value::Bool(false));
    }
    if let Ok(n) = t.parse::<i64>() {
        return Some(serde_json::Value::Number(n.into()));
    }
    if let Ok(n) = t.parse::<f64>() {
        return serde_json::Number::from_f64(n).map(serde_json::Value::Number);
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        let inner = &t[1..t.len() - 1];
        return Some(serde_json::Value::String(inner.replace("''", "'")));
    }
    None
}

/// 枚举值域 CHECK 表达式：`col IN ('a', 'b', ...)`。
pub(crate) fn enum_check_expr(column: &str, labels: &[String]) -> String {
    let list: Vec<String> = labels
        .iter()
        .map(|l| format!("'{}'", l.replace('\'', "''")))
        .collect();
    format!("{column} IN ({})", list.join(", "))
}

/// `CREATE TYPE` 的 representation → 本引擎可落地的定义；不可落地返回错误。
pub(crate) fn type_def_from_representation(
    rep: &Option<sqlparser::ast::UserDefinedTypeRepresentation>,
) -> Result<TypeDef, String> {
    match rep {
        Some(sqlparser::ast::UserDefinedTypeRepresentation::Enum { labels }) => Ok(TypeDef::Enum {
            labels: labels.iter().map(|i| i.value.clone()).collect(),
        }),
        // plan65 S6：复合类型（record 族表函数字段表来源）。此前诚实拒绝
        // （无行类型语义），现收下定义但**不解糖到列类型**——`CREATE TABLE`
        // 用复合列仍会在引擎类型映射处诚实报错（无存储语义）。
        Some(sqlparser::ast::UserDefinedTypeRepresentation::Composite { attributes }) => {
            Ok(TypeDef::Composite {
                attributes: attributes
                    .iter()
                    .map(|a| (a.name.value.clone(), a.data_type.clone()))
                    .collect(),
            })
        }
        Some(sqlparser::ast::UserDefinedTypeRepresentation::Range { .. }) => Err(
            "CREATE TYPE ... AS RANGE is not supported (no range type semantics)".into(),
        ),
        // PG 的 `CREATE TYPE n AS (...)` 之外的形态（base type / shell type）需要
        // input/output 函数支撑，同样不做。
        other => Err(format!(
            "CREATE TYPE with this representation is not supported ({other:?})"
        )),
    }
}

/// 进程级复合类型字段表镜像（plan65 S6）。
///
/// 动机与 `enum_functions::ENUM_MIRROR` 同款：record 族 UDTF 的**改写层**
/// （`router/df_jsonop.rs`，纯函数、拿不到 `PksDb` 槽）需要按类型名查字段表，
/// 才能把 `SELECT ia FROM json_populate_record(NULL::jsrec, …)` 的 `ia`
/// 变成输出列。`CREATE TYPE ... AS (...)` 落账时由 route.rs 同步一份，
/// `DROP TYPE` 清理。单进程单库语境与槽等价；多 `PksDb` 实例同名复合类型
/// 会串名——与 ENUM_MIRROR 同一挂账（注册期改造 per-session ctx 另立项）。
static COMPOSITE_MIRROR: LazyLock<RwLock<HashMap<String, Vec<(String, DataType)>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// `CREATE TYPE ... AS (...)` 落账后同步字段表镜像。
pub fn mirror_composite_type(name: &str, attributes: &[(String, DataType)]) {
    let mut m = COMPOSITE_MIRROR.write().unwrap_or_else(|e| e.into_inner());
    m.insert(name.to_lowercase(), attributes.to_vec());
}

/// `DROP TYPE` 时清理镜像。
pub fn unmirror_composite_type(name: &str) {
    let mut m = COMPOSITE_MIRROR.write().unwrap_or_else(|e| e.into_inner());
    m.remove(&name.to_lowercase());
}

/// 按类型名查字段表（有序：定义序 = PG 输出列序）。
pub fn mirrored_composite_fields(name: &str) -> Option<Vec<(String, DataType)>> {
    let m = COMPOSITE_MIRROR.read().unwrap_or_else(|e| e.into_inner());
    m.get(&name.to_lowercase()).cloned()
}

/// plan65 S16：域基型进程级镜像（`js_int_array_1d` → `int4[]`）。
/// record 族改写层拿不到 PksDb 槽（注册期 UDTF 同款问题），同 ENUM_MIRROR/
/// COMPOSITE_MIRROR 机制；串名挂账同上。
static DOMAIN_BASE_MIRROR: LazyLock<RwLock<HashMap<String, DataType>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// `CREATE DOMAIN name AS base` 落账后同步基型镜像。
pub fn mirror_domain_base(name: &str, base: &DataType) {
    DOMAIN_BASE_MIRROR
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_lowercase(), base.clone());
}

/// `DROP DOMAIN` 时清理镜像。
pub fn unmirror_domain_base(name: &str) {
    DOMAIN_BASE_MIRROR
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&name.to_lowercase());
}

/// 按域名查基型。
pub fn mirrored_domain_base(name: &str) -> Option<DataType> {
    DOMAIN_BASE_MIRROR
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&name.to_lowercase())
        .cloned()
}

/// 建表期类型解糖结果。
#[derive(Debug)]
pub struct ResolvedColumnType {
    /// 解糖后的基类型（引擎 `FieldType` 由调用方用既有转换函数得出）。
    pub base: DataType,
    /// 落到该列的 CHECK 表达式（域 CHECK / 枚举值域），已替换 `VALUE`。
    pub checks: Vec<String>,
    /// 域声明的 NOT NULL。
    pub not_null: bool,
    /// 域声明的 DEFAULT 文本。
    pub default: Option<String>,
}

/// 建表期解糖一个列类型：命中已注册的 DOMAIN / TYPE 则展开，否则原样返回。
///
/// `DataType::Custom(name, _)` 是 sqlparser 对未知/用户定义类型的表示形态。
pub fn resolve_column_type(db: &crate::engine::PksDb, dt: &DataType, column: &str) -> ResolvedColumnType {
    let reg = type_registry_for(db);
    let DataType::Custom(name, _) = dt else {
        return ResolvedColumnType {
            base: dt.clone(),
            checks: vec![],
            not_null: false,
            default: None,
        };
    };
    let key = normalize_type_name(name);
    if let Some(d) = reg.domain(&key) {
        let checks: Vec<String> = d
            .checks
            .iter()
            .map(|c| substitute_value_placeholder(c, column))
            .collect();
        return ResolvedColumnType {
            base: d.base.clone(),
            checks,
            not_null: d.not_null,
            default: d.default.clone(),
        };
    }
    match reg.user_type(&key) {
        Some(TypeDef::Alias { base }) => ResolvedColumnType {
            base,
            checks: vec![],
            not_null: false,
            default: None,
        },
        Some(TypeDef::Enum { labels }) => ResolvedColumnType {
            base: DataType::String(None),
            checks: vec![enum_check_expr(column, &labels)],
            not_null: false,
            default: None,
        },
        // 复合类型无行存储语义：原样透传，引擎类型映射处诚实拒绝
        // （`CREATE TABLE t (c jpop)` 仍失败；record 函数消费面不受影响）。
        Some(TypeDef::Composite { .. }) => ResolvedColumnType {
            base: dt.clone(),
            checks: vec![],
            not_null: false,
            default: None,
        },
        None => ResolvedColumnType {
            base: dt.clone(),
            checks: vec![],
            not_null: false,
            default: None,
        },
    }
}

/// 诊断：某类型名是否已知（测试/错误信息用）。
pub fn is_known_user_type(db: &crate::engine::PksDb, name: &ObjectName) -> bool {
    let reg = type_registry_for(db);
    let key = normalize_type_name(name);
    reg.has_domain(&key) || reg.has_type(&key)
}

/// 供外部构造 `Ident`（避免调用方各自引 sqlparser）。
pub(crate) fn ident(s: &str) -> Ident {
    Ident::new(s)
}

/// 供外部取 `Expr` 文本（DEFAULT 落列用）。
pub(crate) fn expr_text(e: &Expr) -> String {
    trim_expr_paren(&e.to_string())
}
