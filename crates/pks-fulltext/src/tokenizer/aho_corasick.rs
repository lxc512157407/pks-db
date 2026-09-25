//! Aho-Corasick 自动机，用于词典最长匹配分词

use std::collections::{HashMap, VecDeque};

/// AC 自动机节点
#[derive(Debug, Clone)]
pub(super) struct ACNode {
    pub(super) children: HashMap<char, usize>,
    pub(super) fail: usize,
    pub(super) output: Option<String>,
    pub(super) depth: usize,
}

/// Aho-Corasick 自动机，用于词典最长匹配分词
#[derive(Debug, Clone)]
pub(super) struct AhoCorasick {
    nodes: Vec<ACNode>,
}

impl AhoCorasick {
    pub(super) fn new() -> Self {
        let root = ACNode {
            children: HashMap::new(),
            fail: 0,
            output: None,
            depth: 0,
        };
        AhoCorasick { nodes: vec![root] }
    }

    /// 向词典中添加一个词
    pub(super) fn add_word(&mut self, word: &str) {
        let chars: Vec<char> = word.chars().collect();
        if chars.is_empty() {
            return;
        }
        let mut node_idx = 0; // root
        for &c in &chars {
            node_idx = self.step_add(node_idx, c);
        }
        // 在最后一个节点记录输出
        if let Some(node) = self.nodes.get_mut(node_idx) {
            node.output = Some(word.to_string());
        }
    }

    /// BATCH-42-🔴-1：枚举词典全部词（output 集；根节点无输出故跳过 0 号）
    pub(super) fn words(&self) -> Vec<String> {
        self.nodes
            .iter()
            .skip(1)
            .filter_map(|n| n.output.clone())
            .collect()
    }

    /// 在 node_idx 节点下取或插入 c 子节点，返回子节点 ID。
    ///
    /// 节点 ID 只能由本函数产生且 `nodes` 只增不减，ID 恒有效；
    /// `get()` 失败时按防御性回退处理（视作 root 的 depth），不 panic。
    fn step_add(&mut self, node_idx: usize, c: char) -> usize {
        if let Some(&child) = self.nodes.get(node_idx).and_then(|n| n.children.get(&c)) {
            return child;
        }
        let new_idx = self.nodes.len();
        let depth = self.nodes.get(node_idx).map_or(1, |n| n.depth + 1);
        if let Some(node) = self.nodes.get_mut(node_idx) {
            node.children.insert(c, new_idx);
        }
        self.nodes.push(ACNode {
            children: HashMap::new(),
            fail: 0,
            output: None,
            depth,
        });
        new_idx
    }

    /// BFS 构建 fail 指针
    pub(super) fn build_fail_links(&mut self) {
        let mut queue = VecDeque::new();
        // root 的直接子节点 fail -> root
        let root_children: Vec<(char, usize)> = self
            .nodes
            .first()
            .map(|root| root.children.clone())
            .unwrap_or_default()
            .into_iter()
            .collect();
        for (_, child_idx) in root_children {
            if let Some(child) = self.nodes.get_mut(child_idx) {
                child.fail = 0;
            }
            queue.push_back(child_idx);
        }

        while let Some(node_idx) = queue.pop_front() {
            let node_children: Vec<(char, usize)> = self
                .nodes
                .get(node_idx)
                .map(|n| n.children.clone())
                .unwrap_or_default()
                .into_iter()
                .collect();
            let node_fail = self.nodes.get(node_idx).map_or(0, |n| n.fail);
            for (c, child_idx) in node_children {
                // 找 fail 链上第一个有 c 转移的节点
                let mut f = node_fail;
                loop {
                    let has_c = self
                        .nodes
                        .get(f)
                        .and_then(|n| n.children.get(&c))
                        .is_some_and(|&idx| idx != child_idx);
                    if has_c || f == 0 {
                        break;
                    }
                    f = self.nodes.get(f).map_or(0, |n| n.fail);
                }
                let mut new_fail = 0;
                if f != node_idx {
                    if let Some(&target) = self.nodes.get(f).and_then(|n| n.children.get(&c)) {
                        new_fail = target;
                    }
                }
                if let Some(child) = self.nodes.get_mut(child_idx) {
                    child.fail = new_fail;
                }
                queue.push_back(child_idx);
            }
        }
    }

    /// 在文本上执行最长匹配，返回非重叠的最长匹配列表 (start_pos, end_pos, matched_word)
    /// 使用贪心策略：从左到右，优先选择最长的匹配，然后跳过已覆盖的区间
    pub(super) fn match_longest(&self, chars: &[char]) -> Vec<(usize, usize, String)> {
        // 阶段1：收集所有可能的匹配
        let mut all_matches: Vec<(usize, usize, String)> = Vec::new();
        let mut state = 0usize;

        for (i, &c) in chars.iter().enumerate() {
            // 跟 fail 链转移
            while state != 0 {
                let has_c = self
                    .nodes
                    .get(state)
                    .is_some_and(|n| n.children.contains_key(&c));
                if has_c {
                    break;
                }
                state = self.nodes.get(state).map_or(0, |n| n.fail);
            }
            if let Some(&next) = self.nodes.get(state).and_then(|n| n.children.get(&c)) {
                state = next;
            } else {
                state = 0;
                continue;
            }

            // 收集当前状态及 fail 链上所有 output
            let mut s = state;
            while s != 0 {
                if let Some(word) = self.nodes.get(s).and_then(|n| n.output.as_ref()) {
                    let word_len = word.chars().count();
                    let start = i + 1 - word_len;
                    all_matches.push((start, i + 1, word.clone()));
                }
                s = self.nodes.get(s).map_or(0, |n| n.fail);
            }
        }

        if all_matches.is_empty() {
            return Vec::new();
        }

        // 阶段2：贪心最长非重叠匹配
        // 按开始位置排序，同一开始位置取最长的
        all_matches.sort_by(|a, b| {
            a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)) // 先按 start 升序，再按 end 降序
        });

        let mut results = Vec::new();
        let mut covered_end = 0usize;

        for (start, end, word) in all_matches {
            if start >= covered_end {
                results.push((start, end, word));
                covered_end = end;
            }
        }

        results
    }
}

#[cfg(test)]
mod aho_more_tests {
    use super::*;

    fn built(words: &[&str]) -> AhoCorasick {
        let mut ac = AhoCorasick::new();
        for w in words {
            ac.add_word(w);
        }
        ac.build_fail_links();
        ac
    }

    #[test]
    fn longest_match_prefers_longer_word() {
        let ac = built(&["数据", "数据库"]);
        let hits = ac.match_longest(&"数据库管理".chars().collect::<Vec<_>>());
        // 位置 0 应命中"数据库"（最长优先）而非"数据"
        assert!(
            hits.iter().any(|(s, e, w)| *s == 0 && *e == 3 && w == "数据库"),
            "最长优先: {hits:?}"
        );
    }

    #[test]
    fn multiple_hits_across_text() {
        let ac = built(&["苹果", "香蕉"]);
        let hits = ac.match_longest(&"苹果和香蕉".chars().collect::<Vec<_>>());
        assert_eq!(hits.len(), 2, "两词命中: {hits:?}");
    }

    #[test]
    fn no_match_empty_result() {
        let ac = built(&["词典词"]);
        assert!(ac.match_longest(&"无关文本".chars().collect::<Vec<_>>()).is_empty());
    }

    #[test]
    fn build_twice_idempotent_semantics() {
        // fail_links 重复构建：匹配结果不变（幂等）
        let mut ac = built(&["数据库"]);
        ac.build_fail_links();
        let hits = ac.match_longest(&"查数据库".chars().collect::<Vec<_>>());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].2, "数据库");
    }
}
