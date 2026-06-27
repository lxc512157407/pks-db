//! 实现成熟度: [Full]
//!
/// BM25 索引文档插入/删除操作
use std::collections::HashMap;

use super::super::super::tokenizer::{feed_text_to_tokenizer, tokenize};
use super::search::TextPostingIndex;
use super::types::DocStats;

impl TextPostingIndex {
    /// 插入文档到索引
    pub fn insert_doc(&mut self, doc_id: u64, text: &str) {
        if self.data.docs.contains_key(&doc_id) {
            return;
        }
        feed_text_to_tokenizer(text);
        let tokens = tokenize(text);
        let doc_len = tokens.len() as u32;
        let mut tf_map: HashMap<String, u32> = HashMap::new();
        for token in &tokens {
            *tf_map.entry(token.clone()).or_insert(0) += 1;
        }
        for (term, tf) in &tf_map {
            self.data
                .postings
                .entry(term.clone())
                .or_default()
                .push(super::types::Posting { doc_id, tf: *tf });
        }
        self.data.docs.insert(
            doc_id,
            DocStats {
                len: doc_len,
                doc_id,
            },
        );
        self.data.total_docs += 1;
        self.data.total_doc_len += doc_len as u64;
        self.data.avg_doc_len = if self.data.total_docs > 0 {
            self.data.total_doc_len as f64 / self.data.total_docs as f64
        } else {
            0.0
        };
    }

    /// 从索引中移除文档
    pub fn remove_doc(&mut self, doc_id: u64) {
        if let Some(doc_stats) = self.data.docs.remove(&doc_id) {
            let doc_len = doc_stats.len;
            for postings in self.data.postings.values_mut() {
                postings.retain(|p| p.doc_id != doc_id);
            }
            self.data.postings.retain(|_, v| !v.is_empty());
            self.data.total_docs = self.data.total_docs.saturating_sub(1);
            self.data.total_doc_len = self.data.total_doc_len.saturating_sub(doc_len as u64);
            self.data.avg_doc_len = if self.data.total_docs > 0 {
                self.data.total_doc_len as f64 / self.data.total_docs as f64
            } else {
                0.0
            };
        }
    }

    /// 插入文档（带字段，BM25F）
    pub fn insert_doc_fields(&mut self, doc_id: u64, fields: &HashMap<String, String>) {
        if self.data.docs.contains_key(&doc_id) {
            return;
        }
        let mut all_tokens: HashMap<String, f32> = HashMap::new();
        let mut doc_len = 0u32;
        for (field_name, text) in fields {
            let weight = self
                .data
                .field_weights
                .get(field_name)
                .copied()
                .unwrap_or(1.0);
            let tokens = tokenize(text);
            doc_len += tokens.len() as u32;
            for token in &tokens {
                *all_tokens.entry(token.clone()).or_insert(0.0) += weight;
            }
        }
        // 空字段（无任何 token）不注册文档，避免 doc_count 虚增
        if all_tokens.is_empty() {
            return;
        }
        self.data.docs.insert(
            doc_id,
            DocStats {
                len: doc_len,
                doc_id,
            },
        );
        for (term, tf) in &all_tokens {
            self.data
                .postings
                .entry(term.clone())
                .or_default()
                .push(super::types::Posting {
                    doc_id,
                    tf: tf.round().max(1.0) as u32,
                });
        }
        self.data.total_docs = self.data.docs.len() as u64;
        self.data.total_doc_len = self.data.docs.values().map(|d| d.len as u64).sum();
        self.data.avg_doc_len = if self.data.total_docs > 0 {
            self.data.total_doc_len as f64 / self.data.total_docs as f64
        } else {
            0.0
        };
    }
}
