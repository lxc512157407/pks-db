//! graph_rag::community 模块测试
//!
//! 测试社区发现算法：
//! - 简化Louvain算法
//! - 社区检测功能
//! - 模块度计算
//! - 边界情况处理

use super::community::*;
use super::super::super::kg_reasoner::{KnowledgeGraph, Triple};
use std::collections::HashMap;

#[test]
fn test_community_creation() {
    let community = Community {
        id: 0,
        members: vec!["entity1".to_string(), "entity2".to_string()],
        modularity: 0.85,
        summary_entity: "entity1".to_string(),
    };

    assert_eq!(community.id, 0);
    assert_eq!(community.members.len(), 2);
    assert_eq!(community.modularity, 0.85);
    assert_eq!(community.summary_entity, "entity1");
}

#[test]
fn test_community_serialization() {
    let community = Community {
        id: 1,
        members: vec!["alice".to_string(), "bob".to_string()],
        modularity: 0.92,
        summary_entity: "alice".to_string(),
    };

    let json = serde_json::to_string(&community).unwrap();
    let deserialized: Community = serde_json::from_str(&json).unwrap();

    assert_eq!(deserialized.id, community.id);
    assert_eq!(deserialized.members, community.members);
    assert_eq!(deserialized.modularity, community.modularity);
}

#[test]
fn test_detect_communities_empty_graph() {
    let kg = KnowledgeGraph::new();
    let communities = detect_communities(&kg);

    assert_eq!(communities.len(), 0);
}

#[test]
fn test_detect_communities_single_node() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple {
        subject: "Alice".to_string(),
        predicate: "knows".to_string(),
        object: "Alice".to_string(), // 自环
    });

    let communities = detect_communities(&kg);

    assert_eq!(communities.len(), 1);
    assert_eq!(communities[0].members.len(), 1);
}

#[test]
fn test_detect_communities_disconnected_nodes() {
    let mut kg = KnowledgeGraph::new();

    // 添加几个无连接的节点
    kg.add_triple(Triple {
        subject: "Alice".to_string(),
        predicate: "type".to_string(),
        object: "Person".to_string(),
    });

    kg.add_triple(Triple {
        subject: "Bob".to_string(),
        predicate: "type".to_string(),
        object: "Person".to_string(),
    });

    let communities = detect_communities(&kg);

    // 无连接的节点应该各自形成独立社区
    assert!(communities.len() >= 1);
}

#[test]
fn test_detect_communities_simple_connected_graph() {
    let mut kg = KnowledgeGraph::new();

    // 创建简单连接图: Alice -> Bob -> Charlie
    kg.add_triple(Triple {
        subject: "Alice".to_string(),
        predicate: "knows".to_string(),
        object: "Bob".to_string(),
    });

    kg.add_triple(Triple {
        subject: "Bob".to_string(),
        predicate: "knows".to_string(),
        object: "Charlie".to_string(),
    });

    let communities = detect_communities(&kg);

    assert!(communities.len() >= 1);

    // 检查所有实体都被分配到社区
    let all_members: Vec<String> = communities
        .iter()
        .flat_map(|c| c.members.clone())
        .collect();

    assert!(all_members.contains(&"Alice".to_string()));
    assert!(all_members.contains(&"Bob".to_string()));
    assert!(all_members.contains(&"Charlie".to_string()));
}

#[test]
fn test_detect_communities_clique() {
    let mut kg = KnowledgeGraph::new();

    // 创建完全连接图: Alice, Bob, Charlie 互相连接
    let entities = vec!["Alice", "Bob", "Charlie"];

    for (i, entity1) in entities.iter().enumerate() {
        for entity2 in entities.iter().skip(i + 1) {
            kg.add_triple(Triple {
                subject: entity1.to_string(),
                predicate: "knows".to_string(),
                object: entity2.to_string(),
            });

            kg.add_triple(Triple {
                subject: entity2.to_string(),
                predicate: "knows".to_string(),
                object: entity1.to_string(),
            });
        }
    }

    let communities = detect_communities(&kg);

    // 完全连接图应该形成一个社区
    assert!(communities.len() >= 1);

    if communities.len() == 1 {
        assert_eq!(communities[0].members.len(), 3);
    }
}

#[test]
fn test_detect_communities_two_components() {
    let mut kg = KnowledgeGraph::new();

    // 组件1: Alice-Bob
    kg.add_triple(Triple {
        subject: "Alice".to_string(),
        predicate: "knows".to_string(),
        object: "Bob".to_string(),
    });

    // 组件2: Charlie-David
    kg.add_triple(Triple {
        subject: "Charlie".to_string(),
        predicate: "knows".to_string(),
        object: "David".to_string(),
    });

    let communities = detect_communities(&kg);

    // 两个分离的组件应该形成不同的社区
    assert!(communities.len() >= 1);

    let all_members: Vec<String> = communities
        .iter()
        .flat_map(|c| c.members.clone())
        .collect();

    assert!(all_members.contains(&"Alice".to_string()));
    assert!(all_members.contains(&"Bob".to_string()));
    assert!(all_members.contains(&"Charlie".to_string()));
    assert!(all_members.contains(&"David".to_string()));
}

#[test]
fn test_detect_communities_modularity_values() {
    let mut kg = KnowledgeGraph::new();

    // 创建一个简单社区
    kg.add_triple(Triple {
        subject: "Alice".to_string(),
        predicate: "knows".to_string(),
        object: "Bob".to_string(),
    });

    kg.add_triple(Triple {
        subject: "Bob".to_string(),
        predicate: "knows".to_string(),
        object: "Charlie".to_string(),
    });

    let communities = detect_communities(&kg);

    for community in &communities {
        // 模块度应该在合理范围内 [-1, 1]
        assert!(community.modularity >= -1.0);
        assert!(community.modularity <= 1.0);
    }
}

#[test]
fn test_detect_communities_summary_entity() {
    let mut kg = KnowledgeGraph::new();

    // 创建一个星形图: Central 连接到所有其他节点
    let central = "Central";
    let others = vec!["Node1", "Node2", "Node3"];

    for other in &others {
        kg.add_triple(Triple {
            subject: central.to_string(),
            predicate: "connects".to_string(),
            object: other.to_string(),
        });
    }

    let communities = detect_communities(&kg);

    if let Some(community) = communities.first() {
        // 摘要实体应该是连接数最多的实体之一
        assert!(!community.summary_entity.is_empty());
        assert!(community.members.contains(&community.summary_entity));
    }
}

#[test]
fn test_detect_communities_large_graph() {
    let mut kg = KnowledgeGraph::new();

    // 创建一个较大的图
    let entities: Vec<String> = (0..20).map(|i| format!("Entity{}", i)).collect();

    // 随机添加一些连接
    for i in 0..entities.len() {
        for j in (i + 1)..std::cmp::min(i + 4, entities.len()) {
            kg.add_triple(Triple {
                subject: entities[i].clone(),
                predicate: "connects".to_string(),
                object: entities[j].clone(),
            });
        }
    }

    let communities = detect_communities(&kg);

    // 应该能处理较大图而不崩溃
    assert!(communities.len() >= 1);

    // 所有实体都应该被分配到社区
    let all_members: Vec<String> = communities
        .iter()
        .flat_map(|c| c.members.clone())
        .collect();

    for entity in &entities {
        assert!(all_members.contains(entity));
    }
}

#[test]
fn test_community_sorting_by_size() {
    let mut kg = KnowledgeGraph::new();

    // 创建多个不同大小的社区
    kg.add_triple(Triple {
        subject: "A1".to_string(),
        predicate: "knows".to_string(),
        object: "A2".to_string(),
    });

    kg.add_triple(Triple {
        subject: "B1".to_string(),
        predicate: "knows".to_string(),
        object: "B2".to_string(),
    });

    kg.add_triple(Triple {
        subject: "B2".to_string(),
        predicate: "knows".to_string(),
        object: "B3".to_string(),
    });

    let communities = detect_communities(&kg);

    // 社区应该按成员数量降序排序
    for i in 0..communities.len().saturating_sub(1) {
        assert!(communities[i].members.len() >= communities[i + 1].members.len());
    }
}

#[test]
fn test_community_id_renumbering() {
    let mut kg = KnowledgeGraph::new();

    kg.add_triple(Triple {
        subject: "A".to_string(),
        predicate: "knows".to_string(),
        object: "B".to_string(),
    });

    kg.add_triple(Triple {
        subject: "C".to_string(),
        predicate: "knows".to_string(),
        object: "D".to_string(),
    });

    let communities = detect_communities(&kg);

    // 社区ID应该是从0开始的连续整数
    for (i, community) in communities.iter().enumerate() {
        assert_eq!(community.id, i);
    }
}

#[test]
fn test_detect_communities_self_loops() {
    let mut kg = KnowledgeGraph::new();

    // 只有自环的图
    kg.add_triple(Triple {
        subject: "Alice".to_string(),
        predicate: "refers".to_string(),
        object: "Alice".to_string(),
    });

    kg.add_triple(Triple {
        subject: "Bob".to_string(),
        predicate: "refers".to_string(),
        object: "Bob".to_string(),
    });

    let communities = detect_communities(&kg);

    // 自环应该形成独立社区
    assert!(communities.len() >= 1);
}

#[test]
fn test_detect_communities_no_edges() {
    let mut kg = KnowledgeGraph::new();

    // 添加实体但没有连接
    kg.add_triple(Triple {
        subject: "Alice".to_string(),
        predicate: "type".to_string(),
        object: "Person".to_string(),
    });

    kg.add_triple(Triple {
        subject: "Bob".to_string(),
        predicate: "type".to_string(),
        object: "Person".to_string(),
    });

    let communities = detect_communities(&kg);

    // 没有边的图，每个实体形成独立社区
    assert!(communities.len() >= 1);
}
