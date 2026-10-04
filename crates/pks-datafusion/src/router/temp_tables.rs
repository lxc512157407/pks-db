//! G-15 深语义：会话级临时表（TEMPORARY TABLE）。
//!
//! ## 背景（为什么要做）
//! `ct.temporary` 历史上被**完全忽略**——`CREATE TEMPORARY TABLE t` 静默建成
//! **持久表**：落盘、跨会话可见、永不清理。用户预期"会话结束即消失"，实际拿到
//! 一张永久表，这是比报错更糟的静默语义错误。plan60 M4 先改成**诚实拒绝**
//! （宁可不做也不做错）。本模块把它收口成真语义。
//!
//! ## 设计（为什么不改引擎）
//! 引擎 `PksDb` 是**跨会话共享**的扁平命名空间（entity_graph 无 schema 概念），
//! 无法承载"同名表在不同会话里指向不同实体"。因此采用 PG 的 `pg_temp_N` 做法：
//! - **物理名**：`pg_temp_<session_id>_<logical>`——会话私有，天然不撞持久表；
//! - **逻辑名**：保存在 router 的会话态 `temp_tables` 映射里；
//! - **名称解析**：语句进入路由前，把 AST 中引用到的临时表逻辑名改写成物理名
//!   （[`PksSqlRouter::resolve_temp_names`]），并同步重生成 SQL 文本——**AST 与
//!   SQL 文本必须同源**，否则 DSQP 直译路径与 DataFusion 兜底路径会看到不同的表。
//!
//! 这样零引擎改动即得到四条 PG 语义：①临时表遮蔽同名持久表（本会话内逻辑名解析
//! 到物理名，其它会话解析到持久表）；②跨会话不可见（物理名不含逻辑名且会话不共享
//! 映射）；③会话结束自动清理（[`PksSqlRouter::close_session`] + `Drop`）；
//! ④`DROP TABLE t` 删的是本会话的临时表而非持久表。
//!
//! ## 作用域边界（诚实标注）
//! 临时表的生命周期 = **持有 router 的会话**。pgwire 每连接一个 router（G-17①），
//! 即连接级语义（与 PG 一致）；HTTP `/sql` 等**每请求构造 router** 的通道下，
//! 临时表作用域为单请求（多语句 `;` 分隔内可用，跨请求不保留）——无状态 HTTP 通道
//! 没有会话载体，不做"假装跨请求存在"。

use crate::datafusion::context::PksSessionContext;
use crate::engine::PksDb;
use sqlparser::ast::{Ident, ObjectName, ObjectNamePart, Statement, visit_relations_mut};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{InvalidationScope, PksSqlRouter};

/// 会话序号（进程内单调）：生成会话私有物理表名的命名空间分片。
static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

/// 生成一个进程内唯一的会话 id。
pub(crate) fn next_session_id() -> String {
    format!("s{}", SESSION_SEQ.fetch_add(1, Ordering::Relaxed))
}

impl PksSqlRouter {
    /// 本会话是否已登记过临时表（快速判空：无临时表时名称解析整段短路，
    /// 既有 AST 缓存快路径零改动）。
    pub(crate) fn has_temp_tables(&self) -> bool {
        !self.temp_tables.lock().is_empty()
    }

    /// 会话私有物理表名。
    pub(crate) fn temp_physical_name(&self, logical: &str) -> String {
        format!("pg_temp_{}_{}", self.session_id, logical.to_ascii_lowercase())
    }

    /// 登记临时表别名（逻辑名 → 物理名）。建表成功后调用。
    pub(crate) fn register_temp_table(&self, logical: &str, physical: &str) {
        self.temp_tables
            .lock()
            .insert(logical.to_ascii_lowercase(), physical.to_string());
        tracing::debug!(
            logical, physical, session = %self.session_id,
            "temp table registered (session-scoped)"
        );
    }

    /// 摘除临时表别名：`DROP TABLE t` 命中物理名时按值反查删除，否则逻辑名会
    /// 继续映射到已删的物理表（后续 INSERT 打到不存在的表）。
    pub(crate) fn unregister_temp_table(&self, physical: &str) {
        self.temp_tables.lock().retain(|_, v| v != physical);
    }

    /// 会话级临时表名称解析。
    ///
    /// 把语句中引用到的临时表**逻辑名**改写为会话私有**物理名**，返回
    /// `(SQL 文本, AST)`。二者同源是硬要求：DSQP 直译路径消费 AST，DataFusion
    /// 兜底路径消费 SQL 文本，任一不同步 = 同一条语句在两条路径上打到不同的表。
    ///
    /// 只改**单段表名**（`tmp`），不动限定名（`s.tmp`）——限定形态的 schema 段
    /// 解析属独立议题（CREATE SCHEMA 深语义），不做半吊子改写。
    pub(crate) fn resolve_temp_names(
        &self,
        sql: &str,
        stmts: Vec<Statement>,
    ) -> (String, Vec<Statement>) {
        let map = self.temp_tables.lock();
        if map.is_empty() {
            return (sql.to_string(), stmts);
        }
        let changed = Cell::new(false);
        let mut stmts = stmts;
        for s in stmts.iter_mut() {
            // ①sqlparser 的 relation visitor 覆盖范围有限（TableFactor /
            // Insert.table / Update / Delete / CreateTable / AlterTable /
            // CreateIndex / Truncate …），**不含 `Statement::Drop` 的 names**
            // ——DROP 漏改会让 `DROP TABLE tmp` 删掉同名**持久表**（实测：临时表
            // 物理表仍在、持久表没了）。这里显式补 DROP TABLE 的名解析。
            if let Statement::Drop {
                object_type, names, ..
            } = s
            {
                if matches!(object_type, sqlparser::ast::ObjectType::Table) {
                    for n in names.iter_mut() {
                        rewrite_object_name(n, &map, &changed);
                    }
                }
            }
            // ②CREATE TABLE 的**目标名**不参与解析——`CREATE TABLE t`（非 TEMPORARY）
            // 就是要在持久命名空间建 t，把它改写成 `pg_temp_<sid>_t` 会报"表已存在"
            // 并把内部物理名泄进错误信息。但语句里的**源表引用**仍须解析（如
            // `CREATE TABLE x AS SELECT * FROM tmp`），故先访问、后还原目标名。
            let create_table_name = if let Statement::CreateTable(ct) = s {
                Some(ct.name.clone())
            } else {
                None
            };

            // ③其余语句走 sqlparser 关系 visitor。
            let _: ControlFlow<()> = visit_relations_mut(s, |obj: &mut ObjectName| {
                rewrite_object_name(obj, &map, &changed);
                ControlFlow::Continue(())
            });

            if let (Some(orig), Statement::CreateTable(ct)) = (create_table_name, s) {
                ct.name = orig;
            }
        }
        drop(map);
        if !changed.get() {
            return (sql.to_string(), stmts);
        }
        let new_sql = stmts
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        tracing::debug!(session = %self.session_id, "temp table name resolution rewrote statement");
        (new_sql, stmts)
    }

    /// 会话结束：清理本会话登记的全部临时表（物理表 drop + 摘 DF catalog 注册）。
    ///
    /// 幂等（映射 drain 后为空）。pgwire 连接断开、`Drop` 兜底均走这里——不清理
    /// 的话临时表会退化成"永不消失的持久表"，正是本模块要消灭的静默语义错误。
    pub fn close_session(&self) {
        let entries: Vec<(String, String)> = self.temp_tables.lock().drain().collect();
        if entries.is_empty() {
            return;
        }
        for (logical, physical) in entries {
            if let Err(e) = self.db.drop_table(&physical) {
                tracing::warn!(
                    logical, physical, error = %e,
                    "session close: temp table drop failed"
                );
            }
            if let Err(e) = self.ctx.session_context().deregister_table(physical.clone()) {
                tracing::debug!(
                    physical, error = %e,
                    "session close: temp table deregister failed (may not be registered)"
                );
            }
        }
        self.apply_invalidation(Some(InvalidationScope::All));
    }

    /// 本会话已登记的临时表逻辑名（测试/观测用）。
    pub fn temp_table_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.temp_tables.lock().keys().cloned().collect();
        v.sort();
        v
    }

    /// 显式绑定会话 id（pgwire 连接级 router 用：连接 id 即会话 id）。
    ///
    /// 不显式绑定时 `new()` 自动分配——作用域即 router 实例自身生命周期。
    pub fn with_session_id(mut self, sid: impl Into<String>) -> Self {
        self.session_id = sanitize_session_id(&sid.into());
        self
    }

    /// 会话 id（诊断/测试用）。
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
}

/// 单段表名改写：命中会话别名 → 换成会话私有物理名，并置位 `changed`。
///
/// 只改**单段**名（`tmp`）：限定名（`s.tmp`）的 schema 段解析是独立议题
/// （CREATE SCHEMA 深语义），不做半吊子改写——宁可不做，也不做错。
fn rewrite_object_name(
    obj: &mut ObjectName,
    map: &std::collections::HashMap<String, String>,
    changed: &Cell<bool>,
) {
    if obj.0.len() != 1 {
        return;
    }
    if let Some(ObjectNamePart::Identifier(id)) = obj.0.first_mut() {
        if let Some(phys) = map.get(&id.value.to_ascii_lowercase()) {
            // 保留原引号风格：引用侧若是带引号标识符，物理名也必须带引号——
            // 否则改写动作会顺手把大小写敏感语义改掉。
            *id = match id.quote_style {
                Some(q) => Ident::with_quote(q, phys.clone()),
                None => Ident::new(phys.clone()),
            };
            changed.set(true);
        }
    }
}

/// 会话 id 净化：物理表名由 `pg_temp_<sid>_<name>` 拼成，sid 里的非法字符会
/// 污染表名（甚至拼出越界字符）。仅保留 `[A-Za-z0-9_]`，空则回落到自动分配。
fn sanitize_session_id(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if s.is_empty() {
        next_session_id()
    } else {
        s
    }
}

/// `Drop` 兜底：router 实例销毁即视为会话结束，清理临时表。
///
/// 没有它，长生命周期 router（pgwire 连接）异常断开会漏掉清理；有了它，每请求
/// 构造 router 的 HTTP 通道也不会泄漏（代价是临时表作用域收敛到单请求，见模块
/// 文档"作用域边界"）。空映射时仅一次加锁判空，零开销。
impl Drop for PksSqlRouter {
    fn drop(&mut self) {
        self.close_session();
    }
}

/// 编译期锚：本模块依赖 router 的 db/ctx 两个字段，字段名漂移时早期报错。
#[allow(dead_code)]
fn _field_anchors(r: &PksSqlRouter) -> (&Arc<PksDb>, &Arc<PksSessionContext>) {
    (&r.db, &r.ctx)
}

/// 临时表物理名前缀（测试断言与诊断用，避免各处硬编码字符串漂移）。
#[allow(dead_code)]
pub const TEMP_PHYSICAL_PREFIX: &str = "pg_temp_";

/// 逻辑名 → 物理名映射表类型别名（字段声明处复用）。
pub(crate) type TempTableMap = HashMap<String, String>;
