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
            let node = &self.nodes[node_idx];
            let next_idx = if let Some(&child) = node.children.get(&c) {
                child
            } else {
                let new_idx = self.nodes.len();
                self.nodes[node_idx].children.insert(c, new_idx);
                self.nodes.push(ACNode {
                    children: HashMap::new(),
                    fail: 0,
                    output: None,
                    depth: self.nodes[node_idx].depth + 1,
                });
                new_idx
            };
            node_idx = next_idx;
        }
        // 在最后一个节点记录输出
        self.nodes[node_idx].output = Some(word.to_string());
    }

    /// BFS 构建 fail 指针
    pub(super) fn build_fail_links(&mut self) {
        let mut queue = VecDeque::new();
        // root 的直接子节点 fail -> root
        let root_children: Vec<(char, usize)> =
            self.nodes[0].children.clone().into_iter().collect();
        for (_, child_idx) in root_children {
            self.nodes[child_idx].fail = 0;
            queue.push_back(child_idx);
        }

        while let Some(node_idx) = queue.pop_front() {
            let node_children: Vec<(char, usize)> =
                self.nodes[node_idx].children.clone().into_iter().collect();
            for (c, child_idx) in node_children {
                // 找 fail 链上第一个有 c 转移的节点
                let mut f = self.nodes[node_idx].fail;
                loop {
                    if self.nodes[f].children.contains_key(&c)
                        && self.nodes[f].children[&c] != child_idx
                    {
                        break;
                    }
                    if f == 0 {
                        break;
                    }
                    f = self.nodes[f].fail;
                }
                if f != node_idx && self.nodes[f].children.contains_key(&c) {
                    self.nodes[child_idx].fail = self.nodes[f].children[&c];
                } else {
                    self.nodes[child_idx].fail = 0;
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
            while state != 0 && !self.nodes[state].children.contains_key(&c) {
                state = self.nodes[state].fail;
            }
            if let Some(&next) = self.nodes[state].children.get(&c) {
                state = next;
            } else {
                state = 0;
                continue;
            }

            // 收集当前状态及 fail 链上所有 output
            let mut s = state;
            while s != 0 {
                if let Some(ref word) = self.nodes[s].output {
                    let word_len = word.chars().count();
                    let start = i + 1 - word_len;
                    all_matches.push((start, i + 1, word.clone()));
                }
                s = self.nodes[s].fail;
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
