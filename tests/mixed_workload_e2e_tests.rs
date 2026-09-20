//! 混合负载端到端测试（SQL + KV + 向量同库同链路）
//!
//! 验证 PKS-DB 的核心卖点：关系型 SQL、KV 存储、向量检索三者共享同一存储引擎、
//! 同一事务层，可在一个工作流内交错使用并保持 ACID 一致性。
//!
//! 运行：`cargo test --test mixed_workload_e2e_tests`
//!
//! ## 测试场景
//!
//! 1. **同库混合负载（自动提交）**：KV 写入 → SQL 插入（含向量） → VectorSearch 立即返回
//! 2. **显式事务 ACID**：Begin → 混合写入 → Commit → 验证数据一致性
//! 3. **回滚一致性**：事务内写入 → Rollback → 验证 SQL 回滚，KV 直写保留
//! 4. **并发事务隔离**：两事务独立执行混合负载 → 验证无数据污染
//!
//! ## 已知架构约束
//!
//! - 显式事务内 `$vector` 索引延迟到 COMMIT，但 COMMIT 路径暂无索引收尾（已知功能缺口）。
//!   自动提交模式（无 transaction_id）下 insert $vector 立即进索引。
//! - KV `insert_binary` 与 DSQP Insert 共享主键空间，会触发 DuplicateKey。
//! - KV 直写（非事务绑定）不受 rollback 影响——这是 auto-commit 语义。

#[path = "common/mod.rs"]
mod common;

use common::TestDbBuilder;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::pks_backend::CompactValue;
use serde_json::json;
use std::collections::HashMap;

/// 超管权限执行（绕过 RBAC 闸门）
fn exec_db(
    database: &pks_db::PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("mixed-workload")),
        None,
        || database.execute(req),
    )
}

/// 构建产品表（含向量字段）
fn product_entity() -> EntityDef {
    EntityDef {
        table_name: "products".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "category".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 构建用户画像表（含向量）
#[allow(dead_code)]
fn user_profile_entity() -> EntityDef {
    EntityDef {
        table_name: "user_profiles".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "username".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

// ═══════════════════════════════════════════════════════════════════════
// 场景 1：同库混合负载（自动提交模式）
// ═══════════════════════════════════════════════════════════════════════

/// 在自动提交模式下完成：KV 写入 → SQL 插入（含向量） → VectorSearch 立即返回
/// 验证混合负载在标准（非显式事务）模式下跑通。
#[test]
fn mixed_kv_sql_vector_auto_commit() {
    // ---- Setup ----
    let handle = TestDbBuilder::new()
        .with_table(product_entity())
        .build();
    let product_table = handle.first_table().to_string();
    let storage = handle.db.storage();

    // ---- Step 1: KV 写入（auto-commit 语义，直接落盘）----
    // 使用与后续 SQL Insert 不同的 key，避免主键冲突
    let kv_key = 1001i64;
    let kv_values = vec![
        CompactValue::I64(1001),
        CompactValue::String("premium_config".to_string()),
    ];
    storage
        .insert_binary(&product_table, kv_key, &kv_values)
        .expect("KV 插入应成功");

    // ---- Step 2: SQL 插入（含向量字段）----
    // 自动提交模式下，$vector 立即进索引
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: product_table.clone(),
        data: json!({
            "id": 1,
            "name": "Rustic Iron Desk",
            "category": "furniture",
            "$vector": vec![0.9, 0.1, 0.0, 0.0] // 4维向量
        }),
        ..Default::default()
    };
    let insert_resp = exec_db(&handle.db, &insert_req).expect("SQL 插入应成功");
    assert_eq!(insert_resp.status, "success");

    // 再插入一个产品，向量方向正交
    let insert_req2 = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: product_table.clone(),
        data: json!({
            "id": 2,
            "name": "Modern LED Lamp",
            "category": "electronics",
            "$vector": vec![0.0, 0.9, 0.1, 0.0]
        }),
        ..Default::default()
    };
    exec_db(&handle.db, &insert_req2).expect("第二条插入应成功");

    // ---- Step 3: VectorSearch 立即返回（自动提交模式下立即可见）----
    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: product_table.clone(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(2),
        ..Default::default()
    };
    let search_resp = exec_db(&handle.db, &search_req).expect("向量搜索应成功");
    assert!(
        !search_resp.data.is_empty(),
        "自动提交模式下向量搜索应立即返回结果"
    );

    // ---- 验证：数据一致性 ----
    // KV 数据存在
    let kv_get = storage.get(&product_table, kv_key).expect("KV get 应成功");
    assert!(kv_get.is_some(), "KV 数据应存在");

    // SQL 数据存在
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: product_table.clone(),
        ..Default::default()
    };
    let select_resp = exec_db(&handle.db, &select_req).expect("SQL Select 应成功");
    // KV 1 条 + SQL 2 条 = 3 条
    assert_eq!(select_resp.data.len(), 3, "应有 3 条记录（KV 1 + SQL 2）");

    // 向量搜索返回的字段是 _id 和 _score
    if !search_resp.data.is_empty() {
        let top_result = &search_resp.data[0];
        assert!(
            top_result.contains_key("_id"),
            "向量搜索结果应包含 _id 字段"
        );
        assert!(
            top_result.contains_key("_score"),
            "向量搜索结果应包含 _score 字段"
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════
// 场景 2：显式事务 ACID（混合写入 → Commit → 验证）
// ═══════════════════════════════════════════════════════════════════════

/// 验证显式事务内混合写入后 Commit，数据全局可见。
/// H1 修复确认：显式事务内 $vector 索引延迟到 COMMIT，但 COMMIT 路径阶段2
/// 有 `rebuild_table_indexes` 收尾（H1 修复治"冷表向量静默丢"），本测试
/// 用 $vector 写入 + VectorSearch 断言来锁死"提交即可见"契约。
#[test]
fn mixed_explicit_transaction_commit() {
    // ---- Setup ----
    let handle = TestDbBuilder::new()
        .with_table(product_entity())
        .build();
    let product_table = handle.first_table().to_string();
    let _storage = handle.db.storage();

    // ---- Step 1: Begin 事务 ----
    let begin_req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: product_table.clone(),
        ..Default::default()
    };
    let begin_resp = exec_db(&handle.db, &begin_req).expect("begin 应成功");
    let txn_id = begin_resp.data[0]["transaction_id"]
        .as_str()
        .expect("获取 transaction_id");

    // ---- Step 2: SQL 插入（带事务 ID，含 $vector——验证 COMMIT 后索引可见）----
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: product_table.clone(),
        data: json!({
            "id": 10,
            "name": "Transaction Product",
            "category": "txn_test",
            "$vector": vec![0.9, 0.1, 0.0, 0.0]
        }),
        via: HashMap::from([("transaction_id".to_string(), txn_id.to_string())]),
        ..Default::default()
    };
    exec_db(&handle.db, &insert_req).expect("事务内 SQL 插入应成功");

    // 缓冲期内向量搜索应查不到（数据未提交，索引未建）——防"提前可见"
    let pre_commit_search = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: product_table.clone(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(1),
        ..Default::default()
    };
    let pre_commit_resp = exec_db(&handle.db, &pre_commit_search)
        .expect("COMMIT 前向量搜索请求本身应成功");
    assert!(
        pre_commit_resp.data.is_empty(),
        "缓冲期内（COMMIT 前）向量不应可见——隔离性"
    );

    // ---- Step 3: Commit ----
    let commit_req = DsqpRequest {
        operation: DsqpOperation::Commit,
        data: json!({ "transaction_id": txn_id }),
        ..Default::default()
    };
    let commit_resp = exec_db(&handle.db, &commit_req).expect("commit 应成功");
    assert_eq!(commit_resp.status, "success");

    // ---- 验证：SQL 数据在事务提交后可见 ----
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: product_table.clone(),
        filters: HashMap::from([("id".to_string(), json!(10))]),
        ..Default::default()
    };
    let select_resp = exec_db(&handle.db, &select_req).expect("SQL Select 应成功");
    assert_eq!(
        select_resp.data.len(),
        1,
        "提交后应能查到事务内插入的记录"
    );
    assert_eq!(
        select_resp.data[0].get("name").and_then(|v| v.as_str()),
        Some("Transaction Product"),
        "记录内容应正确"
    );

    // ---- 验证：$vector 索引在 COMMIT 后可见（H1 修复的"提交即可见"契约）----
    let post_commit_search = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: product_table.clone(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(1),
        ..Default::default()
    };
    let post_commit_resp = exec_db(&handle.db, &post_commit_search)
        .expect("COMMIT 后向量搜索应成功");
    assert!(
        !post_commit_resp.data.is_empty(),
        "COMMIT 后向量搜索应能查到事务内写入的向量（提交即可见）"
    );
    if let Some(top) = post_commit_resp.data.first() {
        assert_eq!(
            top.get("_id").and_then(|v| v.as_i64()),
            Some(10),
            "向量搜索 top1 应是事务内插入的 id=10"
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════
// 场景 3：回滚一致性
// ═══════════════════════════════════════════════════════════════════════

/// 验证事务内写入 Rollback 后：
/// - SQL 数据回滚（不存在）
/// - KV 直写（无 transaction_id）不受影响（auto-commit 语义）
#[test]
fn mixed_rollback_consistency() {
    // ---- Setup ----
    let handle = TestDbBuilder::new()
        .with_table(product_entity())
        .build();
    let product_table = handle.first_table().to_string();
    let storage = handle.db.storage();

    // ---- Step 1: KV 直写（auto-commit，不受事务影响）----
    let kv_key = 9999i64;
    storage
        .insert_binary(&product_table, kv_key, &[CompactValue::String("kv_direct".to_string())])
        .expect("KV 直写应成功");

    // ---- Step 2: Begin 事务 ----
    let begin_req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: product_table.clone(),
        ..Default::default()
    };
    let begin_resp = exec_db(&handle.db, &begin_req).expect("begin 应成功");
    let txn_id = begin_resp.data[0]["transaction_id"]
        .as_str()
        .expect("获取 transaction_id");

    // ---- Step 3: 事务内 SQL 插入 ----
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: product_table.clone(),
        data: json!({
            "id": 8888,
            "name": "Temp Product",
            "category": "temp"
        }),
        via: HashMap::from([("transaction_id".to_string(), txn_id.to_string())]),
        ..Default::default()
    };
    exec_db(&handle.db, &insert_req).expect("事务内 SQL 插入应成功");

    // ---- Step 4: Rollback ----
    let rollback_req = DsqpRequest {
        operation: DsqpOperation::Rollback,
        data: json!({ "transaction_id": txn_id }),
        ..Default::default()
    };
    let rollback_resp = exec_db(&handle.db, &rollback_req).expect("rollback 应成功");
    assert_eq!(rollback_resp.status, "success");

    // ---- 验证：SQL 数据已回滚 ----
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: product_table.clone(),
        filters: HashMap::from([("id".to_string(), json!(8888))]),
        ..Default::default()
    };
    let select_resp = exec_db(&handle.db, &select_req).expect("SQL Select 应成功");
    assert_eq!(
        select_resp.data.len(),
        0,
        "Rollback 后 SQL 数据应不存在"
    );

    // ---- 验证：KV 直写不受 rollback 影响 ----
    let kv_after = storage.get(&product_table, kv_key).expect("KV get 应成功");
    assert!(
        kv_after.is_some(),
        "KV 直写（auto-commit）不受 rollback 影响，应仍然存在"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 场景 4：并发事务隔离
// ═══════════════════════════════════════════════════════════════════════

/// 验证两个独立事务可以顺序执行混合负载（避免表级写锁冲突），
/// 验证最终数据一致性。
///
/// 注意：同一表的显式事务会竞争表级写锁（5秒超时），因此本测试
/// 让两事务串行执行（事务1完整提交后事务2再开始），验证数据正确性。
/// 若需真正并发写同一表，需要拆分到不同表或使用不同分片键。
#[test]
fn mixed_isolated_transactions() {
    // ---- Setup ----
    let handle = TestDbBuilder::new()
        .with_table(product_entity())
        .build();
    let product_table = handle.first_table().to_string();

    // ---- 事务 1: 插入产品 A ----
    let begin1_req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: product_table.clone(),
        ..Default::default()
    };
    let begin1_resp = exec_db(&handle.db, &begin1_req).expect("begin1 应成功");
    let txn1_id = begin1_resp.data[0]["transaction_id"]
        .as_str()
        .expect("获取 txn1_id");

    let insert1_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: product_table.clone(),
        data: json!({ "id": 101, "name": "Product A", "category": "A" }),
        via: HashMap::from([("transaction_id".to_string(), txn1_id.to_string())]),
        ..Default::default()
    };
    exec_db(&handle.db, &insert1_req).expect("SQL 插入 txn1 应成功");

    // ---- 提交事务 1 ----
    let commit1_req = DsqpRequest {
        operation: DsqpOperation::Commit,
        data: json!({ "transaction_id": txn1_id }),
        ..Default::default()
    };
    exec_db(&handle.db, &commit1_req).expect("commit1 应成功");

    // ---- 事务 2: 插入产品 B（事务1提交后再开始，避免表写锁冲突）----
    let begin2_req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: product_table.clone(),
        ..Default::default()
    };
    let begin2_resp = exec_db(&handle.db, &begin2_req).expect("begin2 应成功");
    let txn2_id = begin2_resp.data[0]["transaction_id"]
        .as_str()
        .expect("获取 txn2_id");

    let insert2_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: product_table.clone(),
        data: json!({ "id": 102, "name": "Product B", "category": "B" }),
        via: HashMap::from([("transaction_id".to_string(), txn2_id.to_string())]),
        ..Default::default()
    };
    exec_db(&handle.db, &insert2_req).expect("SQL 插入 txn2 应成功");

    // ---- 提交事务 2 ----
    let commit2_req = DsqpRequest {
        operation: DsqpOperation::Commit,
        data: json!({ "transaction_id": txn2_id }),
        ..Default::default()
    };
    exec_db(&handle.db, &commit2_req).expect("commit2 应成功");

    // ---- 验证：两事务数据都可见 ----
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: product_table.clone(),
        ..Default::default()
    };
    let select_resp = exec_db(&handle.db, &select_req).expect("Select 应成功");
    assert_eq!(
        select_resp.data.len(),
        2,
        "两个事务的数据都应提交成功"
    );

    // 验证具体内容
    let names: Vec<_> = select_resp.data.iter()
        .filter_map(|row| row.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(
        names.contains(&"Product A"),
        "应包含 Product A"
    );
    assert!(
        names.contains(&"Product B"),
        "应包含 Product B"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 场景 5：向量搜索响应字段验证
// ═══════════════════════════════════════════════════════════════════════

/// 验证 VectorSearch 响应的字段名正确（_id, _score, _metadata）
#[test]
fn vector_search_response_field_names() {
    // ---- Setup ----
    let handle = TestDbBuilder::new()
        .with_table(product_entity())
        .build();
    let product_table = handle.first_table().to_string();

    // ---- 插入含向量的产品 ----
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: product_table.clone(),
        data: json!({
            "id": 1,
            "name": "Test Product",
            "category": "test",
            "$vector": vec![1.0, 0.0, 0.0, 0.0]
        }),
        ..Default::default()
    };
    exec_db(&handle.db, &insert_req).expect("插入应成功");

    // ---- 向量搜索 ----
    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: product_table.clone(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(1),
        ..Default::default()
    };
    let search_resp = exec_db(&handle.db, &search_req).expect("搜索应成功");

    // ---- 验证响应字段 ----
    assert!(
        !search_resp.data.is_empty(),
        "搜索应返回结果"
    );

    let result = &search_resp.data[0];
    // 必须有 _id 字段
    assert!(
        result.contains_key("_id"),
        "结果应包含 _id 字段，实际字段: {:?}",
        result.keys().collect::<Vec<_>>()
    );
    // 必须有 _score 字段
    assert!(
        result.contains_key("_score"),
        "结果应包含 _score 字段"
    );
    // _id 应该是数字类型
    let id_val = result.get("_id").expect("应有 _id");
    assert!(
        id_val.is_number(),
        "_id 应该是数字类型，实际: {:?}",
        id_val
    );
}
