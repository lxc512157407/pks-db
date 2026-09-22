// 临时验证：sqlparser 0.62 对 AUTO_INCREMENT（有/无 PK）的 ColumnOption AST 形态。
#[cfg(feature = "sql-compat")]
fn main() {
    use sqlparser::dialect::MySqlDialect;
    use sqlparser::parser::Parser;
    let dialect = MySqlDialect {};
    for sql in [
        "CREATE TABLE t5 (a INT NOT NULL AUTO_INCREMENT, b CHAR(12), PRIMARY KEY (a))",
        "CREATE TABLE t7 (a INT NOT NULL AUTO_INCREMENT, b BLOB)",
        "CREATE TABLE t8 (id INT AUTO_INCREMENT, v VARCHAR(10), PRIMARY KEY (id))",
    ] {
        let stmts = Parser::parse_sql(&dialect, sql).expect("parse");
        if let Some(sqlparser::ast::Statement::CreateTable(ct)) = stmts.first() {
            for col in &ct.columns {
                let opts: Vec<String> = col
                    .options
                    .iter()
                    .map(|o| format!("{:?}", o.option))
                    .collect();
                println!("col {}: {}", col.name.value, opts.join(" | "));
            }
        }
        println!("---");
    }
}
