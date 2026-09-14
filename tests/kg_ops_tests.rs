// kg_ops（知识图谱三元组操作）随 graph feature 门控；关闭时本文件不参与编译。
#![cfg(feature = "graph")]
//! executor/kg_ops.rs coverage tests
//!
//! 覆盖 execute_kg_add_triple 和 execute_kg_query 的所有分支：
//! - add_triple：缺 subject/predicate/object 校验 + 单条添加 + 批量 entries 添加
//!   + entries 中字段缺失回退到默认值 + 重复添加去重
//! - kg_query：表不存在 error + 全模式匹配 + 部分模式匹配（仅 s/p/o）+ 空结果

use pks_db::executor::DsqpExecutor;
use pks_db::PksDb;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::sync::Arc;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 KG 操作 而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("kg-ops-t")),
        None,
        || database.execute(req),
    )
}


fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    DsqpExecutor::new(storage)
}

fn add_triple_req(table: &str, s: &str, p: &str, o: &str) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        subject: Some(s.into()),
        predicate: Some(p.into()),
        object: Some(o.into()),
        ..Default::default()
    }
}

fn query_req(table: &str) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        ..Default::default()
    }
}

// ============================================================
// execute_kg_add_triple - 参数校验
// ============================================================

/// 缺 subject 应返回 ValidationError。
#[test]
fn add_triple_missing_subject_returns_validation_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "kg1".into(),
        predicate: Some("knows".into()),
        object: Some("bob".into()),
        ..Default::default()
    };

    let err = executor
        .execute_kg_add_triple(&req)
        .expect_err("missing subject must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("subject") || msg.contains("不能为空"),
        "错误应提及 subject，实际：{}",
        msg
    );
}

/// 缺 predicate 应返回 ValidationError。
#[test]
fn add_triple_missing_predicate_returns_validation_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "kg2".into(),
        subject: Some("alice".into()),
        object: Some("bob".into()),
        ..Default::default()
    };

    let err = executor
        .execute_kg_add_triple(&req)
        .expect_err("missing predicate must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("predicate") || msg.contains("不能为空"),
        "错误应提及 predicate，实际：{}",
        msg
    );
}

/// 缺 object 应返回 ValidationError。
#[test]
fn add_triple_missing_object_returns_validation_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "kg3".into(),
        subject: Some("alice".into()),
        predicate: Some("knows".into()),
        ..Default::default()
    };

    let err = executor
        .execute_kg_add_triple(&req)
        .expect_err("missing object must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("object") || msg.contains("不能为空"),
        "错误应提及 object，实际：{}",
        msg
    );
}

// ============================================================
// execute_kg_add_triple - 单条添加
// ============================================================

/// 添加单条三元组应返回 added=1。
#[test]
fn add_single_triple_returns_added_one() {
    let executor = make_executor();
    let req = add_triple_req("kg4", "alice", "knows", "bob");

    let resp = executor
        .execute_kg_add_triple(&req)
        .expect("添加单条应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "kg_add_triple");
    assert_eq!(resp.table, "kg4");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["added"], json!(1));
}

/// 重复添加同一三元组不应重复计数（add_triple 返回 false）。
#[test]
fn add_duplicate_triple_not_counted() {
    let executor = make_executor();
    let req = add_triple_req("kg5", "x", "rel", "y");
    let _ = executor.execute_kg_add_triple(&req).expect("第一次添加");

    // Act — 第二次添加相同三元组
    let resp = executor.execute_kg_add_triple(&req).expect("第二次添加");

    assert_eq!(resp.total, Some(0), "重复三元组不应计数，added 应为 0");
    assert_eq!(resp.data[0]["added"], json!(0));
}

// ============================================================
// execute_kg_add_triple - 批量 entries 添加
// ============================================================

/// 批量添加 entries 应返回所有非重复三元组数。
#[test]
fn add_batch_entries_returns_count() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "kg6".into(),
        subject: Some("default_s".into()),
        predicate: Some("default_p".into()),
        object: Some("default_o".into()),
        data: json!({
            "entries": [
                {"subject": "a", "predicate": "p1", "object": "b"},
                {"subject": "c", "predicate": "p2", "object": "d"},
                {"subject": "e", "predicate": "p3", "object": "f"}
            ]
        }),
        ..Default::default()
    };

    let resp = executor
        .execute_kg_add_triple(&req)
        .expect("批量添加应成功");

    assert_eq!(resp.total, Some(3), "应添加 3 条三元组");
    assert_eq!(resp.data[0]["added"], json!(3));
}

/// entries 中条目缺失字段时应回退到顶层的 subject/predicate/object。
#[test]
fn add_batch_entries_with_missing_fields_fallback_to_defaults() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "kg7".into(),
        subject: Some("base_s".into()),
        predicate: Some("base_p".into()),
        object: Some("base_o".into()),
        data: json!({
            "entries": [
                {"subject": "custom_s"},
                {},
                {"object": "custom_o"}
            ]
        }),
        ..Default::default()
    };

    let resp = executor
        .execute_kg_add_triple(&req)
        .expect("批量添加应成功");

    // 3 条：custom_s/base_p/base_o, base_s/base_p/base_o, base_s/base_p/custom_o
    assert_eq!(resp.total, Some(3), "缺失字段应回退默认值，应添加 3 条");
}

/// 有 entries 时不添加顶层单条三元组（has_entries 短路）。
#[test]
fn add_with_entries_skips_single_triple() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "kg8".into(),
        subject: Some("top_s".into()),
        predicate: Some("top_p".into()),
        object: Some("top_o".into()),
        data: json!({
            "entries": [
                {"subject": "a", "predicate": "p", "object": "b"}
            ]
        }),
        ..Default::default()
    };

    let resp = executor.execute_kg_add_triple(&req).expect("添加应成功");

    // 只有 entries 中的 1 条，不会额外添加 top_s/top_p/top_o
    assert_eq!(resp.total, Some(1), "有 entries 时不应额外添加顶层三元组");

    // 验证 top_s 不在图中：查询 top_s 应返回 0
    let query_resp = executor
        .execute_kg_query(&DsqpRequest {
            table: "kg8".into(),
            subject: Some("top_s".into()),
            ..Default::default()
        })
        .expect("查询应成功");
    assert_eq!(
        query_resp.total,
        Some(0),
        "top_s 不应被添加（entries 短路）"
    );
}

// ============================================================
// execute_kg_query - 表不存在
// ============================================================

/// 查询不存在的知识图谱应返回 error。
#[test]
fn query_nonexistent_graph_returns_error() {
    let executor = make_executor();
    let resp = executor
        .execute_kg_query(&query_req("ghost"))
        .expect("Ok(error response)");

    assert_eq!(resp.status, "error");
    assert_eq!(resp.operation, "kg_query");
    assert_eq!(resp.table, "ghost");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
    assert!(resp.error.is_some(), "应有错误描述");
    let err = resp.error.unwrap();
    assert!(
        err.contains("knowledge graph not found"),
        "错误应提及图谱不存在（i18n 英文化后文案），实际：{}",
        err
    );
}

// ============================================================
// execute_kg_query - 模式匹配
// ============================================================

/// 添加三元组后查询全部（s=None/p=None/o=None）应返回所有。
#[test]
fn query_all_after_add_returns_all_triples() {
    let executor = make_executor();

    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg9", "a", "p1", "b"))
        .expect("add 1");
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg9", "c", "p2", "d"))
        .expect("add 2");

    let resp = executor
        .execute_kg_query(&query_req("kg9"))
        .expect("query all");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(2));
    assert_eq!(resp.data.len(), 2);
    // 每条结果应含 subject/predicate/object
    for row in &resp.data {
        assert!(row.get("subject").is_some());
        assert!(row.get("predicate").is_some());
        assert!(row.get("object").is_some());
    }
}

/// 按 subject 模式查询应只返回匹配的三元组。
#[test]
fn query_by_subject_filters_correctly() {
    let executor = make_executor();
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg10", "alice", "knows", "bob"))
        .expect("add");
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg10", "carol", "knows", "dave"))
        .expect("add");

    let resp = executor
        .execute_kg_query(&DsqpRequest {
            table: "kg10".into(),
            subject: Some("alice".into()),
            ..Default::default()
        })
        .expect("query by subject");

    assert_eq!(resp.total, Some(1), "应只返回 alice 的三元组");
    assert_eq!(resp.data[0]["subject"], "alice");
    assert_eq!(resp.data[0]["object"], "bob");
}

/// 按 predicate 模式查询应返回该谓词的所有三元组。
#[test]
fn query_by_predicate_filters_correctly() {
    let executor = make_executor();
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg11", "a", "likes", "x"))
        .expect("add");
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg11", "b", "likes", "y"))
        .expect("add");
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg11", "c", "hates", "z"))
        .expect("add");

    let resp = executor
        .execute_kg_query(&DsqpRequest {
            table: "kg11".into(),
            predicate: Some("likes".into()),
            ..Default::default()
        })
        .expect("query by predicate");

    assert_eq!(resp.total, Some(2), "likes 应有 2 条");
}

/// 按 object 模式查询应只返回匹配的三元组。
#[test]
fn query_by_object_filters_correctly() {
    let executor = make_executor();
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg12", "a", "p", "target"))
        .expect("add");
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg12", "b", "p", "other"))
        .expect("add");

    let resp = executor
        .execute_kg_query(&DsqpRequest {
            table: "kg12".into(),
            object: Some("target".into()),
            ..Default::default()
        })
        .expect("query by object");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["object"], "target");
}

/// 按 s+p+o 完整模式查询应精确匹配。
#[test]
fn query_by_full_pattern_matches_exactly() {
    let executor = make_executor();
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg13", "s1", "p1", "o1"))
        .expect("add");
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg13", "s1", "p1", "o2"))
        .expect("add");

    let resp = executor
        .execute_kg_query(&DsqpRequest {
            table: "kg13".into(),
            subject: Some("s1".into()),
            predicate: Some("p1".into()),
            object: Some("o1".into()),
            ..Default::default()
        })
        .expect("query full pattern");

    assert_eq!(resp.total, Some(1), "完整模式应精确匹配 1 条");
    assert_eq!(resp.data[0]["object"], "o1");
}

/// 查询不匹配任何三元组的模式应返回空结果。
#[test]
fn query_no_match_returns_empty_success() {
    let executor = make_executor();
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg14", "a", "p", "b"))
        .expect("add");

    let resp = executor
        .execute_kg_query(&DsqpRequest {
            table: "kg14".into(),
            subject: Some("nonexistent".into()),
            ..Default::default()
        })
        .expect("query no match");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

// ============================================================
// 端到端往返
// ============================================================

/// add → query → 验证三元组内容完整。
#[test]
fn add_then_query_roundtrip_preserves_content() {
    let executor = make_executor();
    let _ = executor
        .execute_kg_add_triple(&add_triple_req("kg15", "alice", "friend_of", "bob"))
        .expect("add");

    let resp = executor
        .execute_kg_query(&DsqpRequest {
            table: "kg15".into(),
            subject: Some("alice".into()),
            predicate: Some("friend_of".into()),
            object: Some("bob".into()),
            ..Default::default()
        })
        .expect("query");

    assert_eq!(resp.total, Some(1));
    let row = &resp.data[0];
    assert_eq!(row["subject"], "alice");
    assert_eq!(row["predicate"], "friend_of");
    assert_eq!(row["object"], "bob");
}
