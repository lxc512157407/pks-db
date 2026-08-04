use crate::storage::graph_stream::*;
use proptest::prelude::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

fn dense_config(threshold: u64) -> HourglassConfig {
    HourglassConfig {
        rows: 4,
        cols: 8192,
        heavy_rows: 4,
        heavy_cols: 8192,
        heavy_threshold: threshold,
    }
}

#[test]
fn zero_sized_hash_tables_are_normalized_instead_of_panicking() {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let mut sketch = HourglassSketch::new(HourglassConfig {
            rows: 1,
            cols: 0,
            heavy_rows: 1,
            heavy_cols: 0,
            heavy_threshold: 1,
        });

        sketch.add_edge("src", "dst", 5);
        let degree = sketch.query_degree("src");
        let edge = sketch.query_edge("src", "dst");
        (
            sketch.edge_count(),
            sketch.node_count(),
            degree.out_degree,
            degree.total_weight,
            edge.estimated_weight,
            edge.is_heavy,
        )
    }));

    assert_eq!(outcome.unwrap(), (1, 2, 1, 5, 5, true));
}

#[test]
fn repeated_heavy_edge_keeps_accumulating_after_promotion() {
    let mut sketch = HourglassSketch::new(dense_config(3));

    for _ in 0..10 {
        sketch.add_edge("user", "item", 1);
    }

    let edge = sketch.query_edge("user", "item");
    assert!(edge.is_heavy);
    assert_eq!(edge.estimated_weight, 10);

    let heavy = sketch.heavy_edges();
    assert_eq!(heavy.len(), 1);
    assert_eq!(heavy[0].weight, 10);
}

#[test]
fn delimiter_ambiguous_edge_keys_do_not_alias_queries() {
    let mut sketch = HourglassSketch::new(dense_config(1));

    sketch.add_edge("a", "b:c", 7);

    let original = sketch.query_edge("a", "b:c");
    assert_eq!(original.estimated_weight, 7);
    assert!(original.is_heavy);

    let ambiguous = sketch.query_edge("a:b", "c");
    assert_eq!(ambiguous.estimated_weight, 0);
    assert!(!ambiguous.is_heavy);
}

#[test]
fn delimiter_ambiguous_heavy_edges_are_not_deduplicated_together() {
    let mut sketch = HourglassSketch::new(dense_config(1));

    sketch.add_edge("a", "b:c", 7);
    sketch.add_edge("a:b", "c", 11);

    let heavy = sketch.heavy_edges();
    assert_eq!(heavy.len(), 2);
    assert!(
        heavy
            .iter()
            .any(|edge| edge.src == "a" && edge.dst == "b:c" && edge.weight == 7)
    );
    assert!(
        heavy
            .iter()
            .any(|edge| edge.src == "a:b" && edge.dst == "c" && edge.weight == 11)
    );
}

#[test]
fn saturating_weight_updates_are_reflected_in_edge_and_degree_queries() {
    let mut sketch = HourglassSketch::new(dense_config(1));

    sketch.add_edge("max", "dst", u64::MAX);
    sketch.add_edge("max", "dst", 1);

    assert_eq!(sketch.query_edge_weight("max", "dst"), u64::MAX);
    let degree = sketch.query_degree("max");
    assert_eq!(degree.out_degree, 2);
    assert_eq!(degree.total_weight, u64::MAX);
}

#[test]
fn graph_stream_index_and_response_builders_preserve_boundary_values() {
    let mut index = GraphStreamIndex::new(dense_config(1));
    index.add_edge("", "目标:节点", u64::MAX);

    let edge = index.query_edge("", "目标:节点");
    assert_eq!(edge.estimated_weight, u64::MAX);
    assert!(edge.is_heavy);
    assert_eq!(index.edge_count(), 1);
    assert_eq!(index.node_count(), 2);

    let add = build_add_edge_response("表:一", "", "目标:节点", u64::MAX);
    assert_eq!(add["action"], "edge_added");
    assert_eq!(add["table"], "表:一");
    assert_eq!(add["src"], "");
    assert_eq!(add["dst"], "目标:节点");
    assert_eq!(add["weight"], u64::MAX);

    let edge_json = build_edge_query_response("表:一", &edge);
    assert_eq!(edge_json["estimated_weight"], u64::MAX);
    assert_eq!(edge_json["is_heavy"], true);

    let degree_json = build_degree_query_response("表:一", &index.query_degree(""));
    assert_eq!(degree_json["node"], "");
    assert_eq!(degree_json["out_degree"], 1);
    assert_eq!(degree_json["total_weight"], u64::MAX);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn repeated_single_edge_weight_is_exact(
        repeats in 1usize..32,
        weight in 1u64..1000,
        threshold in 1u64..500,
    ) {
        let mut sketch = HourglassSketch::new(dense_config(threshold));
        for _ in 0..repeats {
            sketch.add_edge("same", "edge", weight);
        }

        let expected = weight * repeats as u64;
        prop_assert_eq!(sketch.query_edge_weight("same", "edge"), expected);
        prop_assert_eq!(sketch.query_degree("same").total_weight, expected);
        prop_assert_eq!(sketch.edge_count(), repeats as u64);
    }

    #[test]
    fn non_inserted_delimiter_variant_stays_zero(
        left in "[a-z]{1,8}",
        middle in "[a-z]{1,8}",
        right in "[a-z]{1,8}",
        weight in 1u64..10_000,
    ) {
        let mut sketch = HourglassSketch::new(dense_config(1));
        let dst = format!("{middle}:{right}");
        let src2 = format!("{left}:{middle}");

        sketch.add_edge(&left, &dst, weight);

        prop_assert_eq!(sketch.query_edge_weight(&src2, &right), 0);
    }

    #[test]
    fn top_nodes_zero_limit_is_empty_for_any_small_stream(
        edges in proptest::collection::vec(("[a-c]{1,3}", "[d-f]{1,3}", 0u64..100), 0..32),
    ) {
        let mut sketch = HourglassSketch::new(dense_config(1000));
        for (src, dst, weight) in edges {
            sketch.add_edge(&src, &dst, weight);
        }

        prop_assert!(sketch.top_nodes(0).is_empty());
    }
}
