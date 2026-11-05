//! `pks_regexp_match_all(text, pattern [, flags])` 表函数（setof）。
//!
//! 语义对齐 PG `regexp_matches(text, pattern, 'g')` 的多行返回：返回**所有**非重叠匹配，
//! 每行一个匹配、列值为该匹配的捕获组数组（`List<Utf8>`）。
//!
//! 仅补"多行返回"这一层——正则引擎完全复用 `pks_sql_compat::regex_backref` 的
//! `pks_regexp_match_all_eval`（与标量位 `pks_regexp_match` 同一 fancy-regex 引擎），
//! 不重复造正则。
//!
//! 调用形态：`SELECT * FROM pks_regexp_match_all('Programmer', '(\w)(.*?\1)', 'g')`
//! （由改写层 `rewrite_backref_regex` 把 `SELECT regexp_matches(..., 'g')` 转写而来）。

use datafusion::arrow::array::{ListBuilder, StringBuilder};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::{MemTable, TableFunction, TableFunctionArgs, TableFunctionImpl};
use datafusion::common::{Result, ScalarValue};
use datafusion::datasource::TableProvider;
use datafusion::logical_expr::Expr;
use std::sync::Arc;

use pks_sql_compat::regex_backref::pks_regexp_match_all_eval;

/// 注册 `pks_regexp_match_all` 表函数（无状态，不需会话注入）。
pub fn table_functions() -> Vec<Arc<TableFunction>> {
    vec![Arc::new(TableFunction::new(
        "pks_regexp_match_all".into(),
        Arc::new(PksRegexpMatchAllFunc),
    ))]
}

#[derive(Debug)]
struct PksRegexpMatchAllFunc;

impl TableFunctionImpl for PksRegexpMatchAllFunc {
    fn call_with_args(&self, args: TableFunctionArgs) -> Result<Arc<dyn TableProvider>> {
        let mut exprs = args.exprs().iter();
        let text = literal_text(exprs.next());
        let pattern = literal_text(exprs.next());
        let flags = literal_text(exprs.next());
        let matches = match (text, pattern) {
            (Some(t), Some(p)) => pks_regexp_match_all_eval(&t, &p, flags.as_deref()),
            _ => Vec::new(),
        };
        let mut b = ListBuilder::new(StringBuilder::new());
        for groups in matches {
            for g in groups {
                match g {
                    Some(s) => b.values().append_value(s),
                    None => b.values().append_null(),
                }
            }
            b.append(true);
        }
        let array = b.finish();
        let schema: SchemaRef = Arc::new(Schema::new(vec![Field::new(
            "pks_regexp_match_all",
            DataType::List(Arc::new(Field::new_list_field(DataType::Utf8, true))),
            true,
        )]));
        let batch = RecordBatch::try_new(schema.clone(), vec![Arc::new(array)])?;
        let table = MemTable::try_new(schema, vec![vec![batch]])?;
        Ok(Arc::new(table) as Arc<dyn TableProvider>)
    }
}

/// 实参取文本：字面量直取，`Cast`（`'x'::text`）剥壳后取内层字面量。
fn literal_text(expr: Option<&Expr>) -> Option<String> {
    let mut cur = expr?;
    loop {
        match cur {
            Expr::Literal(ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)), _) => {
                return Some(s.clone());
            }
            Expr::Cast(cast) => cur = &cast.expr,
            _ => return None,
        }
    }
}
