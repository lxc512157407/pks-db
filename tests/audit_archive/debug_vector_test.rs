//! 调试测试：PksDb Insert + VectorSearch 端到端验证
use pks_db::PksDb;
use pks_db::entity::EntityDef;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

#[test]
fn debug_vector_insert_then_search() {
    let db = PksDb::open_memory().expect("创建失败");
    db.create_table(EntityDef {
        table_name: "vec_debug".into(),
        cluster_by: None,
        ..Default::default()
    })
    .expect("建表失败");

    // 插入向量
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "vec_debug".into(),
        data: json!({"key": "v1", "$vector": [1.0, 0.0, 0.0, 0.0]}),
        ..Default::default()
    };
    let resp = db.execute(&insert_req).expect("插入失败");
    assert!(resp.error.is_none(), "插入错误: {:?}", resp.error);
    assert_eq!(resp.total, Some(1), "插入应返回1条");

    // VectorSearch
    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "vec_debug".into(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(10),
        ..Default::default()
    };
    let search_resp = db.execute(&search_req).expect("搜索失败");
    assert!(
        search_resp.total.unwrap_or(0) > 0,
        "搜索应返回结果, total={:?}, error={:?}",
        search_resp.total,
        search_resp.error
    );
}
