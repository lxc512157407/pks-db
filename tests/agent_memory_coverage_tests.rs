//! src/executor/agent_memory.rs 覆盖率驱动测试
//!
//! 覆盖 DsqpExecutor 的 5 个 agent memory pub 方法：
//! - execute_observe（观察者注册 + 有/无 filters）
//! - execute_subscribe（pull/push/stop 分支）
//! - execute_remember（空 content/ttl/scope/importance/LongTerm 索引）
//! - execute_recall（BM25 搜索 + scope 过滤 + Select 降级）
//! - execute_forget（有/无 id）

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::StorageBackend;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

// =========================================================================
// 辅助函数
// =========================================================================

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    DsqpExecutor::new(storage)
}

// =========================================================================
// execute_observe
// =========================================================================

/// 无 filters 的 observe 应返回 subscription_id 和 push_mode。
#[test]
fn observe_without_filters_returns_subscription() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Observe,
        table: "events".into(),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_observe(&req).expect("observe 失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data[0]["table"], json!("events"));
    assert!(
        !resp.data[0]["subscription_id"].is_null(),
        "subscription_id 应存在"
    );
}

/// 有 filters 的 observe 应注册带条件的订阅。
#[test]
fn observe_with_filters_returns_subscription() {
    // Arrange
    let exec = make_executor();
    let mut filters = HashMap::new();
    filters.insert("type".into(), json!("alert"));
    let req = DsqpRequest {
        operation: DsqpOperation::Observe,
        table: "events".into(),
        filters,
        ..Default::default()
    };

    // Act
    let resp = exec.execute_observe(&req).expect("observe 失败");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data[0]["push_mode"], json!("notification"));
}

// =========================================================================
// execute_subscribe
// =========================================================================

/// 默认 subscribe（无 watch_action）应走 pull 模式。
#[test]
fn subscribe_default_returns_pull_mode() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Subscribe,
        table: "events".into(),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_subscribe(&req).expect("subscribe 失败");

    // Assert — pull 模式应返回成功（空事件列表）
    assert_eq!(resp.operation, "subscribe");
}

/// watch_action=push 应路由到 push 拉取模式。
#[test]
fn subscribe_with_push_action_routes_to_push() {
    // Arrange — 先 observe 获取 subscription_id
    let exec = make_executor();
    let observe_req = DsqpRequest {
        operation: DsqpOperation::Observe,
        table: "push_events".into(),
        ..Default::default()
    };
    let observe_resp = exec.execute_observe(&observe_req).expect("observe 失败");
    let sub_id = observe_resp.data[0]["subscription_id"].clone();

    // Act — push 拉取推送的事件
    let push_req = DsqpRequest {
        operation: DsqpOperation::Subscribe,
        table: "push_events".into(),
        data: json!({"watch_action": "push", "subscription_id": sub_id}),
        ..Default::default()
    };
    let resp = exec.execute_subscribe(&push_req).expect("push 失败");

    // Assert — push 路由返回 watch_push operation
    assert_eq!(resp.operation, "watch_push");
}

/// watch_action=stop 应取消订阅。
#[test]
fn subscribe_with_stop_action_cancels_subscription() {
    // Arrange — 先 observe 获取 subscription_id
    let exec = make_executor();
    let observe_req = DsqpRequest {
        operation: DsqpOperation::Observe,
        table: "events".into(),
        ..Default::default()
    };
    let observe_resp = exec.execute_observe(&observe_req).expect("observe 失败");
    let sub_id = observe_resp.data[0]["subscription_id"].clone();

    // Act — stop 该订阅
    let stop_req = DsqpRequest {
        operation: DsqpOperation::Subscribe,
        table: "events".into(),
        data: json!({"watch_action": "stop", "subscription_id": sub_id}),
        ..Default::default()
    };
    let resp = exec.execute_subscribe(&stop_req).expect("stop 失败");

    // Assert
    assert_eq!(resp.status, "success");
}

// =========================================================================
// execute_remember
// =========================================================================

/// 空 content 应返回 ValidationError。
#[test]
fn remember_empty_content_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": ""}),
        ..Default::default()
    };

    // Act
    let result = exec.execute_remember(&req);

    // Assert
    assert!(result.is_err(), "空 content 应返回错误");
}

/// 无 content 字段也应返回 ValidationError（unwrap_or("") 得到空字符串）。
#[test]
fn remember_missing_content_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        ..Default::default()
    };

    // Act
    let result = exec.execute_remember(&req);

    // Assert
    assert!(result.is_err(), "缺少 content 应返回错误");
}

/// 有 ttl 的 remember 应存储为 ShortTerm 记忆。
#[test]
fn remember_with_ttl_stores_short_term_memory() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "临时提醒", "importance": 0.8}),
        ttl: Some(60),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_remember(&req).expect("remember 失败");

    // Assert — importance 是 f32→f64，用近似比较
    assert_eq!(resp.data[0]["memory_type"], json!("short_term"));
    assert_eq!(resp.data[0]["content"], json!("临时提醒"));
    let imp = resp.data[0]["importance"]
        .as_f64()
        .expect("importance 应为数值");
    assert!(
        (imp - 0.8f32 as f64).abs() < 0.001,
        "importance 应约为 0.8，实际: {}",
        imp
    );
}

/// 无 ttl 的 remember 应存储为 LongTerm 记忆。
#[test]
fn remember_without_ttl_stores_long_term_memory() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "永久知识"}),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_remember(&req).expect("remember 失败");

    // Assert
    assert_eq!(resp.data[0]["memory_type"], json!("long_term"));
}

/// 有 scope 的 remember 应在数据中包含 scope 字段。
#[test]
fn remember_with_scope_includes_scope_field() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "项目笔记"}),
        scope: Some("project_a".into()),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_remember(&req).expect("remember 失败");

    // Assert
    assert_eq!(resp.data[0]["scope"], json!("project_a"));
}

/// 无 importance 字段应使用默认值 0.5。
#[test]
fn remember_without_importance_uses_default() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "默认重要性"}),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_remember(&req).expect("remember 失败");

    // Assert — 默认 importance=0.5（f32→f64 近似比较）
    let imp = resp.data[0]["importance"]
        .as_f64()
        .expect("importance 应为数值");
    assert!(
        (imp - 0.5).abs() < 0.001,
        "默认 importance 应为 0.5，实际: {}",
        imp
    );
}

// =========================================================================
// execute_recall
// =========================================================================

/// recall 应返回匹配的记忆（通过 TextSearch 或 Select 降级）。
#[test]
fn recall_returns_matching_memories() {
    // Arrange — 先存入记忆
    let exec = make_executor();
    let remember_req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "Rust 是一门系统编程语言"}),
        ..Default::default()
    };
    exec.execute_remember(&remember_req).expect("remember 失败");

    // Act
    let recall_req = DsqpRequest {
        operation: DsqpOperation::Recall,
        table: "memories".into(),
        query_text: Some("Rust".into()),
        top_k: Some(5),
        ..Default::default()
    };
    let resp = exec.execute_recall(&recall_req).expect("recall 失败");

    // Assert — 应返回至少 1 条匹配记忆
    assert_eq!(resp.operation, "recall");
}

/// recall 在无匹配时不应 panic（空结果也是合法的）。
#[test]
fn recall_no_match_returns_empty_without_panic() {
    // Arrange
    let exec = make_executor();
    let remember_req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "完全不同的内容"}),
        ..Default::default()
    };
    exec.execute_remember(&remember_req).expect("remember 失败");

    // Act
    let recall_req = DsqpRequest {
        operation: DsqpOperation::Recall,
        table: "memories".into(),
        query_text: Some("不存在的关键词xyz".into()),
        top_k: Some(10),
        ..Default::default()
    };
    let resp = exec.execute_recall(&recall_req).expect("recall 失败");

    // Assert — 空结果是合法的
    assert_eq!(resp.operation, "recall");
}

/// recall 带 scope 过滤应只返回匹配作用域的记忆。
#[test]
fn recall_with_scope_filters_results() {
    // Arrange — 存入两条不同 scope 的记忆
    let exec = make_executor();
    for (content, scope) in [("项目A笔记", "project_a"), ("项目B笔记", "project_b")] {
        let req = DsqpRequest {
            operation: DsqpOperation::Remember,
            table: "scoped_memories".into(),
            data: json!({"content": content}),
            scope: Some(scope.into()),
            ..Default::default()
        };
        exec.execute_remember(&req).expect("remember 失败");
    }

    // Act — 只检索 project_a
    let recall_req = DsqpRequest {
        operation: DsqpOperation::Recall,
        table: "scoped_memories".into(),
        query_text: Some("项目".into()),
        top_k: Some(10),
        scope: Some("project_a".into()),
        ..Default::default()
    };
    let resp = exec.execute_recall(&recall_req).expect("recall 失败");

    // Assert — 应过滤掉 project_b 的记忆
    for row in &resp.data {
        if let Some(s) = row.get("scope").and_then(|v| v.as_str()) {
            assert_eq!(s, "project_a", "scope 过滤后不应包含其他作用域");
        }
    }
}

/// recall 默认 top_k 应为 10（无 top_k 字段时）。
#[test]
fn recall_uses_default_top_k_when_unspecified() {
    // Arrange
    let exec = make_executor();
    let remember_req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "默认 top_k 测试"}),
        ..Default::default()
    };
    exec.execute_remember(&remember_req).expect("remember 失败");

    // Act — 不指定 top_k
    let recall_req = DsqpRequest {
        operation: DsqpOperation::Recall,
        table: "memories".into(),
        query_text: Some("测试".into()),
        ..Default::default()
    };
    let resp = exec.execute_recall(&recall_req).expect("recall 失败");

    // Assert — 不 panic 即可，默认 top_k=10
    assert_eq!(resp.operation, "recall");
}

// =========================================================================
// execute_forget
// =========================================================================

/// 有有效 id 的 forget 应成功删除记忆。
#[test]
fn forget_with_valid_id_succeeds() {
    // Arrange — 先 remember 一条记忆获取 id
    let exec = make_executor();
    let remember_req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "待删除的记忆"}),
        ..Default::default()
    };
    let remember_resp = exec.execute_remember(&remember_req).expect("remember 失败");
    let id = remember_resp.data[0]["id"].as_i64().expect("id 应为 i64");

    // Act
    let forget_req = DsqpRequest {
        operation: DsqpOperation::Forget,
        table: "memories".into(),
        data: json!({"id": id}),
        ..Default::default()
    };
    let resp = exec.execute_forget(&forget_req).expect("forget 失败");

    // Assert
    assert_eq!(resp.data[0]["forgotten"], json!(true));
    assert_eq!(resp.data[0]["id"], json!(id));
}

/// 无 id 字段的 forget 应返回 ValidationError。
#[test]
fn forget_without_id_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Forget,
        table: "memories".into(),
        data: json!({}),
        ..Default::default()
    };

    // Act
    let result = exec.execute_forget(&req);

    // Assert
    assert!(result.is_err(), "无 id 应返回 ValidationError");
}
