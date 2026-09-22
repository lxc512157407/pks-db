// B31 辅助：parse_sql 生产链（PksDialect 三级降级）对 t5/t7 形态的产物对比。
#[cfg(feature = "sql-compat")]
fn main() {
    for sql in [
        "CREATE TABLE t5 (`a` int(11) NOT NULL auto_increment, b char(12), PRIMARY KEY (`a`))",
        "CREATE TABLE t7 (a INT NOT NULL AUTO_INCREMENT, b BLOB)",
    ] {
        match pks_db::datafusion::sql_compat::parser::parse_sql(sql) {
            Ok(stmts) => {
                if let Some(sqlparser::ast::Statement::CreateTable(ct)) = stmts.first() {
                    for col in &ct.columns {
                        let opts: Vec<String> = col.options.iter().map(|o| format!("{:?}", o.option)).collect();
                        println!("{} -> col {}: {}", if sql.contains("t5") { "t5" } else { "t7" }, col.name.value, opts.join(" | "));
                    }
                } else {
                    println!("非 CreateTable: {:?}", stmts.first().map(|s| s.to_string()));
                }
            }
            Err(e) => println!("{} parse 失败: {e}", if sql.contains("t5") { "t5" } else { "t7" }),
        }
    }
}
