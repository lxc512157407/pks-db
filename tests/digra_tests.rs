//! DIGRA 动态图索引集成测试（铁律 16 合规：从 src/ 迁移至 tests/）
//!
//! 覆盖 GNN-RAG 检索器、D-RAG 可微检索器、DIGRA 范围过滤索引三类组件的对外行为。

use pks_db::storage::vector::graph_gnn_rag::differentiable::DifferentiableRetriever;
use pks_db::storage::vector::graph_gnn_rag::retriever::{GnnRagRetriever, GraphEdge, GraphNode};
// DigraIndex/RangeFilter 通过 graph_gnn_rag 顶层 re-export 暴露（digra 本身是私有 mod）
use pks_db::storage::vector::graph_gnn_rag::{DigraIndex, RangeFilter};

/// 验证 GNN-RAG 检索器：构建小图 → 消息传递 → 查询应返回非空结果
#[test]
fn gnn_rag_retriever_basic() {
    // Arrange — 构造 3 节点 2 边的小图
    let mut retriever = GnnRagRetriever::new(2);
    retriever.add_node(GraphNode {
        id: 1,
        embedding: vec![1.0, 0.0, 0.0],
        label: "A".into(),
    });
    retriever.add_node(GraphNode {
        id: 2,
        embedding: vec![0.9, 0.1, 0.0],
        label: "B".into(),
    });
    retriever.add_node(GraphNode {
        id: 3,
        embedding: vec![0.0, 0.0, 1.0],
        label: "C".into(),
    });
    retriever.add_edge(GraphEdge {
        source: 1,
        target: 2,
        relation: "related".into(),
        weight: 1.0,
    });
    retriever.add_edge(GraphEdge {
        source: 2,
        target: 3,
        relation: "related".into(),
        weight: 0.5,
    });

    // Act — 运行 GNN 消息传递并执行查询
    retriever.run_gnn();
    let query = vec![1.0, 0.0, 0.0];
    let results = retriever.retrieve(&query, 2);

    // Assert — 检索结果非空
    assert!(!results.is_empty(), "GNN-RAG 检索应返回非空结果");
}

/// 验证 D-RAG 可微检索器：Gumbel-Softmax 采样维度正确，权重更新不 panic
#[test]
fn differentiable_retriever_gumbel_softmax() {
    // Arrange — 5 个文档的可微检索器
    let mut dr = DifferentiableRetriever::new(5);
    let scores = vec![0.9, 0.7, 0.3, 0.1, 0.5];

    // Act — 采样 + 梯度更新
    let probs = dr.gumbel_softmax_sample(&scores);
    let labels = vec![1.0, 0.8, 0.0, 0.0, 0.3];
    dr.update(&probs, &labels);

    // Assert — 概率向量长度等于文档数
    assert_eq!(probs.len(), 5, "Gumbel-Softmax 输出维度应等于文档数");
}

/// 验证 DIGRA 动态图索引：插入 3 节点后范围过滤应只返回落在区间内的节点
#[test]
fn digra_index_range_search() {
    // Arrange — 构造 3 节点索引：值分别为 10、20、30
    let mut index = DigraIndex::new();
    index.insert(1, 10.0, &[2, 3]);
    index.insert(2, 20.0, &[1]);
    index.insert(3, 30.0, &[1]);

    // Act — 查询值域 [15, 25]
    let results = index.range_search(&RangeFilter {
        field: "value".into(),
        low: 15.0,
        high: 25.0,
    });

    // Assert — 只有节点 2 落在区间内
    assert_eq!(results.len(), 1, "[15,25] 区间内应只有 1 个节点");
    assert!(
        results.contains(&2),
        "节点 2 (值=20) 应在结果中，实际: {:?}",
        results
    );
}
