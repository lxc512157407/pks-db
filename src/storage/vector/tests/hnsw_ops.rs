//! HNSW 插入/搜索/删除及 DABS 自适应搜索测试模块
//!
//! 覆盖 HNSW 索引基础操作、VectorStore 高层接口、DABS 距离自适应搜索。

use super::{make_test_index, random_vector, SimpleRng, VectorStore};

#[test]
fn test_hnsw_insert_and_search() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0, 0.0]);
    idx.insert(3, vec![0.0, 0.0, 1.0]);
    idx.insert(4, vec![1.0, 1.0, 0.0]);
    idx.insert(5, vec![0.0, 1.0, 1.0]);
    assert_eq!(idx.len(), 5);
    let r = idx.search(&[1.0, 0.0, 0.0], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}

#[test]
fn test_hnsw_large_dataset() {
    let mut idx = make_test_index(4);
    let mut rng = SimpleRng::new();
    for i in 0..200u64 {
        let v: Vec<f32> = (0..4).map(|_| rng.next_f64() as f32).collect();
        idx.insert(i, v);
    }
    assert_eq!(idx.len(), 200);
    let r = idx.search(&[0.5, 0.5, 0.5, 0.5], 10);
    assert_eq!(r.len(), 10);
}

#[test]
fn test_hnsw_remove() {
    let mut idx = make_test_index(2);
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);
    idx.insert(3, vec![1.0, 1.0]);
    assert!(idx.remove(2));
    assert!(!idx.remove(999));
    assert_eq!(idx.len(), 2);
    let r = idx.search(&[1.0, 0.0], 2);
    assert!(r.iter().all(|(id, _)| *id != 2));
}

#[test]
fn test_hnsw_empty_search() {
    let idx = make_test_index(3);
    assert!(idx.search(&[1.0, 0.0, 0.0], 5).is_empty());
}

#[test]
fn test_vector_store() {
    let mut s = VectorStore::new(3);
    s.insert(1, vec![1.0, 0.0, 0.0], Some(r#"{"name":"doc A"}"#.into()));
    s.insert(2, vec![0.0, 1.0, 0.0], Some(r#"{"name":"doc B"}"#.into()));
    s.insert(3, vec![0.5, 0.5, 0.0], None);
    assert_eq!(s.len(), 3);
    assert!(s.get_metadata(1).is_some());
    let r = s.search(&[0.5, 0.5, 0.0], 2);
    assert_eq!(r.len(), 2);
}

#[test]
fn test_recall_accuracy() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.9, 0.1, 0.0]);
    idx.insert(3, vec![0.0, 1.0, 0.0]);
    idx.insert(4, vec![0.0, 0.0, 1.0]);
    let r = idx.search(&[1.0, 0.0, 0.0], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}

#[test]
fn test_search_dabs_basic() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.9, 0.1, 0.0]);
    idx.insert(3, vec![0.0, 1.0, 0.0]);
    idx.insert(4, vec![0.0, 0.0, 1.0]);
    idx.insert(5, vec![0.8, 0.2, 0.0]);
    let r = idx.search_dabs(&[1.0, 0.0, 0.0], 3);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1, "DABS 应找到最近的向量");
}

#[test]
fn test_search_dabs_filtered() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.9, 0.1, 0.0]);
    idx.insert(3, vec![0.0, 1.0, 0.0]);
    idx.insert(4, vec![0.8, 0.2, 0.0]);
    let r = idx.search_dabs_filtered(&[1.0, 0.0, 0.0], 2, |id| id != 3);
    assert!(
        r.iter().all(|(id, _)| *id != 3),
        "DABS filtered 应排除 id=3"
    );
    assert!(!r.is_empty());
}

#[test]
fn test_search_adaptive_through_store() {
    let mut s = VectorStore::new(3);
    s.insert(1, vec![1.0, 0.0, 0.0], None);
    s.insert(2, vec![0.9, 0.1, 0.0], None);
    s.insert(3, vec![0.0, 1.0, 0.0], None);
    s.insert(4, vec![0.0, 0.0, 1.0], None);
    let r = s.search_adaptive(&[1.0, 0.0, 0.0], 2);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].id, 1);
}

#[test]
fn test_search_adaptive_filtered_through_store() {
    let mut s = VectorStore::new(3);
    s.insert(1, vec![1.0, 0.0, 0.0], Some(r#"{"tag":"a"}"#.into()));
    s.insert(2, vec![0.9, 0.1, 0.0], Some(r#"{"tag":"b"}"#.into()));
    s.insert(3, vec![0.0, 1.0, 0.0], Some(r#"{"tag":"a"}"#.into()));
    let r = s.search_adaptive_filtered(&[1.0, 0.0, 0.0], 2, |_id, meta| {
        let s = std::str::from_utf8(meta).unwrap_or("");
        s.contains("\"tag\":\"a\"")
    });
    assert!(r.iter().all(|r| r.id != 2), "应只返回 tag=a 的结果");
}
