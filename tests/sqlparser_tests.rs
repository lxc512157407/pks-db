#![cfg(feature = "sql-compat")]
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

#[test]
fn test_sqlparser_basic_insert() {
    let dialect = PostgreSqlDialect {};
    let sql = "INSERT INTO users (name, age) VALUES ('Alice', 25)";
    let mut parser = Parser::new(&dialect).try_with_sql(sql).unwrap();
    let statements = parser.parse_statements().unwrap();

    // Basic verification that parsing works
    assert!(!statements.is_empty());
    println!("{:#?}", statements[0]);
}
