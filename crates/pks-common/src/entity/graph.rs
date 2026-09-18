/// 关系图 — 邻接表 + 按需 BFS（实例级，替代原全局 RELATION_GRAPH）
///
/// 为什么用邻接表 + BFS 而非 Floyd-Warshall：
/// - 稀疏图：每张表通常关联 1-3 张其他表 → O(E) 而非 O(V²)
/// - 新增表 O(1)（加边），而非 O(V³)（重建矩阵）
/// - 每次查询 BFS 为 O(V+E)，典型 V=5-50, E=10-30 → <1μs
/// - BFS 结果缓存在 plan cache 中 → 重复查询 O(1)
///
/// v0.6 变更（Plan 4 P4.R1 收尾）：
/// - 删除全局 `pub static RELATION_GRAPH`
/// - `RelationGraph::new()` 改为 pub，调用方负责持有实例
/// - `find_join_path` / `find_join_paths` 改为接收 `&RelationGraph` 参数
use std::collections::HashMap;

use crate::entity::entity_def::EntityDef;
use crate::entity::relation::RelationDef;

/// 关系图中的一条有向边
#[derive(Debug, Clone, PartialEq)]
pub struct RelationEdge {
    pub target_table: String,
    pub source_key: String,
    pub target_key: String,
}

/// JOIN 路径中的一跳
#[derive(Debug, Clone)]
pub struct JoinHop {
    pub table: String,
    pub source_key: String,
    pub target_key: String,
}

/// 有向邻接表。每张表映射到其出边。
///
/// 由 PksDb / DsqpExecutor 持有 `Arc<RelationGraph>` 实例（Plan 4 P4.R1）。
#[derive(Debug, Default)]
pub struct RelationGraph {
    /// table_name → 出边列表
    pub adjacency: parking_lot::RwLock<HashMap<String, Vec<RelationEdge>>>,
    /// table_name → 关系声明原件（§3.3 反向边推断的唯一事实源）。
    /// adjacency 里的正向/反向边结构上不可区分，重注册/删除时无法只清其一，
    /// 必须以声明原件全量重建（注册顺序无关性依赖于此）。
    relations_raw: parking_lot::RwLock<HashMap<String, Vec<RelationDef>>>,
}

impl RelationGraph {
    /// 创建空关系图。pub 以便上层实例化（替代原 Lazy 全局变量）。
    pub fn new() -> Self {
        Self {
            adjacency: parking_lot::RwLock::new(HashMap::new()),
            relations_raw: parking_lot::RwLock::new(HashMap::new()),
        }
    }

    /// 以 relations_raw 为事实源重建 table 的邻接 entry：
    /// 正向边（本表声明）+ 反向边（所有其他表声明指向本表，keys 互换），去重。
    fn rebuild_entry(
        &self,
        adj: &mut HashMap<String, Vec<RelationEdge>>,
        table: &str,
    ) {
        let raw = self.relations_raw.read();
        let mut edges: Vec<RelationEdge> = raw
            .get(table)
            .map(|rels| {
                rels.iter()
                    .map(|r| RelationEdge {
                        target_table: r.target_table.clone(),
                        source_key: r.key.clone(),
                        target_key: r.target_key.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (src, rels) in raw.iter() {
            for r in rels {
                // 自环（表指向自己）同样按 §3.3 生成反向自边（与旧实现的
                // entry 推导一致：正向 1 条 + 反向自边 1 条）。
                if r.target_table == table {
                    let back = RelationEdge {
                        target_table: src.clone(),
                        source_key: r.target_key.clone(),
                        target_key: r.key.clone(),
                    };
                    if !edges.contains(&back) {
                        edges.push(back);
                    }
                }
            }
        }
        adj.insert(table.to_string(), edges);
    }

    /// 注册表的所有出边
    pub(super) fn register_entity(&self, def: &EntityDef) {
        // 先落关系声明原件，再全量重建本表 + 被指向表的 entry。
        // 旧实现 adj.insert 直接覆盖：若被指向表先注册（其反向边由指向方
        // 写入），后被指向方注册时正向空边把反向边覆盖丢失（prop_register_
        // preserves_structure 抓到的注册序依赖 bug），改全量重建后与序无关。
        self.relations_raw.write().insert(
            def.table_name.clone(),
            def.relations.values().cloned().collect(),
        );
        let mut adj = self.adjacency.write();
        self.rebuild_entry(&mut adj, &def.table_name);
        for r in def.relations.values() {
            if r.target_table != def.table_name {
                self.rebuild_entry(&mut adj, &r.target_table);
            }
        }
    }

    /// 移除表节点及其关联边
    pub(super) fn remove_table(&self, table: &str) {
        self.relations_raw.write().remove(table);
        let mut adj = self.adjacency.write();
        adj.remove(table);
        // 剩余表全量重建：被删表声明的反向边贡献随事实源消失，
        // 直接指向被删表的边也在重建中被剔除。
        let tables: Vec<String> = adj.keys().cloned().collect();
        for t in tables {
            self.rebuild_entry(&mut adj, &t);
        }
    }

    /// 表改名（Plan52 ALTER TABLE RENAME）：
    /// relations_raw 是事实源——key 改名 + 所有 target_table 引用级联，
    /// adjacency 以 raw 全量重建（与 remove_table 同模式，序无关）。
    pub fn rename_table(&self, old: &str, new: &str) {
        let mut raw = self.relations_raw.write();
        if let Some(rels) = raw.remove(old) {
            raw.insert(new.to_string(), rels);
        }
        for rels in raw.values_mut() {
            for r in rels.iter_mut() {
                if r.target_table == old {
                    r.target_table = new.to_string();
                }
            }
        }
        drop(raw);
        let mut adj = self.adjacency.write();
        adj.remove(old);
        let tables: Vec<String> = adj.keys().cloned().collect();
        for t in &tables {
            self.rebuild_entry(&mut adj, t);
        }
        // renamed-in 表自身无其他表时（单表库），new 的 entry 也要建（如自环声明）
        if tables.is_empty() {
            self.rebuild_entry(&mut adj, new);
        }
    }

    /// 列是否被任一关系声明引用（本表 key / 指向本表的 target_key）。
    /// RENAME COLUMN 前检查：被引用的列改名会断 JOIN 路径，拒绝。
    pub fn is_column_referenced(&self, table: &str, column: &str) -> bool {
        let raw = self.relations_raw.read();
        if let Some(rels) = raw.get(table) {
            if rels.iter().any(|r| r.key == column) {
                return true;
            }
        }
        raw.values().any(|rels| {
            rels.iter()
                .any(|r| r.target_table == table && r.target_key == column)
        })
    }

    /// 清空所有边
    pub(super) fn clear(&self) {
        self.adjacency.write().clear();
        self.relations_raw.write().clear();
    }

    /// 从持久化文件加载实体时，恢复其所有出边（供 entity_persist.rs 调用）。
    pub fn load_entity(&self, def: &EntityDef) {
        self.register_entity(def);
    }

    /// 展开邻居边：遍历 edges，构建新路径，按 via_key 优先级分类。
    /// current_path 为 None 时表示初始展开（创建单跳路径），否则追加到已有路径。
    /// 命中 target 且 via_key 完全匹配时直接返回；否则将路径加入 queue。
    ///
    /// 编排逻辑（满足铁律 3）：路径构造委托给 `append_hop`，命中/分流判定
    /// 委托给 `classify_path`，入队委托给 `enqueue_paths`，本函数仅做循环与短路。
    fn expand_neighbors(
        edges: &[RelationEdge],
        current_path: Option<&[JoinHop]>,
        target: &str,
        via_key: Option<&str>,
        visited: &mut std::collections::HashSet<String>,
        queue: &mut std::collections::VecDeque<Vec<JoinHop>>,
    ) -> Option<Vec<JoinHop>> {
        let mut preferred = Vec::new();
        let mut others = Vec::new();
        for e in edges {
            // 已有路径且目标表已访问 → 跳过防环。
            if current_path.is_some() && visited.contains(&e.target_table) {
                continue;
            }
            let new_path = append_hop(current_path, e);
            // 按 (是否命中 target, via_key 匹配) 分流；命中且完全匹配则直接返回。
            if let Some(hit) =
                classify_path(&new_path, e, target, via_key, &mut preferred, &mut others)
            {
                return Some(hit);
            }
        }
        enqueue_paths(preferred, true, visited, queue);
        enqueue_paths(others, false, visited, queue);
        None
    }
}

/// 追加一跳到 current_path（None 时创建单跳路径）。
fn append_hop(current_path: Option<&[JoinHop]>, e: &RelationEdge) -> Vec<JoinHop> {
    let hop = JoinHop {
        table: e.target_table.clone(),
        source_key: e.source_key.clone(),
        target_key: e.target_key.clone(),
    };
    match current_path {
        Some(cp) => {
            let mut p = cp.to_vec();
            p.push(hop);
            p
        }
        None => vec![hop],
    }
}

/// 判定一条新路径的归属：命中 target 且 via_key 完全匹配 → 返回该路径（直接命中）；
/// 否则按 via_key 分流到 preferred/others。返回 Some 表示命中，None 表示继续。
fn classify_path(
    new_path: &[JoinHop],
    e: &RelationEdge,
    target: &str,
    via_key: Option<&str>,
    preferred: &mut Vec<Vec<JoinHop>>,
    others: &mut Vec<Vec<JoinHop>>,
) -> Option<Vec<JoinHop>> {
    // 命中目标表。
    if e.target_table == target {
        if let Some(vk) = via_key {
            if e.source_key == vk {
                return Some(new_path.to_vec());
            }
            preferred.push(new_path.to_vec());
            return None;
        }
        return Some(new_path.to_vec());
    }
    // 非命中：按 via_key 分流到优先或普通队列。
    match via_key {
        Some(vk) if e.source_key == vk => preferred.push(new_path.to_vec()),
        _ => others.push(new_path.to_vec()),
    }
    None
}

/// 将路径批量入队，可选强制标记 visited（preferred 总是入队，others 需去重）。
fn enqueue_paths(
    paths: Vec<Vec<JoinHop>>,
    force: bool,
    visited: &mut std::collections::HashSet<String>,
    queue: &mut std::collections::VecDeque<Vec<JoinHop>>,
) {
    for p in paths {
        // 路径非空已在入队处校验（至少含一跳），get_last() 双保险消除 expect 警告
        if let Some(dest_node) = p.last() {
            let dest = dest_node.table.clone();
            if force || !visited.contains(&dest) {
                visited.insert(dest);
                queue.push_back(p);
            }
        }
    }
}

impl RelationGraph {
    /// BFS 查找从 source 到 target 的最短 JOIN 路径。
    /// via: 可选消歧映射 { table_name → join_key }，多条边可达时优先匹配 via 指定的 key。
    /// 返回有序的 (table, join_key, target_key) 列表，不可达返回 None。
    fn find_path(
        &self,
        source: &str,
        target: &str,
        via: Option<&HashMap<String, String>>,
    ) -> Option<Vec<JoinHop>> {
        if source == target {
            return Some(vec![]);
        }
        let adj = self.adjacency.read();
        let mut visited = std::collections::HashSet::new();
        visited.insert(source.to_string());
        let mut queue = std::collections::VecDeque::new();
        // 初始展开：从 source 出发
        if let Some(edges) = adj.get(source) {
            let via_key = via.and_then(|v| v.get(source)).map(|s| s.as_str());
            if let Some(found) =
                Self::expand_neighbors(edges, None, target, via_key, &mut visited, &mut queue)
            {
                return Some(found);
            }
        }
        // BFS 循环展开
        while let Some(path) = queue.pop_front() {
            // 路径非空已在入队处校验（enqueue_paths 只入队非空路径），get_last() 双保险
            let Some(last_table) = path.last().map(|hop| &hop.table) else {
                continue;
            };
            // Bug修复：via 消歧 fallback。
            // 当 via 指定的 key 不匹配但路径已到达 target 时，classify_path 会把该路径
            // 放入 preferred 队列而非立即返回。此处补上 fallback：若出队的路径已到达 target，
            // 直接返回。保证 via 只是优先级提示，不会因为 key 不存在而丢弃可达路径。
            // via 完全匹配的路径仍在 expand_neighbors 中立即返回（更高优先级），此处仅兜底。
            if last_table == target {
                return Some(path);
            }
            if let Some(edges) = adj.get(last_table) {
                let via_key = via
                    .and_then(|v| v.get(last_table.as_str()))
                    .map(|s| s.as_str());
                if let Some(found) = Self::expand_neighbors(
                    edges,
                    Some(&path),
                    target,
                    via_key,
                    &mut visited,
                    &mut queue,
                ) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// 查找从 source 到多个 target 的 JOIN 路径。
    fn find_paths(
        &self,
        source: &str,
        targets: &[String],
        via: Option<&HashMap<String, String>>,
    ) -> HashMap<String, Vec<JoinHop>> {
        let mut result = HashMap::new();
        for target in targets {
            if target == source {
                continue;
            }
            if let Some(path) = self.find_path(source, target, via) {
                result.insert(target.clone(), path);
            }
        }
        result
    }
}

// ========================================================================
// 公共 API（实例级，调用方负责传入 relation_graph）
// ========================================================================

/// 查找从 source 到 target 表的最短 JOIN 路径（实例级）。
/// via: 可选消歧映射 { table_name → join_key }。
pub fn find_join_path(
    relation_graph: &RelationGraph,
    source: &str,
    target: &str,
    via: Option<&HashMap<String, String>>,
) -> Option<Vec<JoinHop>> {
    relation_graph.find_path(source, target, via)
}

/// 查找从 source 到多个 target 表的 JOIN 路径（实例级）。
/// via: 可选消歧映射。
pub fn find_join_paths(
    relation_graph: &RelationGraph,
    source: &str,
    targets: &[String],
    via: Option<&HashMap<String, String>>,
) -> HashMap<String, Vec<JoinHop>> {
    relation_graph.find_paths(source, targets, via)
}

#[cfg(test)]
mod tests {
    // 本模块与伴生测试文件（entity_graph_boundary_tests.rs 等）的分工：
    // remove_table/clear/register_entity 是 pub(super)，伴生文件在集成侧
    // 只能走公共 API；这里从模块内部直接驱动，并覆盖自环语义。
    use super::*;
    use crate::entity::relation::AccessLevel;

    fn entity_with_relations(table: &str, relations: Vec<(&str, &str, &str, &str)>) -> EntityDef {
        let mut def = EntityDef {
            table_name: table.to_string(),
            ..Default::default()
        };
        for (name, target, key, target_key) in relations {
            def.relations.insert(
                name.to_string(),
                RelationDef {
                    target_table: target.to_string(),
                    key: key.to_string(),
                    target_key: target_key.to_string(),
                    access: AccessLevel::Auto,
                },
            );
        }
        def
    }

    fn out_edges(g: &RelationGraph, table: &str) -> Vec<RelationEdge> {
        g.adjacency.read().get(table).cloned().unwrap_or_default()
    }

    // ── register_entity ─────────────────────────────────────────

    #[test]
    fn register_adds_forward_and_reverse_edges() {
        let g = RelationGraph::new();
        g.register_entity(&entity_with_relations("users", vec![("orders", "orders", "id", "user_id")]));
        g.register_entity(&entity_with_relations("orders", vec![]));

        assert!(
            out_edges(&g, "users").iter().any(|e| e.target_table == "orders"),
            "users 必须有指向 orders 的正向边"
        );
        assert!(
            out_edges(&g, "orders").iter().any(|e| e.target_table == "users"),
            "orders 必须有来自 users 声明的反向边"
        );
    }

    #[test]
    fn register_reverse_edge_swaps_keys() {
        let g = RelationGraph::new();
        g.register_entity(&entity_with_relations("users", vec![("orders", "orders", "id", "user_id")]));
        g.register_entity(&entity_with_relations("orders", vec![]));

        let back = out_edges(&g, "orders")
            .into_iter()
            .find(|e| e.target_table == "users")
            .expect("反向边必须存在");
        assert_eq!(back.source_key, "user_id", "反向边 source_key 必须换用 target_key");
        assert_eq!(back.target_key, "id", "反向边 target_key 必须换用 key");
    }

    #[test]
    fn self_loop_yields_forward_plus_back_self_edge() {
        let g = RelationGraph::new();
        g.register_entity(&entity_with_relations(
            "tree",
            vec![("parent", "tree", "id", "parent_id")],
        ));

        let edges = out_edges(&g, "tree");
        assert_eq!(
            edges.len(),
            2,
            "自环按 §3.3 生成正向 1 条 + 反向自边 1 条，实际: {edges:?}"
        );
    }

    #[test]
    fn duplicate_reverse_contribution_deduplicated() {
        // 同一实体重注册：其反向边贡献按事实源全量重建，不得翻倍
        let g = RelationGraph::new();
        let def = entity_with_relations("a", vec![("r", "b", "id", "a_id")]);
        g.register_entity(&def);
        g.register_entity(&entity_with_relations("b", vec![]));
        let before = out_edges(&g, "b").len();

        g.register_entity(&def); // 重注册同一实体
        assert_eq!(out_edges(&g, "b").len(), before, "重注册不得使反向边翻倍");
    }

    // ── remove_table ────────────────────────────────────────────

    #[test]
    fn remove_table_deletes_node_and_reverse_edges() {
        let g = RelationGraph::new();
        g.register_entity(&entity_with_relations("users", vec![("orders", "orders", "id", "user_id")]));
        g.register_entity(&entity_with_relations("orders", vec![]));

        g.remove_table("users");
        assert!(
            out_edges(&g, "users").is_empty(),
            "被删表节点必须消失（entry 不存在或为空）"
        );
        assert!(
            !out_edges(&g, "orders").iter().any(|e| e.target_table == "users"),
            "指向被删表的反向边必须随事实源消失"
        );
    }

    #[test]
    fn remove_table_missing_is_noop() {
        let g = RelationGraph::new();
        g.register_entity(&entity_with_relations("a", vec![]));
        g.remove_table("ghost"); // 不得 panic
        assert_eq!(out_edges(&g, "a").len(), 0);
    }

    #[test]
    fn removed_declarer_breaks_path_to_target() {
        let g = RelationGraph::new();
        g.register_entity(&entity_with_relations("a", vec![("r", "b", "id", "a_id")]));
        g.register_entity(&entity_with_relations("b", vec![]));
        assert!(find_join_path(&g, "a", "b", None).is_some());

        // 删除声明方 a：a 的节点与其正向边随事实源消失，b 的反向边被重建剔除
        g.remove_table("a");
        assert!(
            find_join_path(&g, "a", "b", None).is_none(),
            "源节点删除后必须不可达（无出边 entry）"
        );
        assert!(
            !out_edges(&g, "b").iter().any(|e| e.target_table == "a"),
            "b 的反向边必须随声明方删除而消失"
        );
    }

    #[test]
    fn remove_middle_node_breaks_chain() {
        let g = RelationGraph::new();
        g.register_entity(&entity_with_relations("a", vec![("r1", "b", "id", "a_id")]));
        g.register_entity(&entity_with_relations("b", vec![("r2", "c", "id", "b_id")]));
        g.register_entity(&entity_with_relations("c", vec![]));
        assert!(find_join_path(&g, "a", "c", None).is_some(), "a→b→c 前置可达");

        g.remove_table("b");
        assert!(
            find_join_path(&g, "a", "c", None).is_none(),
            "中间节点删除后两跳链必须断"
        );
    }

    // ── clear ───────────────────────────────────────────────────

    #[test]
    fn clear_empties_all_state() {
        let g = RelationGraph::new();
        g.register_entity(&entity_with_relations("a", vec![("r", "b", "id", "a_id")]));
        g.register_entity(&entity_with_relations("b", vec![]));

        g.clear();
        assert!(g.adjacency.read().is_empty(), "adjacency 必须清空");
        assert!(find_join_path(&g, "a", "b", None).is_none());
        // 清空后可重新注册（事实源同步清空，无残留）
        g.register_entity(&entity_with_relations("a", vec![("r", "b", "id", "a_id")]));
        assert!(find_join_path(&g, "a", "b", None).is_some(), "clear 后重注册必须恢复完整结构");
    }
}
