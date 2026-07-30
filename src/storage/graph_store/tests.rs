//! GraphStore 单元测试
//!
//! 测试矩阵（对应 KG-plan Phase 0 验收基准）：
//!   - CSR 构建正确性
//!   - 邻居查找
//!   - delta 增删 + compact 往返
//!   - K-hop 对比暴力 BFS
//!   - 最短路径正确性
//!   - 连通分量
//!   - PageRank 收敛
//!   - save → load 往返一致
//!   - build_from_edges 批量构建

use std::collections::HashSet;

use super::types::{EdgeDir, EdgeTarget, GraphStore, VertexId};

// ========================================================================
// CSR 构建与邻居查找
// ========================================================================

#[test]
fn test_csr_build_basic() {
    // 构建简单图：0→1, 0→2, 1→2, 2→0
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, "knows"),
        (0, 2, "knows"),
        (1, 2, "knows"),
        (2, 0, "knows"),
    ];
    let store = GraphStore::build_from_edges(&edges);

    assert_eq!(store.vertex_count(), 3);
    assert_eq!(store.edge_count(), 4);
    assert!(store.is_frozen());

    // 0 的出边邻居：1, 2
    let n0 = store.out_neighbors_all(0);
    let dsts: HashSet<VertexId> = n0.iter().map(|t| t.dst).collect();
    assert_eq!(dsts, HashSet::from([1, 2]));

    // 2 的入边邻居：0, 1
    let in2 = store.in_neighbors_all(2);
    let srcs: HashSet<VertexId> = in2.iter().map(|t| t.dst).collect();
    assert_eq!(srcs, HashSet::from([0, 1]));
}

#[test]
fn test_csr_neighbor_slice_after_freeze() {
    let mut store = GraphStore::new();
    store.add_vertex(0, "A");
    store.add_vertex(1, "B");
    store.add_vertex(2, "C");
    store.add_edge(0, 1, "e1");
    store.add_edge(0, 2, "e2");
    store.freeze();

    // CSR 切片应返回正确的邻居
    let slice: &[EdgeTarget] = store.out_neighbors(0);
    assert_eq!(slice.len(), 2);
    let dsts: Vec<VertexId> = slice.iter().map(|t| t.dst).collect();
    assert!(dsts.contains(&1));
    assert!(dsts.contains(&2));
}

#[test]
fn test_csr_out_degree() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (0, 2, ""),
        (0, 3, ""),
        (1, 2, ""),
    ];
    let store = GraphStore::build_from_edges(&edges);

    assert_eq!(store.out_degree(0), 3);
    assert_eq!(store.out_degree(1), 1);
    assert_eq!(store.out_degree(2), 0);
    assert_eq!(store.in_degree(2), 2);
}

// ========================================================================
// delta 增量区 + compact
// ========================================================================

#[test]
fn test_delta_add_after_freeze() {
    let mut store = GraphStore::new();
    store.add_vertex(0, "");
    store.add_vertex(1, "");
    store.add_vertex(2, "");
    store.add_edge(0, 1, "a");
    store.freeze();

    // freeze 后加边 → delta 区
    store.add_edge(1, 2, "b");

    // CSR 切片不包含 delta
    let csr_slice = store.out_neighbors(1);
    assert_eq!(csr_slice.len(), 0);

    // 全量查询包含 delta
    let all = store.out_neighbors_all(1);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].dst, 2);
}

#[test]
fn test_compact_merges_delta() {
    let mut store = GraphStore::new();
    for i in 0..5 {
        store.add_vertex(i, "");
    }
    store.add_edge(0, 1, "");
    store.add_edge(1, 2, "");
    store.freeze();

    // delta 区加边
    store.add_edge(2, 3, "");
    store.add_edge(3, 4, "");

    assert_eq!(store.stats().delta_out_count, 2);

    // compact 后 delta 合并到 CSR
    store.compact();

    assert_eq!(store.stats().delta_out_count, 0);

    // CSR 切片现在包含原 delta 的边
    let slice = store.out_neighbors(2);
    assert_eq!(slice.len(), 1);
    assert_eq!(slice[0].dst, 3);
}

#[test]
fn test_soft_delete_and_compact() {
    let mut store = GraphStore::new();
    for i in 0..4 {
        store.add_vertex(i, "");
    }
    let e1 = store.add_edge(0, 1, "");
    let _e2 = store.add_edge(0, 2, "");
    store.freeze();

    assert_eq!(store.out_degree(0), 2);

    // 软删除 e1
    store.remove_edge(e1);
    assert_eq!(store.out_degree(0), 1);

    // CSR 切片仍然有 2 条（墓碑在过滤层排除）
    let slice = store.out_neighbors(0);
    assert_eq!(slice.len(), 2);

    // 全量查询排除墓碑
    let all = store.out_neighbors_all(0);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].dst, 2);

    // compact 物理删除墓碑
    store.compact();
    let slice = store.out_neighbors(0);
    assert_eq!(slice.len(), 1);
}

// ========================================================================
// K-hop 遍历
// ========================================================================

#[test]
fn test_k_hop_1hop() {
    // 链式图：0→1→2→3→4
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (1, 2, ""),
        (2, 3, ""),
        (3, 4, ""),
    ];
    let store = GraphStore::build_from_edges(&edges);

    let one_hop = store.k_hop(0, 1, None);
    assert_eq!(one_hop.len(), 1);
    assert!(one_hop.contains(&1));
}

#[test]
fn test_k_hop_multi_hop() {
    // 星型图：0 连到 1,2,3；1 连到 4,5
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (0, 2, ""),
        (0, 3, ""),
        (1, 4, ""),
        (1, 5, ""),
    ];
    let store = GraphStore::build_from_edges(&edges);

    // 2-hop 从 0 出发应到达 {1,2,3,4,5}
    let result = store.k_hop(0, 2, None);
    let reached: HashSet<VertexId> = result.into_iter().collect();
    assert_eq!(reached.len(), 5);
    assert!(reached.contains(&1));
    assert!(reached.contains(&2));
    assert!(reached.contains(&3));
    assert!(reached.contains(&4));
    assert!(reached.contains(&5));
}

#[test]
fn test_k_hop_edge_filter() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, "friend"),
        (0, 2, "colleague"),
        (1, 3, "friend"),
        (2, 3, "colleague"),
    ];
    let store = GraphStore::build_from_edges(&edges);

    // 只走 friend 边
    let result = store.k_hop(0, 3, Some("friend"));
    let reached: HashSet<VertexId> = result.into_iter().collect();
    assert!(reached.contains(&1));
    assert!(reached.contains(&3));
    assert!(!reached.contains(&2)); // 2 是 colleague 边到达的
}

#[test]
fn test_k_hop_filtered_predicates() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, "authored"),
        (1, 2, "cites"),
        (2, 3, "cites"),
    ];
    let store = GraphStore::build_from_edges(&edges);

    // 沿 [authored, cites] 路径
    let result = store.k_hop_filtered(0, &["authored", "cites"]);
    let reached: HashSet<VertexId> = result.into_iter().collect();
    assert!(reached.contains(&2)); // 0 -authored-> 1 -cites-> 2
}

// ========================================================================
// 最短路径
// ========================================================================

#[test]
fn test_shortest_path_direct() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (1, 2, ""),
        (2, 3, ""),
    ];
    let store = GraphStore::build_from_edges(&edges);

    let path = store.shortest_path(0, 3).unwrap();
    assert_eq!(path, vec![0, 1, 2, 3]);
}

#[test]
fn test_shortest_path_shortcut() {
    // 0→1→2→3 和 0→3（更短路径）
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (1, 2, ""),
        (2, 3, ""),
        (0, 3, ""),
    ];
    let store = GraphStore::build_from_edges(&edges);

    let path = store.shortest_path(0, 3).unwrap();
    assert_eq!(path, vec![0, 3]);
}

#[test]
fn test_shortest_path_no_path() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (2, 3, ""), // 两个不连通的分量
    ];
    let store = GraphStore::build_from_edges(&edges);

    assert!(store.shortest_path(0, 3).is_none());
}

#[test]
fn test_shortest_path_self() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![(0, 1, "")];
    let store = GraphStore::build_from_edges(&edges);

    let path = store.shortest_path(0, 0).unwrap();
    assert_eq!(path, vec![0]);
}

// ========================================================================
// 连通分量
// ========================================================================

#[test]
fn test_connected_components() {
    // 三个分量：{0,1,2}, {3,4}, {5}（5 是孤立顶点）
    let mut store = GraphStore::new();
    for i in 0..6 {
        store.add_vertex(i, "");
    }
    store.add_edge(0, 1, "");
    store.add_edge(1, 2, "");
    store.add_edge(3, 4, "");
    store.freeze();

    let components = store.connected_components();
    assert_eq!(components.len(), 3);

    // 找到最大的分量
    let mut sorted: Vec<_> = components.into_iter().map(|c| c.len()).collect();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(sorted, vec![3, 2, 1]);
}

#[test]
fn test_connected_components_single() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (1, 2, ""),
        (2, 3, ""),
        (3, 0, ""),
    ];
    let store = GraphStore::build_from_edges(&edges);

    let components = store.connected_components();
    assert_eq!(components.len(), 1);
    assert_eq!(components[0].len(), 4);
}

// ========================================================================
// PageRank
// ========================================================================

#[test]
fn test_pagerank_basic() {
    // 简单链式图：0→1→2
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (1, 2, ""),
    ];
    let store = GraphStore::build_from_edges(&edges);

    let ranks = store.pagerank(50, 0.85);

    assert_eq!(ranks.len(), 3);

    // PageRank 值之和应接近 1
    let sum: f64 = ranks.iter().map(|(_, r)| r).sum();
    assert!((sum - 1.0).abs() < 0.01, "PageRank 总和应接近 1.0, 实际: {sum}");

    // 值应按降序排列
    for i in 0..ranks.len() - 1 {
        assert!(ranks[i].1 >= ranks[i + 1].1, "PageRank 应按降序排列");
    }
}

#[test]
fn test_pagerrank_hub_node() {
    // 星型图：0 是 hub，连接到 1,2,3,4
    // 加上反向边：1,2,3,4 → 0
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, ""),
        (0, 2, ""),
        (0, 3, ""),
        (0, 4, ""),
        (1, 0, ""),
        (2, 0, ""),
        (3, 0, ""),
        (4, 0, ""),
    ];
    let store = GraphStore::build_from_edges(&edges);

    let ranks = store.pagerank(100, 0.85);

    // Hub 节点 0 应有最高的 PageRank
    let rank_map: std::collections::HashMap<VertexId, f64> = ranks.into_iter().collect();
    let r0 = rank_map[&0];
    for v in 1..=4 {
        assert!(
            r0 > rank_map[&(v as VertexId)],
            "Hub 节点 PageRank 应高于叶子节点"
        );
    }
}

// ========================================================================
// 持久化往返
// ========================================================================

#[test]
fn test_serialize_deserialize_roundtrip() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, "knows"),
        (0, 2, "knows"),
        (1, 2, "cites"),
        (2, 0, "refs"),
    ];
    let mut store = GraphStore::build_from_edges(&edges);
    store.add_vertex(0, "Person");
    store.add_vertex(1, "Person");
    store.add_vertex(2, "Paper");

    let data = store.serialize().unwrap();
    let loaded = GraphStore::deserialize(&data).unwrap();

    assert_eq!(loaded.vertex_count(), store.vertex_count());
    assert_eq!(loaded.edge_count(), store.edge_count());

    // 验证邻居一致性
    let orig_neighbors = store.out_neighbors_all(0);
    let loaded_neighbors = loaded.out_neighbors_all(0);
    assert_eq!(orig_neighbors.len(), loaded_neighbors.len());
}

#[test]
fn test_save_load_file() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, "a"),
        (1, 2, "b"),
        (2, 0, "c"),
    ];
    let mut store = GraphStore::build_from_edges(&edges);

    let tmp = std::env::temp_dir().join("pks_graph_store_test.pksg");
    store.save(&tmp).unwrap();
    let loaded = GraphStore::load(&tmp).unwrap();

    assert_eq!(loaded.vertex_count(), 3);
    assert_eq!(loaded.edge_count(), 3);

    // 验证遍历一致性
    let path = loaded.shortest_path(0, 2).unwrap();
    assert_eq!(path, vec![0, 1, 2]);

    // 清理
    let _ = std::fs::remove_file(&tmp);
}

// ========================================================================
// 大规模 CSR 构建（性能 + 正确性）
// ========================================================================

#[test]
fn test_build_large_graph() {
    // 构建一个环状图：0→1→2→...→N-1→0
    let n: VertexId = 10_000;
    let edges: Vec<(VertexId, VertexId, &str)> = (0..n)
        .map(|i| (i, (i + 1) % n, ""))
        .collect();

    let store = GraphStore::build_from_edges(&edges);

    assert_eq!(store.vertex_count(), n);
    assert_eq!(store.edge_count(), n);

    // 每个顶点应该恰好有 1 个出边
    for v in 0..n {
        assert_eq!(store.out_degree(v), 1, "顶点 {v} 的出度应为 1");
    }

    // 最短路径：0 → N/2 应该经过 N/2 条边
    let target = n / 2;
    let path = store.shortest_path(0, target).unwrap();
    assert_eq!(path.len(), (target + 1) as usize);
}

#[test]
fn test_k_hop_on_large_graph() {
    // 完全二叉树：节点 i 的子节点是 2i+1 和 2i+2
    let n = 1023; // 深度 10 的完全二叉树
    let edges: Vec<(VertexId, VertexId, &str)> = (0..n as VertexId)
        .flat_map(|i| {
            let left = 2 * i + 1;
            let right = 2 * i + 2;
            let mut e = Vec::new();
            if left < n as VertexId {
                e.push((i, left, ""));
            }
            if right < n as VertexId {
                e.push((i, right, ""));
            }
            e
        })
        .collect();

    let store = GraphStore::build_from_edges(&edges);

    // 从根 0 出发，3-hop 应到达深度 1-3 的所有节点
    let result = store.k_hop(0, 3, None);

    // 深度 1: 2 个节点, 深度 2: 4 个, 深度 3: 8 个 = 14 个
    assert_eq!(result.len(), 14);
}

// ========================================================================
// 边标签 & 顶点标签
// ========================================================================

#[test]
fn test_vertex_labels() {
    let mut store = GraphStore::new();
    let v0 = store.add_vertex(100, "Person");
    let _v1 = store.add_vertex(200, "Person");
    let v2 = store.add_vertex(300, "Paper");

    assert_eq!(store.vertex_label(v0), Some("Person"));
    assert_eq!(store.vertex_label(v2), Some("Paper"));

    // 按标签查找
    let persons = store.find_vertices_by_label("Person");
    assert_eq!(persons.len(), 2);

    let papers = store.find_vertices_by_label("Paper");
    assert_eq!(papers.len(), 1);
    assert_eq!(papers[0], v2);
}

#[test]
fn test_rowid_mapping() {
    let mut store = GraphStore::new();
    let v0 = store.add_vertex(42, "A");
    let v1 = store.add_vertex(99, "B");

    assert_eq!(store.vertex_id_by_rowid(42), Some(v0));
    assert_eq!(store.vertex_id_by_rowid(99), Some(v1));
    assert_eq!(store.rowid_by_vertex_id(v0), Some(42));
    assert_eq!(store.rowid_by_vertex_id(v1), Some(99));
}

#[test]
fn test_match_1hop() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, "knows"),
        (0, 2, "knows"),
        (1, 2, "cites"),
    ];
    let mut store = GraphStore::build_from_edges(&edges);
    store.add_vertex(0, "Person");
    store.add_vertex(1, "Person");
    store.add_vertex(2, "Paper");

    // 查找所有 Person -knows-> ? 的边
    let results = store.match_1hop(
        Some("Person"),
        Some("knows"),
        None,
        EdgeDir::Out,
    );
    assert_eq!(results.len(), 2); // 0→1, 0→2

    // 查找 Person -knows-> Person
    let results = store.match_1hop(
        Some("Person"),
        Some("knows"),
        Some("Person"),
        EdgeDir::Out,
    );
    assert_eq!(results.len(), 1); // 只有 0→1
}

#[test]
fn test_match_chain() {
    let edges: Vec<(VertexId, VertexId, &str)> = vec![
        (0, 1, "authored"),
        (1, 2, "cites"),
        (2, 3, "cites"),
    ];
    let store = GraphStore::build_from_edges(&edges);

    // MATCH (a)-[:authored]->(b)-[:cites]->(c)
    let paths = store.match_chain(&["authored", "cites"], &[]);
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0], vec![0, 1, 2]);

    // MATCH (a)-[:authored]->(b)-[:cites]->(c)-[:cites]->(d)
    let paths = store.match_chain(&["authored", "cites", "cites"], &[]);
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0], vec![0, 1, 2, 3]);
}

// ========================================================================
// 属性存储
// ========================================================================

#[test]
fn test_vertex_properties() {
    use crate::storage::columnar_store::ColumnValue;

    let mut store = GraphStore::new();
    let v0 = store.add_vertex(0, "Person");

    store.set_vertex_property(v0, "name", ColumnValue::Str("张三".to_string()));
    store.set_vertex_property(v0, "age", ColumnValue::I32(30));

    assert_eq!(
        store.vertex_property(v0, "name"),
        Some(&ColumnValue::Str("张三".to_string()))
    );
    assert_eq!(
        store.vertex_property(v0, "age"),
        Some(&ColumnValue::I32(30))
    );
    assert_eq!(store.vertex_property(v0, "nonexistent"), None);
}
