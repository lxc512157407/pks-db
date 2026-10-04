//! G-12 深语义：CREATE SCHEMA 与 schema 限定名解析（`schema.table`）。
//!
//! ## 背景（此前的静默语义错误）
//! 引擎 `PksDb` 是**扁平命名空间**（entity_graph 无 schema 概念），router 侧
//! 到处用 `leaf_name()`（`name.rsplit('.').next()`）剥掉限定前缀。后果：
//! `CREATE TABLE s.t` 建成裸表 `t`，`CREATE TABLE u.t` 也建成裸表 `t`——
//! 两个不同 schema 下的同名表**互相覆盖**，`SELECT * FROM s.t` 读到的其实
//! 是裸表 `t`（最后一次建的那张）。限定名被静默降级成"注释"，比报错更糟。
//!
//! ## 设计（为什么不改引擎）
//! 与临时表（[`super::temp_tables`]）同款思路：**扁平命名空间 + 有损可逆的
//! 物理名编码**，零引擎改动。
//! - 物理名 = `<schema>__<table>`（`SCHEMA_SEP = "__"`）；
//! - 例外：`public` 是 PG 默认 schema，`public.t` ↔ `t`（不带前缀），
//!   这样工具端习惯的 `public.xxx` 限定写法与裸名指向同一张表（符合 PG 语义）；
//! - 名称解析在**进入路由前**完成（[`PksSqlRouter::resolve_schema_names`]），
//!   AST 与 SQL 文本同源改写（DSQP 直译路径吃 AST、DataFusion 兜底路径吃
//!   文本，只改其一 = 两条路径打到不同的表）。
//!
//! ## 作用域边界（诚实标注）
//! - **不做 `search_path`**：未限定名一律解析为裸表名，不会"先在当前 schema
//!   里找"。PG 的 search_path 需要会话级默认 schema + 未限定名回退链，属独立
//!   议题（与会话态绑定），此处不做半吊子实现——未限定名的行为与改动前完全一致。
//! - **`information_schema` / `pg_catalog`** 是系统视图命名空间，**不参与编码**
//!   （`information_schema.tables` 若被改成 `information_schema__tables` 会直接
//!   打空）——见 [`is_system_schema`]。
//! - **schema 注册表是实例级内存态**（挂在 `PksDb` 槽上，与 `TxnSessionRegistry`
//!   同机制），不落盘。但**名称解析不依赖注册表**（纯语法编码），故重启后
//!   `s.t` 仍正确解析；重启丢失的只是"空 schema 的存在性"（无表可推）。

use sqlparser::ast::{Ident, ObjectName, ObjectNamePart, Statement, visit_relations_mut};
use std::cell::Cell;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::RwLock;

use super::{InvalidationScope, PksSqlRouter};

/// 物理名分隔符：`s.t` → `s__t`。
///
/// 选 `__` 是因为 SQL 标识符里双下划线罕见，且表名校验只禁 `__` **开头**
/// （`validate_table_name`），中间出现合法。
pub const SCHEMA_SEP: &str = "__";

/// 默认 schema：限定为 `public.t` 等价于裸名 `t`（PG 语义）。
pub const DEFAULT_SCHEMA: &str = "public";

/// 不参与物理名编码的系统命名空间（它们是视图/目录，不是库级 schema）。
pub fn is_system_schema(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "information_schema" | "pg_catalog" | "pg_temp" | "pg_toast"
    )
}

/// schema 限定名 → 物理表名。
///
/// `public.t` → `t`（默认 schema 不编码）；`s.t` → `s__t`；单段名原样返回。
pub fn qualified_physical(schema: &str, table: &str) -> String {
    if schema.eq_ignore_ascii_case(DEFAULT_SCHEMA) {
        return table.to_string();
    }
    format!("{schema}{SCHEMA_SEP}{table}")
}

/// 物理表名 → `(schema, table)`；裸表名 → `(public, name)`。
pub fn split_physical(phys: &str) -> (String, String) {
    match phys.split_once(SCHEMA_SEP) {
        // `a__b__c` 按**首个**分隔符切（schema 不允许含 `__`，歧义可控）
        Some((s, t)) if !s.is_empty() && !t.is_empty() => (s.to_string(), t.to_string()),
        _ => (DEFAULT_SCHEMA.to_string(), phys.to_string()),
    }
}

// ───────────────────────── 实例级 schema 注册表 ─────────────────────────

/// 已显式创建的 schema 集合（实例级，跨 router/请求共享）。
///
/// 名称解析**不读它**（纯语法编码即可完成），它只承载"空 schema 也存在"这一
/// 状态，用于 `CREATE SCHEMA` 去重与 `DROP SCHEMA` 的存在性校验。
pub struct SchemaRegistry {
    schemas: RwLock<HashSet<String>>,
}

impl Default for SchemaRegistry {
    fn default() -> Self {
        let mut s = HashSet::new();
        s.insert(DEFAULT_SCHEMA.to_string());
        Self {
            schemas: RwLock::new(s),
        }
    }
}

impl SchemaRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&self, name: &str) -> Result<(), String> {
        let mut g = self.schemas.write().unwrap_or_else(|e| e.into_inner());
        if !g.insert(name.to_ascii_lowercase()) {
            return Err(format!("schema \"{name}\" already exists"));
        }
        Ok(())
    }

    pub fn drop(&self, name: &str) {
        if let Ok(mut g) = self.schemas.write() {
            g.remove(&name.to_ascii_lowercase());
        }
    }

    pub fn exists(&self, name: &str) -> bool {
        self.schemas
            .read()
            .map(|g| g.contains(&name.to_ascii_lowercase()))
            .unwrap_or(false)
    }

    pub fn list(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .schemas
            .read()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default();
        v.sort();
        v
    }
}

/// 取本实例的 schema 注册表（挂在 `PksDb` 类型擦除槽上，与
/// `crate::txn_session_registry::registry_for` 同机制，L4 ↛ L5 不破环）。
#[allow(clippy::expect_used)]
pub fn schema_registry_for(db: &crate::engine::PksDb) -> &SchemaRegistry {
    let slot = db.sql_schema_registry_slot();
    slot.get_or_init(|| {
        let reg: Arc<SchemaRegistry> = Arc::new(SchemaRegistry::new());
        reg as Arc<dyn std::any::Any + Send + Sync>
    })
    .downcast_ref::<SchemaRegistry>()
    .expect("sql_schema_registry_slot only ever initialized by schema_registry_for")
}

impl PksSqlRouter {
    /// schema 限定名解析：`s.t` → 物理名 `s__t`（`public.t` → `t`）。
    ///
    /// 返回 `(SQL 文本, AST)`，与 [`Self::resolve_temp_names`] 同样的**同源**
    /// 硬要求。语句里没有限定名时整段短路（零开销、文本逐字节不变）。
    pub(crate) fn resolve_schema_names(
        &self,
        sql: &str,
        stmts: Vec<Statement>,
    ) -> (String, Vec<Statement>) {
        let changed = Cell::new(false);
        let mut stmts = stmts;
        for s in stmts.iter_mut() {
            // ①`Statement::Drop` 的 names 不在 sqlparser relation visitor 覆盖
            // 范围内（与临时表同坑）：不显式补的话 `DROP TABLE s.t` 会被
            // leaf_name 剥成裸表 `t`，删掉一张不相干的表。
            if let Statement::Drop { names, .. } = s {
                for n in names.iter_mut() {
                    flatten_object_name(n, &changed);
                }
            }
            // ②其余位置（查询 TableFactor / INSERT / UPDATE / DELETE /
            // CREATE TABLE 目标名 / ALTER TABLE / CREATE INDEX …）走 visitor。
            // 与临时表相反：这里 **CREATE TABLE 的目标名必须改**（`CREATE TABLE
            // s.t` 就是要建在 s 命名空间下）。
            let _: ControlFlow<()> = visit_relations_mut(s, |obj: &mut ObjectName| {
                flatten_object_name(obj, &changed);
                ControlFlow::Continue(())
            });
            // ③CREATE TABLE ... AS SELECT / CREATE VIEW 的目名已被 ② 覆盖；
            //   额外补 `CREATE INDEX ... ON s.t`（0.62 的 CreateIndex 用
            //   `table_name` 字段，是否被 visitor 覆盖取决于上游实现）。
            if let Statement::CreateIndex(ci) = s {
                flatten_object_name(&mut ci.table_name, &changed);
            }
        }
        if !changed.get() {
            return (sql.to_string(), stmts);
        }
        let new_sql = stmts
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        tracing::debug!("schema-qualified name resolution rewrote statement");
        (new_sql, stmts)
    }

    /// 本 schema 下的物理表名列表（供 `DROP SCHEMA` 判断非空 / CASCADE 清理）。
    fn tables_in_schema(&self, schema: &str) -> Vec<String> {
        let prefix = if schema.eq_ignore_ascii_case(DEFAULT_SCHEMA) {
            // public：裸表（不含 `__` 分隔符的）都算 public 名下
            return self
                .db
                .list_tables()
                .into_iter()
                .filter(|t| !t.contains(SCHEMA_SEP))
                .collect();
        } else {
            format!("{schema}{SCHEMA_SEP}")
        };
        self.db
            .list_tables()
            .into_iter()
            .filter(|t| t.starts_with(&prefix))
            .collect()
    }

    /// `DROP SCHEMA [IF EXISTS] s [CASCADE|RESTRICT]`。
    ///
    /// RESTRICT（默认）时 schema 非空即拒——避免"删 schema 连带删掉用户可能
    /// 不知道的表"。CASCADE 显式要求才连带删表。
    pub(crate) async fn drop_schema(
        &self,
        name: &str,
        if_exists: bool,
        cascade: bool,
    ) -> Result<usize, String> {
        let reg = schema_registry_for(self.db.as_ref());
        if !reg.exists(name) {
            if if_exists {
                return Ok(0);
            }
            return Err(format!(
                "schema \"{name}\" does not exist (create it with CREATE SCHEMA first)"
            ));
        }
        if name.eq_ignore_ascii_case(DEFAULT_SCHEMA) {
            return Err(format!(
                "cannot drop schema \"{DEFAULT_SCHEMA}\": it is the default schema (unqualified tables live there)"
            ));
        }
        let tables = self.tables_in_schema(name);
        if !tables.is_empty() && !cascade {
            return Err(format!(
                "schema \"{name}\" is not empty ({} table(s): {}); use DROP SCHEMA {name} CASCADE to drop them too",
                tables.len(),
                tables.join(", ")
            ));
        }
        for t in &tables {
            if let Err(e) = self.db.drop_table(t) {
                tracing::warn!(table = %t, error = %e, "DROP SCHEMA CASCADE: 删表失败");
            }
            let _ = self.ctx.session_context().deregister_table(t.clone());
        }
        reg.drop(name);
        self.apply_invalidation(Some(InvalidationScope::All));
        Ok(tables.len())
    }

    /// 列出本实例已知 schema（注册表 ∪ 现有物理表名推导）。
    pub fn list_schemas(&self) -> Vec<String> {
        let mut set: HashSet<String> = schema_registry_for(self.db.as_ref())
            .list()
            .into_iter()
            .collect();
        for t in self.db.list_tables() {
            let (s, _) = split_physical(&t);
            set.insert(s);
        }
        let mut v: Vec<String> = set.into_iter().collect();
        v.sort();
        v
    }
}

/// 保守启发式：SQL 文本里**可能**含 schema 限定名（用于决定是否跳过 AST 缓存
/// 快路径）。
///
/// 判据：存在 `<标识符>.<标识符>` 形态。允许误报（代价只是一次重解析），
/// 不允许漏报（漏了 = 限定名被静默降级成裸表名，是本模块要消灭的错误）。
/// 数字字面量（`1.5`）、字符串常量里的点都不会匹配（`.` 两侧须是标识符字符）。
pub fn looks_qualified(sql: &str) -> bool {
    let b = sql.as_bytes();
    for i in 1..b.len().saturating_sub(1) {
        if b[i] != b'.' {
            continue;
        }
        let left = b[i - 1];
        let right = b[i + 1];
        if !is_ident_byte(left) || !is_ident_start_byte(right) {
            continue;
        }
        // 左邻须是标识符**起点**：扫描回去直到非标识符字符，那个字符不能是数字
        // （`1.5` 的左邻 `1` 是数字开头，不是标识符）。
        let mut j = i;
        while j > 0 && is_ident_byte(b[j - 1]) {
            j -= 1;
        }
        if j < i && b[j].is_ascii_digit() {
            continue;
        }
        return true;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_ident_start_byte(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

/// 限定名 → 物理名改写（`s.t` → `s__t`），系统命名空间与单段名不动。
///
/// 保留原引号风格：引用侧带引号时物理名也带引号，否则改写会顺手把大小写
/// 敏感语义改掉。
fn flatten_object_name(obj: &mut ObjectName, changed: &Cell<bool>) {
    if obj.0.len() != 2 {
        return;
    }
    let (schema, table) = match (&obj.0[0], &obj.0[1]) {
        (ObjectNamePart::Identifier(s), ObjectNamePart::Identifier(t)) => {
            (s.value.clone(), t.clone())
        }
        _ => return,
    };
    if is_system_schema(&schema) {
        return;
    }
    let phys = qualified_physical(&schema, &table.value);
    *obj = ObjectName(vec![ObjectNamePart::Identifier(match table.quote_style {
        Some(q) => Ident::with_quote(q, phys),
        None => Ident::new(phys),
    })]);
    changed.set(true);
}
