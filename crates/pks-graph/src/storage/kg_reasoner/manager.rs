//! KG Reasoner - 全局管理器
//!
//! 修复双图漂移：graphs 改为 `Arc<RwLock<KnowledgeGraph>>`，
//! 使得 KgManager 和 GraphRagEngine 可以共享同一份图数据。
//! executor 创建 GraphRagEngine 时用 `shared_arc(name)` 拿到同一个 Arc，
//! 注入 `GraphRagEngine::with_shared_kg()`。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::graph::KnowledgeGraph;

pub struct KgManager {
    graphs: HashMap<String, Arc<RwLock<KnowledgeGraph>>>,
}

impl Default for KgManager {
    fn default() -> Self {
        Self::new()
    }
}

impl KgManager {
    pub fn new() -> Self {
        KgManager {
            graphs: HashMap::new(),
        }
    }

    /// 获取或创建图谱（返回写锁 guard）
    pub fn get_or_create(&mut self, name: &str) -> std::sync::RwLockWriteGuard<'_, KnowledgeGraph> {
        self.graphs
            .entry(name.to_string())
            .or_insert_with(|| Arc::new(RwLock::new(KnowledgeGraph::new())))
            .write()
            .unwrap()
    }

    /// 获取图谱的读锁 guard
    pub fn get(&self, name: &str) -> Option<std::sync::RwLockReadGuard<'_, KnowledgeGraph>> {
        self.graphs.get(name).map(|arc| arc.read().unwrap())
    }

    /// 获取图谱的写锁 guard
    pub fn get_mut(
        &mut self,
        name: &str,
    ) -> Option<std::sync::RwLockWriteGuard<'_, KnowledgeGraph>> {
        self.graphs.get(name).map(|arc| arc.write().unwrap())
    }

    /// **修复双图漂移**：获取图谱的 Arc 引用（用于注入 GraphRagEngine）
    ///
    /// 返回 `Arc<RwLock<KnowledgeGraph>>`，与 KgManager 内部持有的是同一个 Arc。
    /// executor 调用 `GraphRagEngine::with_shared_kg(dim, manager.shared_arc(table))`
    /// 即可让 GraphRagEngine 与 KgManager 共享同一份图数据。
    pub fn shared_arc(&mut self, name: &str) -> Arc<RwLock<KnowledgeGraph>> {
        Arc::clone(
            self.graphs
                .entry(name.to_string())
                .or_insert_with(|| Arc::new(RwLock::new(KnowledgeGraph::new()))),
        )
    }

    pub fn list(&self) -> Vec<&str> {
        self.graphs.keys().map(|s| s.as_str()).collect()
    }

    /// 导出所有图谱的三元组（B14: 用于备份）
    ///
    /// 返回 (graph_name, triples) 列表。
    pub fn export_all_triples(&self) -> Vec<(String, Vec<super::types::Triple>)> {
        self.graphs
            .iter()
            .map(|(name, graph)| (name.clone(), graph.read().unwrap().all_triples()))
            .collect()
    }

    /// 向指定图谱批量添加三元组（B14: 用于恢复）
    pub fn import_triples(&mut self, name: &str, triples: &[super::types::Triple]) {
        let arc = self
            .graphs
            .entry(name.to_string())
            .or_insert_with(|| Arc::new(RwLock::new(KnowledgeGraph::new())));
        let mut graph = arc.write().unwrap();
        for triple in triples {
            graph.add_triple(triple.clone());
        }
    }
}
