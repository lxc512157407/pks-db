use super::*;



#[test]

fn query_statements_classified() {

    assert!(matches!(classify_sql("SELECT 1").unwrap(), SqlCategory::Query));

    assert!(matches!(

        classify_sql("SELECT * FROM t WHERE x = 1").unwrap(),

        SqlCategory::Query

    ));

    assert!(matches!(

        classify_sql("WITH c AS (SELECT 1) SELECT * FROM c").unwrap(),

        SqlCategory::Query

    ));

}



#[test]

fn dml_statements_classified() {

    assert!(matches!(

        classify_sql("INSERT INTO t VALUES (1)").unwrap(),

        SqlCategory::Dml

    ));

    assert!(matches!(

        classify_sql("UPDATE t SET x = 1 WHERE id = 1").unwrap(),

        SqlCategory::Dml

    ));

    assert!(matches!(

        classify_sql("DELETE FROM t WHERE id = 1").unwrap(),

        SqlCategory::Dml

    ));

}



#[test]

fn ddl_statements_classified() {

    assert!(matches!(

        classify_sql("CREATE TABLE t (a INT)").unwrap(),

        SqlCategory::Ddl

    ));

    assert!(matches!(classify_sql("DROP TABLE t").unwrap(), SqlCategory::Ddl));

    assert!(matches!(

        classify_sql("CREATE INDEX idx ON t (a)").unwrap(),

        SqlCategory::Ddl

    ));

}



#[test]

fn unsupported_statements_rejected() {

    for sql in [

        "BEGIN",

        "COMMIT",

        "EXPLAIN SELECT 1",

        "SHOW server_version",

        "SET search_path TO public",

    ] {

        assert!(

            matches!(classify_sql(sql).unwrap(), SqlCategory::Unsupported),

            "{sql} 应 Unsupported"

        );

    }

    // 语法错误 → Err

    assert!(classify_sql("SELEC 1").is_err());

}



#[test]

fn multi_statement_unsupported() {

    assert!(matches!(

        classify_sql("SELECT 1; SELECT 2").unwrap(),

        SqlCategory::Unsupported

    ));

}

