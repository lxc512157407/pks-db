use super::*;
use crate::translator_filters::{extract_column_name, extract_filters_from_query};
/// 转译 SQL Statement 为 DsqpRequest
/// 无 schema 上下文的转译（旧入口，兼容既有调用）。
///
/// 注意：无列清单的 INSERT（`INSERT INTO t VALUES ...`）在此入口下无法
/// 确定列序会报错——持有 `PksDb` 的调用方应改用
/// [`translate_statement_to_dsqp_with_schema`]。
pub fn translate_statement_to_dsqp(statement: Statement) -> Result<DsqpRequest, String> {
    translate_statement_to_dsqp_with_schema(statement, &|_table| None)
}

/// 带 schema 查询回调的转译：无列清单 INSERT 按表 schema 用户列对位 VALUES；
/// **部分列 INSERT 缺列时按 schema DEFAULT 填充**（2026-09-08 实锤修复：
/// 此前缺列一律不填 → DSQP 路径插 Null，`v INTEGER DEFAULT 42` 列 INSERT
/// 指定列后读出 NULL 而非 42——test_default_not_null 语料实锤）。
///
/// 回调返回该表 schema 的**全部列名**（含内核注入的系统列，按存储列序）；
/// `_pks_` 前缀系统列不参与用户 VALUES 对位，按 null 补齐（nullable，内核回填）。
pub fn translate_statement_to_dsqp_with_schema(
    statement: Statement,
    schema_columns: &dyn Fn(&str) -> Option<Vec<String>>,
) -> Result<DsqpRequest, String> {
    match statement {
        // SELECT 查询
        Statement::Query(query) => translate_select(*query),

        // INSERT
        Statement::Insert { 0: insert } => {
            let table_name = insert_table_name(&insert.table)?;
            let columns: Vec<String> = insert.columns.iter().map(extract_object_name).collect();
            // INSERT ... DEFAULT VALUES：sqlparser 的 source 为 None（无 VALUES
            // 列表）——PG 语义 = 整行取列默认值，translate_insert 以空 data 表达，
            // 由引擎 insert_main 的 DEFAULT 填充层补齐（BATCH-98）。
            // upsert 形态：REPLACE INTO / INSERT OR REPLACE|IGNORE / ON CONFLICT /
            // ON DUPLICATE KEY UPDATE 都落入 Insert.on / replace_into / or 字段。
            translate_insert(
                table_name,
                columns,
                insert.source.map(|s| *s),
                schema_columns,
                insert.on,
                insert.replace_into,
                insert.or,
            )
        }

        // UPDATE - sqlparser 0.62 结构
        Statement::Update { 0: update } => {
            let table = update.table;
            let assignments = update.assignments;
            let selection = update.selection;

            let req = translate_update(table, assignments, selection)?;
            // F-03② 赋值列存在性校验（plan62）：表有 schema 时 SET 引用未知列
            // 显式拒绝（对齐 SQLite no-such-column 语义；引擎 merge_patch_row
            // 无校验会静默成功）。校验在转译产物 data 上做——单点覆盖四消费面
            // （router/plugin/pgwire/mywire 均经本入口）。
            if let Some(cols) = schema_columns(&req.table) {
                let data = req.data.as_object().cloned().unwrap_or_default();
                crate::lib_impl::update_semantics::validate_update_columns(
                    &req.table, &data, Some(&cols),
                )?;
            }
            Ok(req)
        }

        // DELETE
        Statement::Delete { 0: delete } => {
            let table_name = delete_table_name(&delete.from)?;
            let selection = delete.selection;
            translate_delete(table_name, selection)
        }

        // 🎯 DDL 语句支持（返回特殊标记，交由 DDL 处理器处理）
        Statement::CreateTable { .. } => Err("DDL_STATEMENT:CREATE_TABLE".into()),
        Statement::CreateView { .. } => Err("DDL_STATEMENT:CREATE_VIEW".into()),
        Statement::CreateIndex { .. } => Err("DDL_STATEMENT:CREATE_INDEX".into()),
        Statement::AlterTable { .. } => Err("DDL_STATEMENT:ALTER_TABLE".into()),
        Statement::Drop { .. } => Err("DDL_STATEMENT:DROP".into()),
        Statement::Truncate { .. } => Err("DDL_STATEMENT:TRUNCATE".into()),

        // 其他语句暂不支持
        _ => Err("unsupported SQL type (only SELECT/INSERT/UPDATE/DELETE + DDL are supported)".into()),
    }
}

/// 从 ObjectName 提取字符串表名/列名
pub(crate) fn extract_object_name(obj_name: &sqlparser::ast::ObjectName) -> String {
    obj_name
        .0
        .iter()
        .map(|part| match part {
            // 裸标识符折叠小写（对齐 DF enable_ident_normalization 与 DSQP
            // create_table 的 normalize_ident——双侧同折叠才互相找得到）；
            // 带引号保留原样 = SQL 标准大小写敏感语义
            sqlparser::ast::ObjectNamePart::Identifier(ident) => {
                if ident.quote_style.is_some() {
                    ident.value.clone()
                } else {
                    ident.value.to_ascii_lowercase()
                }
            }
            _ => String::new(),
        })
        .collect::<Vec<String>>()
        .join(".")
}

/// 从 INSERT 的 TableObject 提取表名（仅支持 TableObject::TableName）。
pub(crate) fn insert_table_name(table: &sqlparser::ast::TableObject) -> Result<String, String> {
    use sqlparser::ast::TableObject;
    match table {
        TableObject::TableName(name) => {
            let full = extract_object_name(name);
            Ok(full
                .rsplit_once('.')
                .map(|(_, b)| b.to_string())
                .unwrap_or(full))
        }
        _ => Err("unsupported INSERT target (only table names)".into()),
    }
}

/// 从 DELETE 的 FromTable 提取首表名。
pub(crate) fn delete_table_name(from: &sqlparser::ast::FromTable) -> Result<String, String> {
    use sqlparser::ast::FromTable;
    let twj = match from {
        FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
    };
    let first = twj
        .first()
        .ok_or_else(|| "DELETE missing FROM table".to_string())?;
    extract_table_from_table_with_joins(first)
}

/// 从 ObjectName 提取单个 Ident (用于列名)
#[allow(dead_code)] // sql-compat 演进保留的解析辅助
fn extract_ident_from_object_name(obj_name: sqlparser::ast::ObjectName) -> sqlparser::ast::Ident {
    if obj_name.0.len() == 1 {
        match obj_name.0.into_iter().next() {
            Some(sqlparser::ast::ObjectNamePart::Identifier(ident)) => ident,
            _ => sqlparser::ast::Ident::new("".to_string()),
        }
    } else {
        // 多部分标识符，取最后一部分
        match obj_name.0.into_iter().last() {
            Some(sqlparser::ast::ObjectNamePart::Identifier(ident)) => ident,
            _ => sqlparser::ast::Ident::new("".to_string()),
        }
    }
}
