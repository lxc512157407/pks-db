//! KgManager 专项覆盖测试（铁律 16/17）
//!
//! 覆盖 src/storage/kg_reasoner/manager.rs 全部 public API：
//! - new / Default
//! - get_or_create（首次创建 / 已存在返回）
//! - get / get_mut（存在 / 不存在）
//! - list（空 / 多图 / 排序无关）
//! - export_all_triples（空 / 单图多三元组 / 多图）
//! - import_triples（空图导入 / 已有图追加 / 创建新图）

use crate::storage::kg_reasoner::{KgManager, Triple};

/// 构造辅助三元组
fn t(s: &str, p: &str, o: &str) -> Triple {
    Triple::new(s, p, o)
}

// ═══════════════════════════════════════════════════════════════
// new / Default
// ═══════════════════════════════════════════════════════════════

/// new 创建空管理器，list 返回空
#[test]
fn new_creates_empty_manager() {
    let mgr = KgManager::new();
    assert!(mgr.list().is_empty(), "新建管理器应无图谱");
}

/// Default 等价于 new
#[test]
fn default_equals_new() {
    let d = KgManager::default();
    let n = KgManager::new();
    assert_eq!(d.list().len(), n.list().len());
}

// ═══════════════════════════════════════════════════════════════
// get_or_create
// ═══════════════════════════════════════════════════════════════

/// 首次 get_or_create 创建新图
#[test]
fn get_or_create_creates_new_graph() {
    let mut mgr = KgManager::new();
    let g = mgr.get_or_create("graph1");
    // 新创建的图应该是空的（all_triples 返回空）
    assert!(g.all_triples().is_empty(), "新图应为空");
}

/// 再次 get_or_create 同名返回同一图（已有数据保留）
#[test]
fn get_or_create_returns_existing_graph() {
    let mut mgr = KgManager::new();
    {
        let mut g = mgr.get_or_create("g");
        g.add_triple(t("a", "b", "c"));
    }
    // 再次获取应保留数据
    let g2 = mgr.get_or_create("g");
    assert_eq!(g2.all_triples().len(), 1, "已有图应保留三元组");
}

// ═══════════════════════════════════════════════════════════════
// get / get_mut
// ═══════════════════════════════════════════════════════════════

/// get 对不存在的图返回 None
#[test]
fn get_returns_none_for_missing() {
    let mgr = KgManager::new();
    assert!(mgr.get("nope").is_none());
}

/// get 对存在的图返回 Some
#[test]
fn get_returns_some_for_existing() {
    let mut mgr = KgManager::new();
    mgr.get_or_create("exists");
    assert!(mgr.get("exists").is_some());
}

/// get_mut 对不存在的图返回 None
#[test]
fn get_mut_returns_none_for_missing() {
    let mut mgr = KgManager::new();
    assert!(mgr.get_mut("nope").is_none());
}

/// get_mut 允许修改图
#[test]
fn get_mut_allows_modification() {
    let mut mgr = KgManager::new();
    mgr.get_or_create("g");
    if let Some(mut g) = mgr.get_mut("g") {
        g.add_triple(t("s", "p", "o"));
    }
    assert_eq!(
        mgr.get("g").unwrap().all_triples().len(),
        1,
        "get_mut 修改应生效"
    );
}

// ═══════════════════════════════════════════════════════════════
// list
// ═══════════════════════════════════════════════════════════════

/// list 返回所有图名
#[test]
fn list_returns_all_graph_names() {
    let mut mgr = KgManager::new();
    mgr.get_or_create("a");
    mgr.get_or_create("b");
    mgr.get_or_create("c");
    let names = mgr.list();
    assert_eq!(names.len(), 3, "应有 3 个图");
    // 不假设顺序（HashMap）
    let name_set: std::collections::HashSet<&str> = names.into_iter().collect();
    assert!(name_set.contains("a"));
    assert!(name_set.contains("b"));
    assert!(name_set.contains("c"));
}

// ═══════════════════════════════════════════════════════════════
// export_all_triples
// ═══════════════════════════════════════════════════════════════

/// 空管理器导出空列表
#[test]
fn export_all_triples_empty_for_empty_manager() {
    let mgr = KgManager::new();
    let exported = mgr.export_all_triples();
    assert!(exported.is_empty());
}

/// 单图多三元组导出
#[test]
fn export_all_triples_single_graph() {
    let mut mgr = KgManager::new();
    mgr.import_triples("g1", &[t("a", "b", "c"), t("d", "e", "f")]);
    let exported = mgr.export_all_triples();
    assert_eq!(exported.len(), 1, "应有 1 个图");
    assert_eq!(exported[0].0, "g1");
    assert_eq!(exported[0].1.len(), 2, "应有 2 个三元组");
}

/// 多图导出
#[test]
fn export_all_triples_multiple_graphs() {
    let mut mgr = KgManager::new();
    mgr.import_triples("g1", &[t("a", "b", "c")]);
    mgr.import_triples("g2", &[t("x", "y", "z"), t("p", "q", "r")]);
    let exported = mgr.export_all_triples();
    assert_eq!(exported.len(), 2, "应有 2 个图");
    // 各图三元组数对应
    let total_triples: usize = exported.iter().map(|(_, ts)| ts.len()).sum();
    assert_eq!(total_triples, 3, "总三元组应为 3");
}

// ═══════════════════════════════════════════════════════════════
// import_triples
// ═══════════════════════════════════════════════════════════════

/// 向空管理器导入创建新图
#[test]
fn import_triples_creates_new_graph() {
    let mut mgr = KgManager::new();
    mgr.import_triples("new", &[t("s", "p", "o")]);
    assert_eq!(mgr.get("new").unwrap().all_triples().len(), 1);
}

/// 向已有图追加三元组
#[test]
fn import_triples_appends_to_existing() {
    let mut mgr = KgManager::new();
    mgr.import_triples("g", &[t("a", "b", "c")]);
    mgr.import_triples("g", &[t("d", "e", "f"), t("g", "h", "i")]);
    assert_eq!(
        mgr.get("g").unwrap().all_triples().len(),
        3,
        "追加后应有 3 个三元组"
    );
}

/// 导入空三元组切片不报错
#[test]
fn import_triples_empty_slice_no_error() {
    let mut mgr = KgManager::new();
    mgr.import_triples("g", &[]);
    // 图被创建但无三元组
    assert!(mgr.get("g").is_some());
    assert!(mgr.get("g").unwrap().all_triples().is_empty());
}

// ═══════════════════════════════════════════════════════════════
// 往返一致性：import → export
// ═══════════════════════════════════════════════════════════════

/// import 后 export 应保持数据一致
#[test]
fn import_then_export_roundtrip() {
    let mut mgr = KgManager::new();
    let original = vec![
        t("alice", "knows", "bob"),
        t("bob", "knows", "carol"),
        t("carol", "likes", "alice"),
    ];
    mgr.import_triples("social", &original);

    let exported = mgr.export_all_triples();
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].0, "social");
    assert_eq!(exported[0].1.len(), original.len());

    // 验证三元组内容（顺序可能不同，用 HashSet 比对）
    let orig_set: std::collections::HashSet<_> = original.iter().collect();
    let exp_set: std::collections::HashSet<_> = exported[0].1.iter().collect();
    assert_eq!(orig_set, exp_set, "导入导出三元组集合应一致");
}
