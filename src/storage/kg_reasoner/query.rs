//! KG Reasoner - 查询方法（利用倒排索引加速）

use super::graph::KnowledgeGraph;
use super::types::{Triple, TriplePattern};

impl KnowledgeGraph {
    /// 查询三元组（使用倒排索引加速）
    pub fn query(&self, pattern: &TriplePattern) -> Vec<Triple> {
        self.query_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.query_immutable(pattern)
    }

    /// 不可变查询（用于推理内部调用，不更新统计）
    pub(crate) fn query_immutable(&self, pattern: &TriplePattern) -> Vec<Triple> {
        let is_var = |opt: &Option<String>| opt.as_ref().is_some_and(|s| s.starts_with('?'));

        let candidates = match (
            is_var(&pattern.subject),
            is_var(&pattern.predicate),
            is_var(&pattern.object),
        ) {
            (false, false, false) => {
                // 全部固定字段 → 精确查找
                match (&pattern.subject, &pattern.predicate, &pattern.object) {
                    (Some(s), Some(p), Some(o)) => {
                        let t = Triple::new(s, p, o);
                        if self.triples.contains(&t) {
                            vec![t]
                        } else {
                            vec![]
                        }
                    }
                    (Some(s), Some(p), None) => {
                        match (self.subject_index.get(s), self.predicate_index.get(p)) {
                            (Some(sub), Some(pred)) => sub.intersection(pred).cloned().collect(),
                            _ => vec![],
                        }
                    }
                    (Some(s), None, Some(o)) => {
                        match (self.subject_index.get(s), self.object_index.get(o)) {
                            (Some(sub), Some(obj)) => sub.intersection(obj).cloned().collect(),
                            _ => vec![],
                        }
                    }
                    (None, Some(p), Some(o)) => {
                        match (self.predicate_index.get(p), self.object_index.get(o)) {
                            (Some(pred), Some(obj)) => pred.intersection(obj).cloned().collect(),
                            _ => vec![],
                        }
                    }
                    (Some(s), None, None) => self
                        .subject_index
                        .get(s)
                        .map(|s| s.iter().cloned().collect())
                        .unwrap_or_default(),
                    (None, Some(p), None) => self
                        .predicate_index
                        .get(p)
                        .map(|s| s.iter().cloned().collect())
                        .unwrap_or_default(),
                    (None, None, Some(o)) => self
                        .object_index
                        .get(o)
                        .map(|s| s.iter().cloned().collect())
                        .unwrap_or_default(),
                    (None, None, None) => self.triples.iter().cloned().collect(),
                }
            }
            (false, false, true) | (false, true, false) | (true, false, false) => {
                // 恰好一个变量字段 → 用固定字段的索引缩小范围
                let base: Vec<Triple> =
                    match (&pattern.subject, &pattern.predicate, &pattern.object) {
                        (Some(s), Some(p), _)
                            if !is_var(&pattern.subject) && !is_var(&pattern.predicate) =>
                        {
                            match (self.subject_index.get(s), self.predicate_index.get(p)) {
                                (Some(sub), Some(pred)) => {
                                    sub.intersection(pred).cloned().collect()
                                }
                                _ => vec![],
                            }
                        }
                        (Some(s), _, Some(o))
                            if !is_var(&pattern.subject) && !is_var(&pattern.object) =>
                        {
                            match (self.subject_index.get(s), self.object_index.get(o)) {
                                (Some(sub), Some(obj)) => sub.intersection(obj).cloned().collect(),
                                _ => vec![],
                            }
                        }
                        (_, Some(p), Some(o))
                            if !is_var(&pattern.predicate) && !is_var(&pattern.object) =>
                        {
                            match (self.predicate_index.get(p), self.object_index.get(o)) {
                                (Some(pred), Some(obj)) => {
                                    pred.intersection(obj).cloned().collect()
                                }
                                _ => vec![],
                            }
                        }
                        (Some(s), None, None) if !is_var(&pattern.subject) => self
                            .subject_index
                            .get(s)
                            .map(|s| s.iter().cloned().collect())
                            .unwrap_or_default(),
                        (None, Some(p), None) if !is_var(&pattern.predicate) => self
                            .predicate_index
                            .get(p)
                            .map(|s| s.iter().cloned().collect())
                            .unwrap_or_default(),
                        (None, None, Some(o)) if !is_var(&pattern.object) => self
                            .object_index
                            .get(o)
                            .map(|s| s.iter().cloned().collect())
                            .unwrap_or_default(),
                        _ => self.triples.iter().cloned().collect(),
                    };
                return base.into_iter().filter(|t| pattern.matches(t)).collect();
            }
            _ => {
                // 多个变量字段 → 全表扫描 + matches 过滤
                self.triples.iter().cloned().collect()
            }
        };
        candidates
            .into_iter()
            .filter(|t| pattern.matches(t))
            .collect()
    }
}
