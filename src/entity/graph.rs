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

/// 关系图中的一条有向边
#[derive(Debug, Clone)]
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
}

impl RelationGraph {
    /// 创建空关系图。pub 以便上层实例化（替代原 Lazy 全局变量）。
    pub fn new() -> Self {
        Self {
            adjacency: parking_lot::RwLock::new(HashMap::new()),
        }
    }

    /// 注册表的所有出边
    pub(super) fn register_entity(&self, def: &EntityDef) {
        let mut adj = self.adjacency.write();
        let edges: Vec<RelationEdge> = def
            .relations
            .values()
            .map(|r| RelationEdge {
                target_table: r.target_table.clone(),
                source_key: r.key.clone(),
                target_key: r.target_key.clone(),
            })
            .collect();
        adj.insert(def.table_name.clone(), edges);
    }

    /// 移除表节点及其关联边
    pub(super) fn remove_table(&self, table: &str) {
        let mut adj = self.adjacency.write();
        adj.remove(table);
        // 同时移除其他表中指向该表的入边
        for edges in adj.values_mut() {
            edges.retain(|e| e.target_table != table);
        }
    }

    /// 清空所有边
    pub(super) fn clear(&self) {
        self.adjacency.write().clear();
    }

    /// 从持久化文件加载实体时，恢复其所有出边（供 entity_persist.rs 调用）。
    pub fn load_entity(&self, def: &EntityDef) {
        self.register_entity(def);
    }

    /// 展开邻居边：遍历 edges，构建新路径，按 via_key 优先级分类。
    /// current_path 为 None 时表示初始展开（创建单跳路径），否则追加到已有路径。
    /// 命中 target 且 via_key 完全匹配时直接返回；否则将路径加入 queue。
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
            if current_path.is_some() && visited.contains(&e.target_table) {
                continue;
            }
            let new_path = match current_path {
                Some(cp) => {
                    let mut p = cp.to_vec();
                    p.push(JoinHop {
                        table: e.target_table.clone(),
                        source_key: e.source_key.clone(),
                        target_key: e.target_key.clone(),
                    });
                    p
                }
                None => vec![JoinHop {
                    table: e.target_table.clone(),
                    source_key: e.source_key.clone(),
                    target_key: e.target_key.clone(),
                }],
            };
            // 命中目标表
            if e.target_table == target {
                if let Some(vk) = via_key {
                    if e.source_key == vk {
                        return Some(new_path);
                    }
                    preferred.push(new_path);
                    continue;
                }
                return Some(new_path);
            }
            // 按 via_key 分流
            if let Some(vk) = via_key {
                if e.source_key == vk {
                    preferred.push(new_path);
                } else {
                    others.push(new_path);
                }
            } else {
                others.push(new_path);
            }
        }
        // 优先路径入队
        for p in preferred {
            visited.insert(p.last().unwrap().table.clone());
            queue.push_back(p);
        }
        // 普通路径去重入队
        for p in others {
            if !visited.contains(&p.last().unwrap().table) {
                visited.insert(p.last().unwrap().table.clone());
                queue.push_back(p);
            }
        }
        None
    }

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
            let last_table = &path.last().unwrap().table;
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
