//! text_hybrid_ops 单元测试（plan41.1 P0 批次C：零内嵌测试清偿）。
//!
//! 覆盖：execute_text_search / execute_hybrid_search 的入参守卫与
//! 无索引降级路径（query_text 缺失拒绝 / 空索引空结果 / vector 供给与
//! 未供给的 search_mode 分流 / top_k 与 rrf_k 默认值）。

use crate::DsqpExecutor;
use crate::protocol::DsqpRequest;
use serde_json::json;

fn executor() -> DsqpExecutor {
    DsqpExecutor::new(std::sync::Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    ))
}

#[test]
fn text_search_requires_query_text() {
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        ..Default::default()
    };
    let err = e
        .execute_text_search(&req)
        .expect_err("缺 query_text 必须拒绝");
    assert!(err.to_string().contains("query_text"), "{err}");
}

#[test]
fn text_search_empty_index_returns_success_zero_rows() {
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        query_text: Some("hello".into()),
        top_k: Some(5),
        ..Default::default()
    };
    let resp = e.execute_text_search(&req).expect("无索引 → 空结果成功");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert_eq!(resp.operation, "TextSearch");
    assert_eq!(resp.table, "t");
}

#[test]
fn hybrid_search_requires_query_text() {
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        vector: Some(vec![0.1, 0.2]),
        ..Default::default()
    };
    let err = e
        .execute_hybrid_search(&req)
        .expect_err("缺 query_text 必须拒绝");
    assert!(err.to_string().contains("query_text"), "{err}");
}

#[test]
fn hybrid_search_with_vector_reports_hybrid_mode() {
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        query_text: Some("hello".into()),
        vector: Some(vec![0.1, 0.2]),
        top_k: Some(3),
        rrf_k: Some(30),
        ..Default::default()
    };
    let resp = e.execute_hybrid_search(&req).expect("无索引降级成功");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "HybridSearch");
    assert_eq!(
        resp.search_mode.as_deref(),
        Some("hybrid"),
        "用户供向量 → 完整混合模式"
    );
    assert_eq!(resp.total, Some(0), "空索引 → 空融合结果");
}

#[test]
fn hybrid_search_without_vector_falls_back_to_text_or_autoembed() {
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        query_text: Some("hello".into()),
        ..Default::default()
    };
    let resp = e.execute_hybrid_search(&req).expect("降级成功");
    assert_eq!(resp.status, "success");
    // 未供向量时绝不报 "hybrid"（完整混合模式须用户供向量）：
    // 默认档 = text_only_fallback；ai-native 档 AutoEmbed 启用 = hybrid_auto_embed
    let mode = resp.search_mode.as_deref().expect("search_mode 必填");
    assert!(
        mode == "text_only_fallback" || mode == "hybrid_auto_embed",
        "未供向量须走降级/自动嵌入，got: {mode}"
    );
}

#[test]
fn hybrid_search_defaults_topk_and_rrfk() {
    // top_k/rrf_k 缺省：top_k=10 / rrf_k=60——响应可正常构建即默认值分支可达
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        query_text: Some("world".into()),
        vector: Some(vec![0.3]),
        ..Default::default()
    };
    let resp = e.execute_hybrid_search(&req).expect("默认参数成功");
    assert_eq!(resp.status, "success");
}

/// 响应 JSON 序列化面（协议兼容冒烟）
#[test]
fn text_search_response_serializable() {
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        query_text: Some("q".into()),
        ..Default::default()
    };
    let resp = e.execute_text_search(&req).unwrap();
    let s = serde_json::to_string(&resp).unwrap();
    assert!(s.contains("TextSearch"));
    assert!(s.contains("total"));
}
