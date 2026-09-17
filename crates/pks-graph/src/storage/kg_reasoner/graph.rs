//! KG Reasoner - 知识图谱结构体 + CRUD 操作
//!
//! [KG-plan Phase 1] 底层存储已从 HashSet<Triple> + 3 个 HashMap 倒排索引
//! 迁移为 GraphStore（CSR 压缩邻接表）。外部 API 保持不变。
//!
//! 迁移收益：
//!   - 三元组遍历从 O(N) HashSet 扫描 → O(degree) CSR 邻居查找
//!   - PathQuery / TransitiveClosure 多跳推理走 CSR K-hop
//!   - 消除三份倒排索引的内存冗余（统一为 GraphStore 一份底座）

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::AtomicU64;

use crate::storage::graph_store::{EdgeId, GraphStore, VertexId};

use super::types::{InferenceRule, Triple};

/// 统计信息
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct KgStats {
    pub num_triples: usize,
    pub num_entities: usize,
    pub num_predicates: usize,
    pub num_rules: usize,
    pub num_derived: usize,
    pub queries_processed: u64,
}

/// 知识图谱 — 基于 GraphStore（CSR）的三元组存储 + 推理引擎
///
/// B87: 并发安全约束 — 本结构体**非线程安全**（内部字段无锁保护），
/// 所有修改操作（add_triple/remove/infer）要求 `&mut self`。
/// `query_count` 使用 `AtomicU64` 仅为支持 `&self` 路径的只读统计，
/// **不意味着其他字段可并发写**。跨线程共享时必须由外部 `RwLock<KnowledgeGraph>`
/// 或 `Arc<Mutex<KnowledgeGraph>>` 保护（如 `KgManager` 的使用模式）。
///
/// [KG-plan Phase 1] 底层换底为 GraphStore：
///   - 三元组 (s, p, o) → GraphStore 的顶点 s/o + 边 (s→o, label=p)
///   - 倒排索引由 CSR 邻居查找取代
///   - entity_to_vid 提供 O(1) 实体字符串 → VertexId 查找
///   - predicate_to_eids 加速 predicate-only 查询
pub struct KnowledgeGraph {
    /// 底层统一图存储（CSR 压缩邻接表）
    pub(crate) graph: GraphStore,
    /// 实体字符串 → VertexId 唯一映射
    pub(crate) entity_to_vid: HashMap<String, VertexId>,
    /// 谓词 → 边ID集合（轻量倒排，加速 predicate-only 查询）
    pub(crate) predicate_to_eids: HashMap<String, HashSet<EdgeId>>,
    /// 推理规则
    pub(crate) rules: Vec<InferenceRule>,
    /// 推理结果缓存（派生三元组）
    pub(crate) derived: HashSet<Triple>,
    /// 查询计数器（原子操作，支持并发读）
    ///
    /// BATCH15-🟡-2.5: 审计报告担心 `query_count: AtomicU64` 暗示 KnowledgeGraph 线程安全。
    /// 经源码核验：结构体文档已明确说明（graph.rs:31-35）"本结构体非线程安全，
    /// query_count 使用 AtomicU64 仅为支持 &self 路径的只读统计，不意味着其他字段可并发写"。
    /// 原子操作仅用于统计字段，不扩展为完整线程安全保证。
    pub(crate) query_count: AtomicU64,
    /// 三元组数量（增量跟踪，避免全图扫描）
    pub(crate) triple_count: usize,
}

impl Default for KnowledgeGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl KnowledgeGraph {
    pub fn new() -> Self {
        KnowledgeGraph {
            graph: GraphStore::new(),
            entity_to_vid: HashMap::new(),
            predicate_to_eids: HashMap::new(),
            rules: Vec::new(),
            derived: HashSet::new(),
            query_count: AtomicU64::new(0),
            triple_count: 0,
        }
    }

    // ──────────────────────────────────────────────────────────
    // 内部辅助
    // ──────────────────────────────────────────────────────────

    /// 获取或创建实体顶点，返回 VertexId
    fn get_or_create_entity(&mut self, entity: &str) -> VertexId {
        if let Some(&vid) = self.entity_to_vid.get(entity) {
            return vid;
        }
        // 用 vertex_count 作为 rowid 保证唯一性
        let rowid = self.graph.vertex_count();
        let vid = self.graph.add_vertex(rowid, entity);
        self.entity_to_vid.insert(entity.to_string(), vid);
        vid
    }

    /// 检查三元组是否已存在（O(degree of subject)）
    pub(crate) fn contains_triple(&self, triple: &Triple) -> bool {
        let Some(&src_vid) = self.entity_to_vid.get(&triple.subject) else {
            return false;
        };
        let Some(&dst_vid) = self.entity_to_vid.get(&triple.object) else {
            return false;
        };
        self.graph.out_neighbors_all(src_vid).iter().any(|t| {
            t.dst == dst_vid && self.graph.edge_label(t.edge_id) == Some(&triple.predicate)
        })
    }

    /// 从 GraphStore 边重建 Triple
    fn edge_to_triple(&self, src_vid: VertexId, dst_vid: VertexId, edge_id: EdgeId) -> Triple {
        Triple::new(
            self.graph.vertex_label(src_vid).unwrap_or(""),
            self.graph.edge_label(edge_id).unwrap_or(""),
            self.graph.vertex_label(dst_vid).unwrap_or(""),
        )
    }

    // ──────────────────────────────────────────────────────────
    // 增删
    // ──────────────────────────────────────────────────────────

    /// 添加三元组
    pub fn add_triple(&mut self, triple: Triple) -> bool {
        if self.contains_triple(&triple) {
            return false;
        }

        let src_vid = self.get_or_create_entity(&triple.subject);
        let dst_vid = self.get_or_create_entity(&triple.object);
        let eid = self.graph.add_edge(src_vid, dst_vid, &triple.predicate);

        self.predicate_to_eids
            .entry(triple.predicate.clone())
            .or_default()
            .insert(eid);
        self.triple_count += 1;
        true
    }

    /// 删除三元组
    pub fn remove_triple(&mut self, triple: &Triple) -> bool {
        let Some(&src_vid) = self.entity_to_vid.get(&triple.subject) else {
            return false;
        };
        let Some(&dst_vid) = self.entity_to_vid.get(&triple.object) else {
            return false;
        };

        // 查找匹配的边
        let edge_to_remove = self.graph.out_neighbors_all(src_vid).iter().find_map(|t| {
            if t.dst == dst_vid && self.graph.edge_label(t.edge_id) == Some(&triple.predicate) {
                Some(t.edge_id)
            } else {
                None
            }
        });

        if let Some(eid) = edge_to_remove {
            self.graph.remove_edge(eid);
            // 倒排集合清空时连同键删除：否则谓词最后一条边删除后
            // predicates()/num_predicates 永久残留空条目（2026-09-18 批 17 测试实测发现）。
            if let Some(eids) = self.predicate_to_eids.get_mut(&triple.predicate)
                && eids.remove(&eid)
                && eids.is_empty()
            {
                self.predicate_to_eids.remove(&triple.predicate);
            }
            if self.triple_count > 0 {
                self.triple_count -= 1;
            }
            true
        } else {
            false
        }
    }

    // ──────────────────────────────────────────────────────────
    // 统计与元数据
    // ──────────────────────────────────────────────────────────

    /// 获取统计信息
    pub fn stats(&self) -> KgStats {
        KgStats {
            num_triples: self.triple_count,
            num_entities: self.entity_to_vid.len(),
            num_predicates: self.predicate_to_eids.len(),
            num_rules: self.rules.len(),
            num_derived: self.derived.len(),
            queries_processed: self.query_count.load(std::sync::atomic::Ordering::Relaxed),
        }
    }

    /// 获取所有实体（所有顶点标签）
    pub fn entities(&self) -> BTreeSet<String> {
        self.entity_to_vid.keys().cloned().collect()
    }

    /// [KG-plan Phase 5] 获取底层 GraphStore 引用（供原生图查询执行器使用）
    pub fn graph(&self) -> &GraphStore {
        &self.graph
    }

    /// 获取所有谓词
    pub fn predicates(&self) -> BTreeSet<String> {
        self.predicate_to_eids.keys().cloned().collect()
    }

    /// 导出所有三元组（从 GraphStore 边重建）
    pub fn all_triples(&self) -> Vec<Triple> {
        let mut result = Vec::with_capacity(self.triple_count);
        for vid in 0..self.graph.vertex_count() {
            for target in self.graph.out_neighbors_all(vid) {
                result.push(self.edge_to_triple(vid, target.dst, target.edge_id));
            }
        }
        result
    }

    /// 查找实体的所有邻居三元组（出边 + 入边）
    pub fn find_neighbors(&self, entity: &str) -> Vec<Triple> {
        let Some(&vid) = self.entity_to_vid.get(entity) else {
            return vec![];
        };

        let mut result = Vec::new();
        let entity_s = entity.to_string();

        // 出边：entity 是 subject
        for target in self.graph.out_neighbors_all(vid) {
            let p = self
                .graph
                .edge_label(target.edge_id)
                .unwrap_or("")
                .to_string();
            let o = self
                .graph
                .vertex_label(target.dst)
                .unwrap_or("")
                .to_string();
            result.push(Triple::new(&entity_s, &p, &o));
        }

        // 入边：entity 是 object
        for target in self.graph.in_neighbors_all(vid) {
            let s = self
                .graph
                .vertex_label(target.dst)
                .unwrap_or("")
                .to_string();
            let p = self
                .graph
                .edge_label(target.edge_id)
                .unwrap_or("")
                .to_string();
            result.push(Triple::new(&s, &p, &entity_s));
        }

        result
    }

    /// 查找实体的所有邻居实体名（出边 + 入边，CSR 直出）
    ///
    /// [KG-plan Phase 2] 比 find_neighbors 更快：跳过 Triple 重建，
    /// 直接从 CSR 邻居数组提取顶点标签（实体名）。
    /// 用于 GraphRAG 的 ripple/community/rerank 等只需邻居名而不需谓词的场景。
    pub fn neighbor_entities(&self, entity: &str) -> Vec<String> {
        let Some(&vid) = self.entity_to_vid.get(entity) else {
            return vec![];
        };

        let mut result = Vec::new();
        for target in self.graph.out_neighbors_all(vid) {
            if let Some(label) = self.graph.vertex_label(target.dst) {
                result.push(label.to_string());
            }
        }
        for target in self.graph.in_neighbors_all(vid) {
            if let Some(label) = self.graph.vertex_label(target.dst) {
                result.push(label.to_string());
            }
        }
        result
    }

    /// 计算实体度数（出度 + 入度）
    pub fn degree(&self, entity: &str) -> usize {
        let Some(&vid) = self.entity_to_vid.get(entity) else {
            return 0;
        };
        self.graph.out_degree(vid) + self.graph.in_degree(vid)
    }

    // ──────────────────────────────────────────────────────────
    // GraphStore 加速接口（KG-plan Phase 1 新增）
    // ──────────────────────────────────────────────────────────

    /// 冻结 CSR — 批量导入后调用，加速后续查询
    pub fn freeze(&mut self) {
        self.graph.freeze();
    }

    /// 合并 delta 区到 CSR（周期性 compact，清理墓碑）
    pub fn compact(&mut self) {
        self.graph.compact();
    }

    /// 批量导入三元组后冻结 CSR（推荐导入 >100 条后调用）
    pub fn freeze_after_batch(&mut self) {
        self.graph.freeze();
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 17：kg_reasoner/graph.rs 首覆盖——KnowledgeGraph 核心面：
    //! 三元组增删幂等/谓词倒排/邻居双向/度数/统计/重复边防重。

    use super::*;
    use super::super::types::Triple;

    #[test]
    fn add_triple_dedup_same_predicate() {
        let mut kg = KnowledgeGraph::new();
        assert!(kg.add_triple(Triple::new("a", "knows", "b")));
        assert!(!kg.add_triple(Triple::new("a", "knows", "b")), "重复三元组拒收");
        assert_eq!(kg.stats().num_triples, 1);

        // 同端点不同谓词 = 不同三元组
        assert!(kg.add_triple(Triple::new("a", "likes", "b")));
        assert_eq!(kg.stats().num_triples, 2);
        // 反向 = 不同三元组
        assert!(kg.add_triple(Triple::new("b", "knows", "a")));
        assert_eq!(kg.stats().num_triples, 3);
    }

    #[test]
    fn remove_triple_semantics() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "knows", "b"));
        assert!(kg.remove_triple(&Triple::new("a", "knows", "b")));
        assert_eq!(kg.stats().num_triples, 0);
        // 再删 false（已不存在）
        assert!(!kg.remove_triple(&Triple::new("a", "knows", "b")));
        // 谓词不匹配删不掉
        kg.add_triple(Triple::new("a", "knows", "b"));
        assert!(!kg.remove_triple(&Triple::new("a", "likes", "b")));
        // 未知实体删 false 不 panic
        assert!(!kg.remove_triple(&Triple::new("x", "knows", "y")));
    }

    #[test]
    fn remove_updates_predicate_inverted_index() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "p1", "b"));
        kg.remove_triple(&Triple::new("a", "p1", "b"));
        // 谓词集合随删除收缩
        assert!(!kg.predicates().contains("p1"));
        assert_eq!(kg.stats().num_predicates, 0);
    }

    #[test]
    fn entities_and_predicates_sets() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("alice", "knows", "bob"));
        kg.add_triple(Triple::new("bob", "likes", "carol"));

        let ents = kg.entities();
        assert!(ents.contains("alice") && ents.contains("bob") && ents.contains("carol"));
        assert_eq!(ents.len(), 3);

        let preds = kg.predicates();
        assert!(preds.contains("knows") && preds.contains("likes"));
        assert_eq!(preds.len(), 2);
    }

    #[test]
    fn find_neighbors_bidirectional() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "out1", "x"));
        kg.add_triple(Triple::new("y", "in1", "a"));
        kg.add_triple(Triple::new("a", "out2", "z"));

        let nbs = kg.find_neighbors("a");
        assert_eq!(nbs.len(), 3, "出 2 + 入 1");

        // 出边：a 是 subject
        let outs: Vec<&Triple> = nbs.iter().filter(|t| t.subject == "a").collect();
        assert_eq!(outs.len(), 2);
        assert!(outs.iter().any(|t| t.predicate == "out1" && t.object == "x"));
        assert!(outs.iter().any(|t| t.predicate == "out2" && t.object == "z"));

        // 入边：a 是 object
        let ins: Vec<&Triple> = nbs.iter().filter(|t| t.object == "a").collect();
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].subject, "y");

        // 未知实体空
        assert!(kg.find_neighbors("ghost").is_empty());
    }

    #[test]
    fn neighbor_entities_fast_path() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "p", "b"));
        kg.add_triple(Triple::new("c", "q", "a"));

        let nbs = kg.neighbor_entities("a");
        assert_eq!(nbs.len(), 2);
        assert!(nbs.contains(&"b".to_string()));
        assert!(nbs.contains(&"c".to_string()));
        assert!(kg.neighbor_entities("ghost").is_empty());
    }

    #[test]
    fn degree_sums_out_and_in() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("hub", "p", "x"));
        kg.add_triple(Triple::new("hub", "p", "y"));
        kg.add_triple(Triple::new("z", "p", "hub"));

        assert_eq!(kg.degree("hub"), 3, "出 2 + 入 1");
        assert_eq!(kg.degree("x"), 1);
        assert_eq!(kg.degree("ghost"), 0);
    }

    #[test]
    fn all_triples_reconstructs_all() {
        let mut kg = KnowledgeGraph::new();
        let input = vec![
            Triple::new("a", "p", "b"),
            Triple::new("b", "q", "c"),
            Triple::new("c", "r", "a"),
        ];
        for t in &input {
            kg.add_triple(t.clone());
        }
        let mut all = kg.all_triples();
        all.sort_by(|x, y| (&x.subject, &x.predicate, &x.object).cmp(&(&y.subject, &y.predicate, &y.object)));
        assert_eq!(all.len(), 3);
        for t in &all {
            assert!(input.contains(t), "重建三元组 {t:?} 应在输入集合");
        }
    }

    #[test]
    fn stats_counts_consistent() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "p", "b"));
        kg.add_triple(Triple::new("b", "p", "c"));
        let s = kg.stats();
        assert_eq!(s.num_triples, 2);
        assert_eq!(s.num_entities, 3);
        assert_eq!(s.num_predicates, 1);
        assert_eq!(s.num_rules, 0);
        assert_eq!(s.num_derived, 0);
    }

    #[test]
    fn freeze_compact_lifecycle_no_break() {
        // freeze → delta 插入 → compact 全生命周期不断裂
        let mut kg = KnowledgeGraph::new();
        for i in 0..20 {
            kg.add_triple(Triple::new(format!("e{i}"), "p", "hub"));
        }
        kg.freeze();
        kg.add_triple(Triple::new("late", "p", "hub")); // delta 区
        assert_eq!(kg.degree("hub"), 21);
        kg.compact();
        assert_eq!(kg.degree("hub"), 21, "compact 后度数不丢");
        assert_eq!(kg.stats().num_triples, 21);
    }
}
