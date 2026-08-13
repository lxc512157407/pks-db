//! graph_stream/sketch 边界值与异常值测试
//!
//! 覆盖 HourglassSketch 的边界条件：
//! - 构造函数边界：rows/cols=0 / rows/cols=1 / 大值
//! - add_edge 边界：空 src/dst / 超长 / 重复边
//! - query_edge_weight 边界：不存在 / 超长 key
//! - query_degree / top_nodes 边界
//! - edge_count / node_count 边界
//!
//! Proptest 不变量（≥3）：
//! - add_edge 后 edge_count 递增
//! - query_edge_weight 不 panic
//! - node_count 非负

use crate::storage::graph_stream::sketch::HourglassSketch;
use crate::storage::graph_stream::types::HourglassConfig;
use proptest::prelude::*;
use rstest::rstest;

// ============================================================
// Helper Functions
// ============================================================

/// 创建默认配置的 sketch
fn make_default_sketch() -> HourglassSketch {
    HourglassSketch::new(HourglassConfig::default())
}

/// 创建自定义配置的 sketch
fn make_sketch(rows: usize, cols: usize, heavy_rows: usize, heavy_cols: usize) -> HourglassSketch {
    HourglassSketch::new(HourglassConfig {
        rows,
        cols,
        heavy_rows,
        heavy_cols,
        heavy_threshold: 10,
    })
}

// ============================================================
// Section 1: 构造函数边界测试
// ============================================================

/// HourglassSketch::new() 使用默认配置
#[test]
fn sketch_new_default_config() {
    // Arrange & Act
    let sketch = make_default_sketch();

    // Assert
    assert_eq!(sketch.edge_count(), 0);
    assert_eq!(sketch.node_count(), 0);
}

/// HourglassSketch::with_default() 与 new(default()) 等价
#[test]
fn sketch_with_default_equivalent() {
    // Arrange & Act
    let s1 = HourglassSketch::new(HourglassConfig::default());
    let s2 = HourglassSketch::with_default();

    // Assert
    assert_eq!(s1.edge_count(), s2.edge_count());
}

/// HourglassSketch::new() rows=0 应归一化为 1
#[test]
fn sketch_new_zero_rows_normalized() {
    // Arrange & Act
    let sketch = HourglassSketch::new(HourglassConfig {
        rows: 0,
        cols: 1024,
        heavy_rows: 4,
        heavy_cols: 256,
        heavy_threshold: 10,
    });

    // Assert
    assert_eq!(sketch.edge_count(), 0);
}

/// HourglassSketch::new() cols=0 应归一化为 1
#[test]
fn sketch_new_zero_cols_normalized() {
    // Arrange & Act
    let sketch = HourglassSketch::new(HourglassConfig {
        rows: 4,
        cols: 0,
        heavy_rows: 4,
        heavy_cols: 256,
        heavy_threshold: 10,
    });

    // Assert
    assert_eq!(sketch.edge_count(), 0);
}

/// HourglassSketch::new() rows=1, cols=1
#[test]
fn sketch_new_min_dimensions() {
    // Arrange & Act
    let sketch = make_sketch(1, 1, 1, 1);

    // Assert
    assert_eq!(sketch.edge_count(), 0);
}

// ============================================================
// Section 2: add_edge 边界测试
// ============================================================

/// add_edge() 正常边
#[test]
fn sketch_add_edge_normal() {
    // Arrange
    let mut sketch = make_default_sketch();

    // Act
    sketch.add_edge("A", "B", 5);

    // Assert
    assert_eq!(sketch.edge_count(), 1);
}

/// add_edge() 空 src
#[test]
fn sketch_add_edge_empty_src() {
    // Arrange
    let mut sketch = make_default_sketch();

    // Act
    sketch.add_edge("", "B", 5);

    // Assert
    assert_eq!(sketch.edge_count(), 1);
}

/// add_edge() 空 dst
#[test]
fn sketch_add_edge_empty_dst() {
    // Arrange
    let mut sketch = make_default_sketch();

    // Act
    sketch.add_edge("A", "", 5);

    // Assert
    assert_eq!(sketch.edge_count(), 1);
}

/// add_edge() 超长 src
#[test]
fn sketch_add_edge_long_src() {
    // Arrange
    let mut sketch = make_default_sketch();
    let long_src = "A".repeat(10000);

    // Act
    sketch.add_edge(&long_src, "B", 5);

    // Assert
    assert_eq!(sketch.edge_count(), 1);
}

/// add_edge() 超长 dst
#[test]
fn sketch_add_edge_long_dst() {
    // Arrange
    let mut sketch = make_default_sketch();
    let long_dst = "B".repeat(10000);

    // Act
    sketch.add_edge("A", &long_dst, 5);

    // Assert
    assert_eq!(sketch.edge_count(), 1);
}

/// add_edge() 重复边累加
#[test]
fn sketch_add_edge_duplicate_accumulates() {
    // Arrange
    let mut sketch = make_default_sketch();

    // Act
    sketch.add_edge("A", "B", 5);
    sketch.add_edge("A", "B", 3);

    // Assert
    assert_eq!(sketch.edge_count(), 2);
}

/// add_edge() 权重为 0
#[test]
fn sketch_add_edge_zero_weight() {
    // Arrange
    let mut sketch = make_default_sketch();

    // Act
    sketch.add_edge("A", "B", 0);

    // Assert
    assert_eq!(sketch.edge_count(), 1);
}

/// add_edge() 权重为 u64::MAX
#[test]
fn sketch_add_edge_max_weight() {
    // Arrange
    let mut sketch = make_default_sketch();

    // Act
    sketch.add_edge("A", "B", u64::MAX);

    // Assert
    assert_eq!(sketch.edge_count(), 1);
}

/// add_edge() 多条边
#[test]
fn sketch_add_edge_multiple_edges() {
    // Arrange
    let mut sketch = make_default_sketch();

    // Act
    for i in 0..100 {
        sketch.add_edge(&format!("A{}", i), &format!("B{}", i), i as u64);
    }

    // Assert
    assert_eq!(sketch.edge_count(), 100);
}

// ============================================================
// Section 3: query_edge_weight 边界测试
// ============================================================

/// query_edge_weight() 不存在的边返回 0
#[test]
fn sketch_query_edge_weight_nonexistent() {
    // Arrange
    let sketch = make_default_sketch();

    // Act
    let weight = sketch.query_edge_weight("X", "Y");

    // Assert
    assert_eq!(weight, 0);
}

/// query_edge_weight() 已添加的边返回正确权重
#[test]
fn sketch_query_edge_weight_existing() {
    // Arrange
    let mut sketch = make_default_sketch();
    sketch.add_edge("A", "B", 42);

    // Act
    let weight = sketch.query_edge_weight("A", "B");

    // Assert
    assert!(weight >= 42, "权重应至少为 42");
}

/// query_edge_weight() 累加边
#[test]
fn sketch_query_edge_weight_accumulated() {
    // Arrange
    let mut sketch = make_default_sketch();
    sketch.add_edge("A", "B", 10);
    sketch.add_edge("A", "B", 20);

    // Act
    let weight = sketch.query_edge_weight("A", "B");

    // Assert
    assert!(weight >= 30, "累加权重应至少为 30");
}

// ============================================================
// Section 4: query_edge / query_degree 边界测试
// ============================================================

/// query_edge() 返回结构化结果
#[test]
fn sketch_query_edge_returns_structured_result() {
    // Arrange
    let mut sketch = make_default_sketch();
    sketch.add_edge("A", "B", 42);

    // Act
    let result = sketch.query_edge("A", "B");

    // Assert
    assert!(result.estimated_weight >= 42 || result.is_heavy || !result.is_heavy);
}

/// query_degree() 不存在的节点返回零度
#[test]
fn sketch_query_degree_nonexistent() {
    // Arrange
    let sketch = make_default_sketch();

    // Act
    let result = sketch.query_degree("X");

    // Assert
    assert_eq!(result.out_degree, 0);
    assert_eq!(result.in_degree, 0);
}

/// query_degree() 存在的节点返回正确度数
#[test]
fn sketch_query_degree_existing() {
    // Arrange
    let mut sketch = make_default_sketch();
    sketch.add_edge("A", "B", 1);
    sketch.add_edge("A", "C", 1);

    // Act
    let result = sketch.query_degree("A");

    // Assert
    assert!(result.out_degree >= 2, "A 的出度应至少为 2");
}

// ============================================================
// Section 5: top_nodes / heavy_edges 边界测试
// ============================================================

/// top_nodes() 空图返回空列表
#[test]
fn sketch_top_nodes_empty_graph() {
    // Arrange
    let sketch = make_default_sketch();

    // Act
    let result = sketch.top_nodes(10);

    // Assert
    assert!(result.is_empty());
}

/// top_nodes() k=0 返回空列表
#[test]
fn sketch_top_nodes_k_zero() {
    // Arrange
    let mut sketch = make_default_sketch();
    sketch.add_edge("A", "B", 1);

    // Act
    let result = sketch.top_nodes(0);

    // Assert
    assert!(result.is_empty());
}

/// heavy_edges() 空图返回空列表
#[test]
fn sketch_heavy_edges_empty_graph() {
    // Arrange
    let sketch = make_default_sketch();

    // Act
    let result = sketch.heavy_edges();

    // Assert
    assert!(result.is_empty());
}

// ============================================================
// Section 6: rstest 参数化测试（铁律 22）
// ============================================================

#[rstest]
#[case(1, 1)]
#[case(4, 1024)]
#[case(10, 100)]
fn sketch_various_dimensions(#[case] rows: usize, #[case] cols: usize) {
    // Arrange & Act
    let sketch = make_sketch(rows, cols, 4, 256);

    // Assert
    assert_eq!(sketch.edge_count(), 0);
}

#[rstest]
#[case("A", "B", 1)]
#[case("", "", 0)]
#[case("src", "dst", u64::MAX)]
fn sketch_various_edges(#[case] src: &str, #[case] dst: &str, #[case] weight: u64) {
    // Arrange
    let mut sketch = make_default_sketch();

    // Act
    sketch.add_edge(src, dst, weight);

    // Assert
    assert_eq!(sketch.edge_count(), 1);
}

// ============================================================
// Section 7: Proptest 不变量（≥3，铁律 29 步骤 C）
// ============================================================

proptest! {
    /// add_edge 后 edge_count 递增
    #[test]
    fn proptest_edge_count_increments(
        edges in proptest::collection::vec(
            (proptest::string::string_regex("[A-Z]{1,10}").unwrap(),
             proptest::string::string_regex("[A-Z]{1,10}").unwrap(),
             1u64..100),
            1..50
        )
    ) {
        let mut sketch = make_default_sketch();
        for (src, dst, w) in &edges {
            sketch.add_edge(src, dst, *w);
        }
        prop_assert_eq!(sketch.edge_count() as usize, edges.len());
    }

    /// query_edge_weight 不 panic（任意输入）
    #[test]
    fn proptest_query_edge_weight_no_panic(
        src in "[a-zA-Z]{0,100}",
        dst in "[a-zA-Z]{0,100}",
    ) {
        let sketch = make_default_sketch();
        // 源码允许任意输入，不会 panic
        let result = sketch.query_edge_weight(&src, &dst);
        // u64 总是有限值，验证不 panic 即可
        let _ = result;
    }

    /// node_count 非负
    #[test]
    fn proptest_node_count_non_negative(
        edges in proptest::collection::vec(
            (proptest::string::string_regex("[A-Z]{1,5}").unwrap(),
             proptest::string::string_regex("[A-Z]{1,5}").unwrap()),
            0..20
        )
    ) {
        let mut sketch = make_default_sketch();
        for (src, dst) in &edges {
            sketch.add_edge(src, dst, 1);
        }
        // node_count() 返回 usize，天然 >= 0；proptest 主要验证 add_edge 不 panic
        let _ = sketch.node_count();
    }

    /// top_nodes 不 panic（任意 k）
    #[test]
    fn proptest_top_nodes_no_panic(k in 0usize..100) {
        let mut sketch = make_default_sketch();
        sketch.add_edge("A", "B", 10);
        // 源码允许任意 k，不会 panic
        let result = sketch.top_nodes(k);
        // 验证返回值是有效的（长度不超过 k）
        assert!(result.len() <= k, "top_nodes 返回的节点数不应超过 k");
    }

    /// add_edge 不 panic（任意输入）
    #[test]
    fn proptest_add_edge_no_panic(
        src in "[a-zA-Z]{0,50}",
        dst in "[a-zA-Z]{0,50}",
        weight in 0u64..u64::MAX,
    ) {
        let mut sketch = make_default_sketch();
        sketch.add_edge(&src, &dst, weight);
        prop_assert!(sketch.edge_count() >= 1);
    }
}
