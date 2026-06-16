//! KG Reasoner - 知识图谱结构体 + CRUD 操作

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::AtomicU64;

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

/// 知识图谱 — 三元组存储 + 推理引擎
pub struct KnowledgeGraph {
    /// 三元组集合
    pub(crate) triples: HashSet<Triple>,
    /// 倒排索引：subject → 相关三元组
    pub(crate) subject_index: HashMap<String, HashSet<Triple>>,
    /// 倒排索引：predicate → 相关三元组
    pub(crate) predicate_index: HashMap<String, HashSet<Triple>>,
    /// 倒排索引：object → 相关三元组
    pub(crate) object_index: HashMap<String, HashSet<Triple>>,
    /// 推理规则
    pub(crate) rules: Vec<InferenceRule>,
    /// 推理结果缓存（派生三元组）
    pub(crate) derived: HashSet<Triple>,
    /// 查询计数器（原子操作，支持并发读）
    pub(crate) query_count: AtomicU64,
    /// 统计
    pub(crate) stats: KgStats,
}

impl Default for KnowledgeGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl KnowledgeGraph {
    pub fn new() -> Self {
        KnowledgeGraph {
            triples: HashSet::new(),
            subject_index: HashMap::new(),
            predicate_index: HashMap::new(),
            object_index: HashMap::new(),
            rules: Vec::new(),
            derived: HashSet::new(),
            query_count: AtomicU64::new(0),
            stats: KgStats::default(),
        }
    }

    /// 添加三元组
    pub fn add_triple(&mut self, triple: Triple) -> bool {
        if self.triples.contains(&triple) {
            return false;
        }
        self.subject_index
            .entry(triple.subject.clone())
            .or_default()
            .insert(triple.clone());
        self.predicate_index
            .entry(triple.predicate.clone())
            .or_default()
            .insert(triple.clone());
        self.object_index
            .entry(triple.object.clone())
            .or_default()
            .insert(triple.clone());
        self.triples.insert(triple);
        self.stats.num_triples = self.triples.len();
        true
    }

    /// 删除三元组
    pub fn remove_triple(&mut self, triple: &Triple) -> bool {
        if !self.triples.remove(triple) {
            return false;
        }
        if let Some(set) = self.subject_index.get_mut(&triple.subject) {
            set.remove(triple);
        }
        if let Some(set) = self.predicate_index.get_mut(&triple.predicate) {
            set.remove(triple);
        }
        if let Some(set) = self.object_index.get_mut(&triple.object) {
            set.remove(triple);
        }
        self.stats.num_triples = self.triples.len();
        true
    }

    /// 获取统计信息
    pub fn stats(&self) -> KgStats {
        let mut s = self.stats.clone();
        s.num_triples = self.triples.len();
        s.num_entities = self.subject_index.len();
        s.num_predicates = self.predicate_index.len();
        s.num_rules = self.rules.len();
        s.num_derived = self.derived.len();
        s.queries_processed = self.query_count.load(std::sync::atomic::Ordering::Relaxed);
        s
    }

    /// 获取所有实体（subjects + objects）
    pub fn entities(&self) -> BTreeSet<String> {
        let mut entities = BTreeSet::new();
        for t in &self.triples {
            entities.insert(t.subject.clone());
            entities.insert(t.object.clone());
        }
        entities
    }

    /// 获取所有谓词
    pub fn predicates(&self) -> BTreeSet<String> {
        self.predicate_index.keys().cloned().collect()
    }

    /// 导出所有三元组
    pub fn all_triples(&self) -> Vec<&Triple> {
        self.triples.iter().collect()
    }
}
