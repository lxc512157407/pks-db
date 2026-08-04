use super::*;

#[test]
fn test_pdx_block_from_vectors() {
    let vectors = vec![
        (1u64, vec![1.0, 2.0, 3.0]),
        (2u64, vec![4.0, 5.0, 6.0]),
        (3u64, vec![7.0, 8.0, 9.0]),
    ];
    let block = super::super::layout::PdxBlock::from_vectors(&vectors);
    assert_eq!(block.num_vectors, 3);
    assert_eq!(block.dimensions, 3);
    assert_eq!(block.dimension_slice(0), &[1.0, 4.0, 7.0]);
    assert_eq!(block.dimension_slice(1), &[2.0, 5.0, 8.0]);
    assert_eq!(block.dimension_slice(2), &[3.0, 6.0, 9.0]);
}

#[test]
fn test_pdx_search_exact() {
    let mut store = super::super::layout::PdxStore::new(3);
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| {
            let base = i as f32 * 0.1;
            (i, vec![base, base + 1.0, base + 2.0])
        })
        .collect();
    store.insert_batch(&vectors);

    let query = vec![5.0, 6.0, 7.0];
    let results = store.search(&query, 5);
    assert_eq!(results.len(), 5);
    assert!(results[0].distance < 0.5);
}

#[test]
fn test_pdx_search_approx() {
    let mut store = super::super::layout::PdxStore::new(128);
    let vectors: Vec<(u64, Vec<f32>)> = (0..1000)
        .map(|i| {
            (
                i,
                (0..128)
                    .map(|d| (i as f32 * 0.01 + d as f32 * 0.001).sin())
                    .collect(),
            )
        })
        .collect();
    store.insert_batch(&vectors);

    let query: Vec<f32> = (0..128).map(|d| (5.0 + d as f32 * 0.001).sin()).collect();
    let exact = store.search(&query, 10);
    let approx = store.search_approx(&query, 10, 32);

    assert_eq!(approx.len(), 10);
    let exact_ids: std::collections::HashSet<u64> =
        exact.iter().take(5).map(|r| r.id).collect();
    let approx_ids: std::collections::HashSet<u64> =
        approx.iter().take(5).map(|r| r.id).collect();
    let overlap = exact_ids.intersection(&approx_ids).count();
    assert!(overlap >= 2, "至少应有 2 个重叠，实际 {}", overlap);
}
