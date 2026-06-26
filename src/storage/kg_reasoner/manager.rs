//! KG Reasoner - 全局管理器

use std::collections::HashMap;

use super::graph::KnowledgeGraph;

pub struct KgManager {
    graphs: HashMap<String, KnowledgeGraph>,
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

    pub fn get_or_create(&mut self, name: &str) -> &mut KnowledgeGraph {
        self.graphs.entry(name.to_string()).or_default()
    }

    pub fn get(&self, name: &str) -> Option<&KnowledgeGraph> {
        self.graphs.get(name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut KnowledgeGraph> {
        self.graphs.get_mut(name)
    }

    pub fn list(&self) -> Vec<&str> {
        self.graphs.keys().map(|s| s.as_str()).collect()
    }

    /// 导出所有图谱的三元组（B14: 用于备份）
    ///
    /// 返回 (graph_name, triples) 列表，triples 通过引用克隆以避免借用冲突。
    pub fn export_all_triples(&self) -> Vec<(String, Vec<super::types::Triple>)> {
        self.graphs
            .iter()
            .map(|(name, graph)| {
                let triples: Vec<super::types::Triple> =
                    graph.all_triples().into_iter().cloned().collect();
                (name.clone(), triples)
            })
            .collect()
    }

    /// 向指定图谱批量添加三元组（B14: 用于恢复）
    pub fn import_triples(&mut self, name: &str, triples: &[super::types::Triple]) {
        let graph = self.graphs.entry(name.to_string()).or_default();
        for triple in triples {
            graph.add_triple(triple.clone());
        }
    }
}
