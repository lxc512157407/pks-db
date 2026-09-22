use datafusion::prelude::*;

#[tokio::test]
async fn test_comma_join_variants() {
    let ctx = SessionContext::new();
    let queries = vec![
        "SELECT * FROM t2 LEFT JOIN (t3, t4) ON t2.b=t4.b",
        "SELECT * FROM t2 LEFT JOIN (t3 CROSS JOIN t4) ON t2.b=t4.b",
        "SELECT * FROM (t3, t4)",
        "SELECT * FROM t2, t3, t4",
        "INSERT INTO t1 DEFAULT VALUES",
        "INSERT INTO t1 VALUES (1)",
        "INSERT INTO t1 VALUES ()",
    ];
    for q in queries {
        match ctx.sql(q).await {
            Ok(_) => println!("OK: {}", q),
            Err(e) => println!("ERR: {} -> {}", q, e),
        }
    }
}
