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
    ///
    /// 根据字段是否为变量（以 `?` 开头）分三类策略：
    /// 全固定走索引精确查找、单变量走固定字段索引缩小范围、多变量走全表扫描。
    pub(crate) fn query_immutable(&self, pattern: &TriplePattern) -> Vec<Triple> {
        let is_var = |opt: &Option<String>| opt.as_ref().is_some_and(|s| s.starts_with('?'));

        let candidates = match (
            is_var(&pattern.subject),
            is_var(&pattern.predicate),
            is_var(&pattern.object),
        ) {
            (false, false, false) => self.query_all_fixed(pattern),
            // 恰好一个变量字段：用固定字段索引缩小范围后立即过滤返回
            (false, false, true) => return self.query_object_variable(pattern),
            (false, true, false) => return self.query_predicate_variable(pattern),
            (true, false, false) => return self.query_subject_variable(pattern),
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

    /// 全部字段固定（无变量）情况：利用倒排索引做精确/半精确查找
    fn query_all_fixed(&self, pattern: &TriplePattern) -> Vec<Triple> {
        match (&pattern.subject, &pattern.predicate, &pattern.object) {
            (Some(s), Some(p), Some(o)) => {
                // 三字段全固定 → 精确查找
                let t = Triple::new(s, p, o);
                if self.triples.contains(&t) {
                    vec![t]
                } else {
                    vec![]
                }
            }
            (Some(s), Some(p), None) => Self::intersect_indexes(
                self.subject_index.get(s),
                self.predicate_index.get(p),
            ),
            (Some(s), None, Some(o)) => Self::intersect_indexes(
                self.subject_index.get(s),
                self.object_index.get(o),
            ),
            (None, Some(p), Some(o)) => Self::intersect_indexes(
                self.predicate_index.get(p),
                self.object_index.get(o),
            ),
            (Some(s), None, None) => Self::collect_index(self.subject_index.get(s)),
            (None, Some(p), None) => Self::collect_index(self.predicate_index.get(p)),
            (None, None, Some(o)) => Self::collect_index(self.object_index.get(o)),
            (None, None, None) => self.triples.iter().cloned().collect(),
        }
    }

    /// 仅 object 为变量：用 subject/predicate 固定字段索引缩小候选，再 matches 过滤
    fn query_object_variable(&self, pattern: &TriplePattern) -> Vec<Triple> {
        let base = match (&pattern.subject, &pattern.predicate) {
            (Some(s), Some(p)) => Self::intersect_indexes(
                self.subject_index.get(s),
                self.predicate_index.get(p),
            ),
            (Some(s), None) => Self::collect_index(self.subject_index.get(s)),
            (None, Some(p)) => Self::collect_index(self.predicate_index.get(p)),
            (None, None) => self.triples.iter().cloned().collect(),
        };
        base.into_iter().filter(|t| pattern.matches(t)).collect()
    }

    /// 仅 predicate 为变量：用 subject/object 固定字段索引缩小候选，再 matches 过滤
    fn query_predicate_variable(&self, pattern: &TriplePattern) -> Vec<Triple> {
        let base = match (&pattern.subject, &pattern.object) {
            (Some(s), Some(o)) => Self::intersect_indexes(
                self.subject_index.get(s),
                self.object_index.get(o),
            ),
            (Some(s), None) => Self::collect_index(self.subject_index.get(s)),
            (None, Some(o)) => Self::collect_index(self.object_index.get(o)),
            (None, None) => self.triples.iter().cloned().collect(),
        };
        base.into_iter().filter(|t| pattern.matches(t)).collect()
    }

    /// 仅 subject 为变量：用 predicate/object 固定字段索引缩小候选，再 matches 过滤
    fn query_subject_variable(&self, pattern: &TriplePattern) -> Vec<Triple> {
        let base = match (&pattern.predicate, &pattern.object) {
            (Some(p), Some(o)) => Self::intersect_indexes(
                self.predicate_index.get(p),
                self.object_index.get(o),
            ),
            (Some(p), None) => Self::collect_index(self.predicate_index.get(p)),
            (None, Some(o)) => Self::collect_index(self.object_index.get(o)),
            (None, None) => self.triples.iter().cloned().collect(),
        };
        base.into_iter().filter(|t| pattern.matches(t)).collect()
    }

    /// 计算两个倒排索引集合的交集（任一为 None 返回空）
    fn intersect_indexes(
        a: Option<&std::collections::HashSet<Triple>>,
        b: Option<&std::collections::HashSet<Triple>>,
    ) -> Vec<Triple> {
        match (a, b) {
            (Some(x), Some(y)) => x.intersection(y).cloned().collect(),
            _ => vec![],
        }
    }

    /// 收集单个倒排索引集合为 Vec（None 返回空）
    fn collect_index(set: Option<&std::collections::HashSet<Triple>>) -> Vec<Triple> {
        set.map(|s| s.iter().cloned().collect()).unwrap_or_default()
    }
}
