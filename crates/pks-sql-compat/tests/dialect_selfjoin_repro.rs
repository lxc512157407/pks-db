#![cfg(feature = "sql-compat")]
//! PksDialect parse 复现：验证三级方言 fallback 对自 JOIN + GROUP BY 别名列
//! 形态的实际行为（OLAP gap 定位：错误格式 `SQL error: ParserError` 是否
//! 源自本层）。

use pks_sql_compat::sql_compat::parser::parse_sql;

#[test]
fn pks_dialect_self_join_groupby_repro() {
    for (tag, sql) in [
        ("v1 join+GROUP BY 别名列", "SELECT a.region, b.cat, count(*) FROM _olap_sales a JOIN _olap_sales b ON a.region=b.region GROUP BY a.region, b.cat"),
        ("v4 join 无 GROUP BY", "SELECT count(*) FROM _olap_sales a JOIN _olap_sales b ON a.region=b.region"),
        ("v6 别名 x/y", "SELECT count(*) FROM _olap_sales x JOIN _olap_sales y ON x.region=y.region GROUP BY x.region"),
        ("无 join GROUP BY 别名", "SELECT region, count(*) FROM _olap_sales s GROUP BY s.region"),
    ] {
        match parse_sql(sql) {
            Ok(stmts) => println!("[dialect] {tag}: OK ({} stmts)", stmts.len()),
            Err(e) => println!("[dialect] {tag}: ERR {e}"),
        }
    }
}
