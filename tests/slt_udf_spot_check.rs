//! 快速 spot-check：新 UDF 在 DataFusion SQL 里是否真的 work
use datafusion::arrow::array::Int64Array;
use pks_datafusion::context::PksSessionContext;
use pks_engine::PksDb;

#[tokio::test]
async fn spot_check_locate_mod_udfs() {
    // from_components 已改私有 + 扩为完整装配面（pks-engine/lib.rs:237）——
    // 本测试只跑无表 SELECT 探 UDF，公开构造 open_memory 即足够
    let db = PksDb::open_memory().expect("open_memory");
    let ctx = PksSessionContext::new(&db);
    
    // locate
    let batches = ctx
        .sql("SELECT locate('bc', 'abc') AS pos, locate('x', 'abc') AS not_found, locate('', 'abc') AS empty_substr")
        .await
        .unwrap();
    assert!(!batches.is_empty(), "locate 应有结果");
    let col0 = batches[0].column(0).as_any().downcast_ref::<Int64Array>().unwrap();
    assert_eq!(col0.value(0), 2, "locate bc in abc");
    let col1 = batches[0].column(1).as_any().downcast_ref::<Int64Array>().unwrap();
    assert_eq!(col1.value(0), 0, "locate x not found");
    let col2 = batches[0].column(2).as_any().downcast_ref::<Int64Array>().unwrap();
    assert_eq!(col2.value(0), 1, "locate empty substr");
    
    // mod
    let batches = ctx
        .sql("SELECT mod(8, 5) AS m, mod(-8, 5) AS neg")
        .await
        .unwrap();
    assert!(!batches.is_empty(), "mod 应有结果");
    let col0 = batches[0].column(0).as_any().downcast_ref::<Int64Array>().unwrap();
    assert_eq!(col0.value(0), 3, "8 % 5");
    let col1 = batches[0].column(1).as_any().downcast_ref::<Int64Array>().unwrap();
    assert_eq!(col1.value(0), -3, "-8 % 5");
    
    println!("locate + mod UDF spot-check passed");
}
