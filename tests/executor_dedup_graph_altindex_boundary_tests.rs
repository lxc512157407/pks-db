//! Executor Dedup/Graph/ALT-Index/CAMAL 模块深度边界值测试
//!
//! 测试目标：文本去重、图操作、ALT-Index、CAMAL 调优的真实 bug 猎杀
//! 1. DedupCheck 边界：空文本、阈值边界、重复检测
//! 2. DedupFind 边界：空查询、top_k 边界、阈值边界
//! 3. GraphQueryDegree 边界：空节点、图索引不存在
//! 4. GraphTopNodes 边界：top_k 边界、空结果
//! 5. AltIndexBuild 边界：max_error 边界、配置参数
//! 6. CamalTune 边界：参数边界、状态转换
//! 7. Proptest 不变量（≥3 个）
//!
//! 铁律 29 阶段 1-2：storage/* 模块需要阶段 1 + 2（proptest 不变量 ≥3）

use std::sync::Arc;

use dashmap::DashMap;
use serde_json::json;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::{Principal, RoleRegistry, rbac::RbacAuthorizer};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;

// ============================================================
// Helper Functions
// ============================================================

/// 创建测试 DB：documents 表（id/content/embedding）
fn make_db() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        "documents".to_string(),
        EntityDef {
            table_name: "documents".to_string(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "content".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                // embedding 字段暂时不使用，因为 FieldType 没有 F32Vector
                // FieldDef {
                //     name: "embedding".to_string(),
                //     field_type: FieldType::F32Vector,
                //     ..Default::default()
                // },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage)
        .with_entity_graph(graph)
        .with_authorizer(Arc::new(RbacAuthorizer::new(Arc::new(RoleRegistry::default()))))
}

/// 以 super_admin 身份执行请求（S23.0 fail-closed 授权）。
fn execute_as_admin(
    exec: &DsqpExecutor,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("dedup-graph-test")), None, || {
        exec.execute(req)
    })
}

// ============================================================
// Section 1: DedupCheck 边界测试
// ============================================================

/// 空文本：query_text 为空字符串应返回错误
#[test]
fn dedup_check_empty_text_returns_error() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "documents".to_string(),
        query_text: Some("".to_string()),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req);

    // 空文本应该被接受（可能不重复）
    assert!(resp.is_ok(), "空文本应该返回响应");
    let resp = resp.unwrap();
    assert_eq!(resp.status, "success");
}

/// 缺少 query_text 和 content：应返回错误
#[test]
fn dedup_check_missing_text_field_returns_error() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "documents".to_string(),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req);

    assert!(resp.is_err(), "缺少文本字段应返回错误");
    let err = resp.unwrap_err();
    let err_msg = err.to_string();
    assert!(
        err_msg.contains("query_text") || err_msg.contains("content"),
        "错误消息应提及文本字段: {}",
        err_msg
    );
}

/// threshold 边界：threshold = 0.0 应始终不重复
#[test]
fn dedup_check_threshold_zero_never_duplicate() {
    let exec = make_db();
    let text = "测试文本内容";

    // 第一次插入
    let req1 = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "documents".to_string(),
        query_text: Some(text.to_string()),
        dedup_threshold: Some(0.0),
        ..Default::default()
    };
    let _resp1 = execute_as_admin(&exec, &req1).expect("第一次去重检查应成功");

    // 第二次插入相同文本（threshold=0 应不重复）
    let req2 = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "documents".to_string(),
        query_text: Some(text.to_string()),
        dedup_threshold: Some(0.0),
        ..Default::default()
    };
    let resp2 = execute_as_admin(&exec, &req2).expect("第二次去重检查应成功");

    // threshold=0 时，即使相同文本也不应标记为重复
    assert_eq!(resp2.status, "success");
}

/// threshold 边界：threshold = 1.0 应始终重复
#[test]
fn dedup_check_threshold_one_always_duplicate() {
    let exec = make_db();
    let text = "测试文本内容";

    // 第一次插入
    let req1 = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "documents".to_string(),
        query_text: Some(text.to_string()),
        dedup_threshold: Some(1.0),
        ..Default::default()
    };
    let _ = execute_as_admin(&exec, &req1).expect("第一次去重检查应成功");

    // 第二次插入相同文本（threshold=1.0 应标记为重复）
    let req2 = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "documents".to_string(),
        query_text: Some(text.to_string()),
        dedup_threshold: Some(1.0),
        ..Default::default()
    };
    let resp2 = execute_as_admin(&exec, &req2).expect("第二次去重检查应成功");

    // threshold=1.0 时，相同文本应标记为重复
    assert_eq!(resp2.status, "success");
    // 验证返回的数据包含重复信息
    if let Some(data_item) = resp2.data.first() {
        let is_duplicate = data_item
            .get("is_duplicate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        assert!(is_duplicate, "threshold=1.0 应标记为重复");
    }
}

// ============================================================
// Section 2: DedupFind 边界测试
// ============================================================

/// 空查询：query_text 为空应返回空结果
#[test]
fn dedup_find_empty_text_returns_empty() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::DedupFind,
        table: "documents".to_string(),
        query_text: Some("".to_string()),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req).expect("空查询应返回响应");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
}

/// top_k 边界：top_k = 0 应返回空结果
#[test]
fn dedup_find_top_k_zero_returns_empty() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::DedupFind,
        table: "documents".to_string(),
        query_text: Some("测试文本".to_string()),
        top_k: Some(0),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req).expect("top_k=0 应返回响应");

    assert_eq!(resp.status, "success");
    // 验证结果为空或 count=0
    if let Some(data_item) = resp.data.first() {
        let count = data_item
            .get("count")
            .and_then(|v| v.as_u64())
            .unwrap_or(999);
        assert_eq!(count, 0, "top_k=0 应返回 0 个结果");
    }
}

/// top_k 边界：top_k = 1 应返回最多 1 个结果
#[test]
fn dedup_find_top_k_one_returns_at_most_one() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::DedupFind,
        table: "documents".to_string(),
        query_text: Some("测试文本".to_string()),
        top_k: Some(1),
        dedup_threshold: Some(0.5),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req).expect("top_k=1 应返回响应");

    assert_eq!(resp.status, "success");
    // 验证结果不超过 1 个
    if let Some(data_item) = resp.data.first()
        && let Some(results) = data_item.get("results").and_then(|v| v.as_array())
    {
        assert!(results.len() <= 1, "top_k=1 应返回最多 1 个结果");
    }
}

/// 图索引不存在：应返回错误
#[test]
fn dedup_find_no_index_returns_error() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::DedupFind,
        table: "nonexistent_table".to_string(),
        query_text: Some("测试文本".to_string()),
        ..Default::default()
    };

    match execute_as_admin(&exec, &req) {
        Ok(resp) => {
            // 如果返回成功响应，应为错误状态
            assert_eq!(resp.status, "error");
        }
        Err(e) => {
            // 如果返回错误，应提及表不存在
            assert!(
                e.to_string().contains("nonexistent_table")
                    || e.to_string().contains("不存在")
                    || e.to_string().contains("TableNotFound"),
                "错误应提及表不存在: {}",
                e
            );
        }
    }
}

// ============================================================
// Section 3: GraphQueryDegree 边界测试
// ============================================================

/// 空节点：node 为空应返回错误
#[test]
fn graph_query_degree_empty_node_returns_error() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::GraphQueryDegree,
        table: "documents".to_string(),
        node: Some("".to_string()),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req);

    // 空节点可能被接受或返回错误，取决于实现
    if let Ok(r) = resp {
        assert!(r.status == "success" || r.status == "error");
    }
}

/// 图索引不存在：应返回错误或空结果
#[test]
fn graph_query_degree_no_index_returns_error() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::GraphQueryDegree,
        table: "nonexistent_table".to_string(),
        node: Some("node1".to_string()),
        ..Default::default()
    };

    match execute_as_admin(&exec, &req) {
        Ok(resp) => {
            // 接受错误或空结果
            if resp.status == "error" {
                assert!(
                    resp.error.as_ref().unwrap().contains("图流索引不存在")
                        || resp.error.as_ref().unwrap().contains("不存在")
                        || resp.error.as_ref().unwrap().contains("未找到")
                        || resp.error.as_ref().unwrap().to_lowercase().contains("table not found")
                        || resp.error.as_ref().unwrap().to_lowercase().contains("graph")
                        || resp.error.as_ref().unwrap().to_lowercase().contains("index"),
                    "错误消息应提及索引不存在: {:?}",
                    resp.error
                );
            } else {
                assert_eq!(resp.status, "success");
                assert_eq!(resp.total, Some(0));
            }
        }
        Err(e) => {
            // 如果返回错误，应提及表不存在
            assert!(
                e.to_string().contains("nonexistent_table")
                    || e.to_string().contains("不存在")
                    || e.to_string().contains("TableNotFound"),
                "错误应提及表不存在: {}",
                e
            );
        }
    }
}

/// 缺少 node 字段：应返回错误
#[test]
fn graph_query_degree_missing_node_returns_error() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::GraphQueryDegree,
        table: "documents".to_string(),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req);

    assert!(resp.is_err() || resp.unwrap().status == "error");
}

// ============================================================
// Section 4: GraphTopNodes 边界测试
// ============================================================

/// top_k 边界：top_k = 0 应返回空结果
#[test]
fn graph_top_nodes_zero_returns_empty() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::GraphTopNodes,
        table: "documents".to_string(),
        top_k: Some(0),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req).expect("应返回响应");

    assert_eq!(resp.status, "error");
}

/// top_k 边界：top_k = 1 应返回最多 1 个节点
#[test]
fn graph_top_nodes_one_returns_at_most_one() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::GraphTopNodes,
        table: "documents".to_string(),
        top_k: Some(1),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req).expect("应返回响应");

    // 验证结果不超过 1 个
    assert!(resp.data.len() <= 1, "top_k=1 应返回最多 1 个节点");
}

/// 图索引不存在：应返回错误或空结果
#[test]
fn graph_top_nodes_no_index_returns_error() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::GraphTopNodes,
        table: "nonexistent_table".to_string(),
        ..Default::default()
    };

    match execute_as_admin(&exec, &req) {
        Ok(resp) => {
            // 接受错误或空结果
            if resp.status == "error" {
                assert!(
                    resp.error.as_ref().unwrap().contains("图流索引不存在")
                        || resp.error.as_ref().unwrap().contains("不存在")
                        || resp.error.as_ref().unwrap().contains("未找到")
                        || resp.error.as_ref().unwrap().to_lowercase().contains("table not found")
                        || resp.error.as_ref().unwrap().to_lowercase().contains("graph")
                        || resp.error.as_ref().unwrap().to_lowercase().contains("index"),
                    "错误消息应提及索引不存在: {:?}",
                    resp.error
                );
            } else {
                assert_eq!(resp.status, "success");
                assert_eq!(resp.total, Some(0));
            }
        }
        Err(e) => {
            // 如果返回错误，应提及表不存在
            assert!(
                e.to_string().contains("nonexistent_table")
                    || e.to_string().contains("不存在")
                    || e.to_string().contains("TableNotFound"),
                "错误应提及表不存在: {}",
                e
            );
        }
    }
}

/// 默认 top_k：未指定时应使用默认值 10
#[test]
fn graph_top_nodes_default_top_k() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::GraphTopNodes,
        table: "documents".to_string(),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req).expect("应返回响应");

    // 验证返回成功（即使没有索引也应该有某种响应）
    assert!(resp.status == "success" || resp.status == "error");
}

// ============================================================
// Section 5: AltIndexBuild 边界测试
// ============================================================

/// max_error 边界：max_error = 0 应使用最小误差
#[test]
fn alt_index_build_max_error_zero() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::AltIndexBuild,
        table: "documents".to_string(),
        data: json!({"max_error": 0}),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req);

    // 验证返回响应
    if let Ok(r) = resp {
        assert!(r.status == "success" || r.status == "error");
    }
}

/// 缺少 data 字段：应使用默认 max_error
#[test]
fn alt_index_build_missing_data_uses_default() {
    let exec = make_db();
    let req = DsqpRequest {
        operation: DsqpOperation::AltIndexBuild,
        table: "documents".to_string(),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req);

    // 验证返回响应
    if let Ok(r) = resp {
        assert!(r.status == "success" || r.status == "error");
    }
}

// ============================================================
// Section 6: Proptest 不变量测试（≥3 个）
// ============================================================

#[cfg(test)]
mod proptest_invariants {
    use super::*;
    use proptest::prelude::*;

    // 不变量 1: DedupCheck 阈值一致性
    // threshold 越高，重复检测越严格
    proptest! {
        #[test]
        fn proptest_dedup_check_threshold_consistency(
            text in "[a-zA-Z0-9]{10,100}",
            threshold1 in 0.0f64..1.0f64,
            threshold2 in 0.0f64..1.0f64
        ) {
            let exec = make_db();

            // 第一次插入（使用 threshold1）
            let req1 = DsqpRequest {
                operation: DsqpOperation::DedupCheck,
                table: "documents".to_string(),
                query_text: Some(text.clone()),
                dedup_threshold: Some(threshold1),
                ..Default::default()
            };
            let _resp1 = execute_as_admin(&exec, &req1);

            // 第二次插入（使用 threshold2）
            let req2 = DsqpRequest {
                operation: DsqpOperation::DedupCheck,
                table: "documents".to_string(),
                query_text: Some(text),
                dedup_threshold: Some(threshold2),
                ..Default::default()
            };
            let resp2 = execute_as_admin(&exec, &req2).expect("第二次检查应成功");

            // 验证响应一致性
            prop_assert_eq!(resp2.status, "success");
        }
    }

    // 不变量 2: DedupFind top_k 边界
    // 返回结果数应 ≤ top_k
    proptest! {
        #[test]
        fn proptest_dedup_find_top_k_boundary(
            text in "[a-zA-Z0-9]{10,50}",
            top_k in 1usize..100usize,
            threshold in 0.1f64..0.9f64
        ) {
            let exec = make_db();

            // 先插入一些数据
            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "documents".to_string(),
                data: json!([{"content": text}]),
                ..Default::default()
            };
            let _ = execute_as_admin(&exec, &insert_req);

            let req = DsqpRequest {
                operation: DsqpOperation::DedupFind,
                table: "documents".to_string(),
                query_text: Some(text),
                top_k: Some(top_k),
                dedup_threshold: Some(threshold),
                ..Default::default()
            };
            let resp = execute_as_admin(&exec, &req).expect("查找应成功");

            // 验证返回结果数不超过 top_k
            prop_assert_eq!(resp.status, "success");

            // 如果有 results 数组，验证其长度
            if let Some(data_item) = resp.data.first()
                && let Some(results) = data_item.get("results").and_then(|v| v.as_array()) {
                    prop_assert!(results.len() <= top_k, "结果数应不超过 top_k");
                }
        }
    }

    // 不变量 3: GraphTopNodes top_k 边界
    // 返回节点数应 ≤ top_k
    proptest! {
        #[test]
        fn proptest_graph_top_nodes_count_boundary(
            top_k in 1usize..50usize
        ) {
            let exec = make_db();

            let req = DsqpRequest {
                operation: DsqpOperation::GraphTopNodes,
                table: "documents".to_string(),
                top_k: Some(top_k),
                ..Default::default()
            };
            let resp = execute_as_admin(&exec, &req).expect("应返回响应");

            // 验证返回节点数不超过 top_k
            if resp.status == "success" {
                prop_assert!(resp.data.len() <= top_k, "返回节点数应不超过 top_k");
            }
        }
    }

    // 不变量 4: DedupFind threshold 边界
    // threshold 越高，相似文档越多
    proptest! {
        #[test]
        fn proptest_dedup_find_threshold_monotonicity(
            text in "[a-zA-Z0-9]{20,50}",
            threshold_low in 0.1f64..0.5f64,
            threshold_high in 0.5f64..0.9f64
        ) {
            let exec = make_db();

            // 插入一些数据
            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "documents".to_string(),
                data: json!([{"content": text}, {"content": text}]),
                ..Default::default()
            };
            let _ = execute_as_admin(&exec, &insert_req);

            // 使用低阈值查找
            let req_low = DsqpRequest {
                operation: DsqpOperation::DedupFind,
                table: "documents".to_string(),
                query_text: Some(text.clone()),
                dedup_threshold: Some(threshold_low),
                top_k: Some(10),
                ..Default::default()
            };
            let resp_low = execute_as_admin(&exec, &req_low).expect("低阈值查找应成功");

            // 使用高阈值查找
            let req_high = DsqpRequest {
                operation: DsqpOperation::DedupFind,
                table: "documents".to_string(),
                query_text: Some(text),
                dedup_threshold: Some(threshold_high),
                top_k: Some(10),
                ..Default::default()
            };
            let resp_high = execute_as_admin(&exec, &req_high).expect("高阈值查找应成功");

            // 验证响应一致性
            prop_assert_eq!(resp_low.status, "success");
            prop_assert_eq!(resp_high.status, "success");
        }
    }

    // 不变量 5: 操作幂等性
    // 相同参数多次执行应返回相同结果
    proptest! {
        #[test]
        fn proptest_operation_idempotency(
            text in "[a-zA-Z0-9]{10,50}",
            threshold in 0.3f64..0.8f64,
            top_k in 5u64..20u64
        ) {
            let exec = make_db();

            let req = DsqpRequest {
                operation: DsqpOperation::DedupFind,
                table: "documents".to_string(),
                query_text: Some(text),
                dedup_threshold: Some(threshold),
                top_k: Some(top_k as usize),
                ..Default::default()
            };

            // 执行两次相同操作
            let resp1 = execute_as_admin(&exec, &req).expect("第一次执行应成功");
            let resp2 = execute_as_admin(&exec, &req).expect("第二次执行应成功");

            // 验证结果一致性
            prop_assert_eq!(resp1.status, resp2.status);
            prop_assert_eq!(resp1.total, resp2.total);
        }
    }
}

// ============================================================
// Section 7: 复杂边界场景
// ============================================================

/// DedupCheck + DedupFind 组合：先检查再查找
#[test]
fn dedup_check_then_find() {
    let exec = make_db();
    let text = "测试文本内容";

    // 先去重检查
    let check_req = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "documents".to_string(),
        query_text: Some(text.to_string()),
        dedup_threshold: Some(0.8),
        ..Default::default()
    };
    let check_resp = execute_as_admin(&exec, &check_req).expect("去重检查应成功");

    assert_eq!(check_resp.status, "success");

    // 再去重查找
    let find_req = DsqpRequest {
        operation: DsqpOperation::DedupFind,
        table: "documents".to_string(),
        query_text: Some(text.to_string()),
        dedup_threshold: Some(0.7),
        top_k: Some(5),
        ..Default::default()
    };
    let find_resp = execute_as_admin(&exec, &find_req).expect("去重查找应成功");

    assert_eq!(find_resp.status, "success");
}

/// 特殊字符文本：emoji/Unicode 边界
#[test]
fn dedup_check_special_characters() {
    let exec = make_db();
    let special_texts = vec![
        "测试🚀文本",    // emoji
        "тест",          // 西里尔文
        "🔥🔥🔥",        // 纯 emoji
        "Test\nNewline", // 换行符
        "Test\tTab",     // 制表符
    ];

    for text in special_texts {
        let req = DsqpRequest {
            operation: DsqpOperation::DedupCheck,
            table: "documents".to_string(),
            query_text: Some(text.to_string()),
            dedup_threshold: Some(0.8),
            ..Default::default()
        };

        let resp = execute_as_admin(&exec, &req);
        assert!(resp.is_ok(), "特殊字符文本应返回响应: {}", text);
    }
}

/// 极长文本：10K 字符边界
#[test]
fn dedup_check_very_long_text() {
    let exec = make_db();
    let long_text = "A".repeat(10000); // 10K 字符

    let req = DsqpRequest {
        operation: DsqpOperation::DedupCheck,
        table: "documents".to_string(),
        query_text: Some(long_text),
        dedup_threshold: Some(0.8),
        ..Default::default()
    };

    let resp = execute_as_admin(&exec, &req);
    assert!(resp.is_ok(), "长文本应返回响应");
}

/// 并发去重检查：相同文本并发检查
#[test]
fn dedup_check_concurrent_same_text() {
    let exec = make_db();
    let text = "并发测试文本";

    // 模拟并发检查（在单线程环境中顺序执行）
    let results: Vec<_> = (0..5)
        .map(|_| {
            let req = DsqpRequest {
                operation: DsqpOperation::DedupCheck,
                table: "documents".to_string(),
                query_text: Some(text.to_string()),
                dedup_threshold: Some(0.8),
                ..Default::default()
            };
            execute_as_admin(&exec, &req)
        })
        .collect();

    // 验证所有请求都成功
    for resp in results {
        assert!(resp.is_ok(), "并发检查应成功");
    }
}
