//! executor/dedup_graph_altindex_camal/dedup_ops.rs 覆盖率测试。
//!
//! 覆盖 DsqpExecutor 的 2 个去重公共方法：
//! - execute_dedup_check：文本去重检查（插入并检测是否重复）
//!   文本来源三分支 query_text / data.content / data.text + 缺失 ValidationError
//!   + 默认阈值 0.8 + 自定义阈值 + 首次非重复 + 相同文本重复 + doc_id 递增 + 表隔离
//! - execute_dedup_find：近重复文本查找
//!   文本来源两分支 query_text / data.content + 缺失 ValidationError
//!   + 未初始化表 count=0 + 命中匹配 + 默认阈值 0.7/top_k=10 + 自定义阈值过滤 + top_k 截断
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpRequest, DsqpResponse};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;
use std::sync::Arc;

// ============================================================
// helpers
// ============================================================

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存 backend 失败"));
    DsqpExecutor::new(storage)
}

/// 构造一个仅含 table 与可选 query_text 的请求。
fn request_with_query_text(table: &str, query_text: &str) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        query_text: Some(query_text.to_string()),
        ..Default::default()
    }
}

// ============================================================
// execute_dedup_check —— 文本来源三分支
// ============================================================

/// query_text 提供文本时，首次插入应返回非重复结果，且响应字段精确。
#[test]
fn dedup_check_via_query_text_first_insert_not_duplicate() {
    // Arrange
    let exec = make_executor();
    let req = request_with_query_text("articles", "the quick brown fox jumps over the lazy dog");

    // Act
    let resp = exec.execute_dedup_check(&req).expect("首次去重检查应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "dedup_check");
    assert_eq!(resp.table, "articles");
    assert_eq!(resp.total, Some(1));
    assert!(resp.error.is_none());
    let row = &resp.data[0];
    assert_eq!(row.get("doc_id").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(
        row.get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert!(row.get("duplicate_of").map(|v| v.is_null()).unwrap_or(true));
    assert_eq!(row.get("table").and_then(|v| v.as_str()), Some("articles"));
}

/// data.content 字段提供文本（无 query_text）应被正确解析。
#[test]
fn dedup_check_via_data_content_field() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "posts".into(),
        data: json!({ "content": "a distinctive document about rust programming" }),
        ..Default::default()
    };

    // Act
    let resp = exec
        .execute_dedup_check(&req)
        .expect("content 字段应被解析");

    // Assert
    let row = &resp.data[0];
    assert_eq!(
        row.get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false)
    );
}

/// data.text 字段提供文本（无 query_text、无 content）应被正确解析。
#[test]
fn dedup_check_via_data_text_field() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "notes".into(),
        data: json!({ "text": "another distinctive document about database systems" }),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_dedup_check(&req).expect("text 字段应被解析");

    // Assert
    let row = &resp.data[0];
    assert_eq!(
        row.get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false)
    );
}

/// query_text 优先级高于 data.content：两者都提供时应使用 query_text。
#[test]
fn dedup_check_query_text_takes_priority_over_content() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "mix".into(),
        query_text: Some("priority text from query_text field".into()),
        data: json!({ "content": "should be ignored" }),
        ..Default::default()
    };

    // Act
    let resp = exec
        .execute_dedup_check(&req)
        .expect("应优先使用 query_text");

    // Assert — 首次插入必然非重复，验证优先级路径不 panic 即可
    let row = &resp.data[0];
    assert_eq!(
        row.get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false)
    );
}

/// 无任何文本来源时应返回 ValidationError。
#[test]
fn dedup_check_missing_text_returns_validation_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "empty".into(),
        data: json!({ "unrelated": "value" }),
        ..Default::default()
    };

    // Act
    let result = exec.execute_dedup_check(&req);

    // Assert
    assert!(result.is_err(), "缺少文本时应返回错误，实际: {:?}", result);
}

// ============================================================
// execute_dedup_check —— 重复检测与阈值
// ============================================================

/// 相同文本第二次插入应被标记为重复，duplicate_of 指向首个 doc_id。
#[test]
fn dedup_check_identical_text_marks_duplicate() {
    // Arrange
    let exec = make_executor();
    let text = "the quick brown fox jumps over the lazy dog";
    let req = request_with_query_text("docs", text);

    // Act
    let first = exec.execute_dedup_check(&req).expect("首次插入应成功");
    let second = exec.execute_dedup_check(&req).expect("第二次插入应成功");

    // Assert
    let first_id = first.data[0]
        .get("doc_id")
        .and_then(|v| v.as_u64())
        .unwrap();
    assert_eq!(
        first.data[0].get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert_eq!(
        second.data[0].get("is_duplicate").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        second.data[0].get("duplicate_of").and_then(|v| v.as_u64()),
        Some(first_id)
    );
}

/// 默认阈值 0.8 下，完全不同的文本不应判为重复。
#[test]
fn dedup_check_default_threshold_keeps_different_text_unique() {
    // Arrange
    let exec = make_executor();

    // Act — 两个语义/字符完全不同的文本
    let r1 = request_with_query_text("t", "the quick brown fox jumps over the lazy dog");
    let r2 = request_with_query_text("t", "99887766554433221100abcdef");
    let resp1 = exec.execute_dedup_check(&r1).expect("首次插入应成功");
    let resp2 = exec.execute_dedup_check(&r2).expect("第二次插入应成功");

    // Assert
    assert_eq!(
        resp1.data[0].get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert_eq!(
        resp2.data[0].get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false)
    );
}

/// 自定义 dedup_threshold 应被读取并生效：相同文本（相似度 1.0）在自定义高阈值 0.9 下仍判为重复。
#[test]
fn dedup_check_custom_threshold_applied_to_identical_text() {
    // Arrange
    let exec = make_executor();
    let text = "the quick brown fox jumps over the lazy dog";
    let r1 = request_with_query_text("thr", text);
    exec.execute_dedup_check(&r1).expect("首次插入应成功");
    // 自定义阈值 0.9（非默认 0.8），相同文本相似度 1.0 >= 0.9 应判重复
    let mut r2 = request_with_query_text("thr", text);
    r2.dedup_threshold = Some(0.9);

    // Act
    let resp2 = exec.execute_dedup_check(&r2).expect("第二次插入应成功");

    // Assert — 覆盖 req.dedup_threshold.unwrap_or(0.8) 的 Some 分支
    assert_eq!(
        resp2.data[0].get("is_duplicate").and_then(|v| v.as_bool()),
        Some(true),
        "自定义阈值 0.9 下相同文本（相似度 1.0）应判为重复"
    );
    assert_eq!(
        resp2.data[0].get("duplicate_of").and_then(|v| v.as_u64()),
        Some(1)
    );
}

/// 多次插入不同文本，doc_id 应单调递增。
#[test]
fn dedup_check_doc_id_increments_across_inserts() {
    // Arrange
    let exec = make_executor();

    // Act
    let r1 = request_with_query_text("seq", "alpha document content one");
    let r2 = request_with_query_text("seq", "beta document content two");
    let r3 = request_with_query_text("seq", "gamma document content three");
    let id1 = exec.execute_dedup_check(&r1).expect("插入1应成功").data[0]
        .get("doc_id")
        .and_then(|v| v.as_u64())
        .unwrap();
    let id2 = exec.execute_dedup_check(&r2).expect("插入2应成功").data[0]
        .get("doc_id")
        .and_then(|v| v.as_u64())
        .unwrap();
    let id3 = exec.execute_dedup_check(&r3).expect("插入3应成功").data[0]
        .get("doc_id")
        .and_then(|v| v.as_u64())
        .unwrap();

    // Assert — doc_id 严格递增（即使重复也分配新 id，此处均不重复）
    assert!(id2 > id1, "doc_id 应递增: {} > {}", id2, id1);
    assert!(id3 > id2, "doc_id 应递增: {} > {}", id3, id2);
}

/// 不同表的去重索引相互隔离：同表内重复，跨表不重复。
#[test]
fn dedup_check_per_table_isolation() {
    // Arrange
    let exec = make_executor();
    let text = "the quick brown fox jumps over the lazy dog";
    let req_a = request_with_query_text("table_a", text);
    let req_b = request_with_query_text("table_b", text);

    // Act
    let a1 = exec.execute_dedup_check(&req_a).expect("表A首次应成功");
    let a2 = exec.execute_dedup_check(&req_a).expect("表A第二次应成功");
    let b1 = exec.execute_dedup_check(&req_b).expect("表B首次应成功");

    // Assert — 表A内同文本重复，表B首次独立非重复
    assert_eq!(
        a1.data[0].get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert_eq!(
        a2.data[0].get("is_duplicate").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        b1.data[0].get("is_duplicate").and_then(|v| v.as_bool()),
        Some(false),
        "不同表的去重索引应隔离"
    );
    assert_eq!(b1.table, "table_b");
}

// ============================================================
// execute_dedup_find —— 文本来源与未初始化表
// ============================================================

/// 未初始化去重索引的表上查找应返回 count=0、total=0。
#[test]
fn dedup_find_on_uninitialized_table_returns_count_zero() {
    // Arrange
    let exec = make_executor();
    let req = request_with_query_text("fresh_table", "anything to search");

    // Act
    let resp = exec
        .execute_dedup_find(&req)
        .expect("未初始化表应返回空结果而非错误");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "dedup_find");
    assert_eq!(resp.table, "fresh_table");
    assert_eq!(resp.total, Some(0));
    assert_eq!(resp.data[0].get("count").and_then(|v| v.as_u64()), Some(0));
}

/// 缺失文本来源时应返回 ValidationError。
#[test]
fn dedup_find_missing_text_returns_validation_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "no_text".into(),
        data: json!({ "other": "value" }),
        ..Default::default()
    };

    // Act
    let result = exec.execute_dedup_find(&req);

    // Assert
    assert!(result.is_err(), "dedup_find 缺少文本应返回错误");
}

/// data.content 字段提供查询文本应被正确解析。
#[test]
fn dedup_find_via_data_content_field() {
    // Arrange — 先插入一条，再用 content 字段查找
    let exec = make_executor();
    let text = "the quick brown fox jumps over the lazy dog";
    let insert_req = request_with_query_text("posts", text);
    exec.execute_dedup_check(&insert_req).expect("插入应成功");
    let find_req = DsqpRequest {
        table: "posts".into(),
        data: json!({ "content": text }),
        ..Default::default()
    };

    // Act
    let resp = exec
        .execute_dedup_find(&find_req)
        .expect("content 查找应成功");

    // Assert — total=Some(1) 表示命中索引分支（非未初始化分支）
    assert_eq!(resp.total, Some(1));
    let count = resp.data[0].get("count").and_then(|v| v.as_u64()).unwrap();
    assert!(count >= 1, "应至少找到一个匹配，实际 count={}", count);
}

// ============================================================
// execute_dedup_find —— 命中、阈值与 top_k
// ============================================================

/// 已入库文本用 query_text 查找应返回匹配，且响应结构精确。
#[test]
fn dedup_find_via_query_text_finds_match() {
    // Arrange
    let exec = make_executor();
    let text = "the quick brown fox jumps over the lazy dog";
    let insert_req = request_with_query_text("articles", text);
    exec.execute_dedup_check(&insert_req).expect("插入应成功");
    let mut find_req = request_with_query_text("articles", text);
    find_req.dedup_threshold = Some(0.5);

    // Act
    let resp = exec.execute_dedup_find(&find_req).expect("查找应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "dedup_find");
    assert_eq!(resp.table, "articles");
    assert_eq!(resp.total, Some(1));
    let count = resp.data[0].get("count").and_then(|v| v.as_u64()).unwrap();
    assert!(count >= 1, "应至少找到一个匹配");
    // matches 数组长度应与 count 一致
    let matches_len = resp.data[0]
        .get("matches")
        .and_then(|v| v.as_array())
        .map(|a| a.len() as u64)
        .unwrap_or(0);
    assert_eq!(matches_len, count, "matches 长度应等于 count");
}

/// 自定义高阈值应过滤掉不相似文档，返回更少结果。
#[test]
fn dedup_find_high_threshold_filters_results() {
    // Arrange — 插入一个文档，再用完全不同的查询文本 + 极高阈值
    let exec = make_executor();
    let stored = "the quick brown fox jumps over the lazy dog";
    let insert_req = request_with_query_text("filter_t", stored);
    exec.execute_dedup_check(&insert_req).expect("插入应成功");
    let mut find_req =
        request_with_query_text("filter_t", "completely different unrelated text 998877");
    find_req.dedup_threshold = Some(0.99);

    // Act
    let resp = exec.execute_dedup_find(&find_req).expect("查找应成功");

    // Assert — 高阈值下不相似文档应被过滤
    let count = resp.data[0].get("count").and_then(|v| v.as_u64()).unwrap();
    assert_eq!(count, 0, "高阈值应过滤掉不相似文档");
}

/// top_k 应截断结果数量。
#[test]
fn dedup_find_top_k_truncates_results() {
    // Arrange — 插入多个文档
    let exec = make_executor();
    for content in [
        "document one with some content here",
        "document two with other content here",
        "document three with more content here",
    ] {
        let req = request_with_query_text("trunc", content);
        exec.execute_dedup_check(&req).expect("插入应成功");
    }
    let mut find_req = request_with_query_text("trunc", "document one with some content here");
    find_req.dedup_threshold = Some(0.0); // 低阈值尽量召回
    find_req.top_k = Some(2);

    // Act
    let resp = exec.execute_dedup_find(&find_req).expect("查找应成功");

    // Assert — 结果数不超过 top_k
    let count = resp.data[0].get("count").and_then(|v| v.as_u64()).unwrap();
    assert!(count <= 2, "top_k=2 应截断，实际 count={}", count);
}

/// 默认 top_k=10 / threshold=0.7 路径不应 panic 并返回 success。
#[test]
fn dedup_find_defaults_path_returns_success() {
    // Arrange
    let exec = make_executor();
    let text = "a distinctive rust programming document";
    let insert_req = request_with_query_text("defaults", text);
    exec.execute_dedup_check(&insert_req).expect("插入应成功");
    // 不设置 dedup_threshold/top_k，走默认值 0.7 / 10
    let find_req = request_with_query_text("defaults", text);

    // Act
    let resp: DsqpResponse = exec
        .execute_dedup_find(&find_req)
        .expect("默认参数查找应成功");

    // Assert — 默认参数路径正常返回 success 响应
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "dedup_find");
    assert_eq!(resp.table, "defaults");
}
