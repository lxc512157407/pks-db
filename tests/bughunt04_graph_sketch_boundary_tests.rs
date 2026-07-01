//! Graph Stream Sketch 边界/异常驱动测试 — ROUND-BugHunt-04
//!
//! 目标：测出 HourglassSketch 的反序列化绕过 + 除零 panic bug。
//! 核心不变量：add_edge/query_edge_weight 在任何合法配置下都不应 panic。

use pks_db::storage::graph_stream::sketch::HourglassSketch;
use pks_db::storage::graph_stream::types::HourglassConfig;
use serde_json::json;
use std::panic::{catch_unwind, AssertUnwindSafe};

// ══════════════════════════════════════════════════════════════
// 维度 E（异常·反序列化绕过）：cols=0 / heavy_cols=0 触发除零
// ══════════════════════════════════════════════════════════════

/// 构造函数 new() 会用 .max(1) 保护 cols，但 HourglassSketch derive(Deserialize)，
/// 可从 JSON 直接反序列化出 cols=0 的实例，绕过保护。
/// 修复后（BUG-8）：stage1_col/stage2_col 内部加 .max(1) 保护，
/// 即使反序列化注入 cols=0 也不应 panic。
///
/// 不变量：任何反序列化得到的 HourglassSketch 都不应在 add_edge 时 panic。
#[test]
fn bughunt04_deserialized_zero_cols_add_edge_must_not_panic() {
    let malicious_json = json!({
        "config": {
            "rows": 3,
            "cols": 0,
            "heavy_rows": 2,
            "heavy_cols": 4,
            "heavy_threshold": 10
        },
        "stage1": [[], [], []],
        "stage2": [[null, null, null, null], [null, null, null, null]],
        "degree_summary": {},
        "edge_count": 0
    });
    let mut sketch: HourglassSketch =
        serde_json::from_str(&malicious_json.to_string()).expect("反序列化应成功（绕过 new() 保护）");

    let result = catch_unwind(AssertUnwindSafe(|| {
        sketch.add_edge("a", "b", 1);
    }));

    assert!(
        result.is_ok(),
        "BUG-8 修复后：cols=0 的反序列化 sketch add_edge 不应 panic，实际 panic: {:?}",
        result.err()
    );
}

/// 同上，但 heavy_cols=0 → stage2_col 的 `hash % 0` → panic。
#[test]
fn bughunt04_deserialized_zero_heavy_cols_promote_must_not_panic() {
    let malicious_json = json!({
        "config": {
            "rows": 3,
            "cols": 4,
            "heavy_rows": 2,
            "heavy_cols": 0,
            "heavy_threshold": 1
        },
        "stage1": [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]],
        "stage2": [[], []],
        "degree_summary": {},
        "edge_count": 0
    });
    let mut sketch: HourglassSketch =
        serde_json::from_str(&malicious_json.to_string()).expect("反序列化应成功");

    let result = catch_unwind(AssertUnwindSafe(|| {
        sketch.add_edge("a", "b", 5); // weight >= heavy_threshold → promote_to_stage2
    }));

    assert!(
        result.is_ok(),
        "BUG-8 修复后：heavy_cols=0 的反序列化 sketch promote_to_stage2 不应 panic"
    );
}

/// query_edge_weight 在 cols=0 的反序列化 sketch 上调用 → stage1_col 除零 panic。
#[test]
fn bughunt04_deserialized_zero_cols_query_edge_weight_must_not_panic() {
    let malicious_json = json!({
        "config": {
            "rows": 3,
            "cols": 0,
            "heavy_rows": 2,
            "heavy_cols": 4,
            "heavy_threshold": 10
        },
        "stage1": [[], [], []],
        "stage2": [[null, null, null, null], [null, null, null, null]],
        "degree_summary": {},
        "edge_count": 0
    });
    let sketch: HourglassSketch =
        serde_json::from_str(&malicious_json.to_string()).expect("反序列化应成功");

    let result = catch_unwind(AssertUnwindSafe(|| {
        sketch.query_edge_weight("a", "b");
    }));

    assert!(
        result.is_ok(),
        "BUG-8 修复后：cols=0 的反序列化 sketch query_edge_weight 不应 panic"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·正常路径回归）
// ══════════════════════════════════════════════════════════════

/// 正常 add_edge + query_edge_weight 往返。
#[test]
fn bughunt04_normal_add_and_query() {
    let mut sketch = HourglassSketch::with_default();
    sketch.add_edge("alice", "bob", 5);
    sketch.add_edge("alice", "bob", 3);

    let weight = sketch.query_edge_weight("alice", "bob");
    assert!(weight >= 8, "累积权重应 >= 8（实际: {}）", weight);
}

/// 空草图查询返回 0。
#[test]
fn bughunt04_empty_sketch_query_returns_zero() {
    let sketch = HourglassSketch::with_default();
    assert_eq!(sketch.query_edge_weight("x", "y"), 0, "空草图查询应返回 0");
}

/// edge_count 正确递增。
#[test]
fn bughunt04_edge_count_increments() {
    let mut sketch = HourglassSketch::with_default();
    sketch.add_edge("a", "b", 1);
    sketch.add_edge("c", "d", 1);
    assert_eq!(sketch.edge_count(), 2);
}

/// top_nodes k=0 返回空。
#[test]
fn bughunt04_top_nodes_k_zero() {
    let mut sketch = HourglassSketch::with_default();
    sketch.add_edge("a", "b", 1);
    let result = sketch.top_nodes(0);
    assert!(result.is_empty(), "top_nodes(0) 应返回空");
}

/// query_degree 对不存在节点返回全零。
#[test]
fn bughunt04_query_degree_nonexistent_node() {
    let sketch = HourglassSketch::with_default();
    let deg = sketch.query_degree("ghost");
    assert_eq!(deg.out_degree, 0);
    assert_eq!(deg.in_degree, 0);
    assert_eq!(deg.total_weight, 0);
}

/// heavy_threshold=0 时所有边立即进入 stage2。
#[test]
fn bughunt04_heavy_threshold_zero_all_edges_heavy() {
    let mut sketch = HourglassSketch::new(HourglassConfig {
        rows: 3,
        cols: 16,
        heavy_rows: 2,
        heavy_cols: 16,
        heavy_threshold: 0,
    });
    sketch.add_edge("a", "b", 1);
    let heavy = sketch.heavy_edges();
    assert!(
        !heavy.is_empty(),
        "heavy_threshold=0 时所有边都应进入 stage2"
    );
}

/// weight=u64::MAX 的 add_edge 不应溢出。
#[test]
fn bughunt04_add_edge_u64_max_weight_no_overflow() {
    let mut sketch = HourglassSketch::with_default();
    let result = catch_unwind(AssertUnwindSafe(|| {
        sketch.add_edge("a", "b", u64::MAX);
        sketch.add_edge("a", "b", u64::MAX); // 饱和加法
    }));
    assert!(result.is_ok(), "u64::MAX weight 不应 panic");
}
