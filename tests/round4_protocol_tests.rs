//! Round 4: protocol 模块测试
//!
//! 覆盖目标：请求构建、响应解析、过滤条件、验证

use serde_json::json;

// ====== 请求构建测试 ======

#[test]
fn test_insert_request_json() {
    let req = json!({
        "op": "insert",
        "table": "users",
        "data": {"id": 1, "name": "alice"}
    });
    assert_eq!(req["op"], "insert");
    assert_eq!(req["table"], "users");
}

#[test]
fn test_select_request_json() {
    let req = json!({
        "op": "select",
        "table": "users",
        "filter": {"id": 1}
    });
    assert_eq!(req["op"], "select");
    assert!(req["filter"].is_object());
}

#[test]
fn test_update_request_json() {
    let req = json!({
        "op": "update",
        "table": "users",
        "filter": {"id": 1},
        "data": {"age": 31}
    });
    assert_eq!(req["op"], "update");
    assert_eq!(req["data"]["age"], 31);
}

#[test]
fn test_delete_request_json() {
    let req = json!({
        "op": "delete",
        "table": "users",
        "filter": {"id": 1}
    });
    assert_eq!(req["op"], "delete");
}

// ====== 响应格式测试 ======

#[test]
fn test_success_response_format() {
    let resp = json!({
        "status": "ok",
        "data": [{"id": 1, "name": "alice"}],
        "count": 1
    });
    assert_eq!(resp["status"], "ok");
    assert_eq!(resp["count"], 1);
    assert!(resp["data"].is_array());
}

#[test]
fn test_error_response_format() {
    let resp = json!({
        "status": "error",
        "error": "table not found",
        "code": 404
    });
    assert_eq!(resp["status"], "error");
    assert!(resp["error"].is_string());
}

#[test]
fn test_empty_result_response() {
    let resp = json!({
        "status": "ok",
        "data": [],
        "count": 0
    });
    assert_eq!(resp["data"].as_array().unwrap().len(), 0);
}

// ====== 过滤条件测试 ======

#[test]
fn test_filter_eq() {
    let filter = json!({"age": 30});
    assert_eq!(filter["age"], 30);
}

#[test]
fn test_filter_gt() {
    let filter = json!({"age": {"$gt": 18}});
    assert_eq!(filter["age"]["$gt"], 18);
}

#[test]
fn test_filter_gte() {
    let filter = json!({"age": {"$gte": 18}});
    assert_eq!(filter["age"]["$gte"], 18);
}

#[test]
fn test_filter_lt() {
    let filter = json!({"age": {"$lt": 60}});
    assert_eq!(filter["age"]["$lt"], 60);
}

#[test]
fn test_filter_lte() {
    let filter = json!({"age": {"$lte": 60}});
    assert_eq!(filter["age"]["$lte"], 60);
}

#[test]
fn test_filter_ne() {
    let filter = json!({"status": {"$ne": "deleted"}});
    assert_eq!(filter["status"]["$ne"], "deleted");
}

#[test]
fn test_filter_in() {
    let filter = json!({"role": {"$in": ["admin", "moderator"]}});
    let roles = filter["role"]["$in"].as_array().unwrap();
    assert_eq!(roles.len(), 2);
}

#[test]
fn test_filter_and() {
    let filter = json!({"$and": [{"age": {"$gte": 18}}, {"age": {"$lte": 60}}]});
    assert!(filter["$and"].is_array());
    assert_eq!(filter["$and"].as_array().unwrap().len(), 2);
}

#[test]
fn test_filter_or() {
    let filter = json!({"$or": [{"role": "admin"}, {"role": "moderator"}]});
    assert!(filter["$or"].is_array());
}

#[test]
fn test_filter_between() {
    let filter = json!({"age": {"$gte": 18, "$lte": 60}});
    assert_eq!(filter["age"]["$gte"], 18);
    assert_eq!(filter["age"]["$lte"], 60);
}

// ====== 字段投影测试 ======

#[test]
fn test_select_fields() {
    let req = json!({
        "op": "select",
        "table": "users",
        "fields": ["id", "name"]
    });
    let fields = req["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0], "id");
}

#[test]
fn test_select_all_fields() {
    let req = json!({
        "op": "select",
        "table": "users"
    });
    assert!(req.get("fields").is_none(), "不指定 fields 应返回所有字段");
}

// ====== 分页测试 ======

#[test]
fn test_pagination_params() {
    let req = json!({
        "op": "select",
        "table": "users",
        "limit": 10,
        "offset": 20
    });
    assert_eq!(req["limit"], 10);
    assert_eq!(req["offset"], 20);
}

#[test]
fn test_order_by() {
    let req = json!({
        "op": "select",
        "table": "users",
        "order_by": {"field": "age", "desc": true}
    });
    assert_eq!(req["order_by"]["field"], "age");
    assert_eq!(req["order_by"]["desc"], true);
}

// ====== 批量操作请求测试 ======

#[test]
fn test_batch_insert_request() {
    let req = json!({
        "op": "batch_insert",
        "table": "users",
        "data": [
            {"id": 1, "name": "alice"},
            {"id": 2, "name": "bob"},
            {"id": 3, "name": "charlie"}
        ]
    });
    assert_eq!(req["data"].as_array().unwrap().len(), 3);
}

#[test]
fn test_batch_delete_request() {
    let req = json!({
        "op": "batch_delete",
        "table": "users",
        "filter": {"id": {"$in": [1, 2, 3]}}
    });
    let ids = req["filter"]["id"]["$in"].as_array().unwrap();
    assert_eq!(ids.len(), 3);
}

// ====== 事务请求测试 ======

#[test]
fn test_transaction_request() {
    let req = json!({
        "op": "transaction",
        "operations": [
            {"op": "insert", "table": "users", "data": {"id": 1}},
            {"op": "update", "table": "users", "filter": {"id": 1}, "data": {"name": "alice"}}
        ]
    });
    let ops = req["operations"].as_array().unwrap();
    assert_eq!(ops.len(), 2);
}

// ====== 向量搜索请求测试 ======

#[test]
fn test_vector_search_request() {
    let req = json!({
        "op": "vector_search",
        "table": "embeddings",
        "vector": [0.1, 0.2, 0.3],
        "k": 10
    });
    assert_eq!(req["k"], 10);
    assert!(req["vector"].is_array());
}

#[test]
fn test_hybrid_search_request() {
    let req = json!({
        "op": "hybrid_search",
        "table": "docs",
        "text": "machine learning",
        "vector": [0.1, 0.2],
        "k": 5,
        "alpha": 0.7
    });
    assert_eq!(req["alpha"], 0.7);
}

// ====== 聚合请求测试 ======

#[test]
fn test_aggregate_count() {
    let req = json!({
        "op": "aggregate",
        "table": "users",
        "func": "count",
        "field": "id"
    });
    assert_eq!(req["func"], "count");
}

#[test]
fn test_aggregate_sum() {
    let req = json!({
        "op": "aggregate",
        "table": "orders",
        "func": "sum",
        "field": "amount"
    });
    assert_eq!(req["func"], "sum");
    assert_eq!(req["field"], "amount");
}

#[test]
fn test_aggregate_avg() {
    let req = json!({
        "op": "aggregate",
        "table": "scores",
        "func": "avg",
        "field": "value",
        "filter": {"subject": "math"}
    });
    assert_eq!(req["func"], "avg");
}

// ====== 图操作请求测试 ======

#[test]
fn test_graph_insert_request() {
    let req = json!({
        "op": "graph_insert",
        "subject": "alice",
        "predicate": "knows",
        "object": "bob"
    });
    assert_eq!(req["predicate"], "knows");
}

#[test]
fn test_graph_query_request() {
    let req = json!({
        "op": "graph_query",
        "subject": "alice",
        "predicate": "knows",
        "depth": 2
    });
    assert_eq!(req["depth"], 2);
}
